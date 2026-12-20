use panedesk_core::layout::{
    aspect_fit_rect, dpi_scale, item_rect_at, max_scroll_offset, GridMetrics, RectF,
};
use panedesk_core::model::{DesktopEntry, IconSize};
use std::collections::HashMap;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_POINT_2F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1HwndRenderTarget, ID2D1StrokeStyle, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::IDWriteTextFormat;

/// 标题栏右侧按钮在当前窗口客户区中的命中区域（96 DPI 基准计算）。
#[derive(Debug, Clone, Copy)]
pub struct TitleButtons {
    pub collapse: RectF,
    pub menu: RectF,
}

/// 标题栏按钮类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleButtonKind {
    Collapse,
    Menu,
}

/// 拖拽悬停在目标盒时的操作语义提示。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropActionHint {
    Reorder,
    MoveToGroup,
    MoveToFolder,
}

/// 拖拽经过盒子时的高亮、实时让位槽位与标题栏微提示状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DropVisualState {
    pub highlight_fence: bool,
    pub target_slot: Option<usize>,
    pub action_hint: DropActionHint,
}

/// 单帧渲染所需的界面交互状态。
pub struct RenderState<'a> {
    pub title: &'a str,
    pub entries: &'a [DesktopEntry],
    pub dpi: u32,
    pub icon_size: IconSize,
    pub collapsed: bool,
    pub content_alpha: f32,
    pub expanded_height: f32,
    pub scroll_y: f32,
    pub hovered_index: Option<usize>,
    pub selected_index: Option<usize>,
    pub dragging_index: Option<usize>,
    pub drop_visual: Option<DropVisualState>,
    pub header_hovered: bool,
    pub hovered_button: Option<TitleButtonKind>,
}

/// 根据客户区宽度与 DPI 计算标题栏右侧「折叠」与「菜单」按钮矩形。
pub fn title_buttons(client_width: f32, dpi: u32) -> TitleButtons {
    let scale = dpi_scale(dpi);
    let btn_size = 24.0 * scale;
    let gap = 4.0 * scale;
    let right_pad = 8.0 * scale;
    let top = (38.0 * scale - btn_size) * 0.5;
    let menu_right = client_width - right_pad;
    let menu_left = menu_right - btn_size;
    let collapse_right = menu_left - gap;
    let collapse_left = collapse_right - btn_size;
    TitleButtons {
        collapse: RectF {
            left: collapse_left,
            top,
            right: collapse_right,
            bottom: top + btn_size,
        },
        menu: RectF {
            left: menu_left,
            top,
            right: menu_right,
            bottom: top + btn_size,
        },
    }
}

/// 绘制柔和玻璃内描边；跨盒拖拽悬停时切换为高亮蓝色接收框。
pub(crate) unsafe fn draw_border(
    target: &ID2D1HwndRenderTarget,
    width: f32,
    height: f32,
    scale: f32,
    highlighted: bool,
) {
    let inset = if highlighted { 1.0 } else { 0.5 };
    let round = D2D1_ROUNDED_RECT {
        rect: rect_f(inset, inset, width - inset, height - inset),
        radiusX: 10.0 * scale,
        radiusY: 10.0 * scale,
    };
    if highlighted {
        if let Ok(tint) = target.CreateSolidColorBrush(&rgba(0.38, 0.69, 1.0, 0.06), None) {
            target.FillRoundedRectangle(&round, &tint);
        }
        if let Ok(border_brush) = target.CreateSolidColorBrush(&rgba(0.47, 0.79, 1.0, 0.78), None) {
            target.DrawRoundedRectangle(&round, &border_brush, 1.5 * scale, None);
        }
    } else if let Ok(border_brush) = target.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.14), None) {
        target.DrawRoundedRectangle(&round, &border_brush, 1.0, None);
    }
}

/// 绘制极简标题栏、悬停右侧按钮或拖拽时的轻提示微徽标。
pub(crate) unsafe fn draw_title_bar(
    target: &ID2D1HwndRenderTarget,
    title_fmt: &IDWriteTextFormat,
    label_fmt: &IDWriteTextFormat,
    width: f32,
    state: &RenderState<'_>,
    metrics: &GridMetrics,
) {
    let scale = metrics.scale;
    let buttons = title_buttons(width, state.dpi);
    let badge_text = state.drop_visual.and_then(|v| match v.action_hint {
        DropActionHint::MoveToGroup => Some("松开移入"),
        DropActionHint::MoveToFolder => Some("移入此目录"),
        DropActionHint::Reorder => None,
    });
    let badge_w = badge_text.map(|t| {
        if t.chars().count() > 4 {
            76.0 * scale
        } else {
            64.0 * scale
        }
    });
    let title_right = if let Some(bw) = badge_w {
        width - 12.0 * scale - bw - 8.0 * scale
    } else if state.header_hovered {
        buttons.collapse.left - 6.0 * scale
    } else {
        width - 14.0 * scale
    };
    let display_title = if state.entries.is_empty() {
        state.title.to_string()
    } else {
        format!("{}  {}", state.title, state.entries.len())
    };
    let text_wide: Vec<u16> = display_title.encode_utf16().collect();
    let rect = rect_f(
        14.0 * scale,
        0.0,
        title_right.max(40.0),
        metrics.title_height,
    );

    if let Ok(shadow) = target.CreateSolidColorBrush(&rgba(0.0, 0.0, 0.0, 0.45), None) {
        let shadow_rect = rect_f(rect.left, rect.top + 1.0, rect.right, rect.bottom + 1.0);
        target.DrawText(
            &text_wide,
            title_fmt,
            &shadow_rect,
            &shadow,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            Default::default(),
        );
    }
    if let Ok(brush) = target.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.92), None) {
        target.DrawText(
            &text_wide,
            title_fmt,
            &rect,
            &brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            Default::default(),
        );
    }

    if let (Some(text), Some(bw)) = (badge_text, badge_w) {
        let bh = 20.0 * scale;
        let right = width - 12.0 * scale;
        let top = (metrics.title_height - bh) * 0.5;
        let badge_rr = D2D1_ROUNDED_RECT {
            rect: rect_f(right - bw, top, right, top + bh),
            radiusX: 6.0 * scale,
            radiusY: 6.0 * scale,
        };
        if let Ok(bg) = target.CreateSolidColorBrush(&rgba(0.35, 0.68, 1.0, 0.20), None) {
            target.FillRoundedRectangle(&badge_rr, &bg);
        }
        if let Ok(bd) = target.CreateSolidColorBrush(&rgba(0.55, 0.84, 1.0, 0.48), None) {
            target.DrawRoundedRectangle(&badge_rr, &bd, 1.0, None);
        }
        if let Ok(fg) = target.CreateSolidColorBrush(&rgba(0.80, 0.94, 1.0, 0.96), None) {
            let wide: Vec<u16> = text.encode_utf16().collect();
            let tr = rect_f(right - bw, top + 1.6 * scale, right, top + bh);
            target.DrawText(
                &wide,
                label_fmt,
                &tr,
                &fg,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                Default::default(),
            );
        }
    } else if state.header_hovered {
        draw_title_button(
            target,
            label_fmt,
            buttons.collapse,
            state.hovered_button == Some(TitleButtonKind::Collapse),
            if state.collapsed { "+" } else { "−" },
            scale,
        );
        draw_title_button(
            target,
            label_fmt,
            buttons.menu,
            state.hovered_button == Some(TitleButtonKind::Menu),
            "⋯",
            scale,
        );
    }
}

unsafe fn draw_title_button(
    target: &ID2D1HwndRenderTarget,
    label_fmt: &IDWriteTextFormat,
    rect: RectF,
    hovered: bool,
    glyph: &str,
    scale: f32,
) {
    if hovered {
        if let Ok(bg) = target.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.16), None) {
            let round = D2D1_ROUNDED_RECT {
                rect: rect_f(rect.left, rect.top, rect.right, rect.bottom),
                radiusX: 6.0 * scale,
                radiusY: 6.0 * scale,
            };
            target.FillRoundedRectangle(&round, &bg);
        }
    }
    let wide: Vec<u16> = glyph.encode_utf16().collect();
    if let Ok(fg) = target.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.88), None) {
        let r = rect_f(rect.left, rect.top + 3.0 * scale, rect.right, rect.bottom);
        target.DrawText(
            &wide,
            label_fmt,
            &r,
            &fg,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            Default::default(),
        );
    }
}

/// 绘制标题栏与内容区之间的微弱分隔线。
pub(crate) unsafe fn draw_divider(
    target: &ID2D1HwndRenderTarget,
    width: f32,
    y: f32,
    content_alpha: f32,
) {
    let alpha = 0.08 * content_alpha.clamp(0.0, 1.0);
    if let Ok(brush) = target.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, alpha), None) {
        target.DrawLine(
            D2D_POINT_2F { x: 10.0, y },
            D2D_POINT_2F { x: width - 10.0, y },
            &brush,
            1.0,
            None,
        );
    }
}

/// 绘制空目录引导提示（按展开态高度居中并随当前高度裁剪，避免动画期间上下跳动）。
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_empty_state(
    target: &ID2D1HwndRenderTarget,
    empty_fmt: &IDWriteTextFormat,
    width: f32,
    height: f32,
    expanded_height: f32,
    metrics: &GridMetrics,
    highlighted: bool,
    content_alpha: f32,
) {
    let alpha = content_alpha.clamp(0.0, 1.0);
    let text = if highlighted {
        "松开即可放到这里"
    } else {
        "拖入文件到这里"
    };
    let color = if highlighted {
        rgba(0.72, 0.90, 1.0, 0.95 * alpha)
    } else {
        rgba(1.0, 1.0, 1.0, 0.45 * alpha)
    };
    let clip = rect_f(0.0, metrics.title_height, width, height - 2.0);
    if clip.bottom <= clip.top {
        return;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    target.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
    if let Ok(brush) = target.CreateSolidColorBrush(&color, None) {
        let layout_bottom = expanded_height.max(height);
        let r = rect_f(16.0, metrics.title_height, width - 16.0, layout_bottom);
        target.DrawText(
            &wide,
            empty_fmt,
            &r,
            &brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            Default::default(),
        );
    }
    target.PopAxisAlignedClip();
}

/// 绘制可见范围内的文件图标网格与名称（支持拖拽实时让位与虚线占位槽位）。
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_items(
    target: &ID2D1HwndRenderTarget,
    label_fmt: &IDWriteTextFormat,
    dashed_stroke: Option<&ID2D1StrokeStyle>,
    icons: &HashMap<String, ID2D1Bitmap>,
    width: f32,
    height: f32,
    state: &RenderState<'_>,
    metrics: &GridMetrics,
) {
    let scale = metrics.scale;
    let content_alpha = state.content_alpha.clamp(0.0, 1.0);
    // 顶部裁剪区留出 4px 呼吸缓冲，避免滚动时图标和文字紧贴分隔线被硬切
    let clip = rect_f(0.0, metrics.title_height + 4.0 * scale, width, height - 2.0);
    if clip.bottom <= clip.top {
        return;
    }
    target.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

    let reflow_slot = state.drop_visual.and_then(|v| v.target_slot);
    let hover_brush = target.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.11 * content_alpha), None).ok();
    let select_fill = target.CreateSolidColorBrush(&rgba(0.38, 0.69, 1.0, 0.24 * content_alpha), None).ok();
    let select_border = target.CreateSolidColorBrush(&rgba(0.47, 0.76, 1.0, 0.55 * content_alpha), None).ok();
    let text_brush = target.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.94 * content_alpha), None).ok();
    let dragging_text_brush = target.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.32 * content_alpha), None).ok();
    let dragging_outline = target.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.18 * content_alpha), None).ok();
    let shadow_brush = target.CreateSolidColorBrush(&rgba(0.0, 0.0, 0.0, 0.58 * content_alpha), None).ok();
    let placeholder_brush = target.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.08 * content_alpha), None).ok();

    if let Some(slot) = reflow_slot {
        draw_placeholder_slot(target, dashed_stroke, metrics, slot, state.scroll_y, clip, content_alpha);
    }

    for (index, entry) in state.entries.iter().enumerate() {
        let is_drag_source = state.dragging_index == Some(index);
        // 同盒让位时隐藏源图标，其余图标平滑让出目标槽位
        if is_drag_source && reflow_slot.is_some() {
            continue;
        }
        let visual_slot = match (state.dragging_index, reflow_slot) {
            (Some(drag_idx), Some(slot)) => {
                let compact = if index < drag_idx { index } else { index - 1 };
                if compact >= slot { compact + 1 } else { compact }
            }
            (None, Some(slot)) => {
                if index >= slot { index + 1 } else { index }
            }
            _ => index,
        };
        let cell = item_rect_at(metrics, visual_slot, state.scroll_y);
        if cell.bottom < clip.top || cell.top > clip.bottom {
            continue;
        }

        let card = D2D1_ROUNDED_RECT {
            rect: rect_f(
                cell.left + 2.0 * scale,
                cell.top + 2.0 * scale,
                cell.right - 2.0 * scale,
                cell.bottom - 2.0 * scale,
            ),
            radiusX: 8.0 * scale,
            radiusY: 8.0 * scale,
        };

        let is_faded_source = is_drag_source && reflow_slot.is_none();
        if is_faded_source {
            if let Some(ref outline) = dragging_outline {
                target.DrawRoundedRectangle(&card, outline, 1.0, dashed_stroke);
            }
        } else if state.selected_index == Some(index) && reflow_slot.is_none() {
            if let Some(ref fill) = select_fill {
                target.FillRoundedRectangle(&card, fill);
            }
            if let Some(ref border) = select_border {
                target.DrawRoundedRectangle(&card, border, 1.0, None);
            }
        } else if state.drop_visual.is_none() && state.hovered_index == Some(index) {
            if let Some(ref hover) = hover_brush {
                target.FillRoundedRectangle(&card, hover);
            }
        }

        let icon_left = cell.left + (cell.width() - metrics.icon_size) * 0.5;
        let icon_top = cell.top + 8.0 * scale;
        let icon_bounds = RectF { left: icon_left, top: icon_top, right: icon_left + metrics.icon_size, bottom: icon_top + metrics.icon_size };
        let icon_rect = rect_f(icon_bounds.left, icon_bounds.top, icon_bounds.right, icon_bounds.bottom);
        let item_opacity = if is_faded_source { 0.24 } else { 1.0 } * content_alpha;

        if let Some(bitmap) = icons.get(&entry.full_path) {
            let sz = bitmap.GetSize();
            let fit = aspect_fit_rect(icon_bounds, sz.width, sz.height);
            let draw_rect = rect_f(fit.left, fit.top, fit.right, fit.bottom);
            target.DrawBitmap(bitmap, Some(&draw_rect), item_opacity, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
        } else if let Some(ref placeholder) = placeholder_brush {
            let ph = D2D1_ROUNDED_RECT { rect: icon_rect, radiusX: 10.0 * scale, radiusY: 10.0 * scale };
            target.FillRoundedRectangle(&ph, placeholder);
        }

        let label_wide: Vec<u16> = entry.display_name.encode_utf16().collect();
        let label_rect = rect_f(
            cell.left + 4.0 * scale,
            icon_rect.bottom + 4.0 * scale,
            cell.right - 4.0 * scale,
            cell.bottom - 3.0 * scale,
        );
        if !is_faded_source {
            if let Some(ref shadow) = shadow_brush {
                let s_rect = rect_f(label_rect.left, label_rect.top + 1.0, label_rect.right, label_rect.bottom + 1.0);
                target.DrawText(&label_wide, label_fmt, &s_rect, shadow, D2D1_DRAW_TEXT_OPTIONS_CLIP, Default::default());
            }
        }
        let active_text = if is_faded_source { dragging_text_brush.as_ref() } else { text_brush.as_ref() };
        if let Some(fg) = active_text {
            target.DrawText(&label_wide, label_fmt, &label_rect, fg, D2D1_DRAW_TEXT_OPTIONS_CLIP, Default::default());
        }
    }

    target.PopAxisAlignedClip();
}

/// 在实时让位空出的目标格内绘制柔和圆头虚线占位槽位。
unsafe fn draw_placeholder_slot(
    target: &ID2D1HwndRenderTarget,
    dashed_stroke: Option<&ID2D1StrokeStyle>,
    metrics: &GridMetrics,
    slot: usize,
    scroll_y: f32,
    clip: D2D_RECT_F,
    content_alpha: f32,
) {
    let cell = item_rect_at(metrics, slot, scroll_y);
    if cell.bottom < clip.top || cell.top > clip.bottom {
        return;
    }
    let scale = metrics.scale;
    let alpha = content_alpha.clamp(0.0, 1.0);
    let inset = 4.0 * scale;
    let rr = D2D1_ROUNDED_RECT {
        rect: rect_f(cell.left + inset, cell.top + inset, cell.right - inset, cell.bottom - inset),
        radiusX: 10.0 * scale,
        radiusY: 10.0 * scale,
    };
    if let Ok(fill) = target.CreateSolidColorBrush(&rgba(0.38, 0.69, 1.0, 0.12 * alpha), None) {
        target.FillRoundedRectangle(&rr, &fill);
    }
    if let Ok(border) = target.CreateSolidColorBrush(&rgba(0.55, 0.85, 1.0, 0.68 * alpha), None) {
        target.DrawRoundedRectangle(&rr, &border, 1.5 * scale, dashed_stroke);
    }
    if let Ok(plus) = target.CreateSolidColorBrush(&rgba(0.65, 0.88, 1.0, 0.55 * alpha), None) {
        let cx = (cell.left + cell.right) * 0.5;
        let cy = (cell.top + cell.bottom) * 0.5;
        let half = 6.0 * scale;
        target.DrawLine(D2D_POINT_2F { x: cx - half, y: cy }, D2D_POINT_2F { x: cx + half, y: cy }, &plus, 1.5 * scale, None);
        target.DrawLine(D2D_POINT_2F { x: cx, y: cy - half }, D2D_POINT_2F { x: cx, y: cy + half }, &plus, 1.5 * scale, None);
    }
}

/// 当内容超出高度时绘制右侧细圆角滚动条（基于展开态度量计算，并随当前高度裁剪）。
pub(crate) unsafe fn draw_scrollbar(
    target: &ID2D1HwndRenderTarget,
    width: f32,
    height: f32,
    metrics: &GridMetrics,
    item_count: usize,
    scroll_y: f32,
    content_alpha: f32,
) {
    let max_scroll = max_scroll_offset(metrics, item_count);
    if max_scroll <= 0.5 || metrics.content_height <= 10.0 {
        return;
    }
    let scale = metrics.scale;
    let clip = rect_f(0.0, metrics.title_height + 2.0 * scale, width, height - 2.0);
    if clip.bottom <= clip.top {
        return;
    }
    let track_h = metrics.content_height - 12.0 * scale;
    let total_h = metrics.content_height + max_scroll;
    let thumb_h = (track_h * (metrics.content_height / total_h)).max(28.0 * scale);
    let ratio = (scroll_y / max_scroll).clamp(0.0, 1.0);
    let top = metrics.title_height + 6.0 * scale + ratio * (track_h - thumb_h);
    let bar_w = 4.0 * scale;
    let right = width - 4.0 * scale;

    target.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
    let alpha = 0.28 * content_alpha.clamp(0.0, 1.0);
    if let Ok(brush) = target.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, alpha), None) {
        let round = D2D1_ROUNDED_RECT {
            rect: rect_f(right - bar_w, top, right, top + thumb_h),
            radiusX: bar_w * 0.5,
            radiusY: bar_w * 0.5,
        };
        target.FillRoundedRectangle(&round, &brush);
    }
    target.PopAxisAlignedClip();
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
