use panedesk_core::update::{
    is_newer_version, normalize_sha256_hex, validate_update_url, UpdateManifest,
    DEFAULT_UPDATE_MANIFEST_URL,
};
use panedesk_win32::autostart::is_installed_mode;
use panedesk_win32::http_update::{
    http_download_to_file_and_sha256_with_progress, http_get_bytes, DOWNLOAD_CANCELLED_ERR,
};
use std::fs;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_INFO, NIIF_INFO, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

/// 当前编译版本号（与 `Cargo.toml` 同步）。
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 后台检查更新完成消息（`lparam` 为 `Box<CheckOutcome>`）。
pub const WM_APP_UPDATE_CHECK_DONE: u32 = WM_APP + 10;
/// 后台下载更新完成消息（`lparam` 为 `Box<DownloadOutcome>`）。
pub const WM_APP_UPDATE_DOWNLOAD_DONE: u32 = WM_APP + 11;
/// 后台下载进度消息（`lparam` 为 `Box<DownloadProgress>`）。
pub const WM_APP_UPDATE_PROGRESS: u32 = WM_APP + 12;

/// 启动后首次静默检查更新的定时器 ID 与延时（15 秒）。
pub const TIMER_UPDATE_INIT: usize = 9001;
pub const UPDATE_INIT_DELAY_MS: u32 = 15_000;
/// 定期静默检查更新的定时器 ID 与间隔（24 小时）。
pub const TIMER_UPDATE_DAILY: usize = 9002;
pub const UPDATE_DAILY_INTERVAL_MS: u32 = 86_400_000;
/// 用户点击系统托盘气泡通知的回调消息码（`NIN_BALLOONUSERCLICK`）。
pub const NIN_BALLOONUSERCLICK_MSG: u32 = 0x0405;

const MAX_MANIFEST_BYTES: usize = 256 * 1024;
const MAX_DOWNLOAD_BYTES: usize = 64 * 1024 * 1024;
const PROGRESS_REPORT_INTERVAL: Duration = Duration::from_millis(60);

/// 后台下载进度上报负载。
pub struct DownloadProgress {
    pub generation: u64,
    pub downloaded: u64,
    pub total: Option<u64>,
}

/// 后台检查更新的结果负载。
pub struct CheckOutcome {
    pub manual: bool,
    pub result: Result<Option<UpdateManifest>, String>,
}

/// 后台下载并校验更新文件的结果负载。
pub struct DownloadOutcome {
    pub generation: u64,
    pub cancelled: bool,
    pub manifest: UpdateManifest,
    pub installer_mode: bool,
    pub result: Result<PathBuf, String>,
}

/// `handle_check_done` 返回给调用方的界面提示动作。
pub enum CheckUiAction {
    None,
    ConfirmUpdate(UpdateManifest),
    ShowInfo {
        title: &'static str,
        message: String,
    },
    ShowWarn {
        title: &'static str,
        message: String,
        retry_check: bool,
    },
}

/// `handle_download_done` 返回给调用方的后续动作。
pub enum DownloadUiAction {
    None,
    Apply {
        path: PathBuf,
        installer_mode: bool,
        manifest: UpdateManifest,
    },
    ShowError {
        manifest: UpdateManifest,
        message: String,
    },
}

/// 更新交互状态机。
pub enum UpdateState {
    Idle,
    Checking,
    Available(UpdateManifest),
    Downloading {
        manifest: UpdateManifest,
        downloaded: u64,
        total: Option<u64>,
    },
}

/// 负责静默检查、托盘气泡通知、流式下载校验与安装重启调度的更新管理器。
pub struct UpdateManager {
    state: UpdateState,
    notified_version: Option<String>,
    download_generation: u64,
    cancel_flag: Option<Arc<AtomicBool>>,
}

impl UpdateManager {
    /// 创建处于空闲状态的更新管理器。
    pub fn new() -> Self {
        Self {
            state: UpdateState::Idle,
            notified_version: None,
            download_generation: 0,
            cancel_flag: None,
        }
    }

    /// 返回托盘菜单动态显示的文案与是否可点击（下载中允许点击重新唤起进度弹窗）。
    pub fn menu_item(&self) -> (String, bool) {
        match &self.state {
            UpdateState::Idle => ("检查更新".to_string(), true),
            UpdateState::Checking => ("正在检查更新...".to_string(), false),
            UpdateState::Available(manifest) => {
                (format!("发现新版本 (v{})...", manifest.version), true)
            }
            UpdateState::Downloading { manifest, .. } => {
                (format!("正在下载 v{}...", manifest.version), true)
            }
        }
    }

    /// 若当前已有已检测到的新版本，返回其清单副本。
    pub fn available_manifest(&self) -> Option<UpdateManifest> {
        match &self.state {
            UpdateState::Available(manifest) => Some(manifest.clone()),
            _ => None,
        }
    }

    /// 若当前正在下载更新，返回清单与当前进度快照。
    pub fn downloading_snapshot(&self) -> Option<(UpdateManifest, u64, Option<u64>)> {
        match &self.state {
            UpdateState::Downloading {
                manifest,
                downloaded,
                total,
            } => Some((manifest.clone(), *downloaded, *total)),
            _ => None,
        }
    }

    /// 启动后台线程检查 GitHub Releases 更新清单；自动检查若已有待更新版本则跳过。
    pub fn trigger_check(&mut self, host_hwnd: HWND, manual: bool) {
        match &self.state {
            UpdateState::Checking | UpdateState::Downloading { .. } => return,
            UpdateState::Available(_) if !manual => return,
            _ => {}
        }
        self.state = UpdateState::Checking;
        let hwnd_raw = host_hwnd.0 as isize;
        let user_agent = format!("PaneDesk/{CURRENT_VERSION}");

        std::thread::spawn(move || {
            let result = fetch_update_manifest(&user_agent);
            let outcome = Box::new(CheckOutcome { manual, result });
            unsafe {
                let _ = PostMessageW(
                    HWND(hwnd_raw as *mut _),
                    WM_APP_UPDATE_CHECK_DONE,
                    WPARAM(0),
                    LPARAM(Box::into_raw(outcome) as isize),
                );
            }
        });
    }

    /// 处理后台检查完成结果；返回的 UI 动作必须在释放 `RefCell<TrayHost>` 借用后执行。
    pub fn handle_check_done(
        &mut self,
        host_hwnd: HWND,
        outcome: CheckOutcome,
    ) -> CheckUiAction {
        match outcome.result {
            Ok(Some(manifest)) => {
                self.state = UpdateState::Available(manifest.clone());
                if outcome.manual {
                    return CheckUiAction::ConfirmUpdate(manifest);
                }
                if self.notified_version.as_deref() != Some(manifest.version.as_str()) {
                    self.notified_version = Some(manifest.version.clone());
                    let body = format!(
                        "v{} 已发布，点击此通知或在托盘菜单中更新。",
                        manifest.version
                    );
                    show_tray_balloon(host_hwnd, "PaneDesk 发现新版本", &body);
                }
                CheckUiAction::None
            }
            Ok(None) => {
                self.state = UpdateState::Idle;
                if outcome.manual {
                    CheckUiAction::ShowInfo {
                        title: "已是最新版本",
                        message: format!("当前 PaneDesk v{CURRENT_VERSION} 已是最新版本，无需更新。"),
                    }
                } else {
                    CheckUiAction::None
                }
            }
            Err(err) => {
                self.state = UpdateState::Idle;
                if outcome.manual {
                    CheckUiAction::ShowWarn {
                        title: "暂时无法检查更新",
                        message: format!("请检查网络连接后重试。\n{err}"),
                        retry_check: true,
                    }
                } else {
                    CheckUiAction::None
                }
            }
        }
    }

    /// 启动后台线程下载更新文件并执行 SHA-256 完整性校验；前置校验失败时返回错误文案。
    pub fn start_download(&mut self, host_hwnd: HWND, manifest: UpdateManifest) -> Option<String> {
        if matches!(self.state, UpdateState::Downloading { .. }) {
            return None;
        }
        let use_portable = !is_installed_mode()
            && !manifest.portable_url.trim().is_empty()
            && !manifest.portable_sha256.trim().is_empty();
        let installer_mode = !use_portable;
        let (raw_url, raw_sha) = if installer_mode {
            (
                manifest.installer_url.clone(),
                manifest.installer_sha256.clone(),
            )
        } else {
            (
                manifest.portable_url.clone(),
                manifest.portable_sha256.clone(),
            )
        };

        if !validate_update_url(&raw_url) {
            self.state = UpdateState::Available(manifest);
            return Some("更新下载地址不受信任，已中止下载。".to_string());
        }
        let Some(expected_sha) = normalize_sha256_hex(&raw_sha) else {
            self.state = UpdateState::Available(manifest);
            return Some("更新校验信息异常，请稍后重试。".to_string());
        };

        let file_name = if installer_mode {
            format!("PaneDesk-Setup-{}.exe", manifest.version)
        } else {
            format!("panedesk-{}-x64.exe", manifest.version)
        };
        let dest_path = std::env::temp_dir()
            .join("PaneDesk-Update")
            .join(file_name);

        self.download_generation = self.download_generation.wrapping_add(1);
        let generation = self.download_generation;
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let thread_cancel = cancel_flag.clone();
        self.cancel_flag = Some(cancel_flag);
        self.state = UpdateState::Downloading {
            manifest: manifest.clone(),
            downloaded: 0,
            total: None,
        };
        let hwnd_raw = host_hwnd.0 as isize;
        let user_agent = format!("PaneDesk/{CURRENT_VERSION}");

        std::thread::spawn(move || {
            let mut last_report = Instant::now() - PROGRESS_REPORT_INTERVAL;
            let result = (|| {
                let actual_sha = http_download_to_file_and_sha256_with_progress(
                    &raw_url,
                    &user_agent,
                    &dest_path,
                    MAX_DOWNLOAD_BYTES,
                    |downloaded, total| {
                        if thread_cancel.load(Ordering::Relaxed) {
                            return false;
                        }
                        let is_final = total.is_some_and(|t| downloaded >= t);
                        if downloaded == 0 || is_final || last_report.elapsed() >= PROGRESS_REPORT_INTERVAL {
                            last_report = Instant::now();
                            let progress = Box::new(DownloadProgress {
                                generation,
                                downloaded,
                                total,
                            });
                            unsafe {
                                let _ = PostMessageW(
                                    HWND(hwnd_raw as *mut _),
                                    WM_APP_UPDATE_PROGRESS,
                                    WPARAM(0),
                                    LPARAM(Box::into_raw(progress) as isize),
                                );
                            }
                        }
                        true
                    },
                )?;
                if actual_sha != expected_sha {
                    let _ = fs::remove_file(&dest_path);
                    return Err("文件校验未通过，已自动丢弃。".to_string());
                }
                Ok(dest_path)
            })();

            let cancelled = thread_cancel.load(Ordering::Relaxed)
                || matches!(&result, Err(e) if e == DOWNLOAD_CANCELLED_ERR);
            let outcome = Box::new(DownloadOutcome {
                generation,
                cancelled,
                manifest,
                installer_mode,
                result,
            });
            unsafe {
                let _ = PostMessageW(
                    HWND(hwnd_raw as *mut _),
                    WM_APP_UPDATE_DOWNLOAD_DONE,
                    WPARAM(0),
                    LPARAM(Box::into_raw(outcome) as isize),
                );
            }
        });
        None
    }

    /// 主动取消当前下载并恢复为可更新状态，返回对应的更新清单。
    pub fn cancel_download(&mut self) -> Option<UpdateManifest> {
        if let Some(flag) = self.cancel_flag.take() {
            flag.store(true, Ordering::Relaxed);
        }
        let prev = std::mem::replace(&mut self.state, UpdateState::Idle);
        match prev {
            UpdateState::Downloading { manifest, .. } => {
                self.state = UpdateState::Available(manifest.clone());
                Some(manifest)
            }
            other => {
                self.state = other;
                None
            }
        }
    }

    /// 处理后台下载进度消息，忽略已过期代际号的回调。
    pub fn handle_progress(&mut self, progress: DownloadProgress) -> Option<(u64, Option<u64>)> {
        if progress.generation != self.download_generation {
            return None;
        }
        if let UpdateState::Downloading {
            downloaded, total, ..
        } = &mut self.state
        {
            *downloaded = progress.downloaded;
            *total = progress.total;
            Some((*downloaded, *total))
        } else {
            None
        }
    }

    /// 处理后台下载结果。
    pub fn handle_download_done(&mut self, outcome: DownloadOutcome) -> DownloadUiAction {
        if outcome.generation != self.download_generation || outcome.cancelled {
            return DownloadUiAction::None;
        }
        self.cancel_flag = None;
        match outcome.result {
            Ok(path) => DownloadUiAction::Apply {
                path,
                installer_mode: outcome.installer_mode,
                manifest: outcome.manifest,
            },
            Err(err) => {
                self.state = UpdateState::Available(outcome.manifest.clone());
                DownloadUiAction::ShowError {
                    manifest: outcome.manifest,
                    message: format!("下载失败：{err}"),
                }
            }
        }
    }
}

/// 请求并解析远端 `latest.json`，若存在更高且合法的更新则返回 `Ok(Some(manifest))`。
fn fetch_update_manifest(user_agent: &str) -> Result<Option<UpdateManifest>, String> {
    let bytes = http_get_bytes(DEFAULT_UPDATE_MANIFEST_URL, user_agent, MAX_MANIFEST_BYTES)?;
    let manifest: UpdateManifest =
        serde_json::from_slice(&bytes).map_err(|e| format!("解析更新清单失败: {e}"))?;
    if !is_newer_version(CURRENT_VERSION, &manifest.version) {
        return Ok(None);
    }
    if !validate_update_url(&manifest.installer_url)
        || normalize_sha256_hex(&manifest.installer_sha256).is_none()
    {
        return Err("更新清单中的安装包地址或校验值无效".to_string());
    }
    Ok(Some(manifest))
}

/// 应用已校验通过的更新文件：安装版静默执行 Inno Setup 安装器；便携版原子替换并带 `--relaunch` 重启。
pub fn launch_update_and_prepare_exit(file_path: &Path, installer_mode: bool) -> Result<(), String> {
    if installer_mode {
        Command::new(file_path)
            .args([
                "/VERYSILENT",
                "/SUPPRESSMSGBOXES",
                "/NORESTART",
                "/CLOSEAPPLICATIONS",
            ])
            .spawn()
            .map_err(|e| format!("启动安装程序失败: {e}"))?;
        return Ok(());
    }

    let current_exe = std::env::current_exe().map_err(|e| format!("定位当前程序失败: {e}"))?;
    let backup_exe = current_exe.with_extension("exe.old");
    if backup_exe.exists() {
        let _ = fs::remove_file(&backup_exe);
    }
    fs::rename(&current_exe, &backup_exe).map_err(|e| format!("备份旧版本程序失败: {e}"))?;
    if let Err(err) = fs::copy(file_path, &current_exe) {
        let _ = fs::rename(&backup_exe, &current_exe);
        return Err(format!("写入新版本程序失败: {err}"));
    }
    let _ = fs::remove_file(file_path);

    Command::new(&current_exe)
        .arg("--relaunch")
        .spawn()
        .map_err(|e| format!("启动新版本程序失败: {e}"))?;
    Ok(())
}

/// 通过系统托盘发送非打扰气泡通知。
pub fn show_tray_balloon(hwnd: HWND, title: &str, body: &str) {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_INFO,
        dwInfoFlags: NIIF_INFO,
        ..Default::default()
    };
    copy_utf16_fixed(&mut data.szInfoTitle, title);
    copy_utf16_fixed(&mut data.szInfo, body);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
    }
}

fn copy_utf16_fixed(dst: &mut [u16], text: &str) {
    if dst.is_empty() {
        return;
    }
    let limit = dst.len() - 1;
    for (i, ch) in text.encode_utf16().take(limit).enumerate() {
        dst[i] = ch;
    }
}
