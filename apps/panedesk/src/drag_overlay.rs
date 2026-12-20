use crate::drag_overlay_draw::{draw_ghost_icon, overlay_canvas_size, BASE_OVERLAY_PAD};
use crate::renderer::GraphicsContext;
use panedesk_core::layout::{dpi_scale, icon_cell_preset};
use panedesk_core::model::{FenceRect, IconSize};
use panedesk_win32::display::monitor_rect_and_dpi_at;
use panedesk_win32::shell_items::IconImage;
use std::mem::size_of;
use std::ptr::null_mut;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DCRenderTarget, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_RENDER_TARGET_USAGE_GDI_COMPATIBLE, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassExW, SetWindowPos, ShowWindow,
    UpdateLayeredWindow, HTTRANSPARENT, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOSIZE, SW_HIDE,
    SW_SHOWNOACTIVATE, ULW_ALPHA, WM_ERASEBKGND, WM_NCHITTEST, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const DRAG_OVERLAY_CLASS: PCWSTR = w!("PaneDeskDragOverlayClass");

/// 拖拽浮层显示的内容快照（图标、名称、图标档位与相对单元格抓取比例）。
pub struct DragOverlayContent {
    pub display_name: String,
    pub icon: Option<IconImage>,
    pub icon_size: IconSize,
    pub grab_rx: f32,
    pub grab_ry: f32,
}

/// 注册拖拽预览浮层窗口类（透明鼠标穿透、不抢焦点、置顶）。
pub fn register_drag_overlay_class(hinstance: HINSTANCE) {
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(drag_overlay_wnd_proc),
        hInstance: hinstance,
        lpszClassName: DRAG_OVERLAY_CLASS,
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassExW(&wc);
    }
}

unsafe extern "system" fn drag_overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_ERASEBKGND => LRESULT(1),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 跟随鼠标抓取点的无边框半透明真实桌面图标浮层。
pub struct DragOverlay {
    hinstance: HINSTANCE,
    hwnd: Option<HWND>,
    content: Option<DragOverlayContent>,
    visible: bool,
    last_dpi: u32,
    last_valid: bool,
    last_size: (i32, i32),
}

impl DragOverlay {
    /// 创建尚未分配 HWND 的浮层控制器（首次拖拽时按需创建）。
    pub fn new(hinstance: HINSTANCE) -> Self {
        Self {
            hinstance,
            hwnd: None,
            content: None,
            visible: false,
            last_dpi: 0,
            last_valid: true,
            last_size: (0, 0),
        }
    }

    /// 启动浮层显示并按抓取点锚定在鼠标下方。
    pub fn show(
        &mut self,
        gfx: &GraphicsContext,
        content: DragOverlayContent,
        screen_x: i32,
        screen_y: i32,
        valid: bool,
    ) {
        self.content = Some(content);
        self.last_dpi = 0;
        self.visible = false;
        self.update(gfx, screen_x, screen_y, valid);
    }

    /// 跟随鼠标移动；仅当 DPI 或合法状态变化时重绘 DIB，日常移动零重绘。
    pub fn update(
        &mut self,
        gfx: &GraphicsContext,
        screen_x: i32,
        screen_y: i32,
        valid: bool,
    ) {
        let Some(hwnd) = self.ensure_hwnd() else {
            return;
        };
        let (work_area, dpi) = monitor_rect_and_dpi_at(screen_x, screen_y);
        let need_redraw = self.last_valid != valid || self.last_dpi != dpi || !self.visible;

        if need_redraw {
            if let Some((w, h)) = self.render_layered(gfx, hwnd, dpi, valid) {
                self.last_size = (w, h);
                self.last_dpi = dpi;
                self.last_valid = valid;
                self.visible = true;
            }
        }

        let (grab_rx, grab_ry, icon_size) = self
            .content
            .as_ref()
            .map(|c| (c.grab_rx, c.grab_ry, c.icon_size))
            .unwrap_or((0.5, 0.4, IconSize::default()));
        let (win_x, win_y) = compute_overlay_origin(
            screen_x,
            screen_y,
            self.last_size.0,
            self.last_size.1,
            grab_rx,
            grab_ry,
            dpi,
            icon_size,
            work_area,
        );
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                win_x,
                win_y,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }

    /// 隐藏浮层并释放当前拖拽图标数据。
    pub fn hide(&mut self) {
        self.visible = false;
        self.content = None;
        self.last_dpi = 0;
        if let Some(hwnd) = self.hwnd {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    /// 销毁底层浮层窗口。
    pub fn destroy(&mut self) {
        self.hide();
        if let Some(hwnd) = self.hwnd.take() {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
    }

    fn ensure_hwnd(&mut self) -> Option<HWND> {
        if let Some(hwnd) = self.hwnd {
            return Some(hwnd);
        }
        let ex_style = WS_EX_LAYERED
            | WS_EX_TRANSPARENT
            | WS_EX_NOACTIVATE
            | WS_EX_TOOLWINDOW
            | WS_EX_TOPMOST;
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                DRAG_OVERLAY_CLASS,
                w!(""),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                self.hinstance,
                None,
            )
            .ok()?
        };
        self.hwnd = Some(hwnd);
        Some(hwnd)
    }

    fn render_layered(
        &self,
        gfx: &GraphicsContext,
        hwnd: HWND,
        dpi: u32,
        valid: bool,
    ) -> Option<(i32, i32)> {
        let content = self.content.as_ref()?;
        let scale = dpi_scale(dpi);
        let (width, height) = overlay_canvas_size(scale, content.icon_size);

        unsafe {
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = null_mut();
            let hbitmap = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            let mem_dc = CreateCompatibleDC(None);
            if mem_dc.is_invalid() {
                let _ = DeleteObject(hbitmap);
                return None;
            }
            let old_obj = SelectObject(mem_dc, hbitmap);

            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_GDI_COMPATIBLE,
                ..Default::default()
            };
            let target_res: windows::core::Result<ID2D1DCRenderTarget> =
                gfx.d2d.CreateDCRenderTarget(&rt_props);
            let drawn = if let Ok(target) = target_res {
                let bind_rc = RECT {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                };
                if target.BindDC(mem_dc, &bind_rc).is_ok() {
                    // 透明预乘表面使用灰度抗锯齿，防止 ClearType 产生暗边
                    target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                    target.BeginDraw();
                    target.Clear(Some(&D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.0,
                    }));
                    draw_ghost_icon(&target, gfx, content, valid, scale);
                    target.EndDraw(None, None).is_ok()
                } else {
                    false
                }
            } else {
                false
            };

            let updated = if drawn {
                let pt_src = POINT { x: 0, y: 0 };
                let size = SIZE {
                    cx: width,
                    cy: height,
                };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                UpdateLayeredWindow(
                    hwnd,
                    None,
                    None,
                    Some(&size),
                    mem_dc,
                    Some(&pt_src),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                )
                .is_ok()
            } else {
                false
            };

            let _ = SelectObject(mem_dc, old_obj);
            let _ = DeleteDC(mem_dc);
            let _ = DeleteObject(hbitmap);
            updated.then_some((width, height))
        }
    }
}

/// 按点击抓取点直接将半透明图标锚定在光标下方，绝不左右翻边甩飞。
#[allow(clippy::too_many_arguments)]
fn compute_overlay_origin(
    screen_x: i32,
    screen_y: i32,
    overlay_w: i32,
    overlay_h: i32,
    grab_rx: f32,
    grab_ry: f32,
    dpi: u32,
    icon_size: IconSize,
    work_area: FenceRect,
) -> (i32, i32) {
    let preset = icon_cell_preset(icon_size);
    let scale = dpi_scale(dpi);
    let pad = (BASE_OVERLAY_PAD * scale).round() as i32;
    let cell_w = preset.cell_width * scale;
    let cell_h = preset.cell_height * scale;
    let x = screen_x - (grab_rx * cell_w).round() as i32 - pad;
    let y = screen_y - (grab_ry * cell_h).round() as i32 - pad;
    let max_x = (work_area.right() - overlay_w).max(work_area.x);
    let max_y = (work_area.bottom() - overlay_h).max(work_area.y);
    (x.clamp(work_area.x, max_x), y.clamp(work_area.y, max_y))
}
