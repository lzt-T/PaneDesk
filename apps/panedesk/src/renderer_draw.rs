use panedesk_core::layout::{dpi_scale, item_rect_at, max_scroll_offset, GridMetrics, RectF};
use panedesk_core::model::DesktopEntry;
use std::collections::HashMap;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_POINT_2F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1HwndRenderTarget, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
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

/// 单帧渲染所需的界面交互状态。
pub struct RenderState<'a> {
    pub title: &'a str,
    pub entries: &'a [DesktopEntry],
    pub dpi: u32,
    pub collapsed: bool,
    pub scroll_y: f32,
    pub hovered_index: Option<usize>,
    pub selected_index: Option<usize>,
    pub dragging_index: Option<usize>,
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

/// 绘制柔和玻璃内描边。
pub(crate) unsafe fn draw_border(
    target: &ID2D1HwndRenderTarget,
    width: f32,
    height: f32,
    scale: f32,
) {
    if let Ok(border_brush) = target.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.14), None) {
        let inset = 0.5;
        let round = D2D1_ROUNDED_RECT {
            rect: rect_f(inset, inset, width - inset, height - inset),
            radiusX: 10.0 * scale,
            radiusY: 10.0 * scale,
        };
        target.DrawRoundedRectangle(&round, &border_brush, 1.0, None);
    }
}

/// 绘制极简标题栏与悬停显现的右侧操作按钮。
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
    let title_right = if state.header_hovered {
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

    if state.header_hovered {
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
pub(crate) unsafe fn draw_divider(target: &ID2D1HwndRenderTarget, width: f32, y: f32) {
    if let Ok(brush) = target.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.08), None) {
        target.DrawLine(
            D2D_POINT_2F { x: 10.0, y },
            D2D_POINT_2F { x: width - 10.0, y },
            &brush,
            1.0,
            None,
        );
    }
}

/// 绘制空目录引导提示。
pub(crate) unsafe fn draw_empty_state(
    target: &ID2D1HwndRenderTarget,
    empty_fmt: &IDWriteTextFormat,
    width: f32,
    height: f32,
    metrics: &GridMetrics,
) {
    let wide: Vec<u16> = "拖入文件到这里".encode_utf16().collect();
    if let Ok(brush) = target.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.45), None) {
        let r = rect_f(16.0, metrics.title_height, width - 16.0, height);
        target.DrawText(
            &wide,
            empty_fmt,
            &r,
            &brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            Default::default(),
        );
    }
}

/// 绘制可见范围内的文件图标网格与名称。
pub(crate) unsafe fn draw_items(
    target: &ID2D1HwndRenderTarget,
    label_fmt: &IDWriteTextFormat,
    icons: &HashMap<String, ID2D1Bitmap>,
    width: f32,
    height: f32,
    state: &RenderState<'_>,
    metrics: &GridMetrics,
) {
    let scale = metrics.scale;
    // 顶部裁剪区留出 4px 呼吸缓冲，避免滚动时图标和文字紧贴分隔线被硬切
    let clip = rect_f(0.0, metrics.title_height + 4.0 * scale, width, height - 2.0);
    target.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

    let hover_brush = target
        .CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.11), None)
        .ok();
    let select_fill = target
        .CreateSolidColorBrush(&rgba(0.38, 0.69, 1.0, 0.24), None)
        .ok();
    let select_border = target
        .CreateSolidColorBrush(&rgba(0.47, 0.76, 1.0, 0.55), None)
        .ok();
    let text_brush = target
        .CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.94), None)
        .ok();
    let shadow_brush = target
        .CreateSolidColorBrush(&rgba(0.0, 0.0, 0.0, 0.58), None)
        .ok();
    let placeholder_brush = target
        .CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.08), None)
        .ok();

    for (index, entry) in state.entries.iter().enumerate() {
        let cell = item_rect_at(metrics, index, state.scroll_y);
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

        if state.selected_index == Some(index) {
            if let Some(ref fill) = select_fill {
                target.FillRoundedRectangle(&card, fill);
            }
            if let Some(ref border) = select_border {
                target.DrawRoundedRectangle(&card, border, 1.0, None);
            }
        } else if state.hovered_index == Some(index) {
            if let Some(ref hover) = hover_brush {
                target.FillRoundedRectangle(&card, hover);
            }
        }

        let icon_left = cell.left + (cell.width() - metrics.icon_size) * 0.5;
        let icon_top = cell.top + 8.0 * scale;
        let icon_rect = rect_f(
            icon_left,
            icon_top,
            icon_left + metrics.icon_size,
            icon_top + metrics.icon_size,
        );

        let is_dragging = state.dragging_index == Some(index);
        let item_opacity = if is_dragging { 0.45 } else { 1.0 };

        if let Some(bitmap) = icons.get(&entry.full_path) {
            target.DrawBitmap(
                bitmap,
                Some(&icon_rect),
                item_opacity,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        } else if let Some(ref placeholder) = placeholder_brush {
            // 图标仍在后台提取时展示柔和圆角占位块，保证首帧即时清晰
            let ph = D2D1_ROUNDED_RECT {
                rect: icon_rect,
                radiusX: 10.0 * scale,
                radiusY: 10.0 * scale,
            };
            target.FillRoundedRectangle(&ph, placeholder);
        }

        let label_wide: Vec<u16> = entry.display_name.encode_utf16().collect();
        let label_rect = rect_f(
            cell.left + 4.0 * scale,
            icon_rect.bottom + 4.0 * scale,
            cell.right - 4.0 * scale,
            cell.bottom - 3.0 * scale,
        );
        if let Some(ref shadow) = shadow_brush {
            let s_rect = rect_f(
                label_rect.left,
                label_rect.top + 1.0,
                label_rect.right,
                label_rect.bottom + 1.0,
            );
            target.DrawText(
                &label_wide,
                label_fmt,
                &s_rect,
                shadow,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                Default::default(),
            );
        }
        if let Some(ref fg) = text_brush {
            target.DrawText(
                &label_wide,
                label_fmt,
                &label_rect,
                fg,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                Default::default(),
            );
        }
    }

    target.PopAxisAlignedClip();
}

/// 当内容超出高度时绘制右侧细圆角滚动条。
pub(crate) unsafe fn draw_scrollbar(
    target: &ID2D1HwndRenderTarget,
    width: f32,
    metrics: &GridMetrics,
    item_count: usize,
    scroll_y: f32,
) {
    let max_scroll = max_scroll_offset(metrics, item_count);
    if max_scroll <= 0.5 || metrics.content_height <= 10.0 {
        return;
    }
    let scale = metrics.scale;
    let track_h = metrics.content_height - 12.0 * scale;
    let total_h = metrics.content_height + max_scroll;
    let thumb_h = (track_h * (metrics.content_height / total_h)).max(28.0 * scale);
    let ratio = (scroll_y / max_scroll).clamp(0.0, 1.0);
    let top = metrics.title_height + 6.0 * scale + ratio * (track_h - thumb_h);
    let bar_w = 4.0 * scale;
    let right = width - 4.0 * scale;

    if let Ok(brush) = target.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.28), None) {
        let round = D2D1_ROUNDED_RECT {
            rect: rect_f(right - bar_w, top, right, top + thumb_h),
            radiusX: bar_w * 0.5,
            radiusY: bar_w * 0.5,
        };
        target.FillRoundedRectangle(&round, &brush);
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
