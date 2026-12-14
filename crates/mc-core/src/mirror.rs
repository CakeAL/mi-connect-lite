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
}
