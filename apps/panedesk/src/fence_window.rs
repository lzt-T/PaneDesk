use crate::app_state::AppState;
use crate::fence_events::fence_wnd_proc;
use crate::renderer::FenceRenderer;
use crate::renderer_draw::{DropVisualState, RenderState, TitleButtonKind};
use panedesk_core::animation::CollapseAnimation;
use panedesk_core::layout::{
    collapsed_height, compute_grid_metrics, max_scroll_offset, min_fence_size,
};
use panedesk_core::model::{DesktopEntry, FenceConfig, FenceKind, FenceRect, IconSize};
use panedesk_win32::backdrop::{
    allow_dark_mode_for_window, apply_win11_glass, set_glass_interactive,
};
use panedesk_win32::desktop_layer::attach_to_desktop;
use panedesk_win32::display::window_dpi;
use panedesk_win32::icon_loader::IconLoader;
use panedesk_win32::shell_items::{desktop_watch_dirs, list_folder_entries};
use panedesk_win32::shell_ops::ActiveContextMenu;
use panedesk_win32::watcher::DirWatcher;
use std::cell::RefCell;
use std::mem::size_of;
use std::rc::Rc;
use std::time::Instant;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, RECT};
use windows::Win32::Graphics::Gdi::{InvalidateRect, UpdateWindow, HBRUSH};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetClientRect, GetWindowRect, KillTimer, LoadCursorW,
    RegisterClassExW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, CS_DBLCLKS,
    GWLP_USERDATA, HWND_BOTTOM, IDC_ARROW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
    SWP_NOREDRAW, SWP_NOZORDER, SW_HIDE, SW_SHOWNA, WNDCLASSEXW, WS_CLIPCHILDREN,
    WS_EX_ACCEPTFILES, WS_EX_TOOLWINDOW, WS_POPUP,
};

pub const FENCE_CLASS_NAME: PCWSTR = w!("PaneDeskPanelClass");
/// 折叠/展开过渡动画使用的窗口定时器 ID。
pub(crate) const TIMER_COLLAPSE_ANIM: usize = 1;
/// 悬停离开检测兜底定时器 ID。
pub(crate) const TIMER_HOVER_LEAVE_CHECK: usize = 2;
/// 定时器采样间隔（10ms 避开 Windows 15.6ms 默认时钟粒度下 16ms 退化为 32Hz）。
const COLLAPSE_TIMER_INTERVAL_MS: u32 = 10;

/// 运行中的折叠/展开动画状态。
pub struct CollapseAnimState {
    pub spec: CollapseAnimation,
    pub started_at: Instant,
    pub width: i32,
    pub last_height: i32,
}

/// 图标拖拽状态。
#[derive(Debug, Clone, Copy)]
pub struct DragState {
    pub index: usize,
    pub start_x: f32,
    pub start_y: f32,
    /// 按下时相对于图标单元格宽高的抓取点比例（0.15..=0.85）。
    pub grab_rx: f32,
    pub grab_ry: f32,
    pub active: bool,
    pub can_drop: bool,
}

/// 辅助扩展：快速判定 `FenceKind` 是否为桌面分组。
pub trait FenceKindExt {
    fn is_desktop_group(&self) -> bool;
}

impl FenceKindExt for FenceKind {
    fn is_desktop_group(&self) -> bool {
        matches!(self, FenceKind::DesktopGroup { .. })
    }
}

/// 单个桌面分区盒子窗口的运行时实例。
pub struct FenceWindow {
    pub id: String,
    pub hwnd: HWND,
    pub title: String,
    pub kind: FenceKind,
    pub opacity: u8,
    pub collapsed: bool,
    /// 展开状态下的完整高度，用于折叠后恢复。
    pub expanded_height: i32,
    /// 当前正在进行的折叠/展开动画状态。
    pub collapse_anim: Option<CollapseAnimState>,
    /// 当前内容区渲染透明度（0.0..=1.0）。
    pub content_alpha: f32,
    pub entries: Vec<DesktopEntry>,
    pub scroll_y: f32,
    pub hovered_index: Option<usize>,
    pub selected_index: Option<usize>,
    pub drag_state: Option<DragState>,
    pub drop_visual: Option<DropVisualState>,
    pub header_hovered: bool,
    pub hovered_button: Option<TitleButtonKind>,
    pub tracking_leave: bool,
    /// 是否已注册非客户区离开追踪（`TME_LEAVE | TME_NONCLIENT`）。
    pub tracking_nc_leave: bool,
    /// 当前是否处于鼠标悬停临时置顶状态。
    pub hover_raised: bool,
    /// 当前是否正在拖拽标题栏或调整窗口大小。
    pub in_size_move: bool,
    /// 当前是否正展示盒子右键菜单或原生文件右键菜单。
    pub menu_open: bool,
    pub renderer: FenceRenderer,
    pub icon_loader: IconLoader,
    pub active_menu: RefCell<Option<ActiveContextMenu>>,
    _watcher: Option<DirWatcher>,
    pub(crate) app: Rc<RefCell<AppState>>,
}

/// 注册桌面盒子窗口类。
pub fn register_fence_class(hinstance: HINSTANCE) {
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: CS_DBLCLKS,
        lpfnWndProc: Some(fence_wnd_proc),
        hInstance: hinstance,
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
        hbrBackground: HBRUSH(std::ptr::null_mut()),
        lpszClassName: FENCE_CLASS_NAME,
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassExW(&wc);
    }
}

/// 根据持久化配置创建并挂载一个桌面分区盒子窗口。
pub fn create_fence_window(
    hinstance: HINSTANCE,
    app: Rc<RefCell<AppState>>,
    config: &FenceConfig,
    visible: bool,
) -> Option<Rc<RefCell<FenceWindow>>> {
    let title_wide: Vec<u16> = config.title.encode_utf16().chain(std::iter::once(0)).collect();
    let initial_height = if config.collapsed {
        collapsed_height(96)
    } else {
        config.rect.height
    };

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_ACCEPTFILES,
            FENCE_CLASS_NAME,
            PCWSTR(title_wide.as_ptr()),
            WS_POPUP | WS_CLIPCHILDREN,
            config.rect.x,
            config.rect.y,
            config.rect.width,
            initial_height,
            None,
            None,
            hinstance,
            None,
        )
        .ok()?
    };

    let dpi = window_dpi(hwnd);
    if config.collapsed {
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                config.rect.width,
                collapsed_height(dpi),
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    let (entries, watcher) = match &config.kind {
        FenceKind::DesktopGroup { .. } => {
            let items = app.borrow().entries_for_desktop_group(&config.id);
            let watch = DirWatcher::watch_dirs(&desktop_watch_dirs(), hwnd).ok();
            (items, watch)
        }
        FenceKind::FolderPortal { folder_path } => {
            let items = list_folder_entries(folder_path);
            let watch = DirWatcher::watch(folder_path, hwnd).ok();
            (items, watch)
        }
    };
    let icon_loader = IconLoader::new(hwnd);

    let instance = Rc::new(RefCell::new(FenceWindow {
        id: config.id.clone(),
        hwnd,
        title: config.title.clone(),
        kind: config.kind.clone(),
        opacity: config.opacity,
        collapsed: config.collapsed,
        expanded_height: config.rect.height.max(min_fence_size(dpi).1),
        collapse_anim: None,
        content_alpha: if config.collapsed { 0.0 } else { 1.0 },
        entries,
        scroll_y: 0.0,
        hovered_index: None,
        selected_index: None,
        drag_state: None,
        drop_visual: None,
        header_hovered: false,
        hovered_button: None,
        tracking_leave: false,
        tracking_nc_leave: false,
        hover_raised: false,
        in_size_move: false,
        menu_open: false,
        renderer: FenceRenderer::new(),
        icon_loader,
        active_menu: RefCell::new(None),
        _watcher: watcher,
        app,
    }));

    let raw = Rc::into_raw(instance.clone()) as isize;
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw);
    }

    allow_dark_mode_for_window(hwnd);
    apply_win11_glass(hwnd, false, config.opacity);
    let _ = attach_to_desktop(hwnd);

    unsafe {
        let _ = ShowWindow(hwnd, if visible { SW_SHOWNA } else { SW_HIDE });
    }
    request_repaint(hwnd);
    Some(instance)
}

/// 切换折叠/展开状态并启动平滑过渡动画（先释放 `RefCell` 借用再调用 Win32 API，防止重入崩溃）。
pub fn toggle_collapse(rc_ref: &RefCell<FenceWindow>) {
    enum ToggleAction {
        Noop {
            hwnd: HWND,
            target_h: i32,
            width: i32,
            had_anim: bool,
            opacity: u8,
        },
        StartAnim {
            hwnd: HWND,
            had_anim: bool,
            opacity: u8,
        },
    }

    let action = {
        let mut fence = rc_ref.borrow_mut();
        let dpi = window_dpi(fence.hwnd);
        let mut rc = RECT::default();
        unsafe {
            let _ = GetWindowRect(fence.hwnd, &mut rc);
        }
        let width = rc.right - rc.left;
        let current_h = rc.bottom - rc.top;
        let had_anim = fence.collapse_anim.is_some();
        let next_collapsed = !fence.collapsed;

        // 仅在稳定展开态启动收起时记录完整高度，避免中途折返污染 expanded_height
        if !fence.collapsed && !had_anim {
            fence.expanded_height = current_h.max(min_fence_size(dpi).1);
        }
        fence.collapsed = next_collapsed;
        if next_collapsed {
            fence.hovered_index = None;
            fence.selected_index = None;
            fence.drag_state = None;
        }

        let spec = CollapseAnimation::new(
            current_h,
            collapsed_height(dpi),
            fence.expanded_height,
            next_collapsed,
        );
        if spec.is_noop() {
            fence.collapse_anim = None;
            fence.content_alpha = if next_collapsed { 0.0 } else { 1.0 };
            ToggleAction::Noop {
                hwnd: fence.hwnd,
                target_h: spec.target_height(),
                width,
                had_anim,
                opacity: fence.opacity,
            }
        } else {
            fence.content_alpha = spec.sample(0.0).content_alpha;
            fence.collapse_anim = Some(CollapseAnimState {
                spec,
                started_at: Instant::now(),
                width,
                last_height: current_h,
            });
            ToggleAction::StartAnim {
                hwnd: fence.hwnd,
                had_anim,
                opacity: fence.opacity,
            }
        }
    };

    match action {
        ToggleAction::Noop {
            hwnd,
            target_h,
            width,
            had_anim,
            opacity,
        } => {
            if had_anim {
                unsafe {
                    let _ = KillTimer(hwnd, TIMER_COLLAPSE_ANIM);
                }
                set_glass_interactive(hwnd, false, opacity);
            }
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    0,
                    0,
                    width,
                    target_h,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW,
                );
            }
            if let Ok(fence) = rc_ref.try_borrow() {
                fence.persist_geometry();
            }
            repaint_now(hwnd);
        }
        ToggleAction::StartAnim {
            hwnd,
            had_anim,
            opacity,
        } => {
            if !had_anim {
                // 动画期间切至轻量半透明底色，规避 DWM 高频重建亚克力模糊表面掉帧
                set_glass_interactive(hwnd, true, opacity);
            }
            unsafe {
                let _ = SetTimer(hwnd, TIMER_COLLAPSE_ANIM, COLLAPSE_TIMER_INTERVAL_MS, None);
            }
            repaint_now(hwnd);
        }
    }
}

/// 推进一帧折叠/展开动画；到达终点后停表、恢复亚克力并延迟落盘配置。
pub fn step_collapse_animation(rc_ref: &RefCell<FenceWindow>) {
    let step = {
        let Ok(mut fence) = rc_ref.try_borrow_mut() else {
            return;
        };
        let Some(ref mut anim) = fence.collapse_anim else {
            let hwnd = fence.hwnd;
            drop(fence);
            unsafe {
                let _ = KillTimer(hwnd, TIMER_COLLAPSE_ANIM);
            }
            return;
        };

        let elapsed_ms = anim.started_at.elapsed().as_secs_f32() * 1000.0;
        let frame = anim.spec.sample(elapsed_ms);
        let height_changed = frame.height != anim.last_height;
        let width = anim.width;
        anim.last_height = frame.height;
        fence.content_alpha = frame.content_alpha;

        if frame.finished {
            fence.collapse_anim = None;
        }
        (
            fence.hwnd,
            fence.opacity,
            fence.collapsed,
            width,
            frame,
            height_changed,
        )
    };

    let (hwnd, opacity, collapsed, width, frame, height_changed) = step;
    if height_changed {
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                width,
                frame.height,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW,
            );
        }
    }

    if frame.finished {
        unsafe {
            let _ = KillTimer(hwnd, TIMER_COLLAPSE_ANIM);
        }
        set_glass_interactive(hwnd, false, opacity);
        if !collapsed {
            if let Ok(mut fence) = rc_ref.try_borrow_mut() {
                fence.clamp_scroll();
            }
        }
        if let Ok(fence) = rc_ref.try_borrow() {
            fence.persist_geometry();
        }
    }
    repaint_now(hwnd);
}

/// 立即结束正在进行的折叠/展开动画并落到目标高度（用于拖拽、多屏切换或 DPI 变更前）。
pub fn finish_collapse_animation(rc_ref: &RefCell<FenceWindow>, restore_glass: bool) {
    let finish = {
        let Ok(mut fence) = rc_ref.try_borrow_mut() else {
            return;
        };
        let Some(anim) = fence.collapse_anim.take() else {
            return;
        };
        fence.content_alpha = if fence.collapsed { 0.0 } else { 1.0 };
        (
            fence.hwnd,
            fence.opacity,
            fence.collapsed,
            anim.width,
            anim.spec.target_height(),
        )
    };

    let (hwnd, opacity, collapsed, width, target_h) = finish;
    unsafe {
        let _ = KillTimer(hwnd, TIMER_COLLAPSE_ANIM);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            width,
            target_h,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW,
        );
    }
    if restore_glass {
        set_glass_interactive(hwnd, false, opacity);
    }
    if !collapsed {
        if let Ok(mut fence) = rc_ref.try_borrow_mut() {
            fence.clamp_scroll();
        }
    }
    if let Ok(fence) = rc_ref.try_borrow() {
        fence.persist_geometry();
    }
    repaint_now(hwnd);
}

/// 按当前配置同步窗口位置与折叠状态（先释放借用再调 `SetWindowPos`）。
pub fn apply_layout(rc_ref: &RefCell<FenceWindow>, rect: FenceRect, collapsed: bool) {
    finish_collapse_animation(rc_ref, true);
    let (hwnd, target_h) = {
        let mut fence = rc_ref.borrow_mut();
        let dpi = window_dpi(fence.hwnd);
        fence.expanded_height = rect.height.max(min_fence_size(dpi).1);
        fence.collapsed = collapsed;
        fence.content_alpha = if collapsed { 0.0 } else { 1.0 };
        fence.hover_raised = false;
        fence.tracking_leave = false;
        fence.tracking_nc_leave = false;
        let h = if collapsed {
            collapsed_height(dpi)
        } else {
            fence.expanded_height
        };
        (fence.hwnd, h)
    };

    unsafe {
        let _ = KillTimer(hwnd, TIMER_HOVER_LEAVE_CHECK);
        let _ = SetWindowPos(
            hwnd,
            HWND_BOTTOM,
            rect.x,
            rect.y,
            rect.width,
            target_h,
            SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }
    request_repaint(hwnd);
}

impl FenceWindow {
    /// 刷新当前盒子条目并清理失效图标缓存（桌面分组盒读取全局虚拟分组桶）。
    pub fn refresh_entries(&mut self) {
        self.entries = match &self.kind {
            FenceKind::DesktopGroup { .. } => self.app.borrow().entries_for_desktop_group(&self.id),
            FenceKind::FolderPortal { folder_path } => {
                let mut items = list_folder_entries(folder_path);
                self.app.borrow().apply_order_for_fence(&self.id, &mut items);
                items
            }
        };
        self.renderer.prune_icons(&self.entries);
        self.icon_loader.reset();
        self.selected_index = None;
        self.drag_state = None;
        self.drop_visual = None;
        self.clamp_scroll();
        request_repaint(self.hwnd);
    }

    /// 渲染当前帧并将可见区缺失的图标投递给后台线程异步提取。
    pub fn paint(&mut self) {
        let dpi = window_dpi(self.hwnd);
        let (cw, ch) = client_rect_f(self.hwnd);
        let dragging_index = self.drag_state.filter(|d| d.active).map(|d| d.index);
        let missing = {
            let app = self.app.borrow();
            let state = RenderState {
                title: &self.title,
                entries: &self.entries,
                dpi,
                icon_size: app.icon_size(),
                collapsed: self.collapsed,
                content_alpha: self.content_alpha,
                expanded_height: self.expanded_height as f32,
                scroll_y: self.scroll_y,
                hovered_index: self.hovered_index,
                selected_index: self.selected_index,
                dragging_index,
                drop_visual: self.drop_visual,
                header_hovered: self.header_hovered,
                hovered_button: self.hovered_button,
            };
            let _ = self.renderer.render(&app.gfx, self.hwnd, &state);
            self.renderer.collect_missing_visible_icons(cw, ch, &state)
        };

        for (path, px) in missing {
            self.icon_loader.request(&path, px);
        }
    }

    /// 消费后台已就绪的图标数据并排队上传至 Direct2D 位图。
    pub fn consume_ready_icons(&mut self) -> bool {
        let ready = self.icon_loader.drain_ready();
        if ready.is_empty() {
            return false;
        }
        for (path, icon) in ready {
            self.renderer.enqueue_icon(path, icon);
        }
        true
    }

    /// 主动销毁对应 HWND。
    pub fn destroy(&self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }

    /// 读取当前全局图标尺寸档位。
    pub(crate) fn icon_size(&self) -> IconSize {
        self.app.borrow().icon_size()
    }

    /// 全局图标尺寸档位切换后清空旧尺寸缓存，重新计算滚动范围并重绘。
    pub fn on_icon_size_changed(&mut self) {
        self.renderer.clear_icons();
        self.icon_loader.reset();
        self.clamp_scroll();
        request_repaint(self.hwnd);
    }

    pub(crate) fn clamp_scroll(&mut self) {
        let (cw, ch) = client_rect_f(self.hwnd);
        let metrics = compute_grid_metrics(cw, ch, window_dpi(self.hwnd), self.icon_size());
        let max_scroll = max_scroll_offset(&metrics, self.entries.len());
        self.scroll_y = self.scroll_y.clamp(0.0, max_scroll);
    }

    pub(crate) fn persist_geometry(&self) {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut rc);
        }
        let rect = FenceRect::new(
            rc.left,
            rc.top,
            rc.right - rc.left,
            if self.collapsed {
                self.expanded_height
            } else {
                rc.bottom - rc.top
            },
        );
        self.app
            .borrow_mut()
            .update_fence_geometry(&self.id, rect, self.collapsed);
    }
}

pub(crate) fn client_rect_f(hwnd: HWND) -> (f32, f32) {
    let mut rc = RECT::default();
    unsafe {
        if GetClientRect(hwnd, &mut rc).is_ok() {
            return (
                (rc.right - rc.left).max(0) as f32,
                (rc.bottom - rc.top).max(0) as f32,
            );
        }
    }
    (0.0, 0.0)
}

pub(crate) fn request_repaint(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(hwnd, None, false);
    }
}

/// 标记脏区并立即同步执行 `WM_PAINT`，保证窗口尺寸变更与 Direct2D 画面同拍呈现。
pub(crate) fn repaint_now(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(hwnd, None, false);
        let _ = UpdateWindow(hwnd);
    }
}
