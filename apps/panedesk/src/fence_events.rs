use crate::fence_window::{client_rect_f, request_repaint, toggle_collapse, FenceWindow};
use crate::renderer_draw::{title_buttons, TitleButtonKind};
use panedesk_core::layout::{
    collapsed_height, compute_grid_metrics, hit_test_item, min_fence_size, select_work_area,
    snap_rect_to_grid_and_edges,
};
use panedesk_core::model::FenceRect;
use panedesk_win32::backdrop::apply_win11_glass;
use panedesk_win32::display::{enumerate_monitors, window_dpi};
use panedesk_win32::icon_loader::WM_APP_ICONS_READY;
use panedesk_win32::shell_ops::{handle_dropped_files, open_path, show_native_context_menu};
use panedesk_win32::watcher::WM_APP_REFRESH_DIR;
use std::cell::RefCell;
use std::mem::size_of;
use std::rc::Rc;
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, EndPaint, ScreenToClient, PAINTSTRUCT,
};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL,
};
use windows::Win32::UI::Shell::HDROP;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DefWindowProcW, DestroyMenu, GetWindowLongPtrW, GetWindowRect,
    SetWindowLongPtrW, SetWindowPos, TrackPopupMenuEx, GWLP_USERDATA, HTBOTTOM, HTBOTTOMLEFT,
    HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT,
    HWND_BOTTOM, MF_STRING, MINMAXINFO, SWP_NOACTIVATE, SWP_NOZORDER, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, WINDOWPOS, WM_DESTROY, WM_DPICHANGED, WM_DRAWITEM, WM_DROPFILES,
    WM_ENTERSIZEMOVE, WM_ERASEBKGND, WM_EXITSIZEMOVE, WM_GETMINMAXINFO, WM_INITMENUPOPUP,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_MEASUREITEM, WM_MENUCHAR, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_PAINT, WM_RBUTTONUP, WM_SIZE, WM_WINDOWPOSCHANGING,
};

const MENU_TOGGLE_COLLAPSE: usize = 1;
const MENU_NEW_FOLDER_FENCE: usize = 2;
const MENU_REFRESH: usize = 3;
const MENU_REMOVE_FENCE: usize = 4;

/// 桌面盒子窗口消息过程：统一使用 `try_borrow` 防止任何同步窗口消息重入导致 panic。
pub(crate) unsafe extern "system" fn fence_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<FenceWindow>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let rc_ref = &*ptr;

    // 活动原生右键菜单消息优先转发给 IContextMenu2/3
    if matches!(
        msg,
        WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR
    ) {
        let handled = rc_ref.try_borrow().ok().and_then(|fence| {
            fence
                .active_menu
                .borrow()
                .as_ref()
                .and_then(|m| m.handle_message(msg, wparam, lparam))
        });
        if let Some(res) = handled {
            return res;
        }
    }

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_WINDOWPOSCHANGING => {
            // 始终锁定在普通窗口之下，避免点击后盖住浏览器或 IDE
            let wp = &mut *(lparam.0 as *mut WINDOWPOS);
            wp.hwndInsertAfter = HWND_BOTTOM;
            wp.flags &= !SWP_NOZORDER;
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let dpi = window_dpi(hwnd);
            let (min_w, min_h) = min_fence_size(dpi);
            let collapsed = rc_ref.try_borrow().map(|f| f.collapsed).unwrap_or(false);
            let info = &mut *(lparam.0 as *mut MINMAXINFO);
            info.ptMinTrackSize.x = min_w;
            info.ptMinTrackSize.y = if collapsed {
                collapsed_height(dpi)
            } else {
                min_h
            };
            LRESULT(0)
        }
        WM_SIZE => {
            let width = (lparam.0 & 0xFFFF) as u32;
            let height = ((lparam.0 >> 16) & 0xFFFF) as u32;
            if let Ok(mut fence) = rc_ref.try_borrow_mut() {
                fence.renderer.resize(width, height);
                fence.clamp_scroll();
            }
            request_repaint(hwnd);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            if let Ok(mut fence) = rc_ref.try_borrow_mut() {
                fence.paint();
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_NCHITTEST => match rc_ref.try_borrow() {
            Ok(fence) => handle_nchittest(hwnd, lparam, &fence),
            Err(_) => DefWindowProcW(hwnd, msg, wparam, lparam),
        },
        WM_NCLBUTTONDBLCLK => {
            if wparam.0 as u32 == HTCAPTION {
                toggle_collapse(rc_ref);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_ENTERSIZEMOVE => {
            if let Ok(opacity) = rc_ref.try_borrow().map(|f| f.opacity) {
                apply_win11_glass(hwnd, true, opacity);
            }
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            let mut rc = RECT::default();
            let _ = GetWindowRect(hwnd, &mut rc);
            let monitors = enumerate_monitors();
            let current = FenceRect::new(rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top);
            let area = select_work_area(&monitors, current);
            let snapped = snap_rect_to_grid_and_edges(current, area);
            // 先确保未持有借用再调用 SetWindowPos 与 DWM 更新
            let _ = SetWindowPos(
                hwnd,
                HWND_BOTTOM,
                snapped.x,
                snapped.y,
                snapped.width,
                snapped.height,
                SWP_NOACTIVATE,
            );
            if let Ok(fence) = rc_ref.try_borrow() {
                apply_win11_glass(hwnd, false, fence.opacity);
                fence.persist_geometry();
            }
            request_repaint(hwnd);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if let Ok(mut fence) = rc_ref.try_borrow_mut() {
                handle_mouse_move(hwnd, lparam, &mut fence);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if let Ok(mut fence) = rc_ref.try_borrow_mut() {
                fence.tracking_leave = false;
                fence.hovered_index = None;
                fence.header_hovered = false;
                fence.hovered_button = None;
                request_repaint(hwnd);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            handle_left_down(hwnd, lparam, rc_ref);
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = unpack_lparam_point(lparam);
            let path = rc_ref.try_borrow().ok().and_then(|fence| {
                if fence.collapsed {
                    None
                } else {
                    let (cw, ch) = client_rect_f(hwnd);
                    let metrics = compute_grid_metrics(cw, ch, window_dpi(hwnd));
                    hit_test_item(&metrics, fence.entries.len(), fence.scroll_y, x, y)
                        .and_then(|idx| fence.entries.get(idx).map(|e| e.full_path.clone()))
                }
            });
            if let Some(target) = path {
                open_path(&target);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            handle_right_up(hwnd, lparam, rc_ref);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
            if let Ok(mut fence) = rc_ref.try_borrow_mut() {
                if !fence.collapsed {
                    fence.scroll_y -= delta * 56.0;
                    fence.clamp_scroll();
                    request_repaint(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_DROPFILES => {
            let hdrop = HDROP(wparam.0 as *mut _);
            let target_dir = rc_ref.try_borrow().ok().map(|f| f.folder_path.clone());
            if let Some(dir) = target_dir {
                let copy_mode = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                if handle_dropped_files(hwnd, hdrop, &dir, copy_mode) > 0 {
                    if let Ok(mut fence) = rc_ref.try_borrow_mut() {
                        fence.refresh_entries();
                    }
                }
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let suggested = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                HWND_BOTTOM,
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOACTIVATE,
            );
            if let Ok(mut fence) = rc_ref.try_borrow_mut() {
                fence.renderer.invalidate_dpi();
                fence.icon_loader.reset();
            }
            request_repaint(hwnd);
            LRESULT(0)
        }
        WM_APP_REFRESH_DIR => {
            if let Ok(mut fence) = rc_ref.try_borrow_mut() {
                fence.refresh_entries();
            }
            LRESULT(0)
        }
        WM_APP_ICONS_READY => {
            let updated = rc_ref
                .try_borrow_mut()
                .map(|mut f| f.consume_ready_icons())
                .unwrap_or(false);
            if updated {
                request_repaint(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let _ = Rc::from_raw(ptr);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn handle_nchittest(hwnd: HWND, lparam: LPARAM, fence: &FenceWindow) -> LRESULT {
    let mut pt = POINT {
        x: (lparam.0 & 0xFFFF) as i16 as i32,
        y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
    };
    let _ = ScreenToClient(hwnd, &mut pt);
    let (cw, ch) = client_rect_f(hwnd);
    let dpi = window_dpi(hwnd);
    let border = 7.0 * (dpi as f32 / 96.0);
    let x = pt.x as f32;
    let y = pt.y as f32;

    let left = x < border;
    let right = x >= cw - border;
    let top = y < border;
    let bottom = y >= ch - border;

    if !fence.collapsed {
        if left && top {
            return LRESULT(HTTOPLEFT as isize);
        }
        if right && top {
            return LRESULT(HTTOPRIGHT as isize);
        }
        if left && bottom {
            return LRESULT(HTBOTTOMLEFT as isize);
        }
        if right && bottom {
            return LRESULT(HTBOTTOMRIGHT as isize);
        }
        if left {
            return LRESULT(HTLEFT as isize);
        }
        if right {
            return LRESULT(HTRIGHT as isize);
        }
        if top {
            return LRESULT(HTTOP as isize);
        }
        if bottom {
            return LRESULT(HTBOTTOM as isize);
        }
    } else if left {
        return LRESULT(HTLEFT as isize);
    } else if right {
        return LRESULT(HTRIGHT as isize);
    }

    let title_h = 38.0 * (dpi as f32 / 96.0);
    if y < title_h {
        let buttons = title_buttons(cw, dpi);
        if buttons.collapse.contains(x, y) || buttons.menu.contains(x, y) {
            return LRESULT(HTCLIENT as isize);
        }
        return LRESULT(HTCAPTION as isize);
    }
    LRESULT(HTCLIENT as isize)
}

unsafe fn handle_mouse_move(hwnd: HWND, lparam: LPARAM, fence: &mut FenceWindow) {
    if !fence.tracking_leave {
        let mut tme = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        let _ = TrackMouseEvent(&mut tme);
        fence.tracking_leave = true;
    }

    let (x, y) = unpack_lparam_point(lparam);
    let (cw, ch) = client_rect_f(hwnd);
    let dpi = window_dpi(hwnd);
    let buttons = title_buttons(cw, dpi);
    let new_header = true;
    let new_btn = if buttons.collapse.contains(x, y) {
        Some(TitleButtonKind::Collapse)
    } else if buttons.menu.contains(x, y) {
        Some(TitleButtonKind::Menu)
    } else {
        None
    };

    let new_hover = if fence.collapsed {
        None
    } else {
        let metrics = compute_grid_metrics(cw, ch, dpi);
        hit_test_item(&metrics, fence.entries.len(), fence.scroll_y, x, y)
    };

    if new_hover != fence.hovered_index
        || new_header != fence.header_hovered
        || new_btn != fence.hovered_button
    {
        fence.hovered_index = new_hover;
        fence.header_hovered = new_header;
        fence.hovered_button = new_btn;
        request_repaint(hwnd);
    }
}

unsafe fn handle_left_down(hwnd: HWND, lparam: LPARAM, rc_ref: &RefCell<FenceWindow>) {
    let (x, y) = unpack_lparam_point(lparam);
    let (cw, ch) = client_rect_f(hwnd);
    let dpi = window_dpi(hwnd);
    let buttons = title_buttons(cw, dpi);

    if buttons.collapse.contains(x, y) {
        toggle_collapse(rc_ref);
        return;
    }
    if buttons.menu.contains(x, y) {
        let mut pt = POINT {
            x: buttons.menu.left as i32,
            y: buttons.menu.bottom as i32,
        };
        let _ = ClientToScreen(hwnd, &mut pt);
        show_fence_menu(hwnd, pt.x, pt.y, rc_ref);
        return;
    }

    if let Ok(mut fence) = rc_ref.try_borrow_mut() {
        if !fence.collapsed {
            let metrics = compute_grid_metrics(cw, ch, dpi);
            fence.selected_index =
                hit_test_item(&metrics, fence.entries.len(), fence.scroll_y, x, y);
            request_repaint(hwnd);
        }
    }
}

unsafe fn handle_right_up(hwnd: HWND, lparam: LPARAM, rc_ref: &RefCell<FenceWindow>) {
    let (x, y) = unpack_lparam_point(lparam);
    let mut screen = POINT {
        x: x as i32,
        y: y as i32,
    };
    let _ = ClientToScreen(hwnd, &mut screen);

    let item_path = rc_ref.try_borrow_mut().ok().and_then(|mut fence| {
        if fence.collapsed {
            None
        } else {
            let (cw, ch) = client_rect_f(hwnd);
            let metrics = compute_grid_metrics(cw, ch, window_dpi(hwnd));
            let hit = hit_test_item(&metrics, fence.entries.len(), fence.scroll_y, x, y);
            fence.selected_index = hit;
            request_repaint(hwnd);
            hit.and_then(|i| fence.entries.get(i).map(|e| e.full_path.clone()))
        }
    });

    if let Some(path) = item_path {
        if let Ok(fence) = rc_ref.try_borrow() {
            show_native_context_menu(hwnd, &path, screen.x, screen.y, &fence.active_menu);
        }
        if let Ok(mut fence) = rc_ref.try_borrow_mut() {
            fence.refresh_entries();
        }
    } else {
        show_fence_menu(hwnd, screen.x, screen.y, rc_ref);
    }
}

unsafe fn show_fence_menu(hwnd: HWND, screen_x: i32, screen_y: i32, rc_ref: &RefCell<FenceWindow>) {
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };
    let collapsed = rc_ref.try_borrow().map(|f| f.collapsed).unwrap_or(false);
    let toggle_label = if collapsed { w!("展开") } else { w!("收起") };
    let _ = AppendMenuW(menu, MF_STRING, MENU_TOGGLE_COLLAPSE, toggle_label);
    let _ = AppendMenuW(menu, MF_STRING, MENU_NEW_FOLDER_FENCE, w!("新建文件夹盒子..."));
    let _ = AppendMenuW(menu, MF_STRING, MENU_REFRESH, w!("刷新"));
    let _ = AppendMenuW(menu, MF_STRING, MENU_REMOVE_FENCE, w!("移除此盒子"));

    let cmd = TrackPopupMenuEx(
        menu,
        (TPM_RETURNCMD | TPM_RIGHTBUTTON).0,
        screen_x,
        screen_y,
        hwnd,
        None,
    );
    let _ = DestroyMenu(menu);

    match cmd.0 as usize {
        MENU_TOGGLE_COLLAPSE => toggle_collapse(rc_ref),
        MENU_REFRESH => {
            if let Ok(mut fence) = rc_ref.try_borrow_mut() {
                fence.refresh_entries();
            }
        }
        MENU_NEW_FOLDER_FENCE => {
            if let Ok(fence) = rc_ref.try_borrow() {
                fence.app.borrow().post_command(crate::tray::CMD_NEW_FOLDER_FENCE);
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
}

fn unpack_lparam_point(lparam: LPARAM) -> (f32, f32) {
    let x = (lparam.0 & 0xFFFF) as i16 as f32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
    (x, y)
}
