use std::ffi::c_void;
use std::mem::size_of;
use std::sync::OnceLock;
use windows::core::{s, w, PCSTR};
use windows::Win32::Foundation::{BOOL, HWND};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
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

/// 深雾灰亚克力着色（ABGR 顺序：Alpha 随配置动态填充，柔和透出壁纸）。
const ACRYLIC_TINT_ABGR: u32 = 0x8C20_1A18;

/// `uxtheme.dll` 未公开导出序号：允许指定窗口使用暗色主题。
const UXTHEME_ORDINAL_ALLOW_DARK_MODE_FOR_WINDOW: usize = 133;
/// `uxtheme.dll` 未公开导出序号：设置进程级首选明暗模式。
const UXTHEME_ORDINAL_SET_PREFERRED_APP_MODE: usize = 135;
/// `uxtheme.dll` 未公开导出序号：刷新系统弹出菜单主题缓存。
const UXTHEME_ORDINAL_FLUSH_MENU_THEMES: usize = 136;
/// `AllowDark`：跟随系统浅色/深色主题，且与 Win10 1809 的 `AllowDarkModeForApp(TRUE)` 兼容。
const PREFERRED_APP_MODE_ALLOW_DARK: i32 = 1;

type AllowDarkModeForWindowFn = unsafe extern "system" fn(HWND, BOOL) -> BOOL;
type SetPreferredAppModeFn = unsafe extern "system" fn(i32) -> i32;
type FlushMenuThemesFn = unsafe extern "system" fn();

/// 缓存的 `uxtheme.dll` 暗色主题函数表，避免重复解析导出序号。
struct UxThemeDarkApis {
    allow_dark_mode_for_window: Option<AllowDarkModeForWindowFn>,
    set_preferred_app_mode: Option<SetPreferredAppModeFn>,
    flush_menu_themes: Option<FlushMenuThemesFn>,
}

fn load_uxtheme_dark_apis() -> &'static UxThemeDarkApis {
    static APIS: OnceLock<UxThemeDarkApis> = OnceLock::new();
    APIS.get_or_init(|| unsafe {
        // 不释放模块句柄，防止 uxtheme.dll 被卸载导致函数指针悬空
        let Ok(module) = LoadLibraryW(w!("uxtheme.dll")) else {
            return UxThemeDarkApis {
                allow_dark_mode_for_window: None,
                set_preferred_app_mode: None,
                flush_menu_themes: None,
            };
        };
        let resolve = |ordinal: usize| GetProcAddress(module, PCSTR(ordinal as *const u8));
        UxThemeDarkApis {
            allow_dark_mode_for_window: resolve(UXTHEME_ORDINAL_ALLOW_DARK_MODE_FOR_WINDOW)
                .map(|p| std::mem::transmute::<_, AllowDarkModeForWindowFn>(p)),
            set_preferred_app_mode: resolve(UXTHEME_ORDINAL_SET_PREFERRED_APP_MODE)
                .map(|p| std::mem::transmute::<_, SetPreferredAppModeFn>(p)),
            flush_menu_themes: resolve(UXTHEME_ORDINAL_FLUSH_MENU_THEMES)
                .map(|p| std::mem::transmute::<_, FlushMenuThemesFn>(p)),
        }
    })
}

/// 启用进程级系统菜单主题（自动跟随 Windows 浅色/深色模式），返回核心接口是否可用。
pub fn enable_system_menu_theme() -> bool {
    let apis = load_uxtheme_dark_apis();
    let Some(set_mode) = apis.set_preferred_app_mode else {
        return false;
    };
    unsafe {
        let _ = set_mode(PREFERRED_APP_MODE_ALLOW_DARK);
        if let Some(flush) = apis.flush_menu_themes {
            flush();
        }
    }
    true
}

/// 在系统切换明暗主题时刷新弹出菜单主题缓存。
pub fn refresh_system_menu_theme() {
    if let Some(flush) = load_uxtheme_dark_apis().flush_menu_themes {
        unsafe {
            flush();
        }
    }
}

/// 允许指定窗口及其关联的系统右键菜单启用暗色模式。
pub fn allow_dark_mode_for_window(hwnd: HWND) {
    if let Some(allow) = load_uxtheme_dark_apis().allow_dark_mode_for_window {
        unsafe {
            let _ = allow(hwnd, BOOL(1));
        }
    }
}

fn load_composition_fn() -> Option<SetWindowCompositionAttributeFn> {
    static FN: OnceLock<Option<SetWindowCompositionAttributeFn>> = OnceLock::new();
    *FN.get_or_init(|| unsafe {
        let user32 = GetModuleHandleW(w!("user32.dll")).ok()?;
        let proc_addr = GetProcAddress(user32, s!("SetWindowCompositionAttribute"))?;
        Some(std::mem::transmute::<_, SetWindowCompositionAttributeFn>(
            proc_addr,
        ))
    })
}

/// 检测系统是否导出 `SetWindowCompositionAttribute` 接口。
pub fn has_composition_attribute_api() -> bool {
    load_composition_fn().is_some()
}

/// 仅切换窗口的亚克力模糊/轻量半透明合成策略，不重复修改 DWM 框架与圆角属性。
pub fn set_glass_interactive(hwnd: HWND, interactive: bool, opacity: u8) {
    let Some(set_attr) = load_composition_fn() else {
        return;
    };
    let base_alpha = opacity.clamp(40, 235);
    let (accent_state, alpha) = if interactive {
        // 交互期间适度提亮不透明度，默认 140 时与 0xA6 一致，降低切换闪烁
        (
            ACCENT_ENABLE_TRANSPARENTGRADIENT,
            base_alpha.saturating_add(26).min(235),
        )
    } else {
        (ACCENT_ENABLE_ACRYLICBLURBEHIND, base_alpha)
    };
    let tint = ((alpha as u32) << 24) | (ACRYLIC_TINT_ABGR & 0x00FF_FFFF);
    let mut policy = AccentPolicy {
        accent_state,
        accent_flags: ACCENT_FLAG_DRAW_ALL_BORDERS,
        gradient_color: tint,
        animation_id: 0,
    };
    let mut data = WindowCompositionAttribData {
        attrib: WCA_ACCENT_POLICY,
        pv_data: (&mut policy as *mut AccentPolicy).cast(),
        cb_data: size_of::<AccentPolicy>(),
    };
    unsafe {
        let _ = set_attr(hwnd, &mut data);
    }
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
    }
    set_glass_interactive(hwnd, interactive_drag, opacity);
}
