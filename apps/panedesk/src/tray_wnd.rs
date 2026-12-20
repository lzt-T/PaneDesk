use crate::drag_session::DragStartPayload;
use crate::tray::{
    add_tray_icon, execute_command, remove_tray_icon, show_tray_menu, TrayHost, WM_APP_COMMAND,
    WM_APP_DRAG_CANCEL, WM_APP_DRAG_END, WM_APP_DRAG_MOVE, WM_APP_DRAG_START, WM_APP_REFRESH_ALL,
    WM_APP_REMOVE_FENCE, WM_APP_RENAME_FENCE, WM_APP_TRAY,
};
use crate::update_dialog::WM_APP_UPDATE_DIALOG_ACTION;
use crate::updater::{
    CheckOutcome, DownloadOutcome, DownloadProgress, NIN_BALLOONUSERCLICK_MSG, TIMER_UPDATE_DAILY,
    TIMER_UPDATE_INIT, UPDATE_DAILY_INTERVAL_MS, WM_APP_UPDATE_CHECK_DONE,
    WM_APP_UPDATE_DOWNLOAD_DONE, WM_APP_UPDATE_PROGRESS,
};
use panedesk_win32::desktop_layer::set_native_desktop_icons_visible;
use std::cell::RefCell;
use std::rc::Rc;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, DestroyWindow, GetWindowLongPtrW, KillTimer, PostQuitMessage, SetTimer,
    SetWindowLongPtrW, GWLP_USERDATA, WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE, WM_ENDSESSION,
    WM_LBUTTONUP, WM_QUERYENDSESSION, WM_RBUTTONUP, WM_TIMER,
};

/// 托盘隐藏宿主窗口消息过程：负责托盘交互、跨盒拖放调度与关机/销毁时恢复原生桌面。
pub(crate) unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<TrayHost>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let host_ref = &*ptr;
    let taskbar_msg = host_ref
        .try_borrow()
        .map(|h| h.taskbar_created_msg)
        .unwrap_or(0);

    if taskbar_msg != 0 && msg == taskbar_msg {
        add_tray_icon(hwnd);
        if let Ok(host) = host_ref.try_borrow() {
            host.handle_taskbar_created();
        }
        return LRESULT(0);
    }

    match msg {
        WM_APP_TRAY => {
            match lparam.0 as u32 {
                WM_LBUTTONUP => {
                    if let Ok(host) = host_ref.try_borrow() {
                        host.toggle_all();
                    }
                }
                WM_RBUTTONUP => show_tray_menu(hwnd, host_ref),
                NIN_BALLOONUSERCLICK_MSG => TrayHost::handle_balloon_click(host_ref),
                _ => {}
            }
            LRESULT(0)
        }
        WM_APP_COMMAND => {
            execute_command(wparam.0, host_ref);
            LRESULT(0)
        }
        WM_APP_REFRESH_ALL => {
            if let Ok(host) = host_ref.try_borrow() {
                host.refresh_all();
            }
            LRESULT(0)
        }
        WM_APP_REMOVE_FENCE => {
            let id_box = Box::from_raw(lparam.0 as *mut String);
            if let Ok(mut host) = host_ref.try_borrow_mut() {
                host.remove_fence(&id_box);
            }
            LRESULT(0)
        }
        WM_APP_RENAME_FENCE => {
            let id_box = Box::from_raw(lparam.0 as *mut String);
            TrayHost::rename_fence_dialog(host_ref, &id_box);
            LRESULT(0)
        }
        WM_APP_DRAG_START => {
            let payload = Box::from_raw(lparam.0 as *mut DragStartPayload);
            let can_drop = host_ref
                .try_borrow_mut()
                .map(|mut host| host.handle_drag_start(*payload))
                .unwrap_or(0);
            LRESULT(can_drop)
        }
        WM_APP_DRAG_MOVE => {
            let screen_x = wparam.0 as isize as i32;
            let screen_y = lparam.0 as i32;
            let can_drop = host_ref
                .try_borrow_mut()
                .map(|mut host| host.handle_drag_move(screen_x, screen_y))
                .unwrap_or(0);
            LRESULT(can_drop)
        }
        WM_APP_DRAG_END => {
            let screen_x = wparam.0 as isize as i32;
            let screen_y = lparam.0 as i32;
            if let Ok(mut host) = host_ref.try_borrow_mut() {
                host.handle_drag_end(screen_x, screen_y);
            }
            LRESULT(0)
        }
        WM_APP_DRAG_CANCEL => {
            if let Ok(mut host) = host_ref.try_borrow_mut() {
                host.handle_drag_cancel();
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_UPDATE_INIT {
                let _ = KillTimer(hwnd, TIMER_UPDATE_INIT);
                let _ = SetTimer(hwnd, TIMER_UPDATE_DAILY, UPDATE_DAILY_INTERVAL_MS, None);
                if let Ok(mut host) = host_ref.try_borrow_mut() {
                    host.updater.trigger_check(hwnd, false);
                }
            } else if wparam.0 == TIMER_UPDATE_DAILY {
                if let Ok(mut host) = host_ref.try_borrow_mut() {
                    host.updater.trigger_check(hwnd, false);
                }
            }
            LRESULT(0)
        }
        WM_APP_UPDATE_CHECK_DONE => {
            let outcome = Box::from_raw(lparam.0 as *mut CheckOutcome);
            TrayHost::handle_update_check_done(host_ref, *outcome);
            LRESULT(0)
        }
        WM_APP_UPDATE_PROGRESS => {
            let progress = Box::from_raw(lparam.0 as *mut DownloadProgress);
            if let Ok(mut host) = host_ref.try_borrow_mut() {
                host.handle_update_progress(*progress);
            }
            LRESULT(0)
        }
        WM_APP_UPDATE_DOWNLOAD_DONE => {
            let outcome = Box::from_raw(lparam.0 as *mut DownloadOutcome);
            TrayHost::handle_update_download_done(host_ref, *outcome);
            LRESULT(0)
        }
        WM_APP_UPDATE_DIALOG_ACTION => {
            TrayHost::handle_update_dialog_action(host_ref, wparam.0, lparam.0);
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            if let Ok(host) = host_ref.try_borrow() {
                host.handle_display_change();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                if let Ok(mut host) = host_ref.try_borrow_mut() {
                    host.shutdown();
                } else {
                    let _ = set_native_desktop_icons_visible(true);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Ok(mut host) = host_ref.try_borrow_mut() {
                host.shutdown();
            } else {
                let _ = set_native_desktop_icons_visible(true);
            }
            remove_tray_icon(hwnd);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let _ = Rc::from_raw(ptr);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
