use crate::update_dialog_layout::{
    measure_single_line_width, note_text_width, DialogButtonKind, DialogFonts, DialogInteraction,
    DialogLayout, DialogMode, BASE_NOTES_PAD_X, BASE_NOTES_PAD_Y, BASE_NOTE_DOT_COL,
    BASE_NOTE_GAP, BASE_PAD_X,
};
use panedesk_core::layout::{dpi_scale, RectF};
use panedesk_core::update::{ReleaseNoteItem, ReleaseNoteKind};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1HwndRenderTarget, ID2D1StrokeStyle, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
    D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2, D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES,
    D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteTextFormat, DWRITE_TEXT_METRICS,
};

/// 执行更新弹窗单帧完整绘制。
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_dialog(
    target: &ID2D1HwndRenderTarget,
    dwrite: &IDWriteFactory,
    fonts: &DialogFonts,
    app_icon: Option<&ID2D1Bitmap>,
    round_stroke: Option<&ID2D1StrokeStyle>,
    width: f32,
    height: f32,
    dpi: u32,
    mode: &DialogMode,
    interaction: DialogInteraction,
    layout: &DialogLayout,
) {
    let s = dpi_scale(dpi);
    draw_background(target, width, height, s);

    match mode {
        DialogMode::UpdateAvailable { version, current_version, items, error } => {
            draw_update_header(target, dwrite, fonts, app_icon, round_stroke, current_version, version, s);
            if let Some(notes_box) = layout.notes_box {
                draw_notes_card(target, dwrite, &fonts.body, notes_box, items, interaction.scroll_y, layout.max_scroll, s);
            }
            if let (Some(err_text), Some(err_box)) = (error.as_deref(), layout.error_box) {
                draw_error_banner(target, &fonts.small, err_box, err_text, s);
            }
            if let Some(sec) = layout.secondary_btn {
                draw_button(target, &fonts.button, sec, "稍后再说", false, interaction.hovered == Some(DialogButtonKind::Secondary), interaction.pressed == Some(DialogButtonKind::Secondary), s);
            }
            if let Some(pri) = layout.primary_btn {
                let label = if error.is_some() { "重新下载" } else { "立即更新" };
                draw_button(target, &fonts.button_bold, pri, label, true, interaction.hovered == Some(DialogButtonKind::Primary), interaction.pressed == Some(DialogButtonKind::Primary), s);
            }
        }
        DialogMode::Downloading { version, current_version, items, downloaded, total, visual_ratio, indeterminate_phase, verifying } => {
            draw_update_header(target, dwrite, fonts, app_icon, round_stroke, current_version, version, s);
            if let Some(notes_box) = layout.notes_box {
                draw_notes_card(target, dwrite, &fonts.body, notes_box, items, interaction.scroll_y, layout.max_scroll, s);
            }
            if let Some(bar) = layout.progress_bar {
                draw_progress_section(target, fonts, bar, *downloaded, *total, *visual_ratio, *indeterminate_phase, *verifying, s);
            }
            if let Some(sec) = layout.secondary_btn {
                draw_button(target, &fonts.button, sec, "取消", false, interaction.hovered == Some(DialogButtonKind::Secondary), interaction.pressed == Some(DialogButtonKind::Secondary), s);
            }
        }
        DialogMode::Info { title, message } => {
            draw_status_body(target, fonts, round_stroke, width, title, message, false, s);
            if let Some(pri) = layout.primary_btn {
                draw_button(target, &fonts.button_bold, pri, "知道了", true, interaction.hovered == Some(DialogButtonKind::Primary), interaction.pressed == Some(DialogButtonKind::Primary), s);
            }
        }
        DialogMode::Warn { title, message, retry_check } => {
            draw_status_body(target, fonts, round_stroke, width, title, message, true, s);
            if let Some(sec) = layout.secondary_btn {
                draw_button(target, &fonts.button, sec, "关闭", false, interaction.hovered == Some(DialogButtonKind::Secondary), interaction.pressed == Some(DialogButtonKind::Secondary), s);
            }
            if let Some(pri) = layout.primary_btn {
                let label = if *retry_check { "重试" } else { "知道了" };
                draw_button(target, &fonts.button_bold, pri, label, true, interaction.hovered == Some(DialogButtonKind::Primary), interaction.pressed == Some(DialogButtonKind::Primary), s);
            }
        }
    }

    draw_close_button(target, round_stroke, layout.close_btn, interaction.hovered == Some(DialogButtonKind::Close), interaction.pressed == Some(DialogButtonKind::Close), s);
}

unsafe fn draw_background(target: &ID2D1HwndRenderTarget, width: f32, height: f32, s: f32) {
    target.Clear(Some(&rgba(0.094, 0.102, 0.125, 1.0)));
    // 左上角极克制的氛围高光，增强暗色卡片层次感
    let stops = [
        D2D1_GRADIENT_STOP { position: 0.0, color: rgba(0.28, 0.56, 1.0, 0.10) },
        D2D1_GRADIENT_STOP { position: 1.0, color: rgba(0.28, 0.56, 1.0, 0.0) },
    ];
    if let Ok(collection) = target.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) {
        let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
            center: pt(64.0 * s, 26.0 * s),
            gradientOriginOffset: pt(0.0, 0.0),
            radiusX: 240.0 * s,
            radiusY: 130.0 * s,
        };
        if let Ok(glow) = target.CreateRadialGradientBrush(&props, None, &collection) {
            target.FillRectangle(&rect_f(0.0, 0.0, width, height), &glow);
        }
    }
    stroke_round_rect(target, rect_f(0.5, 0.5, width - 0.5, height - 0.5), 8.0 * s, rgba(1.0, 1.0, 1.0, 0.09), 1.0);
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_update_header(
    target: &ID2D1HwndRenderTarget,
    dwrite: &IDWriteFactory,
    fonts: &DialogFonts,
    app_icon: Option<&ID2D1Bitmap>,
    round_stroke: Option<&ID2D1StrokeStyle>,
    current_version: &str,
    new_version: &str,
    s: f32,
) {
    let icon_rect = rect_f(BASE_PAD_X * s, 22.0 * s, (BASE_PAD_X + 40.0) * s, 62.0 * s);
    if let Some(bitmap) = app_icon {
        target.DrawBitmap(bitmap, Some(&icon_rect), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
    } else {
        fill_round_rect(target, icon_rect, 10.0 * s, rgba(0.18, 0.51, 0.97, 0.92));
        let (cx, cy, stroke) = ((icon_rect.left + icon_rect.right) * 0.5, (icon_rect.top + icon_rect.bottom) * 0.5, 2.0 * s);
        let fg = rgba(1.0, 1.0, 1.0, 0.96);
        draw_line(target, pt(cx, cy + 7.0 * s), pt(cx, cy - 7.0 * s), fg, stroke, round_stroke);
        draw_line(target, pt(cx - 5.5 * s, cy - 1.5 * s), pt(cx, cy - 7.0 * s), fg, stroke, round_stroke);
        draw_line(target, pt(cx + 5.5 * s, cy - 1.5 * s), pt(cx, cy - 7.0 * s), fg, stroke, round_stroke);
    }

    let text_left = icon_rect.right + 14.0 * s;
    draw_str(target, "发现新版本", &fonts.title, rect_f(text_left, 19.0 * s, text_left + 240.0 * s, 43.0 * s), rgba(1.0, 1.0, 1.0, 0.95));

    let (sub_top, sub_bottom) = (45.0 * s, 65.0 * s);
    let old_label = format!("v{current_version}  → ");
    let old_w = measure_single_line_width(dwrite, &fonts.subtitle, &old_label) + 4.0 * s;
    draw_str(target, &old_label, &fonts.subtitle, rect_f(text_left, sub_top, text_left + old_w, sub_bottom), rgba(1.0, 1.0, 1.0, 0.48));

    let new_label = format!("v{new_version}");
    let badge_w = (measure_single_line_width(dwrite, &fonts.badge, &new_label) + 16.0 * s).max(52.0 * s);
    let badge_rect = rect_f(text_left + old_w + 2.0 * s, sub_top + 1.0 * s, text_left + old_w + 2.0 * s + badge_w, sub_bottom - 1.0 * s);
    let radius = (badge_rect.bottom - badge_rect.top) * 0.5;
    fill_round_rect(target, badge_rect, radius, rgba(0.32, 0.62, 1.0, 0.16));
    stroke_round_rect(target, badge_rect, radius, rgba(0.45, 0.74, 1.0, 0.34), 1.0);
    draw_str(target, &new_label, &fonts.badge, badge_rect, rgba(0.55, 0.78, 1.0, 0.98));
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_notes_card(
    target: &ID2D1HwndRenderTarget,
    dwrite: &IDWriteFactory,
    body_fmt: &IDWriteTextFormat,
    box_rect: RectF,
    items: &[ReleaseNoteItem],
    scroll_y: f32,
    max_scroll: f32,
    s: f32,
) {
    let d2d_box = to_d2d_rect(box_rect);
    fill_round_rect(target, d2d_box, 10.0 * s, rgba(1.0, 1.0, 1.0, 0.035));
    stroke_round_rect(target, d2d_box, 10.0 * s, rgba(1.0, 1.0, 1.0, 0.07), 1.0);

    let (pad_x, pad_y) = (BASE_NOTES_PAD_X * s, BASE_NOTES_PAD_Y * s);
    let clip = rect_f(box_rect.left + 2.0 * s, box_rect.top + pad_y - 2.0 * s, box_rect.right - 2.0 * s, box_rect.bottom - pad_y + 2.0 * s);
    let text_x = box_rect.left + pad_x + BASE_NOTE_DOT_COL * s;
    let text_w = note_text_width(box_rect.width(), s);
    let text_brush = target.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.86), None).ok();

    target.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
    let mut y = box_rect.top + pad_y - scroll_y;
    for item in items {
        let wide: Vec<u16> = item.text.encode_utf16().collect();
        let Ok(layout) = dwrite.CreateTextLayout(&wide, body_fmt, text_w, 1000.0) else { continue };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        if layout.GetMetrics(&mut metrics).is_err() { continue }
        let item_h = metrics.height.max(18.0 * s);
        if y + item_h >= clip.top && y <= clip.bottom {
            let dot = D2D1_ELLIPSE { point: pt(box_rect.left + pad_x + 4.0 * s, y + 9.0 * s), radiusX: 3.0 * s, radiusY: 3.0 * s };
            if let Ok(dot_brush) = target.CreateSolidColorBrush(&note_kind_color(item.kind), None) {
                target.FillEllipse(&dot, &dot_brush);
            }
            if let Some(ref fg) = text_brush {
                target.DrawTextLayout(pt(text_x, y), &layout, fg, D2D1_DRAW_TEXT_OPTIONS_CLIP);
            }
        }
        y += item_h + BASE_NOTE_GAP * s;
    }
    target.PopAxisAlignedClip();

    if max_scroll > 0.5 {
        let view_h = (box_rect.height() - pad_y * 2.0).max(1.0);
        let thumb_h = (view_h * (view_h / (view_h + max_scroll))).max(24.0 * s);
        let thumb_top = box_rect.top + pad_y + (scroll_y / max_scroll).clamp(0.0, 1.0) * (view_h - thumb_h);
        let bar_w = 4.0 * s;
        fill_round_rect(target, rect_f(box_rect.right - 6.0 * s - bar_w, thumb_top, box_rect.right - 6.0 * s, thumb_top + thumb_h), bar_w * 0.5, rgba(1.0, 1.0, 1.0, 0.24));
    }
}

unsafe fn draw_error_banner(target: &ID2D1HwndRenderTarget, small_fmt: &IDWriteTextFormat, rect: RectF, message: &str, s: f32) {
    let d2d = to_d2d_rect(rect);
    fill_round_rect(target, d2d, 8.0 * s, rgba(0.97, 0.32, 0.29, 0.12));
    stroke_round_rect(target, d2d, 8.0 * s, rgba(0.97, 0.32, 0.29, 0.28), 1.0);
    draw_str(target, message, small_fmt, rect_f(rect.left + 12.0 * s, rect.top + 2.0 * s, rect.right - 12.0 * s, rect.bottom - 2.0 * s), rgba(1.0, 0.58, 0.57, 0.96));
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_progress_section(
    target: &ID2D1HwndRenderTarget,
    fonts: &DialogFonts,
    bar: RectF,
    downloaded: u64,
    total: Option<u64>,
    visual_ratio: f32,
    indeterminate_phase: f32,
    verifying: bool,
    s: f32,
) {
    let status_text = if verifying { "正在校验并启动更新..." } else { "正在下载更新..." };
    let metric_text = if verifying {
        "100%".to_string()
    } else if let Some(total_bytes) = total {
        let pct = ((downloaded as f64 / total_bytes.max(1) as f64) * 100.0).clamp(0.0, 100.0).round() as u32;
        format!("{pct}% · {} / {}", format_bytes(downloaded), format_bytes(total_bytes))
    } else {
        format!("已下载 {}", format_bytes(downloaded))
    };

    let (row_top, row_bottom) = (bar.top - 24.0 * s, bar.top - 5.0 * s);
    draw_str(target, status_text, &fonts.small, rect_f(bar.left, row_top, bar.right - 120.0 * s, row_bottom), rgba(1.0, 1.0, 1.0, 0.84));
    draw_str(target, &metric_text, &fonts.small_right, rect_f(bar.left + 100.0 * s, row_top, bar.right, row_bottom), rgba(1.0, 1.0, 1.0, 0.56));

    let radius = bar.height() * 0.5;
    fill_round_rect(target, to_d2d_rect(bar), radius, rgba(1.0, 1.0, 1.0, 0.09));
    let fill_col = rgba(0.23, 0.56, 1.0, 1.0);
    if verifying || total.is_some() {
        let ratio = if verifying { 1.0 } else { visual_ratio.clamp(0.0, 1.0) };
        let fill_w = (bar.width() * ratio).max(if ratio > 0.01 { bar.height() } else { 0.0 });
        if fill_w > 0.5 {
            fill_round_rect(target, rect_f(bar.left, bar.top, bar.left + fill_w, bar.bottom), radius, fill_col);
        }
    } else {
        // 未知总大小时绘制平滑往返的流动进度条
        let seg_w = bar.width() * 0.30;
        let left = bar.left + (bar.width() - seg_w) * (indeterminate_phase.sin() * 0.5 + 0.5).clamp(0.0, 1.0);
        fill_round_rect(target, rect_f(left, bar.top, left + seg_w, bar.bottom), radius, fill_col);
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_status_body(
    target: &ID2D1HwndRenderTarget,
    fonts: &DialogFonts,
    round_stroke: Option<&ID2D1StrokeStyle>,
    width: f32,
    title: &str,
    message: &str,
    is_warn: bool,
    s: f32,
) {
    let (cx, cy) = (BASE_PAD_X * s + 18.0 * s, 62.0 * s);
    let badge = D2D1_ELLIPSE { point: pt(cx, cy), radiusX: 18.0 * s, radiusY: 18.0 * s };
    let (bg_col, bd_col, fg_col) = if is_warn {
        (rgba(0.95, 0.56, 0.24, 0.14), rgba(0.95, 0.56, 0.24, 0.36), rgba(1.0, 0.69, 0.38, 0.96))
    } else {
        (rgba(0.25, 0.73, 0.31, 0.14), rgba(0.25, 0.73, 0.31, 0.36), rgba(0.36, 0.85, 0.45, 0.96))
    };
    if let Ok(bg) = target.CreateSolidColorBrush(&bg_col, None) { target.FillEllipse(&badge, &bg); }
    if let Ok(bd) = target.CreateSolidColorBrush(&bd_col, None) { target.DrawEllipse(&badge, &bd, 1.0, None); }
    let stroke = 2.0 * s;
    if is_warn {
        draw_line(target, pt(cx, cy - 7.0 * s), pt(cx, cy + 2.0 * s), fg_col, stroke, round_stroke);
        if let Ok(fg) = target.CreateSolidColorBrush(&fg_col, None) {
            target.FillEllipse(&D2D1_ELLIPSE { point: pt(cx, cy + 7.0 * s), radiusX: 1.5 * s, radiusY: 1.5 * s }, &fg);
        }
    } else {
        draw_line(target, pt(cx - 6.5 * s, cy + 0.5 * s), pt(cx - 1.5 * s, cy + 5.5 * s), fg_col, stroke, round_stroke);
        draw_line(target, pt(cx - 1.5 * s, cy + 5.5 * s), pt(cx + 7.0 * s, cy - 4.5 * s), fg_col, stroke, round_stroke);
    }

    let text_left = BASE_PAD_X * s + 52.0 * s;
    draw_str(target, title, &fonts.title, rect_f(text_left, 44.0 * s, width - BASE_PAD_X * s - 28.0 * s, 70.0 * s), rgba(1.0, 1.0, 1.0, 0.95));
    draw_str(target, message, &fonts.body, rect_f(text_left, 78.0 * s, width - BASE_PAD_X * s, 134.0 * s), rgba(1.0, 1.0, 1.0, 0.72));
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_button(
    target: &ID2D1HwndRenderTarget,
    fmt: &IDWriteTextFormat,
    rect: RectF,
    label: &str,
    primary: bool,
    hovered: bool,
    pressed: bool,
    s: f32,
) {
    let d2d = to_d2d_rect(rect);
    let (bg, border, fg) = if primary {
        let fill = if pressed { rgba(0.141, 0.420, 0.808, 1.0) } else if hovered { rgba(0.267, 0.576, 1.0, 1.0) } else { rgba(0.184, 0.506, 0.969, 1.0) };
        (fill, None, rgba(1.0, 1.0, 1.0, 0.98))
    } else {
        let fill = if pressed { rgba(1.0, 1.0, 1.0, 0.15) } else if hovered { rgba(1.0, 1.0, 1.0, 0.11) } else { rgba(1.0, 1.0, 1.0, 0.06) };
        (fill, Some(rgba(1.0, 1.0, 1.0, 0.11)), rgba(1.0, 1.0, 1.0, 0.84))
    };
    fill_round_rect(target, d2d, 8.0 * s, bg);
    if let Some(bd) = border { stroke_round_rect(target, d2d, 8.0 * s, bd, 1.0); }
    draw_str(target, label, fmt, d2d, fg);
}

unsafe fn draw_close_button(target: &ID2D1HwndRenderTarget, round_stroke: Option<&ID2D1StrokeStyle>, rect: RectF, hovered: bool, pressed: bool, s: f32) {
    if hovered || pressed {
        fill_round_rect(target, to_d2d_rect(rect), 7.0 * s, rgba(1.0, 1.0, 1.0, if pressed { 0.16 } else { 0.10 }));
    }
    let (cx, cy, half) = ((rect.left + rect.right) * 0.5, (rect.top + rect.bottom) * 0.5, 4.5 * s);
    let fg = rgba(1.0, 1.0, 1.0, if hovered || pressed { 0.92 } else { 0.50 });
    draw_line(target, pt(cx - half, cy - half), pt(cx + half, cy + half), fg, 1.4 * s, round_stroke);
    draw_line(target, pt(cx + half, cy - half), pt(cx - half, cy + half), fg, 1.4 * s, round_stroke);
}

fn note_kind_color(kind: ReleaseNoteKind) -> D2D1_COLOR_F {
    match kind {
        ReleaseNoteKind::Feature => rgba(0.345, 0.651, 1.0, 1.0),
        ReleaseNoteKind::Fix => rgba(0.247, 0.725, 0.314, 1.0),
        ReleaseNoteKind::Improvement => rgba(0.639, 0.443, 0.969, 1.0),
        ReleaseNoteKind::General => rgba(0.545, 0.580, 0.620, 1.0),
    }
}

fn format_bytes(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1024.0 * 1024.0 { format!("{:.1} MB", b / (1024.0 * 1024.0)) } else if b >= 1024.0 { format!("{:.0} KB", b / 1024.0) } else { format!("{bytes} B") }
}

unsafe fn fill_round_rect(target: &ID2D1HwndRenderTarget, rect: D2D_RECT_F, radius: f32, color: D2D1_COLOR_F) {
    if let Ok(brush) = target.CreateSolidColorBrush(&color, None) {
        target.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: radius, radiusY: radius }, &brush);
    }
}

unsafe fn stroke_round_rect(target: &ID2D1HwndRenderTarget, rect: D2D_RECT_F, radius: f32, color: D2D1_COLOR_F, width: f32) {
    if let Ok(brush) = target.CreateSolidColorBrush(&color, None) {
        target.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: radius, radiusY: radius }, &brush, width, None);
    }
}

unsafe fn draw_line(target: &ID2D1HwndRenderTarget, p0: D2D_POINT_2F, p1: D2D_POINT_2F, color: D2D1_COLOR_F, width: f32, stroke: Option<&ID2D1StrokeStyle>) {
    if let Ok(brush) = target.CreateSolidColorBrush(&color, None) {
        target.DrawLine(p0, p1, &brush, width, stroke);
    }
}

unsafe fn draw_str(target: &ID2D1HwndRenderTarget, text: &str, fmt: &IDWriteTextFormat, rect: D2D_RECT_F, color: D2D1_COLOR_F) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    if let Ok(brush) = target.CreateSolidColorBrush(&color, None) {
        target.DrawText(&wide, fmt, &rect, &brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, Default::default());
    }
}

fn pt(x: f32, y: f32) -> D2D_POINT_2F { D2D_POINT_2F { x, y } }
fn to_d2d_rect(r: RectF) -> D2D_RECT_F { rect_f(r.left, r.top, r.right, r.bottom) }
fn rect_f(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F { D2D_RECT_F { left, top, right, bottom } }
fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F { D2D1_COLOR_F { r, g, b, a } }
