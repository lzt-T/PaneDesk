use crate::model::{DesktopEntry, DisplayMonitorInfo, FenceRect, IconSize};
use std::cmp::Ordering;

/// 基准（96 DPI）标题栏高度。
pub const BASE_TITLE_HEIGHT: f32 = 38.0;
/// 基准（96 DPI）内容区内边距。
pub const BASE_CONTENT_PADDING: f32 = 12.0;
/// 拖拽网格吸附步长（像素）。
pub const SNAP_GRID_SIZE: i32 = 16;
/// 工作区边缘磁吸阈值（像素）。
pub const EDGE_SNAP_THRESHOLD: i32 = 12;
/// 盒子最小宽度（96 DPI）。
pub const BASE_MIN_WIDTH: i32 = 180;
/// 盒子最小展开高度（96 DPI）。
pub const BASE_MIN_HEIGHT: i32 = 140;

/// 需要从桌面盒子中自动忽略的系统内部文件名（小写）。
const IGNORED_SYSTEM_NAMES: &[&str] = &["desktop.ini", "thumbs.db", "$recycle.bin"];

/// 某个尺寸与 DPI 下的图标网格布局参数。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridMetrics {
    pub scale: f32,
    pub title_height: f32,
    pub padding: f32,
    pub cell_width: f32,
    pub cell_height: f32,
    pub icon_size: f32,
    pub columns: usize,
    pub content_width: f32,
    pub content_height: f32,
}

/// 单个单元格的浮点矩形区域（客户区坐标）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectF {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl RectF {
    /// 判断指定点是否位于矩形内。
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    /// 返回矩形宽度。
    pub fn width(&self) -> f32 {
        self.right - self.left
    }

    /// 返回矩形高度。
    pub fn height(&self) -> f32 {
        self.bottom - self.top
    }
}

/// 将 DPI 转换为缩放系数（以 96 DPI 为 1.0）。
pub fn dpi_scale(dpi: u32) -> f32 {
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

/// 计算折叠状态下的窗口像素高度。
pub fn collapsed_height(dpi: u32) -> i32 {
    (BASE_TITLE_HEIGHT * dpi_scale(dpi)).round() as i32
}

/// 计算当前窗口尺寸与 DPI 对应的最小宽高约束。
pub fn min_fence_size(dpi: u32) -> (i32, i32) {
    let scale = dpi_scale(dpi);
    (
        (BASE_MIN_WIDTH as f32 * scale).round() as i32,
        (BASE_MIN_HEIGHT as f32 * scale).round() as i32,
    )
}

/// 指定图标档位在 96 DPI 下的基准单元格宽高与图标渲染尺寸。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IconCellPreset {
    pub cell_width: f32,
    pub cell_height: f32,
    pub icon_size: f32,
}

/// 返回指定图标尺寸档位对应的 96 DPI 基准网格参数。
pub fn icon_cell_preset(size: IconSize) -> IconCellPreset {
    match size {
        IconSize::Small => IconCellPreset {
            cell_width: 74.0,
            cell_height: 82.0,
            icon_size: 32.0,
        },
        IconSize::Medium => IconCellPreset {
            cell_width: 78.0,
            cell_height: 88.0,
            icon_size: 36.0,
        },
        IconSize::Large => IconCellPreset {
            cell_width: 88.0,
            cell_height: 98.0,
            icon_size: 48.0,
        },
    }
}

/// 根据客户区宽高、DPI 与图标档位计算图标网格度量信息。
pub fn compute_grid_metrics(
    client_width: f32,
    client_height: f32,
    dpi: u32,
    icon_size: IconSize,
) -> GridMetrics {
    let scale = dpi_scale(dpi);
    let preset = icon_cell_preset(icon_size);
    let title_height = BASE_TITLE_HEIGHT * scale;
    let padding = BASE_CONTENT_PADDING * scale;
    let cell_width = preset.cell_width * scale;
    let cell_height = preset.cell_height * scale;
    let icon_size = preset.icon_size * scale;
    // 为右侧滚动条预留细微空间，避免文字贴边
    let inner_width = (client_width - padding * 2.0 - 4.0 * scale).max(cell_width);
    let columns = (inner_width / cell_width).floor().max(1.0) as usize;
    let content_height = (client_height - title_height).max(0.0);

    GridMetrics {
        scale,
        title_height,
        padding,
        cell_width,
        cell_height,
        icon_size,
        columns,
        content_width: inner_width,
        content_height,
    }
}

/// 计算第 `index` 个条目在客户区中的矩形（已应用垂直滚动偏移）。
pub fn item_rect_at(metrics: &GridMetrics, index: usize, scroll_y: f32) -> RectF {
    let row = index / metrics.columns;
    let col = index % metrics.columns;
    let total_grid_width = metrics.columns as f32 * metrics.cell_width;
    let extra_x = ((metrics.content_width - total_grid_width) * 0.5).max(0.0);
    let left = metrics.padding + extra_x + col as f32 * metrics.cell_width;
    let top = metrics.title_height + metrics.padding + row as f32 * metrics.cell_height - scroll_y;
    RectF {
        left,
        top,
        right: left + metrics.cell_width,
        bottom: top + metrics.cell_height,
    }
}

/// 计算内容总高度与最大垂直滚动偏移量。
pub fn max_scroll_offset(metrics: &GridMetrics, item_count: usize) -> f32 {
    if item_count == 0 {
        return 0.0;
    }
    let rows = item_count.div_ceil(metrics.columns);
    let total_height = metrics.padding * 2.0 + rows as f32 * metrics.cell_height;
    (total_height - metrics.content_height).max(0.0)
}

/// 根据客户区鼠标坐标命中条目索引；若在标题栏或空白区域则返回 `None`。
pub fn hit_test_item(
    metrics: &GridMetrics,
    item_count: usize,
    scroll_y: f32,
    x: f32,
    y: f32,
) -> Option<usize> {
    if y < metrics.title_height || item_count == 0 {
        return None;
    }
    for index in 0..item_count {
        let rect = item_rect_at(metrics, index, scroll_y);
        if rect.contains(x, y) {
            return Some(index);
        }
    }
    None
}

/// 根据客户区鼠标坐标计算拖拽实时让位时的目标网格槽位索引（`0..total_slots`）；
/// 空槽或位于标题栏时返回 `None`。
pub fn hit_test_grid_slot(
    metrics: &GridMetrics,
    total_slots: usize,
    scroll_y: f32,
    x: f32,
    y: f32,
) -> Option<usize> {
    if total_slots == 0 || y < metrics.title_height {
        return None;
    }

    let total_grid_width = metrics.columns as f32 * metrics.cell_width;
    let extra_x = ((metrics.content_width - total_grid_width) * 0.5).max(0.0);
    let grid_left = metrics.padding + extra_x;
    let grid_top = metrics.title_height + metrics.padding - scroll_y;

    let max_row = (total_slots - 1) / metrics.columns;
    let raw_row = ((y - grid_top) / metrics.cell_height).floor() as isize;
    if raw_row > max_row as isize {
        return Some(total_slots - 1);
    }

    let row = raw_row.clamp(0, max_row as isize) as usize;
    let raw_col = ((x - grid_left) / metrics.cell_width).floor() as isize;
    let col = raw_col.clamp(0, (metrics.columns - 1) as isize) as usize;
    Some((row * metrics.columns + col).min(total_slots - 1))
}

/// 判断指定文件名是否属于应隐藏的系统内部文件。
pub fn is_ignored_system_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    IGNORED_SYSTEM_NAMES.contains(&lower.as_str())
}

/// 按“文件夹优先，其次名称不区分大小写”排序桌面条目。
pub fn sort_entries(entries: &mut [DesktopEntry]) {
    entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => a
            .display_name
            .to_lowercase()
            .cmp(&b.display_name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name)),
    });
}

/// 对整数坐标执行网格吸附。
fn snap_to_step(value: i32, step: i32) -> i32 {
    if step <= 1 {
        return value;
    }
    let remainder = value.rem_euclid(step);
    if remainder * 2 >= step {
        value + (step - remainder)
    } else {
        value - remainder
    }
}

/// 对拖拽结束后的盒子位置执行 16px 网格吸附与工作区边缘 12px 磁吸。
pub fn snap_rect_to_grid_and_edges(rect: FenceRect, work_area: FenceRect) -> FenceRect {
    let mut x = snap_to_step(rect.x, SNAP_GRID_SIZE);
    let mut y = snap_to_step(rect.y, SNAP_GRID_SIZE);

    if (x - work_area.x).abs() <= EDGE_SNAP_THRESHOLD {
        x = work_area.x;
    } else if (x + rect.width - work_area.right()).abs() <= EDGE_SNAP_THRESHOLD {
        x = work_area.right() - rect.width;
    }

    if (y - work_area.y).abs() <= EDGE_SNAP_THRESHOLD {
        y = work_area.y;
    } else if (y + rect.height - work_area.bottom()).abs() <= EDGE_SNAP_THRESHOLD {
        y = work_area.bottom() - rect.height;
    }

    clamp_rect_to_work_area(FenceRect::new(x, y, rect.width, rect.height), work_area)
}

/// 计算将原始宽高为 `(src_w, src_h)` 的位图等比完整居中放入 `bounds` 后的目标矩形。
pub fn aspect_fit_rect(bounds: RectF, src_w: f32, src_h: f32) -> RectF {
    let bw = bounds.width();
    let bh = bounds.height();
    if src_w <= 0.0 || src_h <= 0.0 || bw <= 0.0 || bh <= 0.0 {
        return bounds;
    }
    let ratio = (bw / src_w).min(bh / src_h);
    let draw_w = src_w * ratio;
    let draw_h = src_h * ratio;
    let left = bounds.left + (bw - draw_w) * 0.5;
    let top = bounds.top + (bh - draw_h) * 0.5;
    RectF {
        left,
        top,
        right: left + draw_w,
        bottom: top + draw_h,
    }
}

/// 将矩形夹紧在工作区可视范围内，避免盒子跑到屏幕外面。
pub fn clamp_rect_to_work_area(rect: FenceRect, work_area: FenceRect) -> FenceRect {
    let width = rect.width.min(work_area.width.max(1));
    let height = rect.height.min(work_area.height.max(1));
    let max_x = work_area.right() - width;
    let max_y = work_area.bottom() - height;
    let x = rect.x.clamp(work_area.x, max_x.max(work_area.x));
    let y = rect.y.clamp(work_area.y, max_y.max(work_area.y));
    FenceRect::new(x, y, width, height)
}

/// 从多个显示器中选出与目标矩形相交面积最大的工作区；无相交时返回主屏或首屏。
pub fn select_work_area(monitors: &[DisplayMonitorInfo], rect: FenceRect) -> FenceRect {
    if monitors.is_empty() {
        return rect;
    }
    let best = monitors
        .iter()
        .max_by_key(|m| {
            let ix = (rect.right().min(m.right) - rect.x.max(m.left)).max(0);
            let iy = (rect.bottom().min(m.bottom) - rect.y.max(m.top)).max(0);
            ix as i64 * iy as i64
        })
        .unwrap_or(&monitors[0]);
    FenceRect::new(best.left, best.top, best.width(), best.height())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_metrics_and_hit_test() {
        let metrics = compute_grid_metrics(380.0, 480.0, 96, IconSize::Medium);
        assert_eq!(metrics.columns, 4);

        let first = item_rect_at(&metrics, 0, 0.0);
        assert_eq!(
            hit_test_item(&metrics, 6, 0.0, first.left + 10.0, first.top + 10.0),
            Some(0)
        );
        // 标题栏区域不应命中图标
        assert_eq!(hit_test_item(&metrics, 6, 0.0, 40.0, 10.0), None);
        // 滚动后顶部偏移应正确反映到命中测试
        let scrolled = item_rect_at(&metrics, 4, 20.0);
        assert_eq!(
            hit_test_item(&metrics, 6, 20.0, scrolled.left + 5.0, scrolled.top + 5.0),
            Some(4)
        );
    }

    #[test]
    fn snap_and_clamp_work_area() {
        let area = FenceRect::new(0, 0, 1920, 1040);
        // 靠近右边缘时自动磁吸到右边界
        let near_right = FenceRect::new(1920 - 380 - 8, 25, 380, 480);
        let snapped = snap_rect_to_grid_and_edges(near_right, area);
        assert_eq!(snapped.x, 1920 - 380);
        assert_eq!(snapped.y, 32);

        // 超出屏幕边界时夹紧在可视范围内
        let out_of_bounds = FenceRect::new(-120, 900, 380, 480);
        let clamped = clamp_rect_to_work_area(out_of_bounds, area);
        assert_eq!(clamped.x, 0);
        assert_eq!(clamped.y, 1040 - 480);
    }

    #[test]
    fn filter_and_sort_entries() {
        assert!(is_ignored_system_name("desktop.ini"));
        assert!(is_ignored_system_name("Thumbs.db"));
        assert!(!is_ignored_system_name("notes.txt"));

        let mut items = vec![
            DesktopEntry::new("zebra.txt".into(), "C:\\zebra.txt".into(), false),
            DesktopEntry::new("Alpha.lnk".into(), "C:\\Alpha.lnk".into(), false),
            DesktopEntry::new("Work".into(), "C:\\Work".into(), true),
        ];
        sort_entries(&mut items);

        assert_eq!(items[0].display_name, "Work");
        assert_eq!(items[1].display_name, "Alpha");
        assert!(items[1].is_shortcut);
        assert_eq!(items[2].display_name, "zebra.txt");
    }

    #[test]
    fn grid_slot_hit_test_for_reflow() {
        let metrics = compute_grid_metrics(380.0, 480.0, 96, IconSize::Medium);
        assert_eq!(metrics.columns, 4);

        // 空槽或标题栏返回 None
        assert_eq!(hit_test_grid_slot(&metrics, 0, 0.0, 40.0, 80.0), None);
        assert_eq!(hit_test_grid_slot(&metrics, 6, 0.0, 40.0, 10.0), None);

        // 命中具体单元格
        let cell0 = item_rect_at(&metrics, 0, 0.0);
        assert_eq!(
            hit_test_grid_slot(&metrics, 6, 0.0, cell0.left + 12.0, cell0.top + 12.0),
            Some(0)
        );
        let cell5 = item_rect_at(&metrics, 5, 0.0);
        assert_eq!(
            hit_test_grid_slot(&metrics, 6, 0.0, cell5.left + 20.0, cell5.top + 20.0),
            Some(5)
        );

        // 末行右侧空白和末行下方空白夹紧到最后一个槽位
        assert_eq!(
            hit_test_grid_slot(&metrics, 6, 0.0, cell5.right + 120.0, cell5.top + 10.0),
            Some(5)
        );
        assert_eq!(
            hit_test_grid_slot(&metrics, 6, 0.0, cell0.left + 10.0, cell5.bottom + 90.0),
            Some(5)
        );

        // 左侧空白夹紧到该行首列
        let cell4 = item_rect_at(&metrics, 4, 0.0);
        assert_eq!(
            hit_test_grid_slot(&metrics, 6, 0.0, 1.0, cell4.top + 10.0),
            Some(4)
        );

        // 滚动偏移后的命中
        let scrolled = item_rect_at(&metrics, 4, 36.0);
        assert_eq!(
            hit_test_grid_slot(&metrics, 6, 36.0, scrolled.left + 8.0, scrolled.top + 8.0),
            Some(4)
        );
    }

    #[test]
    fn aspect_fit_preserves_ratio_and_centers() {
        let bounds = RectF {
            left: 10.0,
            top: 20.0,
            right: 58.0,
            bottom: 68.0,
        };

        // 正方形铺满整个目标框
        assert_eq!(aspect_fit_rect(bounds, 64.0, 64.0), bounds);

        // 2:1 宽图应水平占满 48，垂直居中高 24
        let wide = aspect_fit_rect(bounds, 200.0, 100.0);
        assert_eq!(wide.left, 10.0);
        assert_eq!(wide.right, 58.0);
        assert_eq!(wide.top, 32.0);
        assert_eq!(wide.bottom, 56.0);

        // 1:2 竖图应垂直占满 48，水平居中宽 24
        let tall = aspect_fit_rect(bounds, 100.0, 200.0);
        assert_eq!(tall.left, 22.0);
        assert_eq!(tall.right, 46.0);
        assert_eq!(tall.top, 20.0);
        assert_eq!(tall.bottom, 68.0);

        // 零尺寸回退原矩形
        assert_eq!(aspect_fit_rect(bounds, 0.0, 100.0), bounds);
        assert_eq!(aspect_fit_rect(bounds, 100.0, -1.0), bounds);
    }

    #[test]
    fn icon_size_presets_monotonic_and_fit_two_lines() {
        let small = icon_cell_preset(IconSize::Small);
        let medium = icon_cell_preset(IconSize::Medium);
        let large = icon_cell_preset(IconSize::Large);

        assert!(small.icon_size < medium.icon_size && medium.icon_size < large.icon_size);
        assert!(small.cell_width < medium.cell_width && medium.cell_width < large.cell_width);
        assert!(small.cell_height < medium.cell_height && medium.cell_height < large.cell_height);

        // 扣除纵向边距（顶部 8 + 图文间距 4 + 底部 3 = 15）后，每档至少为两行标签留足 34px
        for preset in [small, medium, large] {
            let label_height = preset.cell_height - preset.icon_size - 15.0;
            assert!(
                label_height >= 34.0,
                "label_height too small: {label_height} for preset {preset:?}"
            );
        }
    }
}
