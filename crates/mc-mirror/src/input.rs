//! Platform-independent pointer mapping for mirror clients.
//!
//! Every host window showing a phone's screen faces the same three problems:
//! fit the phone's aspect ratio into the viewport without distortion, turn a
//! window coordinate into a phone pixel, and turn the host's scroll deltas
//! into touch gestures Android reliably scrolls. The macOS client solved them inside its Swift
//! `MirrorWindowController`; these are the same rules as pure functions so the
//! Windows shell (and later the Swift client) share one implementation.
//!
//! Coordinates here are top-left origin in both spaces, which is what GPUI,
//! Android and the wire protocol use; a bottom-left host (`AppKit` flips `y`
//! before calling in.

use crate::wire::{CommandType, MouseAction, TouchAction};

/// An axis-aligned rectangle in view pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FitRect {
    /// Left edge in view pixels.
    pub x: f32,
    /// Top edge in view pixels.
    pub y: f32,
    /// Width in view pixels.
    pub w: f32,
    /// Height in view pixels.
    pub h: f32,
}

impl FitRect {
    /// Whether the rectangle has non-zero area.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    /// Whether a view point lies inside the rectangle.
    #[must_use]
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
}

/// `f32` for a pixel count; exact for every size a screen can have.
#[allow(clippy::cast_precision_loss)]
fn size_f(value: u32) -> f32 {
    value as f32
}

/// Largest rectangle with the video's aspect ratio that fits in a
/// `(view_w × view_h)` viewport, centred. Empty when either size is unknown.
#[must_use]
pub fn fit_rect(view_w: f32, view_h: f32, video_w: u32, video_h: u32) -> FitRect {
    if view_w <= 0.0 || view_h <= 0.0 || video_w == 0 || video_h == 0 {
        return FitRect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        };
    }
    let aspect = size_f(video_w) / size_f(video_h);
    let view_aspect = view_w / view_h;
    if view_aspect > aspect {
        // Viewport is the wider one: full height, pillar-boxed.
        let h = view_h;
        let w = h * aspect;
        FitRect {
            x: (view_w - w) / 2.0,
            y: 0.0,
            w,
            h,
        }
    } else {
        let w = view_w;
        let h = w / aspect;
        FitRect {
            x: 0.0,
            y: (view_h - h) / 2.0,
            w,
            h,
        }
    }
}

/// A point in phone pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhonePoint {
    /// X in phone pixels (`0..video_w - 1`).
    pub x: i32,
    /// Y in phone pixels (`0..video_h - 1`).
    pub y: i32,
}

/// Maps a view point inside `fit` to phone pixels, clamped to the phone.
///
/// Returns `None` outside the fitted rectangle (the letterbox bars) or when
/// the rectangle is empty, so a click on the bars is simply not forwarded.
#[must_use]
pub fn to_phone_point(
    px: f32,
    py: f32,
    fit: FitRect,
    video_w: u32,
    video_h: u32,
) -> Option<PhonePoint> {
    if fit.is_empty() || video_w == 0 || video_h == 0 || !fit.contains(px, py) {
        return None;
    }
    let norm_x = ((px - fit.x) / fit.w).clamp(0.0, 1.0);
    let norm_y = ((py - fit.y) / fit.h).clamp(0.0, 1.0);
    Some(PhonePoint {
        // The right/bottom edge rounds up to the full size; the last pixel
        // index is size - 1, as in the macOS client.
        x: pixel_index(norm_x * size_f(video_w), video_w),
        y: pixel_index(norm_y * size_f(video_h), video_h),
    })
}

/// A rounded pixel index clamped to `0..=size - 1`. The right/bottom edge
/// of the fitted rectangle yields exactly the full size, so the largest valid
/// index is one less; the macOS client clamps the same way.
#[allow(clippy::cast_possible_truncation)]
fn pixel_index(value: f32, size: u32) -> i32 {
    value.round().min(size_f(size) - 1.0).max(0.0) as i32
}

/// Phone pixels travelled by a synthetic finger per macOS-style scroll line.
///
/// Windows normally reports three lines per detent, so one notch becomes a
/// 144-DIP swipe. This gives a comfortable desktop-class wheel detent.
/// instead of amplifying a notch into hundreds of pixels.
pub const WHEEL_SWIPE_PIXELS_PER_LINE: f32 = 96.0;
/// Default adjustable wheel travel per host scroll line.
pub const DEFAULT_WHEEL_SWIPE_PIXELS_PER_LINE: u32 = 96;
/// Inclusive user-facing wheel sensitivity bounds, in phone pixels per line.
pub const MIN_WHEEL_SWIPE_PIXELS_PER_LINE: u32 = 1;
/// Inclusive maximum user-facing wheel sensitivity.
pub const MAX_WHEEL_SWIPE_PIXELS_PER_LINE: u32 = 1024;

/// Builds a touch-drag path that scrolls the same direction as a mouse wheel.
///
/// Raw Android wheel events are unreliable across `WebView` content: some
/// pages ignore injected wheel ticks entirely while native lists accept them.
/// A one-finger drag is handled by the normal touch pipeline everywhere, so a
/// scroll line is converted to a bounded finger displacement. Positive wheel
/// deltas scroll up/left, which means the finger moves down/right. The path
/// starts below/left of the pointer for downward scrolling and ends symmetrically
/// above/right, keeping the gesture centred under the cursor when space allows.
/// Returns an empty path for zero input or an empty video rectangle.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]
pub fn wheel_swipe_path(
    pointer_x: i32,
    pointer_y: i32,
    delta_x: f32,
    delta_y: f32,
    video_w: u32,
    video_h: u32,
) -> Vec<PhonePoint> {
    wheel_swipe_path_with_density(
        pointer_x,
        pointer_y,
        delta_x,
        delta_y,
        video_w,
        video_h,
        WHEEL_SWIPE_PIXELS_PER_LINE,
    )
}

/// Same as [`wheel_swipe_path`] with a live user-selected phone-pixel density
/// per host scroll line. Values are clamped to the supported range.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]
pub fn wheel_swipe_path_with_density(
    pointer_x: i32,
    pointer_y: i32,
    delta_x: f32,
    delta_y: f32,
    video_w: u32,
    video_h: u32,
    pixels_per_line: f32,
) -> Vec<PhonePoint> {
    if !delta_x.is_finite() || !delta_y.is_finite() || video_w == 0 || video_h == 0 {
        return Vec::new();
    }
    let max_x = video_w.saturating_sub(1).min(i32::MAX as u32) as i32;
    let max_y = video_h.saturating_sub(1).min(i32::MAX as u32) as i32;
    let density = f64::from(pixels_per_line.clamp(
        MIN_WHEEL_SWIPE_PIXELS_PER_LINE as f32,
        MAX_WHEEL_SWIPE_PIXELS_PER_LINE as f32,
    ));
    let pixels = |delta: f32, max: i32| {
        (f64::from(delta) * density)
            .round()
            .clamp(-f64::from(max), f64::from(max)) as i32
    };
    let px = pixels(delta_x, max_x);
    let py = pixels(delta_y, max_y);
    if px == 0 && py == 0 {
        return Vec::new();
    }

    let axis = |pointer: i32, delta: i32, max: i32| -> (i32, i32) {
        let half = delta / 2;
        // Allowed starts that keep both the start and end inside the screen.
        let (lo, hi) = if delta >= 0 {
            (0, max - delta)
        } else {
            (-delta, max)
        };
        let start = (pointer.saturating_sub(half)).clamp(lo, hi);
        (start, start + delta)
    };
    let (start_x, end_x) = axis(pointer_x.clamp(0, max_x), px, max_x);
    let (start_y, end_y) = axis(pointer_y.clamp(0, max_y), py, max_y);
    let distance = px.abs().max(py.abs());
    // Keep each move below a fling-sized jump, but cap the synchronous batch:
    // at 96px/line older 24-sample paths flooded the phone's input queue and
    // made tablet layouts visibly laggy. All points are still sent immediately;
    // the finger-lift tail provides zero velocity.
    let steps = (distance / 8).clamp(6, 10);
    let mut points = Vec::with_capacity(steps as usize + 1);
    for step in 0..=steps {
        let ix =
            i64::from(start_x) + i64::from(end_x - start_x) * i64::from(step) / i64::from(steps);
        let iy =
            i64::from(start_y) + i64::from(end_y - start_y) * i64::from(step) / i64::from(steps);
        let point = PhonePoint {
            x: ix as i32,
            y: iy as i32,
        };
        if points.last() != Some(&point) {
            points.push(point);
        }
    }
    points
}

/// Maps a precision-touchpad pixel delta to a touch drag that moves the phone
/// content by the same visual distance as on the host.
///
/// macOS moves the synthetic finger in view points and converts that point to
/// phone pixels through the fitted video rectangle. GPUI's Windows backend
/// reports precision gestures as logical pixels, so scale by
/// `video_width / view_width` and reuse the same bounded, interpolated swipe
/// path as the mouse wheel. Line-based wheel events do not use this helper.
///
/// Returns an empty path for non-finite input or a zero-sized view/video.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
pub fn touchpad_swipe_path(
    pointer_x: i32,
    pointer_y: i32,
    delta_x: f32,
    delta_y: f32,
    video_w: u32,
    video_h: u32,
    view_w: f32,
) -> Vec<PhonePoint> {
    let (lines_x, lines_y) = touchpad_scroll_lines(delta_x, delta_y, video_w, view_w);
    wheel_swipe_path(pointer_x, pointer_y, lines_x, lines_y, video_w, video_h)
}

/// Carries fractional raw wheel-line remainders between host events, matching
/// the macOS client's `wheelRemainder`. No amplification or detent conversion
/// is applied: the configured Windows line delta is sent as native wheel ticks.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct WheelRemainder {
    x: f32,
    y: f32,
}

impl WheelRemainder {
    /// Folds in raw scroll lines and returns the whole wheel ticks to send.
    #[allow(clippy::cast_precision_loss)]
    pub fn take(&mut self, dx: f32, dy: f32) -> (i32, i32) {
        self.x += dx;
        self.y += dy;
        let whole_x = trunc_toward_zero(self.x);
        let whole_y = trunc_toward_zero(self.y);
        self.x -= whole_x as f32;
        self.y -= whole_y as f32;
        (whole_x, whole_y)
    }
}

/// One native Android wheel event with its signed tick count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WheelAction {
    /// Android mouse action (`WheelForward/Backward/Left/Right`).
    pub action: MouseAction,
    /// Signed tick count; the wire carries its absolute value.
    pub delta: i32,
}

/// Turns whole raw wheel ticks into Android mouse-wheel actions, exactly like
/// the macOS client's non-precise `scrollWheel` branch: positive `dy` scrolls
/// up/forward and positive `dx` scrolls left. No synthetic touch is involved.
#[must_use]
pub fn wheel_actions(dx: i32, dy: i32) -> Vec<WheelAction> {
    let mut out = Vec::new();
    if dx != 0 {
        out.push(WheelAction {
            action: if dx > 0 {
                MouseAction::WheelLeft
            } else {
                MouseAction::WheelRight
            },
            delta: dx,
        });
    }
    if dy != 0 {
        out.push(WheelAction {
            action: if dy > 0 {
                MouseAction::WheelForward
            } else {
                MouseAction::WheelBackward
            },
            delta: dy,
        });
    }
    out
}

#[allow(clippy::cast_possible_truncation)]
fn trunc_toward_zero(value: f32) -> i32 {
    let truncated = if value >= 0.0 {
        value.floor()
    } else {
        value.ceil()
    };
    truncated.clamp(-1e9, 1e9) as i32
}

/// Converts a precision-touchpad pixel delta into the same line-equivalent
/// units consumed by [`wheel_swipe_path`], scaling view points to phone pixels.
/// Returns `(0.0, 0.0)` for invalid sizes or non-finite input.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn touchpad_scroll_lines(delta_x: f32, delta_y: f32, video_w: u32, view_w: f32) -> (f32, f32) {
    let (pixels_x, pixels_y) = touchpad_scroll_pixels(delta_x, delta_y, video_w, view_w);
    (
        pixels_x / WHEEL_SWIPE_PIXELS_PER_LINE,
        pixels_y / WHEEL_SWIPE_PIXELS_PER_LINE,
    )
}

/// Converts a precision-touchpad pixel delta directly into phone pixels.
/// Touchpad scrolling is continuous and bypasses the wheel line conversion.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn touchpad_scroll_pixels(delta_x: f32, delta_y: f32, video_w: u32, view_w: f32) -> (f32, f32) {
    if !delta_x.is_finite() || !delta_y.is_finite() || view_w <= 0.0 || video_w == 0 {
        return (0.0, 0.0);
    }
    let phone_pixels_per_view_pixel = video_w as f32 / view_w;
    (
        delta_x * phone_pixels_per_view_pixel,
        delta_y * phone_pixels_per_view_pixel,
    )
}

/// Chooses the synthetic finger's starting phone pixel for a trackpad scroll.
///
/// Ports macOS `MirrorTrackpadScrollStart`: for a predominantly horizontal
/// gesture, start at 22% (moving right) or 78% (moving left) of the screen,
/// reserving ~78% of the width for travel instead of the ~50% available from
/// the middle. Vertical gestures keep the cursor anchor, as on macOS.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]
pub fn trackpad_scroll_anchor(
    anchor: PhonePoint,
    phone_delta_x: f32,
    phone_delta_y: f32,
    video_w: u32,
    video_h: u32,
) -> PhonePoint {
    let max_x = video_w.saturating_sub(1).min(i32::MAX as u32);
    let max_y = video_h.saturating_sub(1).min(i32::MAX as u32);
    if video_w == 0 || video_h == 0 {
        return anchor;
    }
    let mut x = anchor.x.clamp(0, max_x as i32);
    let y = anchor.y.clamp(0, max_y as i32);
    if phone_delta_x.abs() > phone_delta_y.abs() && phone_delta_x != 0.0 {
        let inset = (video_w as f32 * 0.03).round() as i32;
        let left = (video_w as f32 * 0.22).round() as i32;
        let right = (video_w as f32 * 0.78).round() as i32;
        x = if phone_delta_x > 0.0 {
            x.max(inset).min(left)
        } else {
            x.min((max_x as i32) - inset).max(right)
        };
    }
    PhonePoint { x, y }
}

/// Geometry of a two-finger pinch anchored at a fixed phone-pixel center.
///
/// Ports the macOS `MirrorTrackpadTransform` pinch rule: wide initial span,
/// radius proportional to the screen's short edge, clamped inside the screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PinchTransform {
    center_x: f32,
    center_y: f32,
    initial_radius: f32,
    initial_angle: f32,
    max_x: f32,
    max_y: f32,
}

impl PinchTransform {
    /// Creates a pinch anchor from the phone-pixel location under the gesture.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn new(anchor_x: i32, anchor_y: i32, phone_w: u32, phone_h: u32) -> Self {
        let max_x = phone_w.saturating_sub(1) as f32;
        let max_y = phone_h.saturating_sub(1) as f32;
        let short = max_x.min(max_y).max(0.0);
        let initial_radius = short * 0.22;
        let initial_angle = if phone_w < phone_h {
            std::f32::consts::PI / 3.0
        } else {
            std::f32::consts::PI / 6.0
        };
        let spread = initial_radius * 1.8;
        let inset_x = spread * initial_angle.cos();
        let inset_y = spread * initial_angle.sin();
        let center_x =
            (anchor_x as f32).clamp(inset_x.min(max_x / 2.0), (max_x - inset_x).max(max_x / 2.0));
        let center_y =
            (anchor_y as f32).clamp(inset_y.min(max_y / 2.0), (max_y - inset_y).max(max_y / 2.0));
        Self {
            center_x,
            center_y,
            initial_radius,
            initial_angle,
            max_x,
            max_y,
        }
    }

    /// Returns the two finger positions for a cumulative scale factor.
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn points(&self, scale: f32) -> [PhonePoint; 2] {
        let scale = scale.clamp(0.1, 8.0);
        let horizontal = self.initial_angle.cos();
        let vertical = -self.initial_angle.sin();
        let width = self.center_x.min(self.max_x - self.center_x).max(0.0);
        let height = self.center_y.min(self.max_y - self.center_y).max(0.0);
        let radius = (self.initial_radius * scale.max(0.18))
            .min(width / horizontal.abs().max(f32::EPSILON))
            .min(height / vertical.abs().max(f32::EPSILON));
        let dx = radius * horizontal;
        let dy = radius * vertical;
        [
            PhonePoint {
                x: (self.center_x - dx).round().clamp(0.0, self.max_x) as i32,
                y: (self.center_y - dy).round().clamp(0.0, self.max_y) as i32,
            },
            PhonePoint {
                x: (self.center_x + dx).round().clamp(0.0, self.max_x) as i32,
                y: (self.center_y + dy).round().clamp(0.0, self.max_y) as i32,
            },
        ]
    }
}

/// Boosts one incremental pinch ratio toward the macOS feel. The input is the
/// per-event `PinchEvent::delta` (0.1 = 10% fingers spread), and the result is
/// a cumulative scale multiplier to apply to [`PinchTransform::points`].
#[must_use]
pub fn trackpad_pinch_scale(scale: f32, delta: f32) -> f32 {
    if scale.is_nan() {
        return 1.0;
    }
    if !scale.is_finite() || !delta.is_finite() {
        return scale.clamp(0.1, 8.0);
    }
    (scale * (1.0 + delta).max(0.1).powf(1.65)).clamp(0.1, 8.0)
}

/// A key event to send to the phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AndroidKey {
    /// Android `Keycode` (`0` = text commit, see [`android_key`]).
    pub code: i32,
    /// Android `MetaKeyState` bitmask.
    pub meta: i32,
}

/// Android `META_SHIFT_ON`.
pub const META_SHIFT: i32 = 0x1;
/// Android `META_CTRL_ON | META_CTRL_LEFT_ON`.
pub const META_CTRL: i32 = 0x3000;

/// Maps a host key name (gpui's `Keystroke::key` spelling) to an Android key.
///
/// `None` for keys the phone does not need (modifiers, function keys) or
/// that should go out as text instead — printable characters are the host's
/// job to commit via `Key { code: 0, text }`.
#[must_use]
pub fn android_key(key: &str, shift: bool, ctrl: bool) -> Option<AndroidKey> {
    let meta = i32::from(shift);
    let simple = match key {
        "enter" | "return" => Some(66),
        "backspace" => Some(67),
        "delete" => Some(112),
        "tab" => Some(61),
        "left" => Some(21),
        "right" => Some(22),
        "up" => Some(19),
        "down" => Some(20),
        "home" => Some(122),
        "end" => Some(123),
        "pageup" => Some(92),
        "pagedown" => Some(93),
        "space" => Some(62),
        other => {
            let mut chars = other.chars();
            match (chars.next(), chars.next()) {
                (Some(c @ 'a'..='z'), None) => Some(29 + i32::from(c as u8 - b'a')),
                (Some(c @ '0'..='9'), None) => Some(7 + i32::from(c as u8 - b'0')),
                _ => None,
            }
        }
    };
    let code = simple?;
    // Ctrl + the editing letters the phone understands as shortcuts; the
    // macOS client sends these for its Command-key equivalents.
    if ctrl {
        let shortcut = match key {
            "a" => Some(29),
            "c" => Some(31),
            "x" => Some(52),
            "z" => Some(54),
            _ => None,
        };
        return shortcut.map(|code| AndroidKey {
            code,
            meta: META_CTRL,
        });
    }
    Some(AndroidKey { code, meta })
}

/// The navigation command a host "escape" key stands for.
#[must_use]
pub const fn escape_command() -> CommandType {
    CommandType::Back
}

/// Touch sequence for a simple primary click at one point: down, then up.
#[must_use]
pub fn click_actions() -> [(TouchAction, bool); 2] {
    [(TouchAction::Down, true), (TouchAction::Up, false)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_rect_letterboxes_the_narrower_side() {
        // Phone 1080x2400 in a 900x900 window: full height, pillar-boxed.
        let fit = fit_rect(900.0, 900.0, 1080, 2400);
        assert!((fit.h - 900.0).abs() < 1e-3);
        assert!((fit.w - 405.0).abs() < 1e-3);
        assert!((fit.x - 247.5).abs() < 1e-3);
        assert!((fit.y - 0.0).abs() < 1e-3);
        // Landscape video in a tall window: full width, letter-boxed.
        let fit = fit_rect(400.0, 800.0, 1920, 1080);
        assert!((fit.w - 400.0).abs() < 1e-3);
        assert!((fit.h - 225.0).abs() < 1e-3);
        assert!((fit.y - 287.5).abs() < 1e-3);
        assert!(fit_rect(0.0, 100.0, 1080, 2400).is_empty());
        assert!(fit_rect(100.0, 100.0, 0, 2400).is_empty());
    }

    #[test]
    fn phone_point_maps_corners_and_rejects_the_bars() {
        let fit = fit_rect(900.0, 900.0, 1080, 2400);
        let top_left = to_phone_point(fit.x, fit.y, fit, 1080, 2400).expect("inside");
        assert_eq!(top_left, PhonePoint { x: 0, y: 0 });
        let bottom_right =
            to_phone_point(fit.x + fit.w - 0.01, fit.y + fit.h - 0.01, fit, 1080, 2400)
                .expect("inside");
        assert_eq!(bottom_right, PhonePoint { x: 1079, y: 2399 });
        let centre = to_phone_point(450.0, 450.0, fit, 1080, 2400).expect("centre");
        assert_eq!(centre, PhonePoint { x: 540, y: 1200 });
        // A click on the pillar box is not forwarded.
        assert!(to_phone_point(10.0, 450.0, fit, 1080, 2400).is_none());
        assert!(
            to_phone_point(
                450.0,
                450.0,
                FitRect {
                    x: 0.0,
                    y: 0.0,
                    w: 0.0,
                    h: 0.0
                },
                1080,
                2400
            )
            .is_none()
        );
    }

    #[test]
    fn raw_scroll_lines_become_a_macos_speed_touch_swipe() {
        // One standard Windows detent is three lines → 288 phone pixels at
        // default96px/line. No click conversion is involved. Wheel down
        // (negative) swipes the finger upward, so content scrolls down.
        assert_eq!(WHEEL_SWIPE_PIXELS_PER_LINE, 96.0);
        let down = wheel_swipe_path(540, 1200, 0.0, -3.0, 1080, 2400);
        assert_eq!(down.first(), Some(&PhonePoint { x: 540, y: 1344 }));
        assert_eq!(down.last(), Some(&PhonePoint { x: 540, y: 1056 }));
        assert!(down.windows(2).all(|pair| pair[0].y >= pair[1].y));
        assert!(down.len() >= 5);

        // Positive wheel scrolls forward/up: finger travels downward.
        let up = wheel_swipe_path(540, 1200, 0.0, 2.0, 1080, 2400);
        assert_eq!(up.first(), Some(&PhonePoint { x: 540, y: 1104 }));
        assert_eq!(up.last(), Some(&PhonePoint { x: 540, y: 1296 }));

        // Horizontal lines keep their sign: scroll left moves finger right.
        let sideways = wheel_swipe_path(540, 1200, 1.5, 0.0, 1080, 2400);
        assert_eq!(sideways.first(), Some(&PhonePoint { x: 468, y: 1200 }));
        assert_eq!(sideways.last(), Some(&PhonePoint { x: 612, y: 1200 }));

        // A hostile or high-resolution delta stays inside the phone and spans
        // at most one screen.
        let huge = wheel_swipe_path(540, 1200, 0.0, 200.0, 1080, 2400);
        assert_eq!(huge.first(), Some(&PhonePoint { x: 540, y: 0 }));
        assert_eq!(huge.last(), Some(&PhonePoint { x: 540, y: 2399 }));
        assert_eq!(
            wheel_swipe_path(540, 1200, 0.0, 0.0, 1080, 2400),
            Vec::<PhonePoint>::new()
        );
        assert_eq!(
            wheel_swipe_path(540, 1200, 1.0, 0.0, 0, 2400),
            Vec::<PhonePoint>::new()
        );
        assert_eq!(
            wheel_swipe_path(540, 1200, f32::NAN, 0.0, 1080, 2400),
            Vec::<PhonePoint>::new()
        );

        // Precision touchpads already speak view pixels. A 12px horizontal
        // gesture in a 403-DIP canvas maps to 1080/403× travel on the phone,
        // rather than going through line/wheel-click amplification.
        let touchpad = touchpad_swipe_path(540, 1200, 12.0, 0.0, 1080, 2400, 403.0);
        assert_eq!(touchpad.first(), Some(&PhonePoint { x: 524, y: 1200 }));
        assert_eq!(touchpad.last(), Some(&PhonePoint { x: 556, y: 1200 }));
        assert_eq!(
            touchpad_swipe_path(540, 1200, 1.0, 0.0, 1080, 2400, 0.0),
            Vec::<PhonePoint>::new()
        );
        // Precision touchpad scrolling bypasses line conversion altogether:
        // 12 logical pixels in a 403-DIP canvas is ~32 phone pixels.
        let (px, py) = touchpad_scroll_pixels(12.0, -6.0, 1080, 403.0);
        assert!(px > 32.0 && px < 32.2, "{px}");
        assert!(py < -16.0 && py > -16.1, "{py}");
    }

    #[test]
    fn pinch_transform_spreads_and_clamps_like_macos() {
        let transform = PinchTransform::new(540, 1200, 1080, 2400);
        let rest = transform.points(1.0);
        let spread = transform.points(1.8);
        let pinch_in = transform.points(0.5);
        let horizontal_distance = |points: [PhonePoint; 2]| {
            (i64::from(points[0].x) - i64::from(points[1].x)).abs()
                + (i64::from(points[0].y) - i64::from(points[1].y)).abs()
        };
        assert!(horizontal_distance(spread) > horizontal_distance(rest));
        assert!(horizontal_distance(rest) > horizontal_distance(pinch_in));
        for points in [rest, spread, pinch_in] {
            assert!(
                points
                    .iter()
                    .all(|point| { (0..1080).contains(&point.x) && (0..2400).contains(&point.y) })
            );
        }
        // A pointer near the corner is re-centered enough to keep both
        // synthetic fingers inside the phone at the initial span.
        let corner = PinchTransform::new(0, 0, 1080, 2400).points(1.0);
        assert!(corner.iter().all(|point| point.x >= 0 && point.y >= 0));
        assert!(trackpad_pinch_scale(1.0, 0.1) > 1.1);
        assert!(trackpad_pinch_scale(1.0, -0.1) < 1.0);
        assert_eq!(trackpad_pinch_scale(f32::NAN, 0.1), 1.0);
        let centre = PhonePoint { x: 540, y: 1200 };
        assert_eq!(
            trackpad_scroll_anchor(centre, 10.0, 0.0, 1080, 2400),
            PhonePoint { x: 238, y: 1200 },
            "rightward horizontal drag starts at 22% to leave 78% travel"
        );
        assert_eq!(
            trackpad_scroll_anchor(centre, -10.0, 0.0, 1080, 2400),
            PhonePoint { x: 842, y: 1200 },
            "leftward horizontal drag starts at 78%"
        );
        assert_eq!(
            trackpad_scroll_anchor(centre, 0.0, 10.0, 1080, 2400),
            centre,
            "vertical trackpad scroll keeps the cursor anchor"
        );
    }

    #[test]
    fn raw_wheel_lines_use_native_macos_actions_with_remainder() {
        let mut remainder = WheelRemainder::default();
        assert_eq!(remainder.take(0.0, 3.0), (0, 3));
        assert_eq!(remainder.take(0.0, 0.4), (0, 0));
        assert_eq!(remainder.take(0.0, 0.6), (0, 1));
        assert_eq!(remainder.take(1.5, 0.0), (1, 0));
        assert_eq!(
            wheel_actions(0, -3),
            vec![WheelAction {
                action: MouseAction::WheelBackward,
                delta: -3
            }]
        );
        assert_eq!(
            wheel_actions(2, 3),
            vec![
                WheelAction {
                    action: MouseAction::WheelLeft,
                    delta: 2
                },
                WheelAction {
                    action: MouseAction::WheelForward,
                    delta: 3
                }
            ]
        );
    }

    #[test]
    fn android_keys_match_the_swift_client() {
        assert_eq!(
            android_key("enter", false, false),
            Some(AndroidKey { code: 66, meta: 0 })
        );
        assert_eq!(
            android_key("backspace", false, false),
            Some(AndroidKey { code: 67, meta: 0 })
        );
        assert_eq!(
            android_key("delete", false, false),
            Some(AndroidKey { code: 112, meta: 0 })
        );
        assert_eq!(
            android_key("tab", false, false),
            Some(AndroidKey { code: 61, meta: 0 })
        );
        assert_eq!(
            android_key("tab", true, false),
            Some(AndroidKey {
                code: 61,
                meta: META_SHIFT
            })
        );
        assert_eq!(
            android_key("left", false, false),
            Some(AndroidKey { code: 21, meta: 0 })
        );
        assert_eq!(
            android_key("down", false, false),
            Some(AndroidKey { code: 20, meta: 0 })
        );
        assert_eq!(
            android_key("home", false, false),
            Some(AndroidKey { code: 122, meta: 0 })
        );
        assert_eq!(
            android_key("end", false, false),
            Some(AndroidKey { code: 123, meta: 0 })
        );
        assert_eq!(
            android_key("pageup", false, false),
            Some(AndroidKey { code: 92, meta: 0 })
        );
        assert_eq!(
            android_key("pagedown", false, false),
            Some(AndroidKey { code: 93, meta: 0 })
        );
        assert_eq!(
            android_key("a", false, false),
            Some(AndroidKey { code: 29, meta: 0 })
        );
        assert_eq!(
            android_key("z", true, false),
            Some(AndroidKey {
                code: 54,
                meta: META_SHIFT
            })
        );
        assert_eq!(
            android_key("0", false, false),
            Some(AndroidKey { code: 7, meta: 0 })
        );
        assert_eq!(
            android_key("9", false, false),
            Some(AndroidKey { code: 16, meta: 0 })
        );
        assert_eq!(
            android_key("space", false, false),
            Some(AndroidKey { code: 62, meta: 0 })
        );
        assert_eq!(
            android_key("c", false, true),
            Some(AndroidKey {
                code: 31,
                meta: META_CTRL
            })
        );
        assert_eq!(
            android_key("v", false, true),
            None,
            "paste goes out as text, not a key"
        );
        assert_eq!(
            android_key("escape", false, false),
            None,
            "escape is a Back command instead"
        );
        assert_eq!(escape_command(), CommandType::Back);
        assert_eq!(click_actions()[0].0, TouchAction::Down);
    }
}
