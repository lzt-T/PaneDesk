use crate::fence_window::{request_repaint, FenceWindow, TIMER_HOVER_LEAVE_CHECK};
use panedesk_win32::desktop_layer::{bring_to_front_without_activate, send_to_desktop_bottom};
use std::cell::RefCell;
use std::mem::size_of;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    IsWindowEnabled, TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowRect, KillTimer, SetTimer, WindowFromPoint,
};

/// 离开检测兜底定时器采样间隔（毫秒）。
const HOVER_LEAVE_CHECK_INTERVAL_MS: u32 = 100;

/// 判定 `WM_WINDOWPOSCHANGING` 是否应将盒子强制压回桌面最底层。
pub(crate) fn should_force_bottom(
    hover_raised: bool,
    animating: bool,
    has_no_zorder: bool,
) -> bool {
    !hover_raised && !(animating && has_no_zorder)
}

/// 判定在离开事件或定时器轮询时是否应将悬停置顶的盒子恢复置底。
pub(crate) fn should_lower_on_leave(
    hover_raised: bool,
    menu_open: bool,
    in_size_move: bool,
    dragging: bool,
    window_enabled: bool,
    cursor_over_fence: bool,
) -> bool {
    hover_raised && !menu_open && !in_size_move && !dragging && window_enabled && !cursor_over_fence
}

/// 判断当前鼠标光标是否仍位于目标盒子窗口上且未被其他窗口遮挡。
pub(crate) unsafe fn is_cursor_over_fence(hwnd: HWND) -> bool {
    let mut pt = POINT::default();
    if GetCursorPos(&mut pt).is_err() {
        return false;
    }
    let mut rc = RECT::default();
    if GetWindowRect(hwnd, &mut rc).is_err() {
        return false;
    }
    if pt.x < rc.left || pt.x >= rc.right || pt.y < rc.top || pt.y >= rc.bottom {
        return false;
    }
    WindowFromPoint(pt) == hwnd
}

/// 鼠标进入盒子后临时提升到普通应用窗口之上（先释放 `RefMut` 再调 Win32 API，避免重入）。
pub(crate) unsafe fn raise_on_hover(hwnd: HWND, rc_ref: &RefCell<FenceWindow>) {
    let should_raise = match rc_ref.try_borrow_mut() {
        Ok(mut fence) => {
            if fence.hover_raised {
                false
            } else {
                fence.hover_raised = true;
                true
            }
        }
        Err(_) => false,
    };
    if !should_raise {
        return;
    }
    bring_to_front_without_activate(hwnd);
    let _ = SetTimer(
        hwnd,
        TIMER_HOVER_LEAVE_CHECK,
        HOVER_LEAVE_CHECK_INTERVAL_MS,
        None,
    );
}

/// 处理非客户区（标题栏与边缘缩放区）的鼠标移动：注册离开追踪并触发临时置顶。
pub(crate) unsafe fn handle_nc_mouse_move(hwnd: HWND, rc_ref: &RefCell<FenceWindow>) {
    if let Ok(mut fence) = rc_ref.try_borrow_mut() {
        if !fence.tracking_nc_leave {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE | TME_NONCLIENT,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut tme);
            fence.tracking_nc_leave = true;
        }

        if !fence.header_hovered || fence.hovered_index.is_some() || fence.hovered_button.is_some()
        {
            fence.header_hovered = true;
            fence.hovered_index = None;
            fence.hovered_button = None;
            request_repaint(hwnd);
        }
    }
    raise_on_hover(hwnd, rc_ref);
}

/// 处理客户区鼠标离开事件。
pub(crate) unsafe fn handle_mouse_leave(hwnd: HWND, rc_ref: &RefCell<FenceWindow>) {
    let still_over = is_cursor_over_fence(hwnd);
    if let Ok(mut fence) = rc_ref.try_borrow_mut() {
        fence.tracking_leave = false;
        fence.hovered_index = None;
        fence.hovered_button = None;
        if !still_over {
            fence.header_hovered = false;
        }
        request_repaint(hwnd);
    }
    lower_if_cursor_left(hwnd, rc_ref);
}

/// 处理非客户区鼠标离开事件。
pub(crate) unsafe fn handle_nc_mouse_leave(hwnd: HWND, rc_ref: &RefCell<FenceWindow>) {
    if let Ok(mut fence) = rc_ref.try_borrow_mut() {
        fence.tracking_nc_leave = false;
    }
    lower_if_cursor_left(hwnd, rc_ref);
}

/// 若鼠标已离开且无进行中的菜单、拖拽、缩放或模态对话框，则停止兜底定时器并恢复置底。
pub(crate) unsafe fn lower_if_cursor_left(hwnd: HWND, rc_ref: &RefCell<FenceWindow>) {
    let snapshot = rc_ref.try_borrow().ok().map(|f| {
        (
            f.hover_raised,
            f.menu_open,
            f.in_size_move,
            f.drag_state.is_some(),
        )
    });
    let Some((hover_raised, menu_open, in_size_move, dragging)) = snapshot else {
        return;
    };
    if !hover_raised {
        let _ = KillTimer(hwnd, TIMER_HOVER_LEAVE_CHECK);
        return;
    }

    let window_enabled = IsWindowEnabled(hwnd).as_bool();
    let cursor_over_fence = is_cursor_over_fence(hwnd);
    if !should_lower_on_leave(
        hover_raised,
        menu_open,
        in_size_move,
        dragging,
        window_enabled,
        cursor_over_fence,
    ) {
        return;
    }

    if let Ok(mut fence) = rc_ref.try_borrow_mut() {
        fence.hover_raised = false;
        fence.header_hovered = false;
        fence.hovered_index = None;
        fence.hovered_button = None;
    }
    let _ = KillTimer(hwnd, TIMER_HOVER_LEAVE_CHECK);
    send_to_desktop_bottom(hwnd);
    request_repaint(hwnd);
}

/// 重置悬停置顶、选中态与追踪状态并停止兜底定时器（用于窗口隐藏或重挂桌面）。
pub(crate) unsafe fn reset_hover_state(hwnd: HWND, rc_ref: &RefCell<FenceWindow>) {
    if let Ok(mut fence) = rc_ref.try_borrow_mut() {
        fence.hover_raised = false;
        fence.tracking_leave = false;
        fence.tracking_nc_leave = false;
        fence.header_hovered = false;
        fence.hovered_index = None;
        fence.selected_index = None;
        fence.hovered_button = None;
    }
    let _ = KillTimer(hwnd, TIMER_HOVER_LEAVE_CHECK);
}

#[cfg(test)]
mod tests {
    use super::{should_force_bottom, should_lower_on_leave};

    #[test]
    fn force_bottom_respects_hover_and_animation_flags() {
        assert!(!should_force_bottom(true, false, false));
        assert!(!should_force_bottom(true, false, true));
        assert!(!should_force_bottom(false, true, true));
        assert!(should_force_bottom(false, true, false));
        assert!(should_force_bottom(false, false, false));
        assert!(should_force_bottom(false, false, true));
    }

    #[test]
    fn lower_on_leave_blocks_during_active_interactions() {
        assert!(should_lower_on_leave(true, false, false, false, true, false));
        assert!(!should_lower_on_leave(false, false, false, false, true, false));
        assert!(!should_lower_on_leave(true, true, false, false, true, false));
        assert!(!should_lower_on_leave(true, false, true, false, true, false));
        assert!(!should_lower_on_leave(true, false, false, true, true, false));
        assert!(!should_lower_on_leave(true, false, false, false, false, false));
        assert!(!should_lower_on_leave(true, false, false, false, true, true));
    }
}
