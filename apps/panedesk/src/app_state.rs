use crate::renderer::GraphicsContext;
use crate::tray::{WM_APP_COMMAND, WM_APP_REMOVE_FENCE};
use panedesk_core::model::{AppConfig, DisplayMonitorInfo, FenceConfig, FenceRect};
use panedesk_core::storage::{
    apply_snapshot, build_display_signature, create_default_config, default_config_path,
    load_config, record_snapshot, save_config_atomic,
};
use panedesk_win32::display::{enumerate_monitors, primary_work_area};
use panedesk_win32::shell_items::desktop_folder_path;
use std::path::PathBuf;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// 进程级共享状态，负责协调配置持久化、多屏快照与图形工厂。
pub struct AppState {
    pub gfx: GraphicsContext,
    pub config: AppConfig,
    config_path: PathBuf,
    display_signature: String,
    host_hwnd: Option<HWND>,
}

impl AppState {
    /// 初始化图形工厂并加载持久化配置（首次启动自动生成默认桌面盒子）。
    pub fn new(gfx: GraphicsContext) -> Self {
        let config_path = default_config_path();
        let monitors = enumerate_monitors();
        let display_signature = build_display_signature(&monitors);
        let work_area = primary_work_area();
        let dpi = monitors.first().map(|m| m.dpi).unwrap_or(96);

        let mut config = load_config(&config_path).unwrap_or_else(|_| {
            let desktop = desktop_folder_path().unwrap_or_else(|| ".".to_string());
            create_default_config(&desktop, work_area, dpi)
        });
        if config.fences.is_empty() {
            let desktop = desktop_folder_path().unwrap_or_else(|| ".".to_string());
            config = create_default_config(&desktop, work_area, dpi);
        }

        let _ = apply_snapshot(&mut config, &display_signature);
        let state = Self {
            gfx,
            config,
            config_path,
            display_signature,
            host_hwnd: None,
        };
        state.save();
        state
    }

    /// 绑定隐藏消息宿主窗口，供子窗口异步投递托盘级命令。
    pub fn set_host_hwnd(&mut self, hwnd: HWND) {
        self.host_hwnd = Some(hwnd);
    }

    /// 向宿主窗口投递异步命令，避免在子窗口菜单回调中同步修改盒子列表。
    pub fn post_command(&self, cmd: usize) {
        if let Some(hwnd) = self.host_hwnd {
            unsafe {
                let _ = PostMessageW(hwnd, WM_APP_COMMAND, WPARAM(cmd), LPARAM(0));
            }
        }
    }

    /// 异步请求移除指定 ID 的盒子。
    pub fn post_remove_fence(&self, id: &str) {
        if let Some(hwnd) = self.host_hwnd {
            let boxed = Box::into_raw(Box::new(id.to_string()));
            unsafe {
                let _ = PostMessageW(
                    hwnd,
                    WM_APP_REMOVE_FENCE,
                    WPARAM(0),
                    LPARAM(boxed as isize),
                );
            }
        }
    }

    /// 更新指定盒子的位置与折叠状态，同步写入当前显示器快照并保存。
    pub fn update_fence_geometry(&mut self, id: &str, rect: FenceRect, collapsed: bool) {
        if let Some(fence) = self.config.fences.iter_mut().find(|f| f.id == id) {
            fence.rect = rect;
            fence.collapsed = collapsed;
        }
        record_snapshot(&mut self.config, &self.display_signature);
        self.save();
    }

    /// 切换全局显隐状态并保存。
    pub fn toggle_hidden_all(&mut self) -> bool {
        self.config.hidden_all = !self.config.hidden_all;
        self.save();
        self.config.hidden_all
    }

    /// 新增盒子配置并保存。
    pub fn add_fence_config(&mut self, cfg: FenceConfig) {
        self.config.fences.push(cfg);
        record_snapshot(&mut self.config, &self.display_signature);
        self.save();
    }

    /// 移除盒子配置并保存。
    pub fn remove_fence_config(&mut self, id: &str) {
        self.config.fences.retain(|f| f.id != id);
        record_snapshot(&mut self.config, &self.display_signature);
        self.save();
    }

    /// 当显示器拓扑改变时切换快照签名并尝试恢复旧布局。
    pub fn on_displays_changed(&mut self, monitors: &[DisplayMonitorInfo]) -> bool {
        let new_sig = build_display_signature(monitors);
        if new_sig == self.display_signature {
            return false;
        }
        record_snapshot(&mut self.config, &self.display_signature);
        self.display_signature = new_sig;
        let restored = apply_snapshot(&mut self.config, &self.display_signature);
        self.save();
        restored
    }

    fn save(&self) {
        let _ = save_config_atomic(&self.config_path, &self.config);
    }
}
