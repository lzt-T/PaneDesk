use crate::app_state::AppState;
use crate::drag_session::DragStartPayload;
use crate::fence_hover::{lower_if_cursor_left, raise_on_hover};
use crate::fence_menu::show_fence_menu;
use crate::fence_window::{
    client_rect_f, request_repaint, toggle_collapse, DragState, FenceKindExt, FenceWindow,
};
use crate::renderer_draw::{title_buttons, TitleButtonKind};
use panedesk_core::layout::{compute_grid_metrics, hit_test_item, item_rect_at};
use panedesk_core::model::FenceKind;
use panedesk_win32::display::window_dpi;
use panedesk_win32::shell_items::{desktop_folder_path, is_desktop_item_path};
use panedesk_win32::shell_ops::{
    collect_dropped_paths, show_native_context_menu, transfer_single_item,
};
use std::cell::RefCell;
use std::mem::size_of;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT};
use windows::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_CONTROL,
};
use windows::Win32::UI::Shell::HDROP;
use windows::Win32::UI::WindowsAndMessaging::{
    LoadCursorW, SetCursor, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT,
    HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, IDC_ARROW, IDC_NO,
};

const DRAG_START_DISTANCE: f32 = 8.0;

pub(crate) fn unpack_lparam_point(lparam: LPARAM) -> (f32, f32) {
    let x = (lparam.0 & 0xFFFF) as i16 as f32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
    (x, y)
}

pub(crate) unsafe fn handle_nchittest(hwnd: HWND, lparam: LPARAM, fence: &FenceWindow) -> LRESULT {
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

    if !fence.collapsed && fence.collapse_anim.is_none() {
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

pub(crate) unsafe fn handle_mouse_move(
    hwnd: HWND,
    lparam: LPARAM,
    rc_ref: &RefCell<FenceWindow>,
) {
    let (x, y) = unpack_lparam_point(lparam);
    enum DragAction {
        None,
        Start {
            host: Option<HWND>,
            payload: DragStartPayload,
        },
        Move {
            host: Option<HWND>,
            screen_x: i32,
            screen_y: i32,
            fallback_can_drop: bool,
        },
    }

    let mut action = DragAction::None;
    if let Ok(mut fence) = rc_ref.try_borrow_mut() {
        if let Some(drag) = fence.drag_state {
            let dx = x - drag.start_x;
            let dy = y - drag.start_y;
            if !drag.active && (dx * dx + dy * dy).sqrt() >= DRAG_START_DISTANCE {
                if let Some(entry) = fence.entries.get(drag.index) {
                    let mut pt = POINT {
                        x: x as i32,
                        y: y as i32,
                    };
                    let _ = ClientToScreen(hwnd, &mut pt);
                    let host = fence.app.borrow().host_hwnd();
                    let payload = DragStartPayload {
                        source_fence_id: fence.id.clone(),
                        item_index: drag.index,
                        item_path: entry.full_path.clone(),
                        display_name: entry.display_name.clone(),
                        grab_rx: drag.grab_rx,
                        grab_ry: drag.grab_ry,
                        screen_x: pt.x,
                        screen_y: pt.y,
                    };
                    if let Some(ref mut d) = fence.drag_state {
                        d.active = true;
                        d.can_drop = true;
                    }
                    request_repaint(hwnd);
                    action = DragAction::Start { host, payload };
                } else {
                    fence.drag_state = None;
                }
            } else if drag.active {
                let mut pt = POINT {
                    x: x as i32,
                    y: y as i32,
                };
                let _ = ClientToScreen(hwnd, &mut pt);
                let host = fence.app.borrow().host_hwnd();
                action = DragAction::Move {
                    host,
                    screen_x: pt.x,
                    screen_y: pt.y,
                    fallback_can_drop: drag.can_drop,
                };
            }
        }
    }

    match action {
        DragAction::Start { host, payload } => {
            SetCapture(hwnd);
            let can_drop = host
                .map(|h| AppState::send_drag_start_to(h, payload))
                .unwrap_or(true);
            if let Ok(mut fence) = rc_ref.try_borrow_mut() {
                if let Some(ref mut drag) = fence.drag_state {
                    drag.can_drop = can_drop;
                }
            }
            apply_drag_cursor(can_drop);
            return;
        }
        DragAction::Move {
            host,
            screen_x,
            screen_y,
            fallback_can_drop,
        } => {
            let can_drop = host
                .map(|h| AppState::send_drag_move_to(h, screen_x, screen_y))
                .unwrap_or(fallback_can_drop);
            if let Ok(mut fence) = rc_ref.try_borrow_mut() {
                if let Some(ref mut drag) = fence.drag_state {
                    drag.can_drop = can_drop;
                }
            }
            apply_drag_cursor(can_drop);
            return;
        }
        DragAction::None => {}
    }

    if let Ok(mut fence) = rc_ref.try_borrow_mut() {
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
        let new_hover = if fence.collapsed || fence.collapse_anim.is_some() {
            None
        } else {
            let metrics = compute_grid_metrics(cw, ch, dpi, fence.icon_size());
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
    raise_on_hover(hwnd, rc_ref);
}

/// 拖拽激活期间接管 `WM_SETCURSOR`，防止系统覆盖导致光标闪烁。
pub(crate) unsafe fn handle_set_cursor(rc_ref: &RefCell<FenceWindow>) -> Option<LRESULT> {
    let can_drop = rc_ref
        .try_borrow()
        .ok()
        .and_then(|f| f.drag_state.filter(|d| d.active).map(|d| d.can_drop))?;
    apply_drag_cursor(can_drop);
    Some(LRESULT(1))
}

unsafe fn apply_drag_cursor(can_drop: bool) {
    let id = if can_drop { IDC_ARROW } else { IDC_NO };
    if let Ok(cursor) = LoadCursorW(None, id) {
        SetCursor(cursor);
    }
}

/// 取消当前正在进行的拖拽（右键 / `Esc` 触发），先释放借用再归还捕获并通知宿主。
pub(crate) unsafe fn cancel_active_drag(hwnd: HWND, rc_ref: &RefCell<FenceWindow>) -> bool {
    let host = rc_ref.try_borrow_mut().ok().and_then(|mut fence| {
        let drag = fence.drag_state.filter(|d| d.active)?;
        let _ = drag;
        fence.drag_state = None;
        request_repaint(hwnd);
        Some(fence.app.borrow().host_hwnd())
    });
    let Some(host) = host else {
        return false;
    };
    let _ = ReleaseCapture();
    if let Some(h) = host {
        AppState::send_drag_cancel_to(h);
    }
    lower_if_cursor_left(hwnd, rc_ref);
    true
}

pub(crate) unsafe fn handle_left_down(
    hwnd: HWND,
    lparam: LPARAM,
    rc_ref: &RefCell<FenceWindow>,
) {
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
        if !fence.collapsed && fence.collapse_anim.is_none() {
            let metrics = compute_grid_metrics(cw, ch, dpi, fence.icon_size());
            let hit = hit_test_item(&metrics, fence.entries.len(), fence.scroll_y, x, y);
            fence.selected_index = hit;
            fence.drag_state = hit.map(|index| {
                let cell = item_rect_at(&metrics, index, fence.scroll_y);
                let grab_rx = ((x - cell.left) / cell.width().max(1.0)).clamp(0.15, 0.85);
                let grab_ry = ((y - cell.top) / cell.height().max(1.0)).clamp(0.15, 0.85);
                DragState {
                    index,
                    start_x: x,
                    start_y: y,
                    grab_rx,
                    grab_ry,
                    active: false,
                    can_drop: true,
                }
            });
            request_repaint(hwnd);
        }
    }
}

pub(crate) unsafe fn handle_left_up(hwnd: HWND, lparam: LPARAM, rc_ref: &RefCell<FenceWindow>) {
    let (x, y) = unpack_lparam_point(lparam);
    // 先取走拖拽状态再释放鼠标捕获，避免 ReleaseCapture 同步触发 WM_CAPTURECHANGED 时误发 cancel
    let finish_host = rc_ref.try_borrow_mut().ok().and_then(|mut fence| {
        let drag = fence.drag_state.take()?;
        if !drag.active {
            return None;
        }
        request_repaint(hwnd);
        Some(fence.app.borrow().host_hwnd())
    });

    let _ = ReleaseCapture();
    if let Some(Some(host)) = finish_host {
        let mut pt = POINT {
            x: x as i32,
            y: y as i32,
        };
        let _ = ClientToScreen(hwnd, &mut pt);
        AppState::post_drag_end_to(host, pt.x, pt.y);
    }
    lower_if_cursor_left(hwnd, rc_ref);
}

pub(crate) unsafe fn handle_right_up(hwnd: HWND, lparam: LPARAM, rc_ref: &RefCell<FenceWindow>) {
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
            let metrics = compute_grid_metrics(cw, ch, window_dpi(hwnd), fence.icon_size());
            let hit = hit_test_item(&metrics, fence.entries.len(), fence.scroll_y, x, y);
            fence.selected_index = hit;
            request_repaint(hwnd);
            hit.and_then(|i| fence.entries.get(i).map(|e| e.full_path.clone()))
        }
    });

    if let Some(path) = item_path {
        let is_group = rc_ref
            .try_borrow()
            .map(|f| f.kind.is_desktop_group())
            .unwrap_or(false);
        if let Ok(mut fence) = rc_ref.try_borrow_mut() {
            fence.menu_open = true;
        }
        if let Ok(fence) = rc_ref.try_borrow() {
            show_native_context_menu(hwnd, &path, screen.x, screen.y, &fence.active_menu);
        }
        let cleared = rc_ref
            .try_borrow_mut()
            .ok()
            .map(|mut fence| {
                fence.menu_open = false;
                fence.selected_index.take().is_some()
            })
            .unwrap_or(false);
        if cleared {
            request_repaint(hwnd);
        }
        lower_if_cursor_left(hwnd, rc_ref);
        if is_group {
            if let Ok(fence) = rc_ref.try_borrow() {
                fence.app.borrow().post_refresh_all();
            }
        } else if let Ok(mut fence) = rc_ref.try_borrow_mut() {
            fence.refresh_entries();
        }
    } else {
        show_fence_menu(hwnd, screen.x, screen.y, rc_ref);
    }
}

pub(crate) unsafe fn handle_drop_files(hwnd: HWND, hdrop: HDROP, rc_ref: &RefCell<FenceWindow>) {
    let paths = collect_dropped_paths(hdrop);
    if paths.is_empty() {
        return;
    }
    let meta = rc_ref
        .try_borrow()
        .ok()
        .map(|f| (f.app.clone(), f.id.clone(), f.kind.clone()));
    let Some((app, fence_id, kind)) = meta else {
        return;
    };
    let copy_mode = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;

    match kind {
        FenceKind::FolderPortal { folder_path } => {
            for src in paths {
                let _ = transfer_single_item(hwnd, &src, &folder_path, copy_mode);
            }
            if let Ok(mut fence) = rc_ref.try_borrow_mut() {
                fence.refresh_entries();
            }
        }
        FenceKind::DesktopGroup { .. } => {
            let desktop_dir = desktop_folder_path();
            for src in paths {
                if is_desktop_item_path(&src) {
                    app.borrow_mut().assign_desktop_item(&src, &fence_id);
                } else if let Some(ref dir) = desktop_dir {
                    if let Some(dest) = transfer_single_item(hwnd, &src, dir, copy_mode) {
                        app.borrow_mut().assign_desktop_item(&dest, &fence_id);
                    }
                }
            }
            app.borrow().post_refresh_all();
        }
    }
}
