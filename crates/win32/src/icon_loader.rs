use crate::init_com_sta;
use crate::shell_items::{extract_file_icon, IconImage};
use std::collections::HashSet;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

/// 后台图标批量提取完成时通知盒子窗口上传纹理并重绘。
pub const WM_APP_ICONS_READY: u32 = WM_APP + 11;

/// 每批合并投递的最大图标数量，兼顾首屏响应速度与重绘频率。
const BATCH_LIMIT: usize = 8;

/// 异步文件图标加载器：在独立 STA 线程中调用 Shell COM，彻底避免 UI 线程消息泵重入与卡顿。
pub struct IconLoader {
    tx: Sender<(String, i32)>,
    ready: Arc<Mutex<Vec<(String, IconImage)>>>,
    requested: HashSet<String>,
}

impl IconLoader {
    /// 创建绑定到指定窗口的异步图标加载器并启动后台 STA 工作线程。
    pub fn new(hwnd: HWND) -> Self {
        let (tx, rx) = mpsc::channel::<(String, i32)>();
        let ready: Arc<Mutex<Vec<(String, IconImage)>>> = Arc::new(Mutex::new(Vec::new()));
        let ready_worker = Arc::clone(&ready);
        let hwnd_raw = hwnd.0 as isize;

        thread::Builder::new()
            .name("panedesk-icon".to_string())
            .spawn(move || {
                let _com = init_com_sta();
                while let Ok((path, size)) = rx.recv() {
                    let mut batch = Vec::new();
                    if let Some(icon) = extract_file_icon(&path, size) {
                        batch.push((path, icon));
                    }

                    // 尽量合并当前队列中已等待的任务，减少 UI 线程重绘次数
                    while batch.len() < BATCH_LIMIT {
                        match rx.try_recv() {
                            Ok((next_path, next_size)) => {
                                if let Some(icon) = extract_file_icon(&next_path, next_size) {
                                    batch.push((next_path, icon));
                                }
                            }
                            Err(_) => break,
                        }
                    }

                    if !batch.is_empty() {
                        if let Ok(mut guard) = ready_worker.lock() {
                            guard.extend(batch);
                        }
                        unsafe {
                            let target = HWND(hwnd_raw as *mut _);
                            let _ =
                                PostMessageW(target, WM_APP_ICONS_READY, WPARAM(0), LPARAM(0));
                        }
                    }
                }
            })
            .ok();

        Self {
            tx,
            ready,
            requested: HashSet::new(),
        }
    }

    /// 请求在后台提取指定路径的图标；已请求过的路径自动去重。
    pub fn request(&mut self, path: &str, size: i32) {
        if self.requested.insert(path.to_string()) {
            let _ = self.tx.send((path.to_string(), size));
        }
    }

    /// 取出后台已就绪的全部图标像素数据。
    pub fn drain_ready(&self) -> Vec<(String, IconImage)> {
        self.ready
            .lock()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default()
    }

    /// 清空已请求集合与待消费结果（用于 DPI 变化或目录刷新后重新加载）。
    pub fn reset(&mut self) {
        self.requested.clear();
        if let Ok(mut guard) = self.ready.lock() {
            guard.clear();
        }
    }
}
