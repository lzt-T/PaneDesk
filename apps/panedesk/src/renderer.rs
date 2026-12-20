use crate::renderer_draw::{
    draw_border, draw_divider, draw_empty_state, draw_items, draw_scrollbar, draw_title_bar,
    RenderState,
};
use panedesk_core::layout::{compute_grid_metrics, dpi_scale, item_rect_at};
use panedesk_core::model::DesktopEntry;
use panedesk_win32::shell_items::IconImage;
use std::collections::{HashMap, HashSet};
use windows::core::w;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1StrokeStyle,
    D2D1_BITMAP_PROPERTIES, D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_CUSTOM,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

/// 进程共享的 Direct2D 与 DirectWrite 工厂。
pub struct GraphicsContext {
    pub d2d: ID2D1Factory,
    pub dwrite: IDWriteFactory,
    /// 共享圆头虚线画笔样式，用于拖拽占位槽位。
    pub dashed_stroke: Option<ID2D1StrokeStyle>,
}

impl GraphicsContext {
    /// 创建共享的 Direct2D 与 DirectWrite 工厂实例。
    pub fn new() -> windows::core::Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                dashStyle: D2D1_DASH_STYLE_CUSTOM,
                ..Default::default()
            };
            let dashed_stroke = d2d.CreateStrokeStyle(&props, Some(&[4.0, 3.0])).ok();
            Ok(Self {
                d2d,
                dwrite,
                dashed_stroke,
            })
        }
    }
}

/// 单个盒子窗口的 Direct2D 渲染器与图标缓存。
pub struct FenceRenderer {
    target: Option<ID2D1HwndRenderTarget>,
    title_format: Option<IDWriteTextFormat>,
    label_format: Option<IDWriteTextFormat>,
    empty_format: Option<IDWriteTextFormat>,
    cached_dpi: u32,
    icons: HashMap<String, ID2D1Bitmap>,
    pending_uploads: Vec<(String, IconImage)>,
}

impl FenceRenderer {
    /// 创建未绑定渲染目标的渲染器（首帧或尺寸变化时自动初始化）。
    pub fn new() -> Self {
        Self {
            target: None,
            title_format: None,
            label_format: None,
            empty_format: None,
            cached_dpi: 0,
            icons: HashMap::new(),
            pending_uploads: Vec::new(),
        }
    }

    /// 刷新目录后清理已移除条目的图标缓存，避免常驻内存缓慢增长。
    pub fn prune_icons(&mut self, entries: &[DesktopEntry]) {
        let valid: HashSet<&str> = entries.iter().map(|e| e.full_path.as_str()).collect();
        self.icons.retain(|k, _| valid.contains(k.as_str()));
        self.pending_uploads
            .retain(|(k, _)| valid.contains(k.as_str()));
    }

    /// 清空已缓存图标与待上传队列（切换图标档位后触发按新尺寸重新提取）。
    pub fn clear_icons(&mut self) {
        self.icons.clear();
        self.pending_uploads.clear();
    }

    /// 当 DPI 改变时清空图标与字体，下一帧按新 DPI 重建。
    pub fn invalidate_dpi(&mut self) {
        self.icons.clear();
        self.pending_uploads.clear();
        self.title_format = None;
        self.label_format = None;
        self.empty_format = None;
        self.cached_dpi = 0;
    }

    /// 将后台线程提取完毕的图标入队，等待下一帧上传至 Direct2D 位图。
    pub fn enqueue_icon(&mut self, path: String, icon: IconImage) {
        self.pending_uploads.push((path, icon));
    }

    /// 调整渲染目标尺寸以匹配客户区。
    pub fn resize(&mut self, width: u32, height: u32) {
        if let Some(ref target) = self.target {
            let size = D2D_SIZE_U {
                width: width.max(1),
                height: height.max(1),
            };
            unsafe {
                let _ = target.Resize(&size);
            }
        }
    }

    /// 绘制盒子当前帧，若遇到显卡重置（`D2DERR_RECREATE_TARGET`）则自动丢弃并重建目标。
    pub fn render(
        &mut self,
        ctx: &GraphicsContext,
        hwnd: HWND,
        state: &RenderState<'_>,
    ) -> windows::core::Result<()> {
        let (cw, ch) = client_size(hwnd);
        if cw == 0 || ch == 0 {
            return Ok(());
        }

        if self.target.is_none() {
            self.create_target(ctx, hwnd, cw, ch)?;
        }
        if self.cached_dpi != state.dpi || self.title_format.is_none() {
            self.create_text_formats(ctx, state.dpi)?;
        }

        // 消费后台线程已就绪的图标纹理，render 内部不做任何 Shell/COM IO
        let metrics = compute_grid_metrics(cw as f32, ch as f32, state.dpi, state.icon_size);
        self.flush_pending_uploads();

        let Some(target) = self.target.clone() else {
            return Ok(());
        };
        let Some(title_fmt) = self.title_format.clone() else {
            return Ok(());
        };
        let Some(label_fmt) = self.label_format.clone() else {
            return Ok(());
        };
        let Some(empty_fmt) = self.empty_format.clone() else {
            return Ok(());
        };

        let draw_res = unsafe {
            target.BeginDraw();
            target.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            let width = cw as f32;
            let height = ch as f32;
            let highlighted = state.drop_visual.map(|v| v.highlight_fence).unwrap_or(false);
            draw_border(&target, width, height, metrics.scale, highlighted);
            draw_title_bar(&target, &title_fmt, &label_fmt, width, state, &metrics);

            if state.content_alpha > 0.01 && height > metrics.title_height + 6.0 * metrics.scale {
                draw_divider(&target, width, metrics.title_height, state.content_alpha);
                let has_drop_slot = state.drop_visual.and_then(|v| v.target_slot).is_some();
                if state.entries.is_empty() && !has_drop_slot {
                    draw_empty_state(
                        &target,
                        &empty_fmt,
                        width,
                        height,
                        state.expanded_height,
                        &metrics,
                        highlighted,
                        state.content_alpha,
                    );
                } else {
                    draw_items(
                        &target,
                        &label_fmt,
                        ctx.dashed_stroke.as_ref(),
                        &self.icons,
                        width,
                        height,
                        state,
                        &metrics,
                    );
                    let scrollbar_metrics = compute_grid_metrics(
                        width,
                        state.expanded_height.max(height),
                        state.dpi,
                        state.icon_size,
                    );
                    draw_scrollbar(
                        &target,
                        width,
                        height,
                        &scrollbar_metrics,
                        state.entries.len(),
                        state.scroll_y,
                        state.content_alpha,
                    );
                }
            }

            target.EndDraw(None, None)
        };

        if draw_res.is_err() {
            self.target = None;
            self.icons.clear();
        }
        Ok(())
    }

    fn create_target(
        &mut self,
        ctx: &GraphicsContext,
        hwnd: HWND,
        width: u32,
        height: u32,
    ) -> windows::core::Result<()> {
        let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            // 直接按物理像素坐标绘制，由布局逻辑统一处理 PerMonitorV2 DPI
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U { width, height },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let target = unsafe { ctx.d2d.CreateHwndRenderTarget(&rt_props, &hwnd_props)? };
        unsafe {
            // 透明预乘 Alpha 表面必须使用 GRAYSCALE 抗锯齿，避免 ClearType 导致文字 alpha 异常
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        }
        self.target = Some(target);
        Ok(())
    }

    fn create_text_formats(
        &mut self,
        ctx: &GraphicsContext,
        dpi: u32,
    ) -> windows::core::Result<()> {
        let scale = dpi_scale(dpi);
        let family = w!("Microsoft YaHei UI");
        let locale = w!("zh-CN");
        unsafe {
            let trim = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };

            let title_fmt = ctx.dwrite.CreateTextFormat(
                family,
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                13.5 * scale,
                locale,
            )?;
            title_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
            title_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            let ellipsis = ctx.dwrite.CreateEllipsisTrimmingSign(&title_fmt)?;
            title_fmt.SetTrimming(&trim, &ellipsis)?;

            let label_fmt = ctx.dwrite.CreateTextFormat(
                family,
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                12.0 * scale,
                locale,
            )?;
            label_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            label_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
            label_fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            let label_ellipsis = ctx.dwrite.CreateEllipsisTrimmingSign(&label_fmt)?;
            label_fmt.SetTrimming(&trim, &label_ellipsis)?;

            let empty_fmt = ctx.dwrite.CreateTextFormat(
                family,
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                12.5 * scale,
                locale,
            )?;
            empty_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            empty_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;

            self.title_format = Some(title_fmt);
            self.label_format = Some(label_fmt);
            self.empty_format = Some(empty_fmt);
            self.cached_dpi = dpi;
        }
        Ok(())
    }

    /// 纯计算收集可见区附近尚未缓存图标的条目，交由后台 `IconLoader` 异步提取。
    pub fn collect_missing_visible_icons(
        &self,
        cw: f32,
        ch: f32,
        state: &RenderState<'_>,
    ) -> Vec<(String, i32)> {
        if state.collapsed || cw <= 0.0 || ch <= 0.0 {
            return Vec::new();
        }
        let metrics = compute_grid_metrics(cw, ch, state.dpi, state.icon_size);
        let target_px = (metrics.icon_size.round() as i32).clamp(32, 128);
        let mut missing = Vec::new();
        for (index, entry) in state.entries.iter().enumerate() {
            if self.icons.contains_key(&entry.full_path) {
                continue;
            }
            let cell = item_rect_at(&metrics, index, state.scroll_y);
            if cell.bottom < metrics.title_height - metrics.cell_height
                || cell.top > metrics.title_height + metrics.content_height + metrics.cell_height
            {
                continue;
            }
            missing.push((entry.full_path.clone(), target_px));
        }
        missing
    }

    fn flush_pending_uploads(&mut self) {
        let Some(ref target) = self.target else {
            return;
        };
        if self.pending_uploads.is_empty() {
            return;
        }
        let uploads = std::mem::take(&mut self.pending_uploads);
        for (path, icon) in uploads {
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
            let pitch = icon.width * 4;
            if let Ok(bitmap) = unsafe {
                target.CreateBitmap(
                    size,
                    Some(icon.bgra_premultiplied.as_ptr().cast()),
                    pitch,
                    &props,
                )
            } {
                self.icons.insert(path, bitmap);
            }
        }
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
