use panedesk_core::layout::{dpi_scale, RectF};
use panedesk_core::update::ReleaseNoteItem;
use windows::core::w;
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteTextFormat, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP,
};

/// 96 DPI 基准弹窗宽度与布局尺寸常量。
pub const BASE_DIALOG_WIDTH: f32 = 420.0;
pub const BASE_PAD_X: f32 = 24.0;
pub const BASE_NOTES_PAD_X: f32 = 14.0;
pub const BASE_NOTES_PAD_Y: f32 = 12.0;
pub const BASE_NOTE_DOT_COL: f32 = 16.0;
pub const BASE_NOTE_GAP: f32 = 9.0;

const BASE_INFO_HEIGHT: f32 = 204.0;
const BASE_NOTES_MIN_HEIGHT: f32 = 92.0;
const BASE_NOTES_MAX_HEIGHT: f32 = 176.0;
const BASE_HEADER_HEIGHT: f32 = 82.0;
const BASE_FOOTER_HEIGHT: f32 = 68.0;
const BASE_ERROR_BAR_HEIGHT: f32 = 42.0;

/// 弹窗展示模式。
#[derive(Debug, Clone)]
pub enum DialogMode {
    UpdateAvailable {
        version: String,
        current_version: String,
        items: Vec<ReleaseNoteItem>,
        error: Option<String>,
    },
    Downloading {
        version: String,
        current_version: String,
        items: Vec<ReleaseNoteItem>,
        downloaded: u64,
        total: Option<u64>,
        visual_ratio: f32,
        indeterminate_phase: f32,
        verifying: bool,
    },
    Info {
        title: String,
        message: String,
    },
    Warn {
        title: String,
        message: String,
        retry_check: bool,
    },
}

/// 弹窗内可交互按钮标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogButtonKind {
    Close,
    Primary,
    Secondary,
}

/// 交互视觉状态。
#[derive(Debug, Clone, Copy)]
pub struct DialogInteraction {
    pub hovered: Option<DialogButtonKind>,
    pub pressed: Option<DialogButtonKind>,
    pub scroll_y: f32,
}

/// 渲染与命中测试共用的矩形布局结果（物理像素坐标）。
#[derive(Debug, Clone, Copy)]
pub struct DialogLayout {
    pub close_btn: RectF,
    pub drag_area_bottom: f32,
    pub notes_box: Option<RectF>,
    pub error_box: Option<RectF>,
    pub primary_btn: Option<RectF>,
    pub secondary_btn: Option<RectF>,
    pub progress_bar: Option<RectF>,
    pub max_scroll: f32,
}

/// 按当前 DPI 创建的弹窗 DirectWrite 字体集合。
pub struct DialogFonts {
    pub title: IDWriteTextFormat,
    pub subtitle: IDWriteTextFormat,
    pub badge: IDWriteTextFormat,
    pub body: IDWriteTextFormat,
    pub small: IDWriteTextFormat,
    pub small_right: IDWriteTextFormat,
    pub button: IDWriteTextFormat,
    pub button_bold: IDWriteTextFormat,
}

impl DialogFonts {
    /// 根据目标 DPI 创建全部弹窗字体。
    pub fn new(dwrite: &IDWriteFactory, dpi: u32) -> windows::core::Result<Self> {
        let s = dpi_scale(dpi);
        let mk = |size: f32, weight, h_align, v_align, wrap| unsafe {
            let fmt = dwrite.CreateTextFormat(
                w!("Microsoft YaHei UI"),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size * s,
                w!("zh-CN"),
            )?;
            fmt.SetTextAlignment(h_align)?;
            fmt.SetParagraphAlignment(v_align)?;
            fmt.SetWordWrapping(wrap)?;
            Ok::<_, windows::core::Error>(fmt)
        };
        let (lead, center, trail) = (DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_TRAILING);
        let (vc, vn) = (DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
        let (nw, ww) = (DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP);
        let (wn, ws) = (DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD);
        Ok(Self {
            title: mk(16.5, ws, lead, vc, nw)?,
            subtitle: mk(12.5, wn, lead, vc, nw)?,
            badge: mk(11.5, ws, center, vc, nw)?,
            body: mk(13.0, wn, lead, vn, ww)?,
            small: mk(12.0, wn, lead, vc, ww)?,
            small_right: mk(11.5, wn, trail, vc, nw)?,
            button: mk(12.5, wn, center, vc, nw)?,
            button_bold: mk(12.5, ws, center, vc, nw)?,
        })
    }
}

/// 计算给定模式与 DPI 下的推荐物理像素窗口尺寸 `(width, height)`。
pub fn compute_dialog_size(dwrite: &IDWriteFactory, fonts: &DialogFonts, mode: &DialogMode, dpi: u32) -> (i32, i32) {
    let s = dpi_scale(dpi);
    let width = (BASE_DIALOG_WIDTH * s).round();
    let height = match mode {
        DialogMode::Info { .. } | DialogMode::Warn { .. } => (BASE_INFO_HEIGHT * s).round(),
        DialogMode::UpdateAvailable { items, error, .. } => {
            let notes_h = measure_notes_box_height(dwrite, &fonts.body, items, width, s);
            let err_h = if error.is_some() { (BASE_ERROR_BAR_HEIGHT + 8.0) * s } else { 0.0 };
            (BASE_HEADER_HEIGHT * s + notes_h + err_h + BASE_FOOTER_HEIGHT * s).round()
        }
        DialogMode::Downloading { items, .. } => {
            // 下载态与可用态保持一致的基础高度，避免原地切换时跳动
            let notes_h = measure_notes_box_height(dwrite, &fonts.body, items, width, s);
            (BASE_HEADER_HEIGHT * s + notes_h + BASE_FOOTER_HEIGHT * s).round()
        }
    };
    (width as i32, height as i32)
}

/// 计算弹窗各元素命中矩形与可滚动高度。
pub fn compute_layout(
    dwrite: &IDWriteFactory,
    fonts: &DialogFonts,
    mode: &DialogMode,
    width: f32,
    height: f32,
    dpi: u32,
) -> DialogLayout {
    let s = dpi_scale(dpi);
    let close_size = 28.0 * s;
    let close_btn = RectF {
        left: width - 16.0 * s - close_size,
        top: 16.0 * s,
        right: width - 16.0 * s,
        bottom: 16.0 * s + close_size,
    };
    let btn_h = 34.0 * s;
    let btn_gap = 10.0 * s;
    let btn_bottom = height - 18.0 * s;
    let btn_top = btn_bottom - btn_h;
    let right_edge = width - BASE_PAD_X * s;

    let status_buttons = |pri_w: f32, sec_w: Option<f32>| {
        let pri = RectF { left: right_edge - pri_w, top: btn_top, right: right_edge, bottom: btn_bottom };
        let sec = sec_w.map(|w| RectF { left: pri.left - btn_gap - w, top: btn_top, right: pri.left - btn_gap, bottom: btn_bottom });
        (Some(pri), sec)
    };

    let notes_metrics = |items: &[ReleaseNoteItem], err_reserve: f32| {
        let notes_top = BASE_HEADER_HEIGHT * s;
        let notes_bottom = height - BASE_FOOTER_HEIGHT * s - err_reserve;
        let notes_box = RectF { left: BASE_PAD_X * s, top: notes_top, right: right_edge, bottom: notes_bottom.max(notes_top + 48.0 * s) };
        let content_h = measure_notes_content_height(dwrite, &fonts.body, items, note_text_width(notes_box.width(), s), s);
        let max_scroll = (content_h - (notes_box.height() - BASE_NOTES_PAD_Y * 2.0 * s).max(1.0)).max(0.0);
        (notes_top, notes_box, max_scroll)
    };

    match mode {
        DialogMode::UpdateAvailable { items, error, .. } => {
            let err_reserve = if error.is_some() { (BASE_ERROR_BAR_HEIGHT + 8.0) * s } else { 0.0 };
            let (drag_area_bottom, notes_box, max_scroll) = notes_metrics(items, err_reserve);
            let error_box = error.as_ref().map(|_| RectF {
                left: BASE_PAD_X * s,
                top: notes_box.bottom + 8.0 * s,
                right: right_edge,
                bottom: notes_box.bottom + (8.0 + BASE_ERROR_BAR_HEIGHT) * s,
            });
            let (primary_btn, secondary_btn) = status_buttons(106.0 * s, Some(92.0 * s));
            DialogLayout { close_btn, drag_area_bottom, notes_box: Some(notes_box), error_box, primary_btn, secondary_btn, progress_bar: None, max_scroll }
        }
        DialogMode::Downloading { items, verifying, .. } => {
            let (drag_area_bottom, notes_box, max_scroll) = notes_metrics(items, 0.0);
            let (secondary_btn, progress_right) = if *verifying {
                (None, right_edge)
            } else {
                let sec = RectF { left: right_edge - 68.0 * s, top: btn_top, right: right_edge, bottom: btn_bottom };
                (Some(sec), sec.left - 14.0 * s)
            };
            let progress_bar = RectF { left: BASE_PAD_X * s, top: btn_bottom - 10.0 * s, right: progress_right, bottom: btn_bottom - 4.0 * s };
            DialogLayout { close_btn, drag_area_bottom, notes_box: Some(notes_box), error_box: None, primary_btn: None, secondary_btn, progress_bar: Some(progress_bar), max_scroll }
        }
        DialogMode::Info { .. } => {
            let (primary_btn, secondary_btn) = status_buttons(92.0 * s, None);
            DialogLayout { close_btn, drag_area_bottom: 52.0 * s, notes_box: None, error_box: None, primary_btn, secondary_btn, progress_bar: None, max_scroll: 0.0 }
        }
        DialogMode::Warn { retry_check, .. } => {
            let (primary_btn, secondary_btn) = status_buttons(88.0 * s, retry_check.then_some(78.0 * s));
            DialogLayout { close_btn, drag_area_bottom: 52.0 * s, notes_box: None, error_box: None, primary_btn, secondary_btn, progress_bar: None, max_scroll: 0.0 }
        }
    }
}

/// 根据客户区坐标判断命中的弹窗按钮。
pub fn hit_test_button(layout: &DialogLayout, x: f32, y: f32) -> Option<DialogButtonKind> {
    if contains(layout.close_btn, x, y) {
        return Some(DialogButtonKind::Close);
    }
    if layout.primary_btn.is_some_and(|r| contains(r, x, y)) {
        return Some(DialogButtonKind::Primary);
    }
    if layout.secondary_btn.is_some_and(|r| contains(r, x, y)) {
        return Some(DialogButtonKind::Secondary);
    }
    None
}

/// 计算更新列表内文字排版可用宽度。
pub fn note_text_width(box_width: f32, s: f32) -> f32 {
    (box_width - BASE_NOTES_PAD_X * 2.0 * s - BASE_NOTE_DOT_COL * s - 6.0 * s).max(80.0)
}

/// 测量单行文字实际显示宽度（用于版本胶囊自适应）。
pub fn measure_single_line_width(dwrite: &IDWriteFactory, fmt: &IDWriteTextFormat, text: &str) -> f32 {
    let wide: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        dwrite
            .CreateTextLayout(&wide, fmt, 400.0, 40.0)
            .ok()
            .and_then(|layout| {
                let mut m = DWRITE_TEXT_METRICS::default();
                layout.GetMetrics(&mut m).ok().map(|_| m.widthIncludingTrailingWhitespace)
            })
            .unwrap_or(48.0)
    }
}

fn measure_notes_box_height(dwrite: &IDWriteFactory, body_fmt: &IDWriteTextFormat, items: &[ReleaseNoteItem], window_w: f32, s: f32) -> f32 {
    let text_w = note_text_width(window_w - BASE_PAD_X * 2.0 * s, s);
    let desired = measure_notes_content_height(dwrite, body_fmt, items, text_w, s) + BASE_NOTES_PAD_Y * 2.0 * s;
    desired.clamp(BASE_NOTES_MIN_HEIGHT * s, BASE_NOTES_MAX_HEIGHT * s)
}

fn measure_notes_content_height(dwrite: &IDWriteFactory, body_fmt: &IDWriteTextFormat, items: &[ReleaseNoteItem], text_w: f32, s: f32) -> f32 {
    let mut total = 0.0f32;
    for (i, item) in items.iter().enumerate() {
        let wide: Vec<u16> = item.text.encode_utf16().collect();
        let h = unsafe {
            dwrite
                .CreateTextLayout(&wide, body_fmt, text_w, 1000.0)
                .ok()
                .and_then(|layout| {
                    let mut m = DWRITE_TEXT_METRICS::default();
                    layout.GetMetrics(&mut m).ok().map(|_| m.height)
                })
                .unwrap_or(18.0 * s)
                .max(18.0 * s)
        };
        total += h;
        if i + 1 < items.len() {
            total += BASE_NOTE_GAP * s;
        }
    }
    total
}

fn contains(rect: RectF, x: f32, y: f32) -> bool {
    x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom
}
