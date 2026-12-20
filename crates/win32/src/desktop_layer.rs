use std::sync::atomic::{AtomicIsize, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, WPARAM};
use windows::Win32::System::Console::{
    SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_CLOSE_EVENT, CTRL_C_EVENT, CTRL_LOGOFF_EVENT,
    CTRL_SHUTDOWN_EVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GetParent, IsWindowVisible, PostMessageW,
    RegisterWindowMessageW, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWLP_HWNDPARENT,
    HWND_BOTTOM, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
    SWP_NOSIZE, SW_HIDE, SW_SHOW, WM_CLOSE,
};

/// 记录宿主窗口句柄，供控制台退出信号回调异步通知主线程优雅清理。
static CONSOLE_EXIT_HOST_HWND: AtomicIsize = AtomicIsize::new(0);

/// 探测桌面图标视图 `SHELLDLL_DefView` 句柄（兼容 Win10 与 Win11 24H2）。
pub fn find_desktop_defview() -> Option<HWND> {
    unsafe {
        let progman = FindWindowW(w!("Progman"), PCWSTR::null()).ok()?;
        // Win11 24H2 中 SHELLDLL_DefView 通常直接挂在 Progman 下
        if let Ok(defview) = FindWindowExW(progman, None, w!("SHELLDLL_DefView"), PCWSTR::null()) {
            if !defview.0.is_null() {
                return Some(defview);
            }
        }

        // 旧版结构中 SHELLDLL_DefView 位于某个顶层 WorkerW 下
        let mut found = HWND::default();
        let lparam = LPARAM((&mut found as *mut HWND) as isize);
        let _ = EnumWindows(Some(enum_workerw_proc), lparam);
        if !found.0.is_null() {
            return Some(found);
        }
        None
    }
}

/// 探测桌面图标宿主窗口句柄（作为 PaneDesk 盒子的 Owner 窗口）。
pub fn find_desktop_owner() -> Option<HWND> {
    unsafe {
        if let Some(defview) = find_desktop_defview() {
            if let Ok(parent) = GetParent(defview) {
                if !parent.0.is_null() {
                    return Some(parent);
                }
            }
            return Some(defview);
        }
        FindWindowW(w!("Progman"), PCWSTR::null()).ok()
    }
}

/// 探测 Windows 原生桌面图标列表 `SysListView32` 句柄。
pub fn find_desktop_listview() -> Option<HWND> {
    let defview = find_desktop_defview()?;
    unsafe {
        FindWindowExW(defview, None, w!("SysListView32"), PCWSTR::null())
            .ok()
            .filter(|h| !h.0.is_null())
    }
}

/// 查询当前 Windows 原生桌面图标是否可见。
pub fn is_native_desktop_icons_visible() -> Option<bool> {
    let lv = find_desktop_listview()?;
    unsafe { Some(IsWindowVisible(lv).as_bool()) }
}

/// 显隐 Windows 原生桌面图标列表（仅切换窗口可见性，不修改注册表与用户文件）。
pub fn set_native_desktop_icons_visible(visible: bool) -> bool {
    let Some(lv) = find_desktop_listview() else {
        return false;
    };
    unsafe {
        let _ = ShowWindow(lv, if visible { SW_SHOW } else { SW_HIDE });
    }
    true
}

/// 原生桌面隐藏状态守卫：实例销毁时自动恢复 Windows 原生桌面图标显示。
pub struct NativeDesktopGuard {
    hidden: bool,
}

impl NativeDesktopGuard {
    /// 创建默认未隐藏状态的守卫。
    pub fn new() -> Self {
        Self { hidden: false }
    }

    /// 切换是否由 PaneDesk 托管并隐藏原生桌面图标。
    pub fn set_hidden(&mut self, hide: bool) -> bool {
        let ok = set_native_desktop_icons_visible(!hide);
        if ok {
            self.hidden = hide;
        }
        ok
    }

    /// 按当前托管状态重新同步至系统（用于 `explorer.exe` 重启后恢复状态）。
    pub fn reapply(&self) {
        if self.hidden {
            let _ = set_native_desktop_icons_visible(false);
        }
    }

    /// 立即恢复原生桌面图标可见并解除隐藏标记（失败时保留标记以便后续重试）。
    pub fn restore(&mut self) {
        if self.hidden && set_native_desktop_icons_visible(true) {
            self.hidden = false;
        }
    }
}

impl Default for NativeDesktopGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for NativeDesktopGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

unsafe extern "system" fn enum_workerw_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if let Ok(defview) = FindWindowExW(hwnd, None, w!("SHELLDLL_DefView"), PCWSTR::null()) {
        if !defview.0.is_null() {
            let out = &mut *(lparam.0 as *mut HWND);
            *out = defview;
            return BOOL(0);
        }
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
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }
}

/// 将窗口临时提升到所有普通应用窗口之上，不抢焦点且不压住系统置顶层（任务栏/菜单/浮层）。
pub fn bring_to_front_without_activate(hwnd: HWND) {
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
    unsafe {
        // 先置顶再立即解除置顶，可绕过 Win10/11 前台锁使窗口越过其它进程的前台窗口
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags);
        let _ = SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, flags);
    }
}

/// 注册 `TaskbarCreated` 消息，用于监听 `explorer.exe` 重启后重新挂载桌面。
pub fn taskbar_created_message() -> u32 {
    unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }
}

/// 注册控制台退出信号处理器：收到终止信号时同步恢复原生桌面并通知宿主窗口优雅退出。
pub fn install_console_ctrl_handler(host_hwnd: HWND) -> bool {
    CONSOLE_EXIT_HOST_HWND.store(host_hwnd.0 as isize, Ordering::Release);
    unsafe { SetConsoleCtrlHandler(Some(console_ctrl_handler), true).is_ok() }
}

/// 卸载控制台退出信号处理器并清空宿主窗口句柄引用。
pub fn uninstall_console_ctrl_handler() {
    CONSOLE_EXIT_HOST_HWND.store(0, Ordering::Release);
    unsafe {
        let _ = SetConsoleCtrlHandler(Some(console_ctrl_handler), false);
    }
}

unsafe extern "system" fn console_ctrl_handler(ctrl_type: u32) -> BOOL {
    if !matches!(
        ctrl_type,
        CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT
    ) {
        return BOOL(0);
    }

    // 同步恢复原生桌面图标，确保即便进程随后被系统强杀桌面也不会变空
    let _ = set_native_desktop_icons_visible(true);

    let raw = CONSOLE_EXIT_HOST_HWND.load(Ordering::Acquire);
    if raw != 0 {
        let _ = PostMessageW(HWND(raw as *mut _), WM_CLOSE, WPARAM(0), LPARAM(0));
    }

    // Ctrl+C / Break 交由主线程优雅退出以清理托盘图标；其余关闭/注销/关机事件不阻塞系统终止
    if matches!(ctrl_type, CTRL_C_EVENT | CTRL_BREAK_EVENT) && raw != 0 {
        BOOL(1)
    } else {
        BOOL(0)
    }
}
