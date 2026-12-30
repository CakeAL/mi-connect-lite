//! Cross-platform display scale, density, and viewport rules for standalone application windows.

use serde::{Deserialize, Serialize};

/// Pixel alignment granularity used by `HyperOS` virtual display resizing (`type=12` rounds down to
/// 16-pixel multiples on Xiaomi 16).
pub const APP_WINDOW_PIXEL_ALIGN: u32 = 16;

/// Maximum single-axis pixel dimension for power-saving standard mode (`2.0x`).
pub const APP_WINDOW_NATIVE_MAX_EDGE: u32 = 2400;

/// Maximum single-axis pixel dimension for balanced tablet mode (`3.0x`, matches Xiaomi 16's
/// 16px-aligned `3040x2032` display size).
pub const APP_WINDOW_MAX_EDGE: u32 = 3040;

/// Maximum single-axis pixel dimension for HD tablet mode (`3.6x`, verified `3840x2560` HEVC on
/// Xiaomi 16).
pub const APP_WINDOW_COMPACT_MAX_EDGE: u32 = 3840;

/// Maximum single-axis pixel dimension for ultra-compact 4K+ mode (`4.0x`).
pub const APP_WINDOW_HIGH_RES_MAX_EDGE: u32 = 4096;

/// Minimum single-axis pixel dimension requested for a virtual application display (16px-aligned).
pub const APP_WINDOW_MIN_EDGE: u32 = 368;

/// Minimum custom virtual display density (dpi) accepted when non-zero.
pub const APP_WINDOW_MIN_DENSITY_DPI: u32 = 160;

/// Maximum custom virtual display density (dpi) accepted when non-zero.
pub const APP_WINDOW_MAX_DENSITY_DPI: u32 = 640;

/// Default 3:2 logical tablet canvas width (in desktop points) when no window size is available.
pub const APP_WINDOW_DEFAULT_LOGICAL_WIDTH: f64 = 1080.0;

/// Default 3:2 logical tablet canvas height (in desktop points) when no window size is available.
pub const APP_WINDOW_DEFAULT_LOGICAL_HEIGHT: f64 = 720.0;

/// User-selectable display scale preset for standalone phone application windows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppDisplayScale {
    /// Power-saving standard mode (`2.0x`, up to `2400 px`, phone-default DPI).
    Native,
    /// Balanced tablet mode (`3.0x`, up to `3040 px`, `240 dpi` hint).
    Tablet,
    /// HD tablet mode (`3.6x`, up to `3840 px`, `180 dpi` hint) — default for tablet-like UI scale.
    #[default]
    Compact,
    /// Ultra-compact 4K+ mode (`4.0x`, up to `4096 px`, `160 dpi` hint).
    HighRes,
}

impl AppDisplayScale {
    /// Parses a scale mode string (`"native"`, `"tablet"`, `"compact"`, `"high_res"`).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "native" | "phone" | "standard" => Some(Self::Native),
            "tablet" | "balanced" => Some(Self::Tablet),
            "compact" | "hd" | "hd_tablet" => Some(Self::Compact),
            "high_res" | "highres" | "high-res" | "ultra" => Some(Self::HighRes),
            _ => None,
        }
    }

    /// Canonical `snake_case` identifier shared across FFI and preferences.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Tablet => "tablet",
            Self::Compact => "compact",
            Self::HighRes => "high_res",
        }
    }

    /// Requested Android virtual display density hint in dpi (`0` keeps the phone's native density).
    #[must_use]
    pub const fn density_dpi(self) -> u32 {
        match self {
            Self::Native => 0,
            Self::Tablet => 240,
            Self::Compact => 180,
            Self::HighRes => 160,
        }
    }

    /// Desired pixel-to-point multiplier scaled by 100 (e.g. `360` = `3.6x`).
    #[must_use]
    pub const fn pixel_scale_x100(self) -> u32 {
        match self {
            Self::Native => 200,
            Self::Tablet => 300,
            Self::Compact => 360,
            Self::HighRes => 400,
        }
    }

    /// Maximum single-axis pixel budget for this preset (16px-aligned).
    #[must_use]
    pub const fn max_edge(self) -> u32 {
        match self {
            Self::Native => APP_WINDOW_NATIVE_MAX_EDGE,
            Self::Tablet => APP_WINDOW_MAX_EDGE,
            Self::Compact => APP_WINDOW_COMPACT_MAX_EDGE,
            Self::HighRes => APP_WINDOW_HIGH_RES_MAX_EDGE,
        }
    }

    /// Steps toward smaller UI / higher information density (`⌘-`).
    #[must_use]
    pub const fn smaller_ui(self) -> Self {
        match self {
            Self::Native => Self::Tablet,
            Self::Tablet => Self::Compact,
            Self::Compact | Self::HighRes => Self::HighRes,
        }
    }

    /// Steps toward larger UI / lower information density (`⌘+`).
    #[must_use]
    pub const fn larger_ui(self) -> Self {
        match self {
            Self::HighRes => Self::Compact,
            Self::Compact => Self::Tablet,
            Self::Tablet | Self::Native => Self::Native,
        }
    }
}

/// 16-pixel-aligned virtual display pixel viewport and density sent to the phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppViewport {
    /// Requested virtual display width in pixels (16px-aligned, clamped to `[368, 4096]`).
    pub width: u32,
    /// Requested virtual display height in pixels (16px-aligned, clamped to `[368, 4096]`).
    pub height: u32,
    /// Requested Android display density hint in dpi (`0` = phone default).
    pub density: u32,
    /// Active scale preset used to compute this viewport.
    pub scale: AppDisplayScale,
}

/// Tracks actual type-12 requests for one standalone application session.
///
/// A phone may report a smaller encoded resolution than the requested
/// virtual display. Only the desktop canvas and density determine a new
/// request. Repeated stream reports never drive another resize.
#[derive(Debug, Default)]
pub struct AppViewportSync {
    sent: Option<AppViewport>,
    pending: Option<(AppViewport, std::time::Instant)>,
}

impl AppViewportSync {
    /// Whether this display has received its first streaming-time resize.
    #[must_use]
    pub const fn initialized(&self) -> bool {
        self.sent.is_some()
    }

    /// Applies the first streaming target or a user-selected density immediately.
    /// Returns true only when the aligned wire dimensions or density changed.
    #[must_use]
    pub fn apply(&mut self, target: AppViewport) -> bool {
        self.pending = None;
        self.sent.replace(target) != Some(target)
    }

    /// Polls the canvas during an edge drag. Restart the quiet period for
    /// each distinct 16-pixel target and cancel if the drag was undone.
    #[must_use]
    pub fn after_drag(&mut self, target: AppViewport, now: std::time::Instant) -> bool {
        if self.sent == Some(target) {
            self.pending = None;
            return false;
        }
        match self.pending {
            Some((candidate, since)) if candidate == target => {
                now.saturating_duration_since(since) >= std::time::Duration::from_millis(280)
                    && self.apply(target)
            }
            _ => {
                self.pending = Some((target, now));
                false
            }
        }
    }
}

/// Visible area of an application frame, in source pixels. A control report
/// can describe a different virtual display than the current decoded frame.
/// Remove only genuine codec alignment padding, never a rescaled viewport.
#[must_use]
pub fn app_visible_extent(decoded: (u32, u32), reported: (u32, u32)) -> (u32, u32) {
    let aligned = |source: u32, visible: u32| {
        visible > 0
            && (source == visible
                || [16, 32, 64]
                    .into_iter()
                    .any(|block| visible.checked_next_multiple_of(block) == Some(source)))
    };
    if aligned(decoded.0, reported.0) && aligned(decoded.1, reported.1) {
        reported
    } else {
        decoded
    }
}

/// Computes the default initial 3:2 tablet viewport for a standalone application window.
#[must_use]
pub fn initial_app_viewport(scale: AppDisplayScale) -> AppViewport {
    app_viewport_for_logical_size(
        APP_WINDOW_DEFAULT_LOGICAL_WIDTH,
        APP_WINDOW_DEFAULT_LOGICAL_HEIGHT,
        scale,
    )
}

/// Computes a 16-pixel-aligned virtual display viewport and density for a desktop canvas size
/// in logical points (e.g. macOS `NSView.bounds.size` or Windows DIPs).
///
/// Non-positive or non-finite inputs fall back to [`initial_app_viewport`].
#[must_use]
pub fn app_viewport_for_logical_size(
    logical_width: f64,
    logical_height: f64,
    scale: AppDisplayScale,
) -> AppViewport {
    if !logical_width.is_finite()
        || !logical_height.is_finite()
        || logical_width <= 0.0
        || logical_height <= 0.0
    {
        return initial_app_viewport(scale);
    }

    let max_edge = scale.max_edge();
    let max_logical = logical_width.max(logical_height).max(1.0);
    let target_scale = f64::from(scale.pixel_scale_x100()) / 100.0;
    let effective_scale = target_scale.min(f64::from(max_edge) / max_logical);

    AppViewport {
        width: align_16_edge(logical_width * effective_scale, max_edge),
        height: align_16_edge(logical_height * effective_scale, max_edge),
        density: scale.density_dpi(),
        scale,
    }
}

/// Clamps raw pixel dimensions (16px-aligned) and density to protocol-safe bounds.
#[must_use]
pub fn normalize_app_viewport(width: u32, height: u32, density: u32) -> AppViewport {
    let clamped_w = align_16_u32(width, APP_WINDOW_HIGH_RES_MAX_EDGE);
    let clamped_h = align_16_u32(height, APP_WINDOW_HIGH_RES_MAX_EDGE);
    let clamped_density = if density == 0 {
        0
    } else {
        density.clamp(APP_WINDOW_MIN_DENSITY_DPI, APP_WINDOW_MAX_DENSITY_DPI)
    };
    let longest = clamped_w.max(clamped_h);
    let scale = match clamped_density {
        0 => AppDisplayScale::Native,
        d if d <= 160 || longest > APP_WINDOW_COMPACT_MAX_EDGE => AppDisplayScale::HighRes,
        d if d <= 180 || longest > APP_WINDOW_MAX_EDGE => AppDisplayScale::Compact,
        _ => AppDisplayScale::Tablet,
    };
    AppViewport {
        width: clamped_w,
        height: clamped_h,
        density: clamped_density,
        scale,
    }
}

/// Which edge or corner the user is dragging while interactively resizing a mirror window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeEdge {
    /// Left border.
    Left,
    /// Right border.
    Right,
    /// Top border.
    Top,
    /// Bottom border.
    Bottom,
    /// Top-left corner.
    TopLeft,
    /// Top-right corner.
    TopRight,
    /// Bottom-left corner.
    BottomLeft,
    /// Bottom-right corner.
    BottomRight,
}

/// Geometry parameters for [`aspect_locked_outer_rect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AspectLockBounds {
    /// Phone video width in pixels.
    pub phone_w: u32,
    /// Phone video height in pixels.
    pub phone_h: u32,
    /// Total horizontal non-canvas chrome in physical pixels (OS frame + side rail).
    pub chrome_w: i32,
    /// Total vertical non-canvas chrome in physical pixels (OS frame + bottom dock + banners).
    pub chrome_h: i32,
    /// Minimum canvas width in physical pixels.
    pub min_canvas_w: i32,
    /// Minimum canvas height in physical pixels.
    pub min_canvas_h: i32,
    /// Optional monitor usable work area `[left, top, right, bottom]` in physical pixels.
    pub work_area: Option<[i32; 4]>,
}

/// Locks a proposed outer window rectangle `[left, top, right, bottom]` (in physical pixels)
/// to the phone's video aspect ratio so the mirror window hugs the picture with no black bars.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn aspect_locked_outer_rect(
    proposed: [i32; 4],
    edge: ResizeEdge,
    bounds: AspectLockBounds,
) -> [i32; 4] {
    let AspectLockBounds {
        phone_w,
        phone_h,
        chrome_w,
        chrome_h,
        min_canvas_w,
        min_canvas_h,
        work_area,
    } = bounds;
    if phone_w == 0 || phone_h == 0 {
        return proposed;
    }
    let aspect = (f64::from(phone_w) / f64::from(phone_h)).clamp(0.25, 4.0);
    let chrome_w = chrome_w.max(0);
    let chrome_h = chrome_h.max(0);

    // Derive proportional minimum canvas edges so neither axis is clamped independently.
    let min_width = f64::from(min_canvas_w.max(1));
    let min_height = f64::from(min_canvas_h.max(1));
    let eff_min_height = min_height.max(min_width / aspect);
    let eff_min_width = eff_min_height * aspect;

    let (max_width, max_height) = if let Some([work_left, work_top, work_right, work_bottom]) =
        work_area
    {
        let avail_width = f64::from((work_right - work_left - chrome_w).max(1)).max(eff_min_width);
        let avail_height =
            f64::from((work_bottom - work_top - chrome_h).max(1)).max(eff_min_height);
        (avail_width, avail_height)
    } else {
        (f64::INFINITY, f64::INFINITY)
    };

    let [left, top, right, bottom] = proposed;
    let canvas_width = f64::from((right - left - chrome_w).max(1));
    let canvas_height = f64::from((bottom - top - chrome_h).max(1));

    let (mut target_width, mut target_height) = match edge {
        ResizeEdge::Left | ResizeEdge::Right => {
            let width = canvas_width.clamp(eff_min_width, max_width);
            (width, width / aspect)
        }
        ResizeEdge::Top | ResizeEdge::Bottom => {
            let height = canvas_height.clamp(eff_min_height, max_height);
            (height * aspect, height)
        }
        ResizeEdge::TopLeft
        | ResizeEdge::TopRight
        | ResizeEdge::BottomLeft
        | ResizeEdge::BottomRight => {
            let height = f64::midpoint(canvas_width / aspect, canvas_height)
                .clamp(eff_min_height, max_height);
            (height * aspect, height)
        }
    };

    if target_width > max_width {
        target_width = max_width;
        target_height = target_width / aspect;
    }
    if target_height > max_height {
        target_height = max_height;
        target_width = target_height * aspect;
    }
    if target_width < eff_min_width {
        target_width = eff_min_width;
        target_height = target_width / aspect;
    }
    if target_height < eff_min_height {
        target_height = eff_min_height;
        target_width = target_height * aspect;
    }

    let final_width = (target_width.round() as i32)
        .max(1)
        .saturating_add(chrome_w);
    let final_height = (target_height.round() as i32)
        .max(1)
        .saturating_add(chrome_h);

    let (out_left, out_right) = match edge {
        ResizeEdge::Left | ResizeEdge::TopLeft | ResizeEdge::BottomLeft => {
            (right - final_width, right)
        }
        ResizeEdge::Right | ResizeEdge::TopRight | ResizeEdge::BottomRight => {
            (left, left + final_width)
        }
        ResizeEdge::Top | ResizeEdge::Bottom => {
            let mid = left + (right - left) / 2;
            let aligned_left = mid - final_width / 2;
            (aligned_left, aligned_left + final_width)
        }
    };
    let (out_top, out_bottom) = match edge {
        ResizeEdge::Top | ResizeEdge::TopLeft | ResizeEdge::TopRight => {
            (bottom - final_height, bottom)
        }
        ResizeEdge::Bottom
        | ResizeEdge::BottomLeft
        | ResizeEdge::BottomRight
        | ResizeEdge::Left
        | ResizeEdge::Right => (top, top + final_height),
    };

    clamp_rect_to_work_area([out_left, out_top, out_right, out_bottom], work_area)
}

fn clamp_rect_to_work_area(mut rect: [i32; 4], work_area: Option<[i32; 4]>) -> [i32; 4] {
    let Some([work_left, work_top, work_right, work_bottom]) = work_area else {
        return rect;
    };
    if rect[2] > work_right {
        let shift = rect[2] - work_right;
        rect[0] -= shift;
        rect[2] -= shift;
    }
    if rect[0] < work_left {
        let shift = work_left - rect[0];
        rect[0] += shift;
        rect[2] += shift;
    }
    if rect[3] > work_bottom {
        let shift = rect[3] - work_bottom;
        rect[1] -= shift;
        rect[3] -= shift;
    }
    if rect[1] < work_top {
        let shift = work_top - rect[1];
        rect[1] += shift;
        rect[3] += shift;
    }
    rect
}

fn align_16_edge(value: f64, max_edge: u32) -> u32 {
    if !value.is_finite() || value <= 0.0 {
        return APP_WINDOW_MIN_EDGE;
    }
    let step = f64::from(APP_WINDOW_PIXEL_ALIGN);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rounded = ((value / step).round() as u32).saturating_mul(APP_WINDOW_PIXEL_ALIGN);
    rounded.clamp(APP_WINDOW_MIN_EDGE, max_edge)
}

fn align_16_u32(value: u32, max_edge: u32) -> u32 {
    let clamped = value.clamp(APP_WINDOW_MIN_EDGE, max_edge);
    let aligned = clamped & !(APP_WINDOW_PIXEL_ALIGN - 1);
    aligned.max(APP_WINDOW_MIN_EDGE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_frame_ignores_stale_dimensions_but_removes_alignment_padding() {
        for reported in [(1280, 2772), (2972, 1980), (3840, 2304), (0, 0)] {
            assert_eq!(app_visible_extent((3840, 2560), reported), (3840, 2560));
        }
        assert_eq!(app_visible_extent((2972, 1980), (3840, 2560)), (2972, 1980));
        assert_eq!(app_visible_extent((2976, 1984), (2972, 1980)), (2972, 1980));
        assert_eq!(app_visible_extent((1088, 2432), (1080, 2400)), (1080, 2400));
    }

    #[test]
    fn app_resize_waits_for_the_last_distinct_wire_target() {
        use std::time::{Duration, Instant};

        let mut sync = AppViewportSync::default();
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let target = |h| app_viewport_for_logical_size(1080.0, h, AppDisplayScale::Compact);
        assert!(sync.apply(target(720.0)));
        assert!(!sync.apply(target(721.0)));
        assert!(!sync.after_drag(target(690.0), at(1)));
        assert!(!sync.after_drag(target(685.0), at(240)));
        assert!(!sync.after_drag(target(685.0), at(519)));
        assert!(sync.after_drag(target(685.0), at(520)));
        assert!(!sync.after_drag(target(685.0), at(999)));
        assert!(!sync.after_drag(target(700.0), at(1000)));
        assert!(!sync.after_drag(target(685.0), at(1100)));
        assert!(!sync.after_drag(target(700.0), at(2000)));
        assert!(sync.apply(initial_app_viewport(AppDisplayScale::Tablet)));
        assert!(!sync.after_drag(target(700.0), at(3000)));
    }

    #[test]
    fn initial_viewports_follow_four_aligned_tiers() {
        let native = initial_app_viewport(AppDisplayScale::Native);
        assert_eq!(
            (native.width, native.height, native.density),
            (2160, 1440, 0)
        );
        assert_eq!(native.width % 16, 0);
        assert_eq!(native.height % 16, 0);

        let tablet = initial_app_viewport(AppDisplayScale::Tablet);
        assert_eq!(
            (tablet.width, tablet.height, tablet.density),
            (3040, 2032, 240)
        );

        let compact = initial_app_viewport(AppDisplayScale::Compact);
        assert_eq!(compact, initial_app_viewport(AppDisplayScale::default()));
        assert_eq!(
            (compact.width, compact.height, compact.density),
            (3840, 2560, 180)
        );

        let high_res = initial_app_viewport(AppDisplayScale::HighRes);
        assert_eq!(
            (high_res.width, high_res.height, high_res.density),
            (4096, 2736, 160)
        );
    }

    #[test]
    fn logical_viewport_aligns_to_16_and_respects_tier_caps() {
        let native = app_viewport_for_logical_size(1400.0, 900.0, AppDisplayScale::Native);
        assert_eq!(
            (native.width, native.height, native.density),
            (2400, 1536, 0)
        );

        let tablet = app_viewport_for_logical_size(1080.0, 720.0, AppDisplayScale::Tablet);
        assert_eq!(
            (tablet.width, tablet.height, tablet.density),
            (3040, 2032, 240)
        );

        let compact = app_viewport_for_logical_size(1080.0, 720.0, AppDisplayScale::Compact);
        assert_eq!(
            (compact.width, compact.height, compact.density),
            (3840, 2560, 180)
        );

        let high_res = app_viewport_for_logical_size(1080.0, 720.0, AppDisplayScale::HighRes);
        assert_eq!(
            (high_res.width, high_res.height, high_res.density),
            (4096, 2736, 160)
        );

        let tall = app_viewport_for_logical_size(420.0, 720.0, AppDisplayScale::Native);
        assert_eq!((tall.width, tall.height, tall.density), (848, 1440, 0));

        let fallback = app_viewport_for_logical_size(0.0, -10.0, AppDisplayScale::Compact);
        assert_eq!(fallback, initial_app_viewport(AppDisplayScale::Compact));
    }

    #[test]
    fn scale_parsing_and_stepping_are_monotonic() {
        assert_eq!(
            AppDisplayScale::parse("native"),
            Some(AppDisplayScale::Native)
        );
        assert_eq!(
            AppDisplayScale::parse("TABLET"),
            Some(AppDisplayScale::Tablet)
        );
        assert_eq!(
            AppDisplayScale::parse("compact"),
            Some(AppDisplayScale::Compact)
        );
        assert_eq!(
            AppDisplayScale::parse("high-res"),
            Some(AppDisplayScale::HighRes)
        );
        assert_eq!(AppDisplayScale::parse("unknown"), None);

        assert_eq!(
            AppDisplayScale::Native.smaller_ui(),
            AppDisplayScale::Tablet
        );
        assert_eq!(
            AppDisplayScale::Tablet.smaller_ui(),
            AppDisplayScale::Compact
        );
        assert_eq!(
            AppDisplayScale::Compact.smaller_ui(),
            AppDisplayScale::HighRes
        );
        assert_eq!(
            AppDisplayScale::HighRes.smaller_ui(),
            AppDisplayScale::HighRes
        );

        assert_eq!(
            AppDisplayScale::HighRes.larger_ui(),
            AppDisplayScale::Compact
        );
        assert_eq!(
            AppDisplayScale::Compact.larger_ui(),
            AppDisplayScale::Tablet
        );
        assert_eq!(AppDisplayScale::Tablet.larger_ui(), AppDisplayScale::Native);
        assert_eq!(AppDisplayScale::Native.larger_ui(), AppDisplayScale::Native);
    }

    #[test]
    fn normalize_clamps_to_16px_edges_and_density() {
        let clamped = normalize_app_viewport(4500, 201, 100);
        assert_eq!(
            (clamped.width, clamped.height, clamped.density),
            (4096, 368, 160)
        );
        let native = normalize_app_viewport(2155, 1447, 0);
        assert_eq!(
            (native.width, native.height, native.density),
            (2144, 1440, 0)
        );
    }

    #[test]
    fn aspect_locked_outer_rect_keeps_zero_black_bars_across_edges_and_orientations() {
        let chrome_w = 64; // 16px frame + 48px rail
        let chrome_h = 84; // 38px frame + 46px dock
        let work = Some([0, 0, 1920, 1040]);

        let portrait_bounds = AspectLockBounds {
            phone_w: 1200,
            phone_h: 2668,
            chrome_w,
            chrome_h,
            min_canvas_w: 220,
            min_canvas_h: 220,
            work_area: work,
        };
        let landscape_bounds = AspectLockBounds {
            phone_w: 2668,
            phone_h: 1200,
            ..portrait_bounds
        };

        // Dragging right edge wider on a portrait phone grows height proportionally and anchors left/top.
        let portrait =
            aspect_locked_outer_rect([100, 50, 564, 700], ResizeEdge::Right, portrait_bounds);
        assert_eq!(portrait[0], 100);
        assert_eq!(portrait[1], 50);
        let cw = f64::from(portrait[2] - portrait[0] - chrome_w);
        let ch = f64::from(portrait[3] - portrait[1] - chrome_h);
        assert!((cw / ch - 1200.0 / 2668.0).abs() < 0.004);

        // Dragging left edge on a landscape phone anchors the right edge and respects aspect ratio.
        let landscape =
            aspect_locked_outer_rect([200, 100, 1200, 900], ResizeEdge::Left, landscape_bounds);
        assert_eq!(landscape[2], 1200);
        assert_eq!(landscape[1], 100);
        let lcw = f64::from(landscape[2] - landscape[0] - chrome_w);
        let lch = f64::from(landscape[3] - landscape[1] - chrome_h);
        assert!((lcw / lch - 2668.0 / 1200.0).abs() < 0.004);

        // Dragging top edge anchors the bottom edge and centers horizontally.
        let top_drag =
            aspect_locked_outer_rect([400, 120, 900, 920], ResizeEdge::Top, portrait_bounds);
        assert_eq!(top_drag[3], 920);
        let tcw = f64::from(top_drag[2] - top_drag[0] - chrome_w);
        let tch = f64::from(top_drag[3] - top_drag[1] - chrome_h);
        assert!((tcw / tch - 1200.0 / 2668.0).abs() < 0.004);

        // Dragging a corner smaller than the minimum clamps proportionally without black bars.
        let tiny = aspect_locked_outer_rect(
            [100, 100, 150, 150],
            ResizeEdge::BottomRight,
            landscape_bounds,
        );
        let tiny_width = f64::from(tiny[2] - tiny[0] - chrome_w);
        let tiny_height = f64::from(tiny[3] - tiny[1] - chrome_h);
        assert!(tiny_height >= 219.0);
        assert!((tiny_width / tiny_height - 2668.0 / 1200.0).abs() < 0.006);
    }
}
