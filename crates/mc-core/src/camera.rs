//! Cross-platform native phone camera orientation, aspect ratio, and framing rules.

use serde::{Deserialize, Serialize};

/// User-selected framing mode for a live phone camera stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CameraOrientationMode {
    /// Follow the encoded video stream's aspect ratio (after any manual rotation) without cropping.
    #[default]
    Auto,
    /// Explicitly frame and center-crop to 9:16 portrait.
    Portrait,
    /// Explicitly frame to 16:9 landscape.
    Landscape,
}

impl CameraOrientationMode {
    /// Parse a mode string (`"auto"`, `"portrait"`, `"landscape"`), case-insensitively.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "portrait" => Some(Self::Portrait),
            "landscape" => Some(Self::Landscape),
            _ => None,
        }
    }

    /// Canonical lowercase wire representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Portrait => "portrait",
            Self::Landscape => "landscape",
        }
    }
}

/// Even-aligned crop rectangle in pixels (suitable for 4:2:0 / NV12 video buffers).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraCropRect {
    /// Horizontal offset from the left edge in pixels (even).
    pub x: u32,
    /// Vertical offset from the top edge in pixels (even).
    pub y: u32,
    /// Cropped width in pixels (even).
    pub width: u32,
    /// Cropped height in pixels (even).
    pub height: u32,
}

/// Computed cross-platform presentation parameters for a phone camera stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraPresentation {
    /// Whether the effective presentation is portrait (`9:16`) rather than landscape (`16:9`).
    pub portrait: bool,
    /// Manual extra clockwise rotation in degrees (`0`, `90`, `180`, or `270`).
    pub rotation_degrees: u16,
    /// Effective display aspect width (e.g. `9` or `16`).
    pub aspect_width: u32,
    /// Effective display aspect height (e.g. `16` or `9`).
    pub aspect_height: u32,
    /// Whether the rotated source frame must be center-cropped (`aspectFill`) to fill the target
    /// aspect ratio without pillarbox/letterbox bars.
    pub crop_to_fill: bool,
    /// Even-aligned center crop rectangle applied to the rotated source frame when `crop_to_fill`
    /// is `true`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crop_rect: Option<CameraCropRect>,
    /// Latest normalized device orientation reported by the phone (`0`, `90`, `180`, or `270`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_orientation: Option<u16>,
    /// Active orientation mode (`auto`, `portrait`, or `landscape`).
    pub mode: CameraOrientationMode,
}

/// Pure state machine tracking encoded camera dimensions, phone orientation callbacks, and manual
/// framing overrides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CameraLayoutState {
    stream_width: u32,
    stream_height: u32,
    device_orientation: Option<u16>,
    mode: CameraOrientationMode,
    manual_rotation: u16,
}

impl Default for CameraLayoutState {
    fn default() -> Self {
        Self {
            stream_width: 1920,
            stream_height: 1080,
            device_orientation: None,
            mode: CameraOrientationMode::Auto,
            manual_rotation: 0,
        }
    }
}

impl CameraLayoutState {
    /// Creates a new layout state with the given initial stream dimensions.
    #[must_use]
    pub fn new(stream_width: u32, stream_height: u32) -> Self {
        Self {
            stream_width: stream_width.max(2),
            stream_height: stream_height.max(2),
            ..Self::default()
        }
    }

    /// Normalizes a raw Android `OrientationEventListener` angle to `0`, `90`, `180`, or `270`.
    /// Returns `None` for Android's `ORIENTATION_UNKNOWN` (`-1`).
    #[must_use]
    pub fn normalize_degrees(raw: i64) -> Option<u16> {
        if raw == -1 {
            return None;
        }
        let wrapped = raw.rem_euclid(360);
        let quadrant = ((wrapped + 45) / 90) % 4;
        u16::try_from(quadrant * 90).ok()
    }

    /// Updates the encoded video frame dimensions and returns the resulting presentation.
    pub fn set_stream_size(&mut self, width: u32, height: u32) -> CameraPresentation {
        if width >= 2 && height >= 2 {
            self.stream_width = width;
            self.stream_height = height;
        }
        self.presentation()
    }

    /// Records a `deviceOrientation` callback from the phone. Returns `None` if `raw_degrees` is
    /// `-1` (`ORIENTATION_UNKNOWN`).
    pub fn set_device_orientation(&mut self, raw_degrees: i64) -> Option<CameraPresentation> {
        let normalized = Self::normalize_degrees(raw_degrees)?;
        self.device_orientation = Some(normalized);
        Some(self.presentation())
    }

    /// Updates the orientation mode (`auto`, `portrait`, or `landscape`).
    pub fn set_mode(&mut self, mode: CameraOrientationMode) -> CameraPresentation {
        self.mode = mode;
        self.presentation()
    }

    /// Advances the manual clockwise rotation by 90 degrees (`0 → 90 → 180 → 270 → 0`).
    pub fn rotate_clockwise(&mut self) -> CameraPresentation {
        self.manual_rotation = (self.manual_rotation + 90) % 360;
        self.presentation()
    }

    /// Resets the manual rotation back to 0 degrees.
    pub fn reset_rotation(&mut self) -> CameraPresentation {
        self.manual_rotation = 0;
        self.presentation()
    }

    /// Returns the latest normalized phone orientation, if known.
    #[must_use]
    pub const fn device_orientation(&self) -> Option<u16> {
        self.device_orientation
    }

    /// Computes the current cross-platform camera presentation.
    #[must_use]
    pub fn presentation(&self) -> CameraPresentation {
        let (rot_w, rot_h) = if self.manual_rotation == 90 || self.manual_rotation == 270 {
            (self.stream_height, self.stream_width)
        } else {
            (self.stream_width, self.stream_height)
        };

        let portrait = match self.mode {
            CameraOrientationMode::Portrait => true,
            CameraOrientationMode::Landscape => false,
            // Xiaomi `vtcamera` over WFD 1.0 always renders an upright 1920×1080 landscape stream
            // (applying sensor rotation + zoom on the phone when held vertically). Follow the
            // actual rotated stream dimensions so Auto never double-crops a landscape stream,
            // while still adapting automatically if a peer streams native portrait or is rotated.
            CameraOrientationMode::Auto => rot_h > rot_w,
        };

        let (aspect_width, aspect_height) = if portrait { (9, 16) } else { (16, 9) };
        let source_is_portrait = rot_h > rot_w;
        let crop_to_fill = portrait != source_is_portrait;
        let crop_rect =
            crop_to_fill.then(|| center_crop_even(rot_w, rot_h, aspect_width, aspect_height));

        CameraPresentation {
            portrait,
            rotation_degrees: self.manual_rotation,
            aspect_width,
            aspect_height,
            crop_to_fill,
            crop_rect,
            device_orientation: self.device_orientation,
            mode: self.mode,
        }
    }
}

/// Computes an even-aligned centered crop rectangle fitting `aspect_width : aspect_height` inside
/// `src_width × src_height`.
#[must_use]
pub fn center_crop_even(
    src_width: u32,
    src_height: u32,
    aspect_width: u32,
    aspect_height: u32,
) -> CameraCropRect {
    let w = src_width.max(2) & !1;
    let h = src_height.max(2) & !1;
    let aw = u64::from(aspect_width.max(1));
    let ah = u64::from(aspect_height.max(1));
    let src_w = u64::from(w);
    let src_h = u64::from(h);

    match (src_w * ah).cmp(&(src_h * aw)) {
        std::cmp::Ordering::Greater => {
            let raw_w = (src_h * aw + ah / 2) / ah;
            let crop_w = round_even_clamped(raw_w, w);
            let x = ((w - crop_w) / 2) & !1;
            CameraCropRect {
                x,
                y: 0,
                width: crop_w,
                height: h,
            }
        }
        std::cmp::Ordering::Less => {
            let raw_h = (src_w * ah + aw / 2) / aw;
            let crop_h = round_even_clamped(raw_h, h);
            let y = ((h - crop_h) / 2) & !1;
            CameraCropRect {
                x: 0,
                y,
                width: w,
                height: crop_h,
            }
        }
        std::cmp::Ordering::Equal => CameraCropRect {
            x: 0,
            y: 0,
            width: w,
            height: h,
        },
    }
}

fn round_even_clamped(value: u64, max_even: u32) -> u32 {
    let clamped = u32::try_from(value.min(u64::from(max_even))).unwrap_or(max_even);
    let rounded = if clamped % 2 == 0 {
        clamped
    } else if clamped < max_even {
        clamped + 1
    } else {
        clamped.saturating_sub(1)
    };
    rounded.clamp(2, max_even.max(2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_orientation_angles_and_rejects_unknown() {
        assert_eq!(CameraLayoutState::normalize_degrees(-1), None);
        assert_eq!(CameraLayoutState::normalize_degrees(0), Some(0));
        assert_eq!(CameraLayoutState::normalize_degrees(89), Some(90));
        assert_eq!(CameraLayoutState::normalize_degrees(180), Some(180));
        assert_eq!(CameraLayoutState::normalize_degrees(270), Some(270));
        assert_eq!(CameraLayoutState::normalize_degrees(-90), Some(270));
        assert_eq!(CameraLayoutState::normalize_degrees(360), Some(0));
    }

    #[test]
    fn auto_mode_follows_stream_dimensions_without_double_cropping_1920x1080() {
        let mut state = CameraLayoutState::new(1920, 1080);

        // 1920×1080 stays uncropped 16:9 landscape regardless of phone vertical/horizontal hold
        // because Xiaomi vtcamera already rotates and crops into 1920×1080 on the phone.
        let initial = state.presentation();
        assert!(!initial.portrait);
        assert!(!initial.crop_to_fill);
        assert_eq!(initial.crop_rect, None);
        assert_eq!((initial.aspect_width, initial.aspect_height), (16, 9));

        let vertical_phone = state.set_device_orientation(0).unwrap();
        assert!(!vertical_phone.portrait);
        assert!(!vertical_phone.crop_to_fill);
        assert_eq!(vertical_phone.crop_rect, None);
        assert_eq!(vertical_phone.device_orientation, Some(0));

        let horizontal_phone = state.set_device_orientation(270).unwrap();
        assert!(!horizontal_phone.portrait);
        assert!(!horizontal_phone.crop_to_fill);
        assert_eq!(horizontal_phone.device_orientation, Some(270));

        // If a stream actually arrives as native 1080×1920 portrait, Auto adapts to 9:16 uncropped.
        let native_portrait = state.set_stream_size(1080, 1920);
        assert!(native_portrait.portrait);
        assert!(!native_portrait.crop_to_fill);
        assert_eq!(native_portrait.crop_rect, None);
        assert_eq!(
            (native_portrait.aspect_width, native_portrait.aspect_height),
            (9, 16)
        );

        // Unknown orientation (-1) is ignored.
        assert_eq!(state.set_device_orientation(-1), None);
    }

    #[test]
    fn manual_portrait_crop_and_clockwise_rotation_adjust_framing_correctly() {
        let mut state = CameraLayoutState::new(1920, 1080);

        // Explicit portrait crop mode produces a centered even-aligned 608×1080 9:16 crop.
        let manual_port = state.set_mode(CameraOrientationMode::Portrait);
        assert!(manual_port.portrait);
        assert!(manual_port.crop_to_fill);
        assert_eq!(
            manual_port.crop_rect,
            Some(CameraCropRect {
                x: 656,
                y: 0,
                width: 608,
                height: 1080,
            })
        );

        // Rotating a 1920×1080 stream by 90° yields 1080×1920 portrait → no crop needed.
        let rotated = state.rotate_clockwise();
        assert!(rotated.portrait);
        assert_eq!(rotated.rotation_degrees, 90);
        assert!(!rotated.crop_to_fill);
        assert_eq!(rotated.crop_rect, None);

        // Switching back to Auto while rotated 90° still shows the full 1080×1920 portrait frame.
        let auto_rotated = state.set_mode(CameraOrientationMode::Auto);
        assert!(auto_rotated.portrait);
        assert!(!auto_rotated.crop_to_fill);

        // Resetting rotation returns Auto to full 16:9 landscape.
        let reset = state.reset_rotation();
        assert_eq!(reset.rotation_degrees, 0);
        assert!(!reset.portrait);
        assert!(!reset.crop_to_fill);

        // Lock landscape stays 16:9.
        let locked_land = state.set_mode(CameraOrientationMode::Landscape);
        assert!(!locked_land.portrait);
        assert!(!locked_land.crop_to_fill);
    }

    #[test]
    fn mode_parsing_is_case_insensitive() {
        assert_eq!(
            CameraOrientationMode::parse("AUTO"),
            Some(CameraOrientationMode::Auto)
        );
        assert_eq!(
            CameraOrientationMode::parse("Portrait"),
            Some(CameraOrientationMode::Portrait)
        );
        assert_eq!(
            CameraOrientationMode::parse("landscape"),
            Some(CameraOrientationMode::Landscape)
        );
        assert_eq!(CameraOrientationMode::parse("invalid"), None);
    }
}
