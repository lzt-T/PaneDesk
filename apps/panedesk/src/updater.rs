use panedesk_core::update::{
    format_notes_preview, is_newer_version, normalize_sha256_hex, validate_update_url,
    UpdateManifest, DEFAULT_UPDATE_MANIFEST_URL,
};
use panedesk_win32::autostart::is_installed_mode;
use panedesk_win32::http_update::{http_download_to_file_and_sha256, http_get_bytes};
use std::fs;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_INFO, NIIF_INFO, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, PostMessageW, IDYES, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_YESNO, WM_APP,
};

/// 当前编译版本号（与 `Cargo.toml` 同步）。
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 后台检查更新完成消息（`lparam` 为 `Box<CheckOutcome>`）。
pub const WM_APP_UPDATE_CHECK_DONE: u32 = WM_APP + 10;
/// 后台下载更新完成消息（`lparam` 为 `Box<DownloadOutcome>`）。
pub const WM_APP_UPDATE_DOWNLOAD_DONE: u32 = WM_APP + 11;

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

/// 后台检查更新的结果负载。
pub struct CheckOutcome {
    pub manual: bool,
    pub result: Result<Option<UpdateManifest>, String>,
}

/// 后台下载并校验更新文件的结果负载。
pub struct DownloadOutcome {
    pub manifest: UpdateManifest,
    pub installer_mode: bool,
    pub result: Result<PathBuf, String>,
}

/// `handle_check_done` 返回给调用方的界面提示动作（避免在持有 `RefCell` 借用期间弹出模态框）。
pub enum CheckUiAction {
    None,
    ConfirmUpdate(UpdateManifest),
    ShowInfo { title: &'static str, message: String },
    ShowWarn { title: &'static str, message: String },
}

/// `handle_download_done` 返回给调用方的后续动作。
pub enum DownloadUiAction {
    Apply {
        path: PathBuf,
        installer_mode: bool,
    },
    ShowWarn {
        title: &'static str,
        message: String,
    },
}

/// 更新交互状态机。
pub enum UpdateState {
    Idle,
    Checking,
    Available(UpdateManifest),
    Downloading { version: String },
}

/// 负责静默检查、托盘气泡通知、下载校验与安装重启调度的更新管理器。
pub struct UpdateManager {
    state: UpdateState,
    notified_version: Option<String>,
}

impl UpdateManager {
    /// 创建处于空闲状态的更新管理器。
    pub fn new() -> Self {
        Self {
            state: UpdateState::Idle,
            notified_version: None,
        }
    }

    /// 返回托盘菜单动态显示的文案与是否可点击。
    pub fn menu_item(&self) -> (String, bool) {
        match &self.state {
            UpdateState::Idle => ("检查更新".to_string(), true),
            UpdateState::Checking => ("正在检查更新...".to_string(), false),
            UpdateState::Available(manifest) => {
                (format!("发现新版本 (v{})...", manifest.version), true)
            }
            UpdateState::Downloading { version } => {
                (format!("正在下载 v{}...", version), false)
            }
        }
    }

    /// 若当前已有已检测到的新版本，返回其清单副本（供点击菜单或气泡弹窗确认）。
    pub fn available_manifest(&self) -> Option<UpdateManifest> {
        match &self.state {
            UpdateState::Available(manifest) => Some(manifest.clone()),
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
                        title: "检查更新",
                        message: format!("当前已是最新版本 (v{CURRENT_VERSION})。"),
                    }
                } else {
                    CheckUiAction::None
                }
            }
            Err(err) => {
                self.state = UpdateState::Idle;
                if outcome.manual {
                    CheckUiAction::ShowWarn {
                        title: "检查更新失败",
                        message: format!("无法获取更新信息，请检查网络后重试。\n\n详情：{err}"),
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
            return Some("更新下载地址不在受信任的域名范围内。".to_string());
        }
        let Some(expected_sha) = normalize_sha256_hex(&raw_sha) else {
            self.state = UpdateState::Available(manifest);
            return Some("更新清单中的 SHA-256 校验值无效。".to_string());
        };

        let file_name = if installer_mode {
            format!("PaneDesk-Setup-{}.exe", manifest.version)
        } else {
            format!("panedesk-{}-x64.exe", manifest.version)
        };
        let dest_path = std::env::temp_dir()
            .join("PaneDesk-Update")
            .join(file_name);

        self.state = UpdateState::Downloading {
            version: manifest.version.clone(),
        };
        let hwnd_raw = host_hwnd.0 as isize;
        let user_agent = format!("PaneDesk/{CURRENT_VERSION}");

        std::thread::spawn(move || {
            let result = (|| {
                let actual_sha = http_download_to_file_and_sha256(
                    &raw_url,
                    &user_agent,
                    &dest_path,
                    MAX_DOWNLOAD_BYTES,
                )?;
                if actual_sha != expected_sha {
                    let _ = fs::remove_file(&dest_path);
                    return Err("文件 SHA-256 校验不匹配，已丢弃损坏或被篡改的文件。".to_string());
                }
                Ok(dest_path)
            })();

            let outcome = Box::new(DownloadOutcome {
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

    /// 处理后台下载结果；返回的 UI 动作必须在释放 `RefCell<TrayHost>` 借用后执行。
    pub fn handle_download_done(&mut self, outcome: DownloadOutcome) -> DownloadUiAction {
        match outcome.result {
            Ok(path) => DownloadUiAction::Apply {
                path,
                installer_mode: outcome.installer_mode,
            },
            Err(err) => {
                self.state = UpdateState::Available(outcome.manifest);
                DownloadUiAction::ShowWarn {
                    title: "下载更新失败",
                    message: format!("下载或校验更新文件失败，请稍后重试。\n\n详情：{err}"),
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

/// 弹出简洁的更新确认框（调用前必须已释放 `RefCell<TrayHost>` 借用）。
pub fn confirm_update_dialog(hwnd: HWND, manifest: &UpdateManifest) -> bool {
    let notes = format_notes_preview(&manifest.notes, 300);
    let body = format!(
        "发现新版本 v{}（当前版本 v{}）\n\n更新内容：\n{}\n\n是否立即下载并更新？",
        manifest.version, CURRENT_VERSION, notes
    );
    let title_w = to_wide_null("PaneDesk 更新");
    let body_w = to_wide_null(&body);
    let choice = unsafe {
        MessageBoxW(
            hwnd,
            windows::core::PCWSTR(body_w.as_ptr()),
            windows::core::PCWSTR(title_w.as_ptr()),
            MB_YESNO | MB_ICONINFORMATION,
        )
    };
    choice == IDYES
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

/// 显示信息提示对话框（调用前确保未持有 `RefCell<TrayHost>` 借用）。
pub fn show_info_box(hwnd: HWND, title: &str, body: &str) {
    let title_w = to_wide_null(title);
    let body_w = to_wide_null(body);
    unsafe {
        let _ = MessageBoxW(
            hwnd,
            windows::core::PCWSTR(body_w.as_ptr()),
            windows::core::PCWSTR(title_w.as_ptr()),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

/// 显示警告提示对话框（调用前确保未持有 `RefCell<TrayHost>` 借用）。
pub fn show_warn_box(hwnd: HWND, title: &str, body: &str) {
    let title_w = to_wide_null(title);
    let body_w = to_wide_null(body);
    unsafe {
        let _ = MessageBoxW(
            hwnd,
            windows::core::PCWSTR(body_w.as_ptr()),
            windows::core::PCWSTR(title_w.as_ptr()),
            MB_OK | MB_ICONWARNING,
        );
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

fn to_wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}
