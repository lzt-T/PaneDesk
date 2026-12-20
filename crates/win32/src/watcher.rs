use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

/// 目录发生变更时通知对应盒子窗口刷新的自定义消息。
pub const WM_APP_REFRESH_DIR: u32 = WM_APP + 10;

/// 单个目录的防抖监听器，销毁时自动停止监听。
pub struct DirWatcher {
    _watcher: RecommendedWatcher,
}

impl DirWatcher {
    /// 启动对指定目录的非递归监听，并在 200ms 防抖后向目标窗口投递刷新消息。
    pub fn watch(dir: &str, hwnd: HWND) -> notify::Result<Self> {
        let hwnd_raw = hwnd.0 as isize;
        let (tx, rx) = mpsc::channel::<()>();

        let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if res.is_ok() {
                let _ = tx.send(());
            }
        })?;
        watcher.watch(Path::new(dir), RecursiveMode::NonRecursive)?;

        thread::Builder::new()
            .name("panedesk-watch".to_string())
            .spawn(move || loop {
                match rx.recv() {
                    Ok(()) => {
                        // 连续事件在 200ms 内合并为一次刷新，避免大文件下载导致闪烁
                        loop {
                            match rx.recv_timeout(Duration::from_millis(200)) {
                                Ok(()) => continue,
                                Err(RecvTimeoutError::Timeout) => {
                                    unsafe {
                                        let target = HWND(hwnd_raw as *mut _);
                                        let _ = PostMessageW(
                                            target,
                                            WM_APP_REFRESH_DIR,
                                            WPARAM(0),
                                            LPARAM(0),
                                        );
                                    }
                                    break;
                                }
                                Err(RecvTimeoutError::Disconnected) => return,
                            }
                        }
                    }
                    Err(_) => return,
                }
            })
            .ok();

        Ok(Self { _watcher: watcher })
    }
}
