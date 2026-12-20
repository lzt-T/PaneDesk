use panedesk_core::model::{DisplayMonitorInfo, FenceRect};
use std::mem::size_of;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETWORKAREA};

/// 枚举当前系统所有活动显示器的工作区与有效 DPI。
pub fn enumerate_monitors() -> Vec<DisplayMonitorInfo> {
    let mut monitors: Vec<DisplayMonitorInfo> = Vec::new();
    unsafe {
        let lparam = LPARAM((&mut monitors as *mut Vec<DisplayMonitorInfo>) as isize);
        let _ = EnumDisplayMonitors(None, None, Some(enum_monitor_proc), lparam);
    }
    monitors
}

unsafe extern "system" fn enum_monitor_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let list = &mut *(lparam.0 as *mut Vec<DisplayMonitorInfo>);
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if GetMonitorInfoW(hmonitor, (&mut info as *mut MONITORINFOEXW).cast()).as_bool() {
        let mut dpi_x: u32 = 96;
        let mut dpi_y: u32 = 96;
        let _ = GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);

        let end = info
            .szDevice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.szDevice.len());
        let id = String::from_utf16_lossy(&info.szDevice[..end]);
        let work = info.monitorInfo.rcWork;
        list.push(DisplayMonitorInfo {
            id,
            left: work.left,
            top: work.top,
            right: work.right,
            bottom: work.bottom,
            dpi: dpi_x.max(96),
        });
    }
    BOOL(1)
}

/// 获取主显示器不含任务栏的工作区矩形。
pub fn primary_work_area() -> FenceRect {
    let mut rect = RECT::default();
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut rect as *mut RECT).cast()),
            Default::default(),
        )
        .is_ok()
    };
    if ok {
        FenceRect::new(
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
        )
    } else {
        FenceRect::new(0, 0, 1920, 1040)
    }
}

/// 获取指定窗口当前所在显示器的 DPI。
pub fn window_dpi(hwnd: HWND) -> u32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        96
    } else {
        dpi
    }
}
