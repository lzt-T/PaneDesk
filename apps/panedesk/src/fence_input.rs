use crate::fence_menu::show_fence_menu;
use crate::fence_window::{
    client_rect_f, request_repaint, toggle_collapse, DragState, FenceKindExt, FenceWindow,
};
use crate::renderer_draw::{title_buttons, TitleButtonKind};
use panedesk_core::layout::{compute_grid_metrics, hit_test_item};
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
    LoadCursorW, SetCursor, WindowFromPoint, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION,
    HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, IDC_SIZEALL,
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

pub(crate) unsafe fn handle_mouse_move(
    hwnd: HWND,
    lparam: LPARAM,
    rc_ref: &RefCell<FenceWindow>,
) {
    let (x, y) = unpack_lparam_point(lparam);
    let mut should_capture = false;
    let mut show_drag_cursor = false;

    if let Ok(mut fence) = rc_ref.try_borrow_mut() {
        if let Some(ref mut drag) = fence.drag_state {
            let dx = x - drag.start_x;
            let dy = y - drag.start_y;
            if !drag.active && (dx * dx + dy * dy).sqrt() >= DRAG_START_DISTANCE {
                drag.active = true;
                should_capture = true;
                show_drag_cursor = true;
                request_repaint(hwnd);
            } else if drag.active {
                show_drag_cursor = true;
            }
        }
        if show_drag_cursor {
            drop(fence);
            if should_capture {
                SetCapture(hwnd);
            }
            if let Ok(cursor) = LoadCursorW(None, IDC_SIZEALL) {
                SetCursor(cursor);
            }
            return;
        }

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
        if !fence.collapsed {
            let metrics = compute_grid_metrics(cw, ch, dpi);
            let hit = hit_test_item(&metrics, fence.entries.len(), fence.scroll_y, x, y);
            fence.selected_index = hit;
            fence.drag_state = hit.map(|index| DragState {
                index,
                start_x: x,
                start_y: y,
                active: false,
            });
            request_repaint(hwnd);
        }
    }
}

pub(crate) unsafe fn handle_left_up(hwnd: HWND, lparam: LPARAM, rc_ref: &RefCell<FenceWindow>) {
    let (x, y) = unpack_lparam_point(lparam);
    let drop_info = rc_ref.try_borrow_mut().ok().and_then(|mut fence| {
        let drag = fence.drag_state.take()?;
        if !drag.active {
            return None;
        }
        let item_path = fence.entries.get(drag.index)?.full_path.clone();
        request_repaint(hwnd);
        Some((fence.app.clone(), fence.id.clone(), item_path))
    });

    let _ = ReleaseCapture();
    if let Some((app, source_id, item_path)) = drop_info {
        let mut pt = POINT {
            x: x as i32,
            y: y as i32,
        };
        let _ = ClientToScreen(hwnd, &mut pt);
        let target_hwnd = WindowFromPoint(pt);
        if !target_hwnd.0.is_null() && target_hwnd != hwnd {
            app.borrow().post_drop_item(&source_id, &item_path, target_hwnd);
        }
    }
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
            let metrics = compute_grid_metrics(cw, ch, window_dpi(hwnd));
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
        if let Ok(fence) = rc_ref.try_borrow() {
            show_native_context_menu(hwnd, &path, screen.x, screen.y, &fence.active_menu);
        }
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
