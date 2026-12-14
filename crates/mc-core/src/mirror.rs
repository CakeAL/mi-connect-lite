//! Cross-platform display scale, density, and viewport rules for standalone application windows.

use serde::{Deserialize, Serialize};

/// Maximum single-axis pixel dimension requested for a virtual application display
/// (matches Xiaomi Pad 6S Pro's 3048 px ceiling and stays within phone encoder budgets).
pub const APP_WINDOW_MAX_EDGE: u32 = 3048;

/// Minimum single-axis pixel dimension requested for a virtual application display.
pub const APP_WINDOW_MIN_EDGE: u32 = 360;

/// Minimum custom virtual display density (dpi) accepted when non-zero.
pub const APP_WINDOW_MIN_DENSITY_DPI: u32 = 160;

/// Maximum custom virtual display density (dpi) accepted when non-zero.
pub const APP_WINDOW_MAX_DENSITY_DPI: u32 = 640;

/// Default 3:2 logical tablet canvas width (in desktop points) when no window size is available.
pub const APP_WINDOW_DEFAULT_LOGICAL_WIDTH: f64 = 960.0;

/// Default 3:2 logical tablet canvas height (in desktop points) when no window size is available.
pub const APP_WINDOW_DEFAULT_LOGICAL_HEIGHT: f64 = 640.0;

/// User-selectable display scale preset for standalone phone application windows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppDisplayScale {
    /// Tablet-like density (`280 dpi`) at 2× pixel budget; balances crispness and encoder load.
    #[default]
    Tablet,
    /// Denser tablet layout (`240 dpi`) at 2.4× pixel budget for more content per screen.
    Compact,
    /// High-resolution compatibility mode (`280 dpi`, 3× pixel budget up to 3048 px) so Android
    /// still reaches `sw600dp` tablet density even if a phone ROM ignores custom virtual DPI.
    HighRes,
    /// Phone-native density (`0`, letting the phone decide) at 2× pixel budget.
    Native,
}

impl AppDisplayScale {
    /// Parses a scale mode string (`"tablet"`, `"compact"`, `"high_res"`, `"native"`).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "tablet" => Some(Self::Tablet),
            "compact" => Some(Self::Compact),
            "high_res" | "highres" | "high-res" => Some(Self::HighRes),
            "native" | "phone" | "standard" => Some(Self::Native),
            _ => None,
        }
    }

    /// Canonical `snake_case` identifier shared across FFI and preferences.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tablet => "tablet",
            Self::Compact => "compact",
            Self::HighRes => "high_res",
            Self::Native => "native",
        }
    }

    /// Requested Android virtual display density in dpi (`0` keeps the phone's native density).
    #[must_use]
    pub const fn density_dpi(self) -> u32 {
        match self {
            Self::Tablet | Self::HighRes => 280,
            Self::Compact => 240,
            Self::Native => 0,
        }
    }

    /// Desired pixel-to-point multiplier scaled by 100 (e.g. `200` = `2.0x`).
    #[must_use]
    pub const fn pixel_scale_x100(self) -> u32 {
        match self {
            Self::Tablet | Self::Native => 200,
            Self::Compact => 240,
            Self::HighRes => 300,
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

/// Even-aligned virtual display pixel viewport and density sent to the phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppViewport {
    /// Requested virtual display width in pixels (even, clamped to `[360, 3048]`).
    pub width: u32,
    /// Requested virtual display height in pixels (even, clamped to `[360, 3048]`).
    pub height: u32,
    /// Requested Android display density in dpi (`0` = phone default).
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

/// Computes an even-aligned virtual display viewport and density for a desktop canvas size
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

    let max_logical = logical_width.max(logical_height).max(1.0);
    let target_scale = f64::from(scale.pixel_scale_x100()) / 100.0;
    let effective_scale = target_scale.min(f64::from(APP_WINDOW_MAX_EDGE) / max_logical);

    AppViewport {
        width: align_even_edge(logical_width * effective_scale),
        height: align_even_edge(logical_height * effective_scale),
        density: scale.density_dpi(),
        scale,
    }
}

/// Clamps raw pixel dimensions and density to protocol-safe bounds.
#[must_use]
pub fn normalize_app_viewport(width: u32, height: u32, density: u32) -> AppViewport {
    let clamped_w = align_even_u32(width);
    let clamped_h = align_even_u32(height);
    let clamped_density = if density == 0 {
        0
    } else {
        density.clamp(APP_WINDOW_MIN_DENSITY_DPI, APP_WINDOW_MAX_DENSITY_DPI)
    };
    let scale = match clamped_density {
        0 => AppDisplayScale::Native,
        d if d <= 240 => AppDisplayScale::Compact,
        _ => AppDisplayScale::Tablet,
    };
    AppViewport {
        width: clamped_w,
        height: clamped_h,
        density: clamped_density,
        scale,
    }
}

fn align_even_edge(value: f64) -> u32 {
    if !value.is_finite() || value <= 0.0 {
        return APP_WINDOW_MIN_EDGE;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rounded_even = ((value / 2.0).round() as u32).saturating_mul(2);
    rounded_even.clamp(APP_WINDOW_MIN_EDGE, APP_WINDOW_MAX_EDGE)
}

fn align_even_u32(value: u32) -> u32 {
    let clamped = value.clamp(APP_WINDOW_MIN_EDGE, APP_WINDOW_MAX_EDGE);
    let even = clamped & !1;
    even.max(APP_WINDOW_MIN_EDGE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_tablet_viewport_crosses_sw600dp() {
        let tablet = initial_app_viewport(AppDisplayScale::Tablet);
        assert_eq!(
            (tablet.width, tablet.height, tablet.density),
            (1920, 1280, 280)
        );
        let smallest_width_dp = tablet.height * 160 / tablet.density;
        assert!(smallest_width_dp >= 720);

        let compact = initial_app_viewport(AppDisplayScale::Compact);
        assert_eq!(
            (compact.width, compact.height, compact.density),
            (2304, 1536, 240)
        );
        assert!(compact.height * 160 / compact.density >= 1000);

        let high_res = initial_app_viewport(AppDisplayScale::HighRes);
        assert_eq!(
            (high_res.width, high_res.height, high_res.density),
            (2880, 1920, 280)
        );
        // Even if a phone ignores custom density and stays at 480 dpi (3x), 1920px = 640dp >= 600dp.
        assert!(high_res.height * 160 / 480 >= 600);

        let native = initial_app_viewport(AppDisplayScale::Native);
        assert_eq!(
            (native.width, native.height, native.density),
            (1920, 1280, 0)
        );
    }

    #[test]
    fn logical_viewport_aligns_even_and_respects_budget() {
        let wide = app_viewport_for_logical_size(840.0, 520.0, AppDisplayScale::Tablet);
        assert_eq!((wide.width, wide.height, wide.density), (1680, 1040, 280));

        let tall = app_viewport_for_logical_size(420.0, 720.0, AppDisplayScale::Native);
        assert_eq!((tall.width, tall.height, tall.density), (840, 1440, 0));

        let large = app_viewport_for_logical_size(3048.0, 2032.0, AppDisplayScale::HighRes);
        assert_eq!(
            (large.width, large.height, large.density),
            (3048, 2032, 280)
        );

        let fallback = app_viewport_for_logical_size(0.0, -10.0, AppDisplayScale::Compact);
        assert_eq!(fallback, initial_app_viewport(AppDisplayScale::Compact));
    }

    #[test]
    fn scale_parsing_and_stepping_are_monotonic() {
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
        assert_eq!(
            AppDisplayScale::parse("native"),
            Some(AppDisplayScale::Native)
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
    fn normalize_clamps_edges_and_density() {
        let clamped = normalize_app_viewport(4001, 201, 100);
        assert_eq!(
            (clamped.width, clamped.height, clamped.density),
            (3048, 360, 160)
        );
        let native = normalize_app_viewport(1921, 1281, 0);
        assert_eq!(
            (native.width, native.height, native.density),
            (1920, 1280, 0)
        );
    }
}
