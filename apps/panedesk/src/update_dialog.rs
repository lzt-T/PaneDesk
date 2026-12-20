use crate::renderer::GraphicsContext;
use crate::update_dialog_draw::draw_dialog;
use crate::update_dialog_layout::{
    compute_dialog_size, compute_layout, hit_test_button, DialogButtonKind, DialogFonts,
    DialogInteraction, DialogLayout, DialogMode,
};
use panedesk_win32::display::{monitor_rect_and_dpi_at, window_dpi};
use panedesk_win32::shell_items::extract_file_icon;
use std::cell::RefCell;
use std::mem::size_of;
use std::rc::Rc;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1HwndRenderTarget, ID2D1StrokeStyle, D2D1_BITMAP_PROPERTIES,
    D2D1_CAP_STYLE_ROUND, D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_STROKE_STYLE_PROPERTIES,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, InvalidateRect, ScreenToClient, HBRUSH, PAINTSTRUCT,
};
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos,
    GetWindowLongPtrW, KillTimer, LoadCursorW, PostMessageW, RegisterClassExW, SetCursor,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWLP_USERDATA,
    HTCAPTION, HTCLIENT, IDC_ARROW, IDC_HAND, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SW_SHOW,
    WM_APP, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_PAINT, WM_SETCURSOR, WM_SIZE,
    WM_TIMER, WNDCLASSEXW, WS_CLIPCHILDREN, WS_EX_APPWINDOW, WS_POPUP,
};

const UPDATE_DIALOG_CLASS: PCWSTR = w!("PaneDeskUpdateDialogClass");
const TIMER_PROGRESS_ANIM: usize = 1;
const PROGRESS_ANIM_INTERVAL_MS: u32 = 16;

/// 更新弹窗回传给宿主窗口的异步动作消息。
pub const WM_APP_UPDATE_DIALOG_ACTION: u32 = WM_APP + 13;
pub const DIALOG_ACTION_START_UPDATE: usize = 1;
pub const DIALOG_ACTION_CANCEL_DOWNLOAD: usize = 2;
pub const DIALOG_ACTION_RETRY_CHECK: usize = 3;
pub const DIALOG_ACTION_CLOSED: usize = 4;

/// 基于 Direct2D + DWM 自绘的现代暗色更新弹窗实例。
pub struct UpdateDialog {
    hwnd: HWND,
    host_hwnd: HWND,
    gfx: GraphicsContextRef,
    target: Option<ID2D1HwndRenderTarget>,
    fonts: Option<DialogFonts>,
    app_icon: Option<ID2D1Bitmap>,
    icon_attempted: bool,
    round_stroke: Option<ID2D1StrokeStyle>,
    dpi: u32,
    mode: DialogMode,
    layout: DialogLayout,
    hovered: Option<DialogButtonKind>,
    pressed: Option<DialogButtonKind>,
    scroll_y: f32,
    tracking_leave: bool,
    timer_active: bool,
}

#[derive(Clone)]
struct GraphicsContextRef {
    d2d: windows::Win32::Graphics::Direct2D::ID2D1Factory,
    dwrite: windows::Win32::Graphics::DirectWrite::IDWriteFactory,
}

impl From<&GraphicsContext> for GraphicsContextRef {
    fn from(ctx: &GraphicsContext) -> Self {
        Self {
            d2d: ctx.d2d.clone(),
            dwrite: ctx.dwrite.clone(),
        }
    }
}

/// 注册自绘更新弹窗窗口类。
pub fn register_update_dialog_class(hinstance: HINSTANCE) {
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(update_dialog_wnd_proc),
        hInstance: hinstance,
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
        hbrBackground: HBRUSH(std::ptr::null_mut()),
        lpszClassName: UPDATE_DIALOG_CLASS,
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassExW(&wc);
    }
}

impl UpdateDialog {
    /// 创建并居中显示更新弹窗（初始置于鼠标所在显示器工作区中心）。
    pub fn show(
        hinstance: HINSTANCE,
        host_hwnd: HWND,
        gfx: &GraphicsContext,
        mode: DialogMode,
    ) -> Option<Rc<RefCell<Self>>> {
        let mut cursor = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut cursor);
        }
        let (work, dpi) = monitor_rect_and_dpi_at(cursor.x, cursor.y);
        let fonts = DialogFonts::new(&gfx.dwrite, dpi).ok()?;
        let (w, h) = compute_dialog_size(&gfx.dwrite, &fonts, &mode, dpi);
        let x = work.x + (work.width - w) / 2;
        let y = work.y + (work.height - h) / 2;

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_APPWINDOW,
                UPDATE_DIALOG_CLASS,
                w!("PaneDesk 更新"),
                WS_POPUP | WS_CLIPCHILDREN,
                x.max(work.x),
                y.max(work.y),
                w,
                h,
                None,
                None,
                hinstance,
                None,
            )
            .ok()?
        };

        apply_window_chrome(hwnd);
        let round_stroke = unsafe {
            let props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                ..Default::default()
            };
            gfx.d2d.CreateStrokeStyle(&props, None).ok()
        };
        let layout = compute_layout(&gfx.dwrite, &fonts, &mode, w as f32, h as f32, dpi);

        let dialog = Rc::new(RefCell::new(Self {
            hwnd,
            host_hwnd,
            gfx: GraphicsContextRef::from(gfx),
            target: None,
            fonts: Some(fonts),
            app_icon: None,
            icon_attempted: false,
            round_stroke,
            dpi,
            mode,
            layout,
            hovered: None,
            pressed: None,
            scroll_y: 0.0,
            tracking_leave: false,
            timer_active: false,
        }));

        let raw = Rc::into_raw(dialog.clone()) as isize;
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw);
        }
        dialog.borrow_mut().sync_progress_timer();
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = InvalidateRect(hwnd, None, false);
        }
        Some(dialog)
    }

    /// 原地切换弹窗展示模式并按内容自适应调整窗口高度。
    pub fn set_mode(&mut self, mode: DialogMode) {
        self.mode = mode;
        self.hovered = None;
        self.pressed = None;
        self.scroll_y = 0.0;
        self.resize_to_mode();
        self.sync_progress_timer();
        self.request_repaint();
    }

    /// 更新下载字节进度（由平滑动画定时器追赶显示）。
    pub fn update_progress(&mut self, downloaded: u64, total: Option<u64>) {
        if let DialogMode::Downloading {
            downloaded: cur_dl,
            total: cur_total,
            ..
        } = &mut self.mode
        {
            *cur_dl = downloaded;
            *cur_total = total;
            self.request_repaint();
        }
    }

    /// 将下载弹窗切换为校验与启动阶段。
    pub fn set_verifying(&mut self) {
        if let DialogMode::Downloading {
            verifying,
            visual_ratio,
            ..
        } = &mut self.mode
        {
            *verifying = true;
            *visual_ratio = 1.0;
            self.recompute_layout();
            self.sync_progress_timer();
            self.request_repaint();
        }
    }

    /// 激活并置前显示弹窗。
    pub fn bring_to_front(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    /// 返回底层窗口句柄，便于调用方在释放借用后执行 `DestroyWindow`。
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    fn request_repaint(&self) {
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    fn post_action(&self, action: usize) {
        unsafe {
            let _ = PostMessageW(self.host_hwnd, WM_APP_UPDATE_DIALOG_ACTION, WPARAM(action), LPARAM(0));
        }
    }

    fn resize_to_mode(&mut self) {
        let Some(ref fonts) = self.fonts else {
            return;
        };
        let (w, h) = compute_dialog_size(&self.gfx.dwrite, fonts, &self.mode, self.dpi);
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                0,
                0,
                w,
                h,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        self.layout = compute_layout(&self.gfx.dwrite, fonts, &self.mode, w as f32, h as f32, self.dpi);
        self.scroll_y = self.scroll_y.clamp(0.0, self.layout.max_scroll);
    }

    fn recompute_layout(&mut self) {
        let (cw, ch) = client_size(self.hwnd);
        if cw == 0 || ch == 0 {
            return;
        }
        if let Some(ref fonts) = self.fonts {
            self.layout = compute_layout(
                &self.gfx.dwrite,
                fonts,
                &self.mode,
                cw as f32,
                ch as f32,
                self.dpi,
            );
            self.scroll_y = self.scroll_y.clamp(0.0, self.layout.max_scroll);
        }
    }

    fn sync_progress_timer(&mut self) {
        let should_run = matches!(self.mode, DialogMode::Downloading { verifying: false, .. });
        if should_run && !self.timer_active {
            unsafe {
                let _ = SetTimer(self.hwnd, TIMER_PROGRESS_ANIM, PROGRESS_ANIM_INTERVAL_MS, None);
            }
            self.timer_active = true;
        } else if !should_run && self.timer_active {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_PROGRESS_ANIM);
            }
            self.timer_active = false;
        }
    }

    fn tick_animation(&mut self) {
        let DialogMode::Downloading {
            downloaded,
            total,
            visual_ratio,
            indeterminate_phase,
            verifying: false,
            ..
        } = &mut self.mode
        else {
            self.sync_progress_timer();
            return;
        };

        if let Some(total_bytes) = *total {
            let target = (*downloaded as f32 / total_bytes.max(1) as f32).clamp(0.0, 1.0);
            let diff = target - *visual_ratio;
            if diff.abs() > 0.001 {
                *visual_ratio += diff * 0.22;
                self.request_repaint();
            } else if (*visual_ratio - target).abs() > f32::EPSILON {
                *visual_ratio = target;
                self.request_repaint();
            }
        } else {
            *indeterminate_phase += 0.09;
            self.request_repaint();
        }
    }

    fn ensure_target(&mut self, cw: u32, ch: u32) -> windows::core::Result<()> {
        if self.target.is_some() {
            return Ok(());
        }
        let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd: self.hwnd,
            pixelSize: D2D_SIZE_U {
                width: cw.max(1),
                height: ch.max(1),
            },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let target = unsafe { self.gfx.d2d.CreateHwndRenderTarget(&rt_props, &hwnd_props)? };
        unsafe {
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        }
        self.target = Some(target);
        Ok(())
    }

    fn ensure_app_icon(&mut self) {
        if self.icon_attempted {
            return;
        }
        self.icon_attempted = true;
        let Some(ref target) = self.target else {
            return;
        };
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let Some(icon) = extract_file_icon(&exe.to_string_lossy(), 64) else {
            return;
        };
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let size = D2D_SIZE_U {
            width: icon.width,
            height: icon.height,
        };
        let bitmap = unsafe {
            target.CreateBitmap(
                size,
                Some(icon.bgra_premultiplied.as_ptr().cast()),
                icon.width * 4,
                &props,
            )
        };
        self.app_icon = bitmap.ok();
    }

    fn render(&mut self) {
        let (cw, ch) = client_size(self.hwnd);
        if cw == 0 || ch == 0 {
            return;
        }
        if self.ensure_target(cw, ch).is_err() {
            return;
        }
        if self.fonts.is_none() {
            let current_dpi = window_dpi(self.hwnd);
            self.dpi = current_dpi;
            self.fonts = DialogFonts::new(&self.gfx.dwrite, current_dpi).ok();
        }
        self.ensure_app_icon();
        self.recompute_layout();

        let Some(target) = self.target.clone() else {
            return;
        };
        let Some(ref fonts) = self.fonts else {
            return;
        };
        let interaction = DialogInteraction {
            hovered: self.hovered,
            pressed: self.pressed,
            scroll_y: self.scroll_y,
        };
        let draw_res = unsafe {
            target.BeginDraw();
            draw_dialog(
                &target,
                &self.gfx.dwrite,
                fonts,
                self.app_icon.as_ref(),
                self.round_stroke.as_ref(),
                cw as f32,
                ch as f32,
                self.dpi,
                &self.mode,
                interaction,
                &self.layout,
            );
            target.EndDraw(None, None)
        };
        if draw_res.is_err() {
            self.target = None;
            self.app_icon = None;
            self.icon_attempted = false;
        }
    }

    fn handle_button_click(&mut self, btn: DialogButtonKind) -> bool {
        match btn {
            DialogButtonKind::Close => true,
            DialogButtonKind::Secondary => match self.mode {
                DialogMode::Downloading { .. } => {
                    self.post_action(DIALOG_ACTION_CANCEL_DOWNLOAD);
                    false
                }
                _ => true,
            },
            DialogButtonKind::Primary => match self.mode {
                DialogMode::UpdateAvailable { .. } => {
                    self.post_action(DIALOG_ACTION_START_UPDATE);
                    false
                }
                DialogMode::Warn { retry_check: true, .. } => {
                    self.post_action(DIALOG_ACTION_RETRY_CHECK);
                    false
                }
                _ => true,
            },
        }
    }
}

fn apply_window_chrome(hwnd: HWND) {
    unsafe {
        // 1px 边距确保无边框 WS_POPUP 保留 Win11 原生柔和阴影
        let margins = MARGINS {
            cxLeftWidth: 1,
            cxRightWidth: 1,
            cyTopHeight: 1,
            cyBottomHeight: 1,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const i32).cast(),
            size_of::<i32>() as u32,
        );
        let corner = DWMWCP_ROUND.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const i32).cast(),
            size_of::<i32>() as u32,
        );
    }
}

unsafe extern "system" fn update_dialog_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<UpdateDialog>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let dlg_ref = &*ptr;

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            if let Ok(mut dlg) = dlg_ref.try_borrow_mut() {
                dlg.render();
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_SIZE => {
            let (cw, ch) = client_size(hwnd);
            if let Ok(mut dlg) = dlg_ref.try_borrow_mut() {
                if let Some(ref target) = dlg.target {
                    let _ = target.Resize(&D2D_SIZE_U {
                        width: cw.max(1),
                        height: ch.max(1),
                    });
                }
                dlg.recompute_layout();
                dlg.request_repaint();
            }
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let mut pt = POINT {
                x: loword_i16(lparam.0) as i32,
                y: hiword_i16(lparam.0) as i32,
            };
            let _ = ScreenToClient(hwnd, &mut pt);
            let is_drag = dlg_ref
                .try_borrow()
                .map(|dlg| {
                    let hit = hit_test_button(&dlg.layout, pt.x as f32, pt.y as f32);
                    hit.is_none() && (pt.y as f32) < dlg.layout.drag_area_bottom
                })
                .unwrap_or(false);
            if is_drag {
                LRESULT(HTCAPTION as isize)
            } else {
                LRESULT(HTCLIENT as isize)
            }
        }
        WM_SETCURSOR => {
            let on_btn = dlg_ref
                .try_borrow()
                .map(|dlg| dlg.hovered.is_some())
                .unwrap_or(false);
            let cursor_id = if on_btn { IDC_HAND } else { IDC_ARROW };
            if let Ok(cursor) = LoadCursorW(None, cursor_id) {
                SetCursor(cursor);
            }
            LRESULT(1)
        }
        WM_MOUSEMOVE => {
            let x = loword_i16(lparam.0) as f32;
            let y = hiword_i16(lparam.0) as f32;
            if let Ok(mut dlg) = dlg_ref.try_borrow_mut() {
                if !dlg.tracking_leave {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    dlg.tracking_leave = true;
                }
                let next_hover = hit_test_button(&dlg.layout, x, y);
                if next_hover != dlg.hovered {
                    dlg.hovered = next_hover;
                    dlg.request_repaint();
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if let Ok(mut dlg) = dlg_ref.try_borrow_mut() {
                dlg.tracking_leave = false;
                if dlg.hovered.take().is_some() {
                    dlg.request_repaint();
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = loword_i16(lparam.0) as f32;
            let y = hiword_i16(lparam.0) as f32;
            if let Ok(mut dlg) = dlg_ref.try_borrow_mut() {
                let hit = hit_test_button(&dlg.layout, x, y);
                dlg.pressed = hit;
                if hit.is_some() {
                    let _ = SetCapture(hwnd);
                    dlg.request_repaint();
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = loword_i16(lparam.0) as f32;
            let y = hiword_i16(lparam.0) as f32;
            let _ = ReleaseCapture();
            let should_close = dlg_ref
                .try_borrow_mut()
                .ok()
                .and_then(|mut dlg| {
                    let pressed = dlg.pressed.take()?;
                    let hit = hit_test_button(&dlg.layout, x, y);
                    dlg.request_repaint();
                    if hit == Some(pressed) {
                        Some(dlg.handle_button_click(pressed))
                    } else {
                        None
                    }
                })
                .unwrap_or(false);
            if should_close {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = hiword_i16(wparam.0 as isize) as f32;
            if let Ok(mut dlg) = dlg_ref.try_borrow_mut() {
                if dlg.layout.max_scroll > 0.5 {
                    let step = -delta * 0.35;
                    let next = (dlg.scroll_y + step).clamp(0.0, dlg.layout.max_scroll);
                    if (next - dlg.scroll_y).abs() > 0.1 {
                        dlg.scroll_y = next;
                        dlg.request_repaint();
                    }
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let should_close = match wparam.0 as u16 {
                k if k == VK_ESCAPE.0 => true,
                k if k == VK_RETURN.0 => dlg_ref
                    .try_borrow_mut()
                    .ok()
                    .map(|mut dlg| {
                        if matches!(dlg.mode, DialogMode::Downloading { .. }) {
                            false
                        } else {
                            dlg.handle_button_click(DialogButtonKind::Primary)
                        }
                    })
                    .unwrap_or(false),
                _ => false,
            };
            if should_close {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = hiword_i16(wparam.0 as isize).max(96) as u32;
            let suggested = &*(lparam.0 as *const RECT);
            if let Ok(mut dlg) = dlg_ref.try_borrow_mut() {
                dlg.dpi = new_dpi;
                dlg.fonts = DialogFonts::new(&dlg.gfx.dwrite, new_dpi).ok();
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                dlg.resize_to_mode();
                dlg.request_repaint();
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_PROGRESS_ANIM {
                if let Ok(mut dlg) = dlg_ref.try_borrow_mut() {
                    dlg.tick_animation();
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let host = dlg_ref.try_borrow().ok().map(|d| d.host_hwnd);
            let _ = KillTimer(hwnd, TIMER_PROGRESS_ANIM);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let _ = Rc::from_raw(ptr);
            if let Some(host_hwnd) = host {
                let _ = PostMessageW(
                    host_hwnd,
                    WM_APP_UPDATE_DIALOG_ACTION,
                    WPARAM(DIALOG_ACTION_CLOSED),
                    LPARAM(hwnd.0 as isize),
                );
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn client_size(hwnd: HWND) -> (u32, u32) {
    let mut rc = RECT::default();
    unsafe {
        if GetClientRect(hwnd, &mut rc).is_ok() {
            return (
                (rc.right - rc.left).max(0) as u32,
                (rc.bottom - rc.top).max(0) as u32,
            );
        }
    }
    (0, 0)
}

fn loword_i16(val: isize) -> i16 {
    (val & 0xFFFF) as u16 as i16
}

fn hiword_i16(val: isize) -> i16 {
    ((val >> 16) & 0xFFFF) as u16 as i16
}
