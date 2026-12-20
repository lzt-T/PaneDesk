pub mod autostart;
pub mod backdrop;
pub mod desktop_layer;
pub mod display;
pub mod http_update;
pub mod icon_loader;
pub mod shell_items;
pub mod shell_ops;
pub mod watcher;

use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

/// 进程级 COM STA 守卫，释放时自动调用 `CoUninitialize`。
pub struct ComGuard {
    initialized: bool,
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// 初始化单线程套间（STA）COM 环境，用于 Shell 图标提取、原生右键菜单与文件夹对话框。
pub fn init_com_sta() -> ComGuard {
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    ComGuard {
        initialized: hr.is_ok(),
    }
}

/// 开启 PerMonitorV2 高分屏感知，确保多屏混合 DPI 下坐标与字体锐利。
pub fn enable_per_monitor_dpi() -> bool {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_ok() }
}

/// 将 Rust `&str` 转换为以空字符结尾的 UTF-16 宽字符串缓冲区。
pub(crate) fn to_wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}
