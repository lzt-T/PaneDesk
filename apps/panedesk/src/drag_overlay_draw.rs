use crate::drag_overlay::DragOverlayContent;
use crate::renderer::GraphicsContext;
use panedesk_core::layout::{aspect_fit_rect, icon_cell_preset, RectF};
use panedesk_core::model::IconSize;
use windows::core::w;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DCRenderTarget, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

/// 拖拽浮层外围透明阴影留白（96 DPI 基准像素）。
pub(crate) const BASE_OVERLAY_PAD: f32 = 10.0;

/// 计算指定 DPI 与图标档位下半透明图标浮层的画布像素尺寸。
pub(crate) fn overlay_canvas_size(scale: f32, icon_size: IconSize) -> (i32, i32) {
    let preset = icon_cell_preset(icon_size);
    let pad = BASE_OVERLAY_PAD * scale;
    let w = (preset.cell_width * scale + pad * 2.0).ceil() as i32;
    let h = (preset.cell_height * scale + pad * 2.0).ceil() as i32;
    (w, h)
}

/// 在已绑定的 DC 渲染目标上绘制无边框的半透明真实桌面图标与名称。
pub(crate) unsafe fn draw_ghost_icon(
    target: &ID2D1DCRenderTarget,
    gfx: &GraphicsContext,
    content: &DragOverlayContent,
    valid: bool,
    scale: f32,
) {
    let preset = icon_cell_preset(content.icon_size);
    let pad = BASE_OVERLAY_PAD * scale;
    let cell_w = preset.cell_width * scale;
    let cell_h = preset.cell_height * scale;
    // 浮层图标略微放大 2px，保留拖拽脱离网格的浮起感
    let icon_size = (preset.icon_size + 2.0) * scale;
    let icon_opacity = if valid { 0.88 } else { 0.52 };
    let text_alpha = if valid { 0.92 } else { 0.58 };
    let shadow_alpha = if valid { 0.22 } else { 0.12 };

    let icon_left = pad + (cell_w - icon_size) * 0.5;
    let icon_top = pad + 7.0 * scale;
    let icon_bounds = RectF {
        left: icon_left,
        top: icon_top,
        right: icon_left + icon_size,
        bottom: icon_top + icon_size,
    };
    let draw_bounds = match content.icon {
        Some(ref icon) => aspect_fit_rect(icon_bounds, icon.width as f32, icon.height as f32),
        None => icon_bounds,
    };
    let draw_rect = rect_f(
        draw_bounds.left,
        draw_bounds.top,
        draw_bounds.right,
        draw_bounds.bottom,
    );

    // 轻盈的浮空软阴影，让图标看起来像真正脱离桌面网格
    if let Ok(sh) = target.CreateSolidColorBrush(&rgba(0.0, 0.0, 0.0, shadow_alpha), None) {
        let rr = D2D1_ROUNDED_RECT {
            rect: rect_f(
                draw_rect.left + 2.0 * scale,
                draw_rect.top + 3.0 * scale,
                draw_rect.right - 2.0 * scale,
                draw_rect.bottom + 3.0 * scale,
            ),
            radiusX: 10.0 * scale,
            radiusY: 10.0 * scale,
        };
        target.FillRoundedRectangle(&rr, &sh);
    }

    if let Some(ref icon) = content.icon {
        let bmp_props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let bmp_size = D2D_SIZE_U {
            width: icon.width,
            height: icon.height,
        };
        if let Ok(bmp) = target.CreateBitmap(
            bmp_size,
            Some(icon.bgra_premultiplied.as_ptr().cast()),
            icon.width * 4,
            &bmp_props,
        ) {
            target.DrawBitmap(
                &bmp,
                Some(&draw_rect),
                icon_opacity,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
    } else if let Ok(ph) = target.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.16), None) {
        let rr = D2D1_ROUNDED_RECT {
            rect: draw_rect,
            radiusX: 10.0 * scale,
            radiusY: 10.0 * scale,
        };
        target.FillRoundedRectangle(&rr, &ph);
    }

    let Ok(label_fmt) = gfx.dwrite.CreateTextFormat(
        w!("Microsoft YaHei UI"),
        None,
        DWRITE_FONT_WEIGHT_NORMAL,
        DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_STRETCH_NORMAL,
        12.0 * scale,
        w!("zh-CN"),
    ) else {
        return;
    };
    let _ = label_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
    let _ = label_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
    let _ = label_fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
    let trim = DWRITE_TRIMMING {
        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
        delimiter: 0,
        delimiterCount: 0,
    };
    if let Ok(ellipsis) = gfx.dwrite.CreateEllipsisTrimmingSign(&label_fmt) {
        let _ = label_fmt.SetTrimming(&trim, &ellipsis);
    }

    let wide: Vec<u16> = content.display_name.encode_utf16().collect();
    let label_rect = rect_f(
        pad + 4.0 * scale,
        icon_bounds.bottom + 4.0 * scale,
        pad + cell_w - 4.0 * scale,
        pad + cell_h - 3.0 * scale,
    );
    if let Ok(shadow) = target.CreateSolidColorBrush(&rgba(0.0, 0.0, 0.0, 0.62 * text_alpha), None)
    {
        let s_rect = rect_f(
            label_rect.left,
            label_rect.top + 1.0,
            label_rect.right,
            label_rect.bottom + 1.0,
        );
        target.DrawText(
            &wide,
            &label_fmt,
            &s_rect,
            &shadow,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            Default::default(),
        );
    }
    if let Ok(fg) = target.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, text_alpha), None) {
        target.DrawText(
            &wide,
            &label_fmt,
            &label_rect,
            &fg,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            Default::default(),
        );
    }
}

fn rect_f(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left,
        top,
        right,
        bottom,
    }
}

fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}
