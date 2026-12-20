use crate::app_state::AppState;
use crate::fence_hover::{
    handle_mouse_leave, handle_nc_mouse_leave, handle_nc_mouse_move, lower_if_cursor_left,
    reset_hover_state, should_force_bottom,
};
use crate::fence_input::{
    cancel_active_drag, handle_drop_files, handle_left_down, handle_left_up, handle_mouse_move,
    handle_nchittest, handle_right_up, handle_set_cursor, unpack_lparam_point,
};
use crate::fence_window::{
    client_rect_f, finish_collapse_animation, request_repaint, step_collapse_animation,
    toggle_collapse, FenceKindExt, FenceWindow, TIMER_COLLAPSE_ANIM, TIMER_HOVER_LEAVE_CHECK,
};
use crate::renderer_draw::title_buttons;
use panedesk_core::layout::{
    collapsed_height, compute_grid_metrics, hit_test_item, min_fence_size, select_work_area,
    snap_rect_to_grid_and_edges,
};
use panedesk_core::model::FenceRect;
use panedesk_win32::backdrop::{refresh_system_menu_theme, set_glass_interactive};
use panedesk_win32::display::{enumerate_monitors, window_dpi};
use panedesk_win32::icon_loader::WM_APP_ICONS_READY;
use panedesk_win32::shell_ops::open_path;
use panedesk_win32::watcher::WM_APP_REFRESH_DIR;
use std::cell::RefCell;
use std::rc::Rc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::Shell::HDROP;
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetWindowLongPtrW, GetWindowRect, KillTimer, SetWindowLongPtrW, SetWindowPos,
    GWLP_USERDATA, HTCAPTION, HWND_BOTTOM, MINMAXINFO, SWP_NOACTIVATE, SWP_NOOWNERZORDER,
    SWP_NOZORDER, WA_INACTIVE, WINDOWPOS, WM_ACTIVATE, WM_CAPTURECHANGED, WM_DESTROY, WM_DPICHANGED,
    WM_DRAWITEM, WM_DROPFILES, WM_ENTERSIZEMOVE, WM_ERASEBKGND, WM_EXITSIZEMOVE, WM_GETMINMAXINFO,
    WM_INITMENUPOPUP, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MEASUREITEM,
    WM_MENUCHAR, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_NCMOUSELEAVE,
    WM_NCMOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SETTINGCHANGE,
    WM_SHOWWINDOW, WM_SIZE, WM_TIMER, WM_WINDOWPOSCHANGING,
};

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
            let wp = &mut *(lparam.0 as *mut WINDOWPOS);
            let (animating, hover_raised) = rc_ref
                .try_borrow()
                .map(|f| (f.collapse_anim.is_some(), f.hover_raised))
                .unwrap_or((false, false));
            if should_force_bottom(hover_raised, animating, (wp.flags & SWP_NOZORDER).0 != 0) {
                wp.hwndInsertAfter = HWND_BOTTOM;
                wp.flags = (wp.flags & !SWP_NOZORDER) | SWP_NOOWNERZORDER;
            }
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let dpi = window_dpi(hwnd);
            let (min_w, min_h) = min_fence_size(dpi);
            let allow_collapsed_min = rc_ref
                .try_borrow()
                .map(|f| f.collapsed || f.collapse_anim.is_some())
                .unwrap_or(false);
            let info = &mut *(lparam.0 as *mut MINMAXINFO);
            info.ptMinTrackSize.x = min_w;
            info.ptMinTrackSize.y = if allow_collapsed_min {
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
                if fence.collapse_anim.is_none() {
                    fence.clamp_scroll();
                }
            }
            request_repaint(hwnd);
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_COLLAPSE_ANIM {
                step_collapse_animation(rc_ref);
                return LRESULT(0);
            }
            if wparam.0 == TIMER_HOVER_LEAVE_CHECK {
                lower_if_cursor_left(hwnd, rc_ref);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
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
            finish_collapse_animation(rc_ref, false);
            if let Ok(mut fence) = rc_ref.try_borrow_mut() {
                fence.in_size_move = true;
                let opacity = fence.opacity;
                drop(fence);
                set_glass_interactive(hwnd, true, opacity);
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
            let hover_raised = rc_ref
                .try_borrow_mut()
                .map(|mut f| {
                    f.in_size_move = false;
                    f.hover_raised
                })
                .unwrap_or(false);
            let (insert_after, swp_flags) = if hover_raised {
                (HWND::default(), SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER)
            } else {
                (HWND_BOTTOM, SWP_NOACTIVATE | SWP_NOOWNERZORDER)
            };
            let _ = SetWindowPos(
                hwnd,
                insert_after,
                snapped.x,
                snapped.y,
                snapped.width,
                snapped.height,
                swp_flags,
            );
            if let Ok(fence) = rc_ref.try_borrow() {
                set_glass_interactive(hwnd, false, fence.opacity);
                fence.persist_geometry();
            }
            request_repaint(hwnd);
            lower_if_cursor_left(hwnd, rc_ref);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            handle_mouse_move(hwnd, lparam, rc_ref);
            LRESULT(0)
        }
        WM_NCMOUSEMOVE => {
            handle_nc_mouse_move(hwnd, rc_ref);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSELEAVE => {
            handle_mouse_leave(hwnd, rc_ref);
            LRESULT(0)
        }
        WM_NCMOUSELEAVE => {
            handle_nc_mouse_leave(hwnd, rc_ref);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            handle_left_down(hwnd, lparam, rc_ref);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            handle_left_up(hwnd, lparam, rc_ref);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if let Some(res) = handle_set_cursor(rc_ref) {
                return res;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_RBUTTONDOWN => {
            if cancel_active_drag(hwnd, rc_ref) {
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 && cancel_active_drag(hwnd, rc_ref) {
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CAPTURECHANGED => {
            let cancel_host = rc_ref.try_borrow_mut().ok().and_then(|mut fence| {
                let drag = fence.drag_state.take()?;
                request_repaint(hwnd);
                if drag.active {
                    Some(fence.app.borrow().host_hwnd())
                } else {
                    None
                }
            });
            if let Some(Some(host)) = cancel_host {
                AppState::send_drag_cancel_to(host);
            }
            lower_if_cursor_left(hwnd, rc_ref);
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = unpack_lparam_point(lparam);
            let (cw, _ch) = client_rect_f(hwnd);
            let buttons = title_buttons(cw, window_dpi(hwnd));
            // 窗口类含 CS_DBLCLKS，快速连点标题栏按钮时第二次点击会被派发为双击，须按普通按下处理
            if buttons.collapse.contains(x, y) || buttons.menu.contains(x, y) {
                handle_left_down(hwnd, lparam, rc_ref);
                return LRESULT(0);
            }
            let path = rc_ref.try_borrow_mut().ok().and_then(|mut fence| {
                if fence.collapsed {
                    None
                } else {
                    let (cw, ch) = client_rect_f(hwnd);
                    let metrics = compute_grid_metrics(cw, ch, window_dpi(hwnd), fence.icon_size());
                    let hit = hit_test_item(&metrics, fence.entries.len(), fence.scroll_y, x, y);
                    let target =
                        hit.and_then(|idx| fence.entries.get(idx).map(|e| e.full_path.clone()));
                    // 双击打开条目后立即清除选中与拖拽态，避免焦点切走后残留高亮框
                    if target.is_some() {
                        fence.selected_index = None;
                        fence.drag_state = None;
                    }
                    target
                }
            });
            if let Some(target) = path {
                request_repaint(hwnd);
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
            handle_drop_files(hwnd, HDROP(wparam.0 as *mut _), rc_ref);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            finish_collapse_animation(rc_ref, true);
            let suggested = &*(lparam.0 as *const RECT);
            let hover_raised = rc_ref.try_borrow().map(|f| f.hover_raised).unwrap_or(false);
            let (insert_after, swp_flags) = if hover_raised {
                (HWND::default(), SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER)
            } else {
                (HWND_BOTTOM, SWP_NOACTIVATE | SWP_NOOWNERZORDER)
            };
            let _ = SetWindowPos(
                hwnd,
                insert_after,
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                swp_flags,
            );
            if let Ok(mut fence) = rc_ref.try_borrow_mut() {
                fence.renderer.invalidate_dpi();
                fence.icon_loader.reset();
            }
            request_repaint(hwnd);
            LRESULT(0)
        }
        WM_APP_REFRESH_DIR => {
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
        WM_SETTINGCHANGE => {
            if lparam.0 != 0 {
                let section = PCWSTR(lparam.0 as *const u16);
                if section.to_string().ok().as_deref() == Some("ImmersiveColorSet") {
                    refresh_system_menu_theme();
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_ACTIVATE => {
            // 窗口失焦且未打开右键菜单时清除图标选中态，避免多个盒子残留蓝框
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                let cleared = rc_ref
                    .try_borrow_mut()
                    .ok()
                    .map(|mut fence| !fence.menu_open && fence.selected_index.take().is_some())
                    .unwrap_or(false);
                if cleared {
                    request_repaint(hwnd);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_SHOWWINDOW => {
            if wparam.0 == 0 {
                reset_hover_state(hwnd, rc_ref);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, TIMER_COLLAPSE_ANIM);
            let _ = KillTimer(hwnd, TIMER_HOVER_LEAVE_CHECK);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let _ = Rc::from_raw(ptr);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
