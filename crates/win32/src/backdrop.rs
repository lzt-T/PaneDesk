use std::ffi::c_void;
use std::mem::size_of;
use windows::core::{s, w};
use windows::Win32::Foundation::{BOOL, HWND};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::Controls::MARGINS;

/// 未公开的窗口合成属性结构，用于开启 Win11 失焦仍保持通透的持久亚克力效果。
#[repr(C)]
struct AccentPolicy {
    accent_state: u32,
    accent_flags: u32,
    gradient_color: u32,
    animation_id: u32,
}

#[repr(C)]
struct WindowCompositionAttribData {
    attrib: u32,
    pv_data: *mut c_void,
    cb_data: usize,
}

type SetWindowCompositionAttributeFn =
    unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> BOOL;

const WCA_ACCENT_POLICY: u32 = 19;
const ACCENT_ENABLE_TRANSPARENTGRADIENT: u32 = 2;
const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;
const ACCENT_FLAG_DRAW_ALL_BORDERS: u32 = 2;

/// 深雾灰亚克力着色（ABGR 顺序：Alpha=0x8C 约 55%，柔和透出壁纸）。
const ACRYLIC_TINT_ABGR: u32 = 0x8C20_1A18;
/// 拖动/缩放期间使用的轻量半透明底色，防止亚克力重绘掉帧。
const DRAG_TINT_ABGR: u32 = 0xA620_1A18;

fn load_composition_fn() -> Option<SetWindowCompositionAttributeFn> {
    unsafe {
        let user32 = GetModuleHandleW(w!("user32.dll")).ok()?;
        let proc_addr = GetProcAddress(user32, s!("SetWindowCompositionAttribute"))?;
        Some(std::mem::transmute::<_, SetWindowCompositionAttributeFn>(
            proc_addr,
        ))
    }
}

/// 检测系统是否导出 `SetWindowCompositionAttribute` 接口。
pub fn has_composition_attribute_api() -> bool {
    load_composition_fn().is_some()
}

/// 为盒子窗口应用 Windows 11 原生圆角、暗色模式与持久亚克力毛玻璃质感。
pub fn apply_win11_glass(hwnd: HWND, interactive_drag: bool, opacity: u8) {
    unsafe {
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);

        let dark_mode: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark_mode as *const i32).cast(),
            size_of::<i32>() as u32,
        );

        let corner = DWMWCP_ROUND.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const i32).cast(),
            size_of::<i32>() as u32,
        );

        if let Some(set_attr) = load_composition_fn() {
            let tint = if interactive_drag {
                DRAG_TINT_ABGR
            } else {
                let alpha = (opacity.clamp(40, 235) as u32) << 24;
                alpha | (ACRYLIC_TINT_ABGR & 0x00FF_FFFF)
            };
            let mut policy = AccentPolicy {
                accent_state: if interactive_drag {
                    ACCENT_ENABLE_TRANSPARENTGRADIENT
                } else {
                    ACCENT_ENABLE_ACRYLICBLURBEHIND
                },
                accent_flags: ACCENT_FLAG_DRAW_ALL_BORDERS,
                gradient_color: tint,
                animation_id: 0,
            };
            let mut data = WindowCompositionAttribData {
                attrib: WCA_ACCENT_POLICY,
                pv_data: (&mut policy as *mut AccentPolicy).cast(),
                cb_data: size_of::<AccentPolicy>(),
            };
            let _ = set_attr(hwnd, &mut data);
        }
    }
}
