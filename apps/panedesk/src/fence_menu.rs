use crate::fence_hover::lower_if_cursor_left;
use crate::fence_window::{toggle_collapse, FenceKindExt, FenceWindow};
use std::cell::RefCell;
use windows::core::w;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, TrackPopupMenuEx, MF_STRING, TPM_RETURNCMD,
    TPM_RIGHTBUTTON,
};

const MENU_TOGGLE_COLLAPSE: usize = 1;
const MENU_RENAME_FENCE: usize = 2;
const MENU_NEW_DESKTOP_GROUP: usize = 3;
const MENU_NEW_FOLDER_FENCE: usize = 4;
const MENU_REFRESH: usize = 5;
const MENU_REMOVE_FENCE: usize = 6;

/// 弹出盒子自身的右键菜单（支持收起/展开、重命名、新建分组、刷新与移除）。
pub(crate) unsafe fn show_fence_menu(
    hwnd: HWND,
    screen_x: i32,
    screen_y: i32,
    rc_ref: &RefCell<FenceWindow>,
) {
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };
    let collapsed = rc_ref.try_borrow().map(|f| f.collapsed).unwrap_or(false);
    let toggle_label = if collapsed { w!("展开") } else { w!("收起") };
    let _ = AppendMenuW(menu, MF_STRING, MENU_TOGGLE_COLLAPSE, toggle_label);
    let _ = AppendMenuW(menu, MF_STRING, MENU_RENAME_FENCE, w!("重命名盒子..."));
    let _ = AppendMenuW(menu, MF_STRING, MENU_NEW_DESKTOP_GROUP, w!("新建桌面分组盒"));
    let _ = AppendMenuW(menu, MF_STRING, MENU_NEW_FOLDER_FENCE, w!("新建文件夹盒子..."));
    let _ = AppendMenuW(menu, MF_STRING, MENU_REFRESH, w!("刷新"));
    let _ = AppendMenuW(menu, MF_STRING, MENU_REMOVE_FENCE, w!("移除此盒子"));

    if let Ok(mut fence) = rc_ref.try_borrow_mut() {
        fence.menu_open = true;
    }
    let cmd = TrackPopupMenuEx(
        menu,
        (TPM_RETURNCMD | TPM_RIGHTBUTTON).0,
        screen_x,
        screen_y,
        hwnd,
        None,
    );
    let _ = DestroyMenu(menu);
    if let Ok(mut fence) = rc_ref.try_borrow_mut() {
        fence.menu_open = false;
    }

    match cmd.0 as usize {
        MENU_TOGGLE_COLLAPSE => toggle_collapse(rc_ref),
        MENU_RENAME_FENCE => {
            let info = rc_ref
                .try_borrow()
                .ok()
                .map(|f| (f.app.clone(), f.id.clone()));
            if let Some((app, id)) = info {
                app.borrow().post_rename_fence(&id);
            }
        }
        MENU_NEW_DESKTOP_GROUP => {
            if let Ok(fence) = rc_ref.try_borrow() {
                fence
                    .app
                    .borrow()
                    .post_command(crate::tray::CMD_NEW_DESKTOP_FENCE);
            }
        }
        MENU_NEW_FOLDER_FENCE => {
            if let Ok(fence) = rc_ref.try_borrow() {
                fence
                    .app
                    .borrow()
                    .post_command(crate::tray::CMD_NEW_FOLDER_FENCE);
            }
        }
        MENU_REFRESH => {
            let info = rc_ref
                .try_borrow()
                .ok()
                .map(|f| (f.kind.is_desktop_group(), f.app.clone()));
            if let Some((is_group, app)) = info {
                if is_group {
                    app.borrow().post_refresh_all();
                } else if let Ok(mut fence) = rc_ref.try_borrow_mut() {
                    fence.refresh_entries();
                }
            }
        }
        MENU_REMOVE_FENCE => {
            let info = rc_ref
                .try_borrow()
                .ok()
                .map(|f| (f.app.clone(), f.id.clone()));
            if let Some((app, id)) = info {
                app.borrow().post_remove_fence(&id);
            }
        }
        _ => {}
    }
    lower_if_cursor_left(hwnd, rc_ref);
}
