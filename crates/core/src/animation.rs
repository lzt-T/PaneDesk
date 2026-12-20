/// 完整展开或收缩过渡动画的基准时长（毫秒）。
pub const COLLAPSE_ANIM_DURATION_MS: f32 = 180.0;
/// 中途折返时动画的最小保护时长（毫秒），避免过快闪跳。
pub const COLLAPSE_ANIM_MIN_DURATION_MS: f32 = 80.0;

/// 单帧折叠动画采样结果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CollapseFrame {
    /// 当前帧对应的窗口物理像素高度。
    pub height: i32,
    /// 当前帧对应的内容区透明度（0.0..=1.0）。
    pub content_alpha: f32,
    /// 动画是否已到达终点。
    pub finished: bool,
}

/// 折叠/展开过渡动画参数与采样器（零平台依赖）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CollapseAnimation {
    start_height: i32,
    target_height: i32,
    collapsed_height: i32,
    expanded_height: i32,
    duration_ms: f32,
    collapsing: bool,
}

/// 三次方缓出曲线：起步响应迅捷、收尾柔和减速。
pub fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

impl CollapseAnimation {
    /// 根据当前高度与目标状态构造动画；中途折返时按剩余行程开方缩短时长。
    pub fn new(
        current_height: i32,
        collapsed_height: i32,
        expanded_height: i32,
        collapsing: bool,
    ) -> Self {
        let target_height = if collapsing {
            collapsed_height
        } else {
            expanded_height
        };
        let full_span = (expanded_height - collapsed_height).abs().max(1) as f32;
        let travel = (target_height - current_height).abs() as f32;
        let duration_ms = if travel <= 0.5 {
            0.0
        } else {
            (COLLAPSE_ANIM_DURATION_MS * (travel / full_span).clamp(0.0, 1.0).sqrt())
                .clamp(COLLAPSE_ANIM_MIN_DURATION_MS, COLLAPSE_ANIM_DURATION_MS)
        };
        Self {
            start_height: current_height,
            target_height,
            collapsed_height,
            expanded_height,
            duration_ms,
            collapsing,
        }
    }

    /// 判断当前动画是否无需逐帧过渡（起点与终点高度已一致）。
    pub fn is_noop(&self) -> bool {
        self.duration_ms <= 0.0
    }

    /// 返回动画结束时的目标像素高度。
    pub fn target_height(&self) -> i32 {
        self.target_height
    }

    /// 采样经过 `elapsed_ms` 毫秒后的高度、内容透明度与完成标志。
    pub fn sample(&self, elapsed_ms: f32) -> CollapseFrame {
        if self.duration_ms <= 0.0 || elapsed_ms >= self.duration_ms {
            return CollapseFrame {
                height: self.target_height,
                content_alpha: if self.collapsing { 0.0 } else { 1.0 },
                finished: true,
            };
        }

        let progress = ease_out_cubic((elapsed_ms / self.duration_ms).clamp(0.0, 1.0));
        let start = self.start_height as f32;
        let target = self.target_height as f32;
        let min_h = self.collapsed_height.min(self.expanded_height) as f32;
        let max_h = self.collapsed_height.max(self.expanded_height) as f32;
        let height_f = (start + (target - start) * progress).clamp(min_h, max_h);
        // 透明度仅由高度展开比例推导，确保中途折返时视觉完全连续
        let span = (self.expanded_height - self.collapsed_height).max(1) as f32;
        let open_ratio = ((height_f - self.collapsed_height as f32) / span).clamp(0.0, 1.0);
        let content_alpha = ((open_ratio - 0.12) / 0.72).clamp(0.0, 1.0);

        CollapseFrame {
            height: height_f.round() as i32,
            content_alpha,
            finished: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_out_cubic_endpoints_and_monotonic() {
        assert_eq!(ease_out_cubic(-0.5), 0.0);
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert_eq!(ease_out_cubic(1.5), 1.0);

        let a = ease_out_cubic(0.25);
        let b = ease_out_cubic(0.5);
        let c = ease_out_cubic(0.75);
        assert!(a > 0.25);
        assert!(a < b && b < c && c < 1.0);
    }

    #[test]
    fn full_collapse_and_expand_frames() {
        let collapse = CollapseAnimation::new(300, 38, 300, true);
        assert!(!collapse.is_noop());
        assert_eq!(collapse.target_height(), 38);

        let start = collapse.sample(0.0);
        assert_eq!(start.height, 300);
        assert_eq!(start.content_alpha, 1.0);
        assert!(!start.finished);

        let mid = collapse.sample(COLLAPSE_ANIM_DURATION_MS * 0.5);
        assert!(mid.height > 38 && mid.height < 300);
        assert!(mid.content_alpha < 1.0);
        assert!(!mid.finished);

        let end = collapse.sample(COLLAPSE_ANIM_DURATION_MS);
        assert_eq!(end.height, 38);
        assert_eq!(end.content_alpha, 0.0);
        assert!(end.finished);

        let expand = CollapseAnimation::new(38, 38, 300, false);
        assert!(!expand.is_noop());
        assert_eq!(expand.target_height(), 300);

        let e_start = expand.sample(0.0);
        assert_eq!(e_start.height, 38);
        assert_eq!(e_start.content_alpha, 0.0);
        assert!(!e_start.finished);

        let e_mid = expand.sample(COLLAPSE_ANIM_DURATION_MS * 0.5);
        assert!(e_mid.height > 38 && e_mid.height < 300);
        assert!(e_mid.content_alpha > 0.0);
        assert!(!e_mid.finished);

        let e_end = expand.sample(COLLAPSE_ANIM_DURATION_MS);
        assert_eq!(e_end.height, 300);
        assert_eq!(e_end.content_alpha, 1.0);
        assert!(e_end.finished);
    }

    #[test]
    fn reverse_mid_flight_shortens_duration_and_keeps_alpha_continuous() {
        let initial = CollapseAnimation::new(300, 38, 300, true);
        let at_mid = initial.sample(60.0);
        let reversed = CollapseAnimation::new(at_mid.height, 38, 300, false);
        let rev_start = reversed.sample(0.0);

        assert!(reversed.duration_ms < COLLAPSE_ANIM_DURATION_MS);
        assert!(reversed.duration_ms >= COLLAPSE_ANIM_MIN_DURATION_MS);
        assert_eq!(rev_start.height, at_mid.height);
        assert!((rev_start.content_alpha - at_mid.content_alpha).abs() < 0.01);
    }

    #[test]
    fn noop_when_already_at_target() {
        let anim = CollapseAnimation::new(38, 38, 300, true);
        assert!(anim.is_noop());
        let frame = anim.sample(0.0);
        assert_eq!(frame.height, 38);
        assert_eq!(frame.content_alpha, 0.0);
        assert!(frame.finished);
    }
}
