use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GetParent, RegisterWindowMessageW, SetWindowLongPtrW,
    SetWindowPos, GWLP_HWNDPARENT, HWND_BOTTOM, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
};

/// 探测桌面图标宿主窗口句柄（兼容 Win10 与 Win11 24H2 的 Progman / WorkerW 结构）。
pub fn find_desktop_owner() -> Option<HWND> {
    unsafe {
        let progman = FindWindowW(w!("Progman"), PCWSTR::null()).ok()?;
        // Win11 24H2 中 SHELLDLL_DefView 通常直接挂在 Progman 下
        if FindWindowExW(progman, None, w!("SHELLDLL_DefView"), PCWSTR::null()).is_ok() {
            return Some(progman);
        }

        // 旧版结构中 SHELLDLL_DefView 位于某个顶层 WorkerW 下
        let mut found = HWND::default();
        let lparam = LPARAM((&mut found as *mut HWND) as isize);
        let _ = EnumWindows(Some(enum_workerw_proc), lparam);
        if !found.0.is_null() {
            if let Ok(parent) = GetParent(found) {
                if !parent.0.is_null() {
                    return Some(parent);
                }
            }
            return Some(found);
        }

        Some(progman)
    }
}

unsafe extern "system" fn enum_workerw_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if FindWindowExW(hwnd, None, w!("SHELLDLL_DefView"), PCWSTR::null()).is_ok() {
        let out = &mut *(lparam.0 as *mut HWND);
        *out = hwnd;
        return BOOL(0);
    }
    BOOL(1)
}

/// 将盒子窗口设为桌面宿主窗口的 Owned 窗口（而非 SetParent），并置底避免破坏毛玻璃与 Win+D。
pub fn attach_to_desktop(hwnd: HWND) -> bool {
    let Some(owner) = find_desktop_owner() else {
        return false;
    };
    unsafe {
        let _ = SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner.0 as isize);
        send_to_desktop_bottom(hwnd);
    }
    true
}

/// 将窗口放到桌面最底层（壁纸与图标宿主之上，所有普通应用窗口之下）。
pub fn send_to_desktop_bottom(hwnd: HWND) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND_BOTTOM,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// 注册 `TaskbarCreated` 消息，用于监听 `explorer.exe` 重启后重新挂载桌面。
pub fn taskbar_created_message() -> u32 {
    unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }
}
