use crate::app_state::AppState;
use crate::drag_overlay::{DragOverlay, DragOverlayContent};
use crate::fence_window::{client_rect_f, request_repaint, FenceKindExt, FenceWindow};
use crate::renderer::GraphicsContext;
use crate::renderer_draw::{DropActionHint, DropVisualState};
use panedesk_core::layout::{
    compute_grid_metrics, dpi_scale, hit_test_grid_slot, icon_cell_preset,
};
use panedesk_core::model::{FenceKind, IconSize};
use panedesk_win32::display::{monitor_rect_and_dpi_at, window_dpi};
use panedesk_win32::shell_items::{desktop_folder_path, extract_file_icon};
use panedesk_win32::shell_ops::transfer_single_item;
use std::cell::RefCell;
use std::rc::Rc;
use windows::Win32::Foundation::{HINSTANCE, HWND, POINT};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::WindowsAndMessaging::WindowFromPoint;

/// 启动拖拽会话时传递的源条目信息。
pub struct DragStartPayload {
    pub source_fence_id: String,
    pub item_index: usize,
    pub item_path: String,
    pub display_name: String,
    pub grab_rx: f32,
    pub grab_ry: f32,
    pub screen_x: i32,
    pub screen_y: i32,
}

/// 活动拖拽会话的上下文信息。
struct ActiveDrag {
    source_fence_id: String,
    item_index: usize,
    item_path: String,
}

/// 集中协调半透明图标浮层、目标盒子实时让位高亮与最终落点执行。
pub struct DragSession {
    overlay: DragOverlay,
    active: Option<ActiveDrag>,
    highlighted_hwnd: Option<HWND>,
}

impl DragSession {
    /// 创建拖拽会话调度器。
    pub fn new(hinstance: HINSTANCE) -> Self {
        Self {
            overlay: DragOverlay::new(hinstance),
            active: None,
            highlighted_hwnd: None,
        }
    }

    /// 启动一次图标拖拽：提取高清图标、显示跟手浮层并更新初始让位状态。
    pub fn start(
        &mut self,
        gfx: &GraphicsContext,
        fences: &[Rc<RefCell<FenceWindow>>],
        icon_size: IconSize,
        payload: DragStartPayload,
    ) -> isize {
        self.clear_highlight(fences);
        let (_, dpi) = monitor_rect_and_dpi_at(payload.screen_x, payload.screen_y);
        let preset = icon_cell_preset(icon_size);
        let icon_px = ((preset.icon_size + 4.0) * dpi_scale(dpi))
            .round()
            .clamp(32.0, 128.0) as i32;
        let icon = extract_file_icon(&payload.item_path, icon_px);

        self.active = Some(ActiveDrag {
            source_fence_id: payload.source_fence_id,
            item_index: payload.item_index,
            item_path: payload.item_path,
        });
        let content = DragOverlayContent {
            display_name: payload.display_name,
            icon,
            icon_size,
            grab_rx: payload.grab_rx,
            grab_ry: payload.grab_ry,
        };
        let (target_hwnd, visual, can_drop) =
            self.evaluate_target(fences, icon_size, payload.screen_x, payload.screen_y);
        self.apply_highlight(fences, target_hwnd, visual);
        self.overlay.show(
            gfx,
            content,
            payload.screen_x,
            payload.screen_y,
            can_drop != 0,
        );
        can_drop
    }

    /// 跟随鼠标更新半透明图标位置与目标盒子实时让位预览。
    pub fn update_move(
        &mut self,
        gfx: &GraphicsContext,
        fences: &[Rc<RefCell<FenceWindow>>],
        icon_size: IconSize,
        screen_x: i32,
        screen_y: i32,
    ) -> isize {
        if self.active.is_none() {
            return 0;
        }
        let (target_hwnd, visual, can_drop) =
            self.evaluate_target(fences, icon_size, screen_x, screen_y);
        self.apply_highlight(fences, target_hwnd, visual);
        self.overlay.update(gfx, screen_x, screen_y, can_drop != 0);
        can_drop
    }

    /// 结束拖拽并执行同盒重排或跨盒移动；返回是否需要全局刷新所有盒子。
    pub fn finish(
        &mut self,
        app: &Rc<RefCell<AppState>>,
        fences: &[Rc<RefCell<FenceWindow>>],
        screen_x: i32,
        screen_y: i32,
    ) -> bool {
        self.overlay.hide();
        self.clear_highlight(fences);
        let Some(active) = self.active.take() else {
            return false;
        };

        let icon_size = app.borrow().icon_size();
        let Some((target_win, target_slot)) =
            resolve_drop_target(fences, &active.source_fence_id, icon_size, screen_x, screen_y)
        else {
            return false;
        };
        let (target_id, target_kind, target_hwnd, target_paths) = {
            let f = target_win.borrow();
            let paths: Vec<String> = f.entries.iter().map(|e| e.full_path.clone()).collect();
            (f.id.clone(), f.kind.clone(), f.hwnd, paths)
        };

        // 同盒内拖拽排序：直接落到实时让位预览的目标槽位
        if target_id == active.source_fence_id {
            let Some(slot) = target_slot else {
                return false;
            };
            if slot == active.item_index {
                return false;
            }
            let is_group = target_kind.is_desktop_group();
            let changed = app.borrow_mut().reorder_fence_item(
                &target_id,
                &target_paths,
                active.item_index,
                slot,
                is_group,
            );
            if changed {
                if let Ok(mut win) = target_win.try_borrow_mut() {
                    win.refresh_entries();
                }
            }
            return false;
        }

        // 跨盒放置：桌面分组之间仅改虚拟归类，涉及文件夹映射盒则执行真实文件移动
        let source_is_group = fences
            .iter()
            .find(|f| f.borrow().id == active.source_fence_id)
            .map(|f| f.borrow().kind.is_desktop_group())
            .unwrap_or(false);

        match target_kind {
            FenceKind::DesktopGroup { .. } => {
                if source_is_group {
                    app.borrow_mut().assign_desktop_item_at(
                        &active.source_fence_id,
                        &active.item_path,
                        &target_id,
                        &target_paths,
                        target_slot,
                    );
                } else if let Some(desktop_dir) = desktop_folder_path() {
                    if let Some(dest) =
                        transfer_single_item(target_hwnd, &active.item_path, &desktop_dir, false)
                    {
                        app.borrow_mut().update_order_after_transfer(
                            &active.source_fence_id,
                            &active.item_path,
                            &target_id,
                            &target_paths,
                            &dest,
                            target_slot,
                            true,
                        );
                    }
                }
                true
            }
            FenceKind::FolderPortal { folder_path } => {
                if let Some(dest) =
                    transfer_single_item(target_hwnd, &active.item_path, &folder_path, false)
                {
                    app.borrow_mut().update_order_after_transfer(
                        &active.source_fence_id,
                        &active.item_path,
                        &target_id,
                        &target_paths,
                        &dest,
                        target_slot,
                        false,
                    );
                }
                true
            }
        }
    }

    /// 取消当前拖拽，隐藏浮层并清除所有高亮状态。
    pub fn cancel(&mut self, fences: &[Rc<RefCell<FenceWindow>>]) {
        self.active = None;
        self.overlay.hide();
        self.clear_highlight(fences);
    }

    /// 销毁内部浮层窗口资源。
    pub fn destroy(&mut self) {
        self.active = None;
        self.highlighted_hwnd = None;
        self.overlay.destroy();
    }

    fn evaluate_target(
        &self,
        fences: &[Rc<RefCell<FenceWindow>>],
        icon_size: IconSize,
        screen_x: i32,
        screen_y: i32,
    ) -> (Option<HWND>, Option<DropVisualState>, isize) {
        let Some(active) = self.active.as_ref() else {
            return (None, None, 0);
        };
        let Some((target_win, slot)) =
            resolve_drop_target(fences, &active.source_fence_id, icon_size, screen_x, screen_y)
        else {
            return (None, None, 0);
        };

        let f = target_win.borrow();
        if f.id == active.source_fence_id {
            return (
                Some(f.hwnd),
                Some(DropVisualState {
                    highlight_fence: false,
                    target_slot: slot.or(Some(active.item_index)),
                    action_hint: DropActionHint::Reorder,
                }),
                1,
            );
        }

        let action_hint = match f.kind {
            FenceKind::DesktopGroup { .. } => DropActionHint::MoveToGroup,
            FenceKind::FolderPortal { .. } => DropActionHint::MoveToFolder,
        };
        (
            Some(f.hwnd),
            Some(DropVisualState {
                highlight_fence: true,
                target_slot: slot,
                action_hint,
            }),
            1,
        )
    }

    fn apply_highlight(
        &mut self,
        fences: &[Rc<RefCell<FenceWindow>>],
        target_hwnd: Option<HWND>,
        visual: Option<DropVisualState>,
    ) {
        if self.highlighted_hwnd != target_hwnd {
            self.clear_highlight(fences);
        }
        let Some(hwnd) = target_hwnd else {
            self.highlighted_hwnd = None;
            return;
        };
        if let Some(win_rc) = fences.iter().find(|f| f.borrow().hwnd == hwnd) {
            if let Ok(mut win) = win_rc.try_borrow_mut() {
                if win.drop_visual != visual {
                    win.drop_visual = visual;
                    request_repaint(hwnd);
                }
            }
        }
        self.highlighted_hwnd = Some(hwnd);
    }

    fn clear_highlight(&mut self, fences: &[Rc<RefCell<FenceWindow>>]) {
        let Some(prev) = self.highlighted_hwnd.take() else {
            return;
        };
        if let Some(win_rc) = fences.iter().find(|f| f.borrow().hwnd == prev) {
            if let Ok(mut win) = win_rc.try_borrow_mut() {
                if win.drop_visual.take().is_some() {
                    request_repaint(prev);
                }
            }
        }
    }
}

/// 根据屏幕坐标命中目标盒子窗口及实时让位后的目标槽位索引。
fn resolve_drop_target(
    fences: &[Rc<RefCell<FenceWindow>>],
    source_fence_id: &str,
    icon_size: IconSize,
    screen_x: i32,
    screen_y: i32,
) -> Option<(Rc<RefCell<FenceWindow>>, Option<usize>)> {
    let target_hwnd = unsafe {
        WindowFromPoint(POINT {
            x: screen_x,
            y: screen_y,
        })
    };
    if target_hwnd.0.is_null() {
        return None;
    }
    let win_rc = fences
        .iter()
        .find(|f| f.borrow().hwnd == target_hwnd)?
        .clone();

    let slot = {
        let win = win_rc.borrow();
        if win.collapsed {
            None
        } else {
            let total_slots = if win.id == source_fence_id {
                win.entries.len()
            } else {
                win.entries.len() + 1
            };
            let mut client_pt = POINT {
                x: screen_x,
                y: screen_y,
            };
            unsafe {
                let _ = ScreenToClient(win.hwnd, &mut client_pt);
            }
            let (cw, ch) = client_rect_f(win.hwnd);
            let metrics = compute_grid_metrics(cw, ch, window_dpi(win.hwnd), icon_size);
            hit_test_grid_slot(
                &metrics,
                total_slots,
                win.scroll_y,
                client_pt.x as f32,
                client_pt.y as f32,
            )
        }
    };
    Some((win_rc, slot))
}
