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

use crate::wire::{CommandType, FingerCoord, MouseAction, ProtoFinger, TouchAction};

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
/// Stationary hold duration before lifting a synthetic wheel touch (`> 100ms`
/// Android `VelocityTracker` window) so scrolling stops without inertial fling.
pub const WHEEL_RELEASE_HOLD_MS: u32 = 128;
/// Interval between stationary `Move` refreshes while holding the endpoint.
pub const WHEEL_RELEASE_STILL_MS: u32 = 32;
/// Minimum synthetic wheel drag displacement before lifting with `Up`; shorter
/// gestures release with `Cancel` so Android never registers an accidental tap.
const WHEEL_MIN_SCROLL_TRAVEL_PX: i32 = 24;

/// Single synthetic touch event emitted by [`WheelScrollController`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WheelTouchEvent {
    /// Touch action (`Down`, `Move`, `Up`, or `Cancel`).
    pub action: TouchAction,
    /// Phone pixel X coordinate.
    pub x: i32,
    /// Phone pixel Y coordinate.
    pub y: i32,
}

/// Input parameters for a single wheel scroll step processed by
/// [`WheelScrollController::scroll`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WheelScrollInput {
    /// Phone pixel under the host cursor when the scroll starts.
    pub pointer: PhonePoint,
    /// Horizontal scroll delta in line-equivalent units.
    pub delta_x: f32,
    /// Vertical scroll delta in line-equivalent units.
    pub delta_y: f32,
    /// Active phone video width in pixels.
    pub video_w: u32,
    /// Active phone video height in pixels.
    pub video_h: u32,
    /// Phone pixels travelled per scroll line (defaults when non-positive).
    pub pixels_per_line: f32,
}

#[derive(Debug, Clone, Copy)]
struct ActiveWheelTouch {
    endpoint: PhonePoint,
    elapsed_ms: u32,
    last_still_ms: u32,
    total_travel_px: i32,
}

/// Shared wheel-to-touch drag state machine for both Windows and macOS mirror
/// windows.
///
/// Many Android `WebView` and nested scroll pages (such as note detail views)
/// ignore raw injected `ProtoMouse` wheel events and only scroll on touch
/// drags. Every `Move` is emitted synchronously so the page lands immediately,
/// while lifting waits [`WHEEL_RELEASE_HOLD_MS`] with stationary refreshes every
/// [`WHEEL_RELEASE_STILL_MS`] to clear `VelocityTracker` and prevent fling.
#[derive(Debug, Default, Clone)]
pub struct WheelScrollController {
    active: Option<ActiveWheelTouch>,
}

impl WheelScrollController {
    /// Creates an idle wheel scroll controller.
    #[must_use]
    pub const fn new() -> Self {
        Self { active: None }
    }

    /// Whether a synthetic wheel finger is currently resting on the screen.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// Clears internal state silently (for session reset or reconnect).
    pub fn reset(&mut self) {
        self.active = None;
    }

    /// Processes a line-based wheel delta and returns synchronous touch events.
    ///
    /// When a previous wheel finger is still down, the new swipe continues from
    /// its resting endpoint without lifting or pressing again. If no movement
    /// can be emitted (for example at a screen edge), returns an empty vector
    /// without emitting a dangling `Down`.
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
    pub fn scroll(&mut self, input: WheelScrollInput) -> Vec<WheelTouchEvent> {
        let WheelScrollInput {
            pointer,
            delta_x,
            delta_y,
            video_w,
            video_h,
            pixels_per_line,
        } = input;
        if !delta_x.is_finite()
            || !delta_y.is_finite()
            || (delta_x == 0.0 && delta_y == 0.0)
            || video_w == 0
            || video_h == 0
        {
            return Vec::new();
        }
        let density = if pixels_per_line.is_finite() && pixels_per_line > 0.0 {
            pixels_per_line
        } else {
            WHEEL_SWIPE_PIXELS_PER_LINE
        };
        let prev_endpoint = self.active.map(|state| state.endpoint);
        let anchor = prev_endpoint.unwrap_or(pointer);
        let raw = wheel_swipe_path_with_density(
            anchor.x, anchor.y, delta_x, delta_y, video_w, video_h, density,
        );
        let Some((&entered, rest)) = raw.split_first() else {
            return Vec::new();
        };
        let (offset_x, offset_y) = if prev_endpoint.is_some() {
            (anchor.x - entered.x, anchor.y - entered.y)
        } else {
            (0, 0)
        };
        let max_x = video_w.min(i32::MAX as u32) as i32;
        let max_y = video_h.min(i32::MAX as u32) as i32;
        let mut endpoint = anchor;
        let mut travel = 0_i32;
        let mut prev = if prev_endpoint.is_some() {
            anchor
        } else {
            entered
        };
        let mut moves = Vec::with_capacity(rest.len());
        for point in rest {
            let next = PhonePoint {
                x: point.x.saturating_add(offset_x),
                y: point.y.saturating_add(offset_y),
            };
            if next.x < 0 || next.y < 0 || next.x >= max_x || next.y >= max_y {
                break;
            }
            travel = travel.saturating_add((next.x - prev.x).abs().max((next.y - prev.y).abs()));
            moves.push(next);
            endpoint = next;
            prev = next;
        }
        if moves.is_empty() {
            return Vec::new();
        }
        let mut events = Vec::with_capacity(moves.len() + usize::from(prev_endpoint.is_none()));
        if prev_endpoint.is_none() {
            events.push(WheelTouchEvent {
                action: TouchAction::Down,
                x: entered.x,
                y: entered.y,
            });
        }
        for point in moves {
            events.push(WheelTouchEvent {
                action: TouchAction::Move,
                x: point.x,
                y: point.y,
            });
        }
        let total_travel_px = self
            .active
            .map_or(0, |state| state.total_travel_px)
            .saturating_add(travel);
        self.active = Some(ActiveWheelTouch {
            endpoint,
            elapsed_ms: 0,
            last_still_ms: 0,
            total_travel_px,
        });
        events
    }

    /// Advances the stationary hold timer by `dt_ms` milliseconds.
    ///
    /// Emits stationary `Move` refreshes every [`WHEEL_RELEASE_STILL_MS`] and
    /// releases with `Up` (or `Cancel` if total travel stayed below touch slop)
    /// once [`WHEEL_RELEASE_HOLD_MS`] has elapsed.
    pub fn advance(&mut self, dt_ms: u32) -> Vec<WheelTouchEvent> {
        if dt_ms == 0 {
            return Vec::new();
        }
        let Some(state) = self.active.as_mut() else {
            return Vec::new();
        };
        state.elapsed_ms = state.elapsed_ms.saturating_add(dt_ms);
        if state.elapsed_ms >= WHEEL_RELEASE_HOLD_MS {
            let endpoint = state.endpoint;
            let action = if state.total_travel_px >= WHEEL_MIN_SCROLL_TRAVEL_PX {
                TouchAction::Up
            } else {
                TouchAction::Cancel
            };
            self.active = None;
            return vec![WheelTouchEvent {
                action,
                x: endpoint.x,
                y: endpoint.y,
            }];
        }
        if state.elapsed_ms.saturating_sub(state.last_still_ms) >= WHEEL_RELEASE_STILL_MS {
            state.last_still_ms = state.elapsed_ms;
            return vec![WheelTouchEvent {
                action: TouchAction::Move,
                x: state.endpoint.x,
                y: state.endpoint.y,
            }];
        }
        Vec::new()
    }

    /// Immediately cancels an active wheel touch at its resting endpoint.
    pub fn cancel(&mut self) -> Option<WheelTouchEvent> {
        self.active.take().map(|state| WheelTouchEvent {
            action: TouchAction::Cancel,
            x: state.endpoint.x,
            y: state.endpoint.y,
        })
    }
}

/// Converts a macOS `NSEvent` wheel delta (without trackpad phase) into
/// line-equivalent deltas for [`WheelScrollController::scroll`].
///
/// Precise pixel deltas (smooth-scroll mouse drivers) scale by
/// `video_w / view_w`. Discrete notched wheel ticks preserve sign and clamp
/// non-zero magnitudes to at least `1.0` line so slow `±0.1` notches always
/// clear Android's touch slop.
#[must_use]
pub fn macos_wheel_scroll_lines(
    delta_x: f32,
    delta_y: f32,
    has_precise_deltas: bool,
    video_w: u32,
    view_w: f32,
) -> (f32, f32) {
    if !delta_x.is_finite() || !delta_y.is_finite() {
        return (0.0, 0.0);
    }
    if has_precise_deltas {
        return touchpad_scroll_lines(delta_x, delta_y, video_w, view_w);
    }
    let normalize = |delta: f32| {
        if delta == 0.0 {
            0.0
        } else {
            delta.signum() * delta.abs().max(1.0)
        }
    };
    (normalize(delta_x), normalize(delta_y))
}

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

const ACTION_POINTER_DOWN: u32 = 5;
const ACTION_POINTER_UP: u32 = 6;

/// Platform-independent multi-touch state machine producing Android
/// `ProtoFinger` frames.
///
/// Hosts supply opaque contact IDs (macOS `NSTouch.identity` hash/pointer,
/// Windows `WM_POINTER*` `pointerId`) and phone-pixel coordinates. The tracker
/// assigns compact Android `pointer_id` values in `0..ProtoFinger::MAX_POINTERS`,
/// emits properly indexed `ACTION_POINTER_DOWN` / `ACTION_POINTER_UP` frames,
/// and supports [`Self::reconcile`] so a dropped OS `ended` event can never
/// leave a contact stuck active forever.
#[derive(Debug, Default, Clone)]
pub struct TouchTracker {
    active: Vec<(u64, FingerCoord)>,
}

impl TouchTracker {
    /// Creates an empty tracker.
    #[must_use]
    pub const fn new() -> Self {
        Self { active: Vec::new() }
    }

    /// Whether there are no active contacts.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.active.is_empty()
    }

    /// Number of currently active contacts.
    #[must_use]
    pub fn len(&self) -> usize {
        self.active.len()
    }

    /// Whether `host_id` is currently tracked as active.
    #[must_use]
    pub fn contains(&self, host_id: u64) -> bool {
        self.active.iter().any(|(id, _)| *id == host_id)
    }

    fn alloc_pointer_id(&self) -> Option<i32> {
        let max = i32::try_from(ProtoFinger::MAX_POINTERS).ok()?;
        (0..max).find(|candidate| {
            !self
                .active
                .iter()
                .any(|(_, coord)| coord.pointer_id == *candidate)
        })
    }

    fn frame(&self, action: u32) -> Option<ProtoFinger> {
        let coords: Vec<FingerCoord> = self.active.iter().map(|(_, coord)| *coord).collect();
        ProtoFinger::from_pointers(action, &coords)
    }

    /// Starts tracking a contact. If `host_id` is already tracked, updates its
    /// position and returns a move frame only if the coordinates changed.
    pub fn pointer_down(&mut self, host_id: u64, x: i32, y: i32) -> Option<ProtoFinger> {
        if self.contains(host_id) {
            return self.pointer_move(host_id, x, y);
        }
        let pointer_id = self.alloc_pointer_id()?;
        let index = u32::try_from(self.active.len()).ok()?;
        self.active
            .push((host_id, FingerCoord { x, y, pointer_id }));
        let action = if index == 0 {
            TouchAction::Down as u32
        } else {
            ACTION_POINTER_DOWN | (index << 8)
        };
        self.frame(action)
    }

    /// Updates an active contact's position, emitting `ACTION_MOVE` only when
    /// coordinates actually change.
    pub fn pointer_move(&mut self, host_id: u64, x: i32, y: i32) -> Option<ProtoFinger> {
        let entry = self.active.iter_mut().find(|(id, _)| *id == host_id)?;
        if entry.1.x == x && entry.1.y == y {
            return None;
        }
        entry.1.x = x;
        entry.1.y = y;
        self.frame(TouchAction::Move as u32)
    }

    /// Ends an active contact, emitting `ACTION_POINTER_UP` (when other
    /// fingers remain) or `ACTION_UP` (for the final finger).
    pub fn pointer_up(
        &mut self,
        host_id: u64,
        x: Option<i32>,
        y: Option<i32>,
    ) -> Option<ProtoFinger> {
        let index = self.active.iter().position(|(id, _)| *id == host_id)?;
        if let (Some(nx), Some(ny)) = (x, y) {
            self.active[index].1.x = nx;
            self.active[index].1.y = ny;
        }
        let action = if self.active.len() == 1 {
            TouchAction::Up as u32
        } else {
            ACTION_POINTER_UP | (u32::try_from(index).ok()? << 8)
        };
        let frame = self.frame(action);
        self.active.remove(index);
        frame
    }

    /// Lifts every active contact not present in `live_host_ids`.
    ///
    /// Call this on platforms where the OS can drop or replace touch identities
    /// without delivering an explicit `ended` event.
    pub fn reconcile(&mut self, live_host_ids: &[u64]) -> Vec<ProtoFinger> {
        let stale: Vec<u64> = self
            .active
            .iter()
            .filter_map(|(id, _)| (!live_host_ids.contains(id)).then_some(*id))
            .collect();
        stale
            .into_iter()
            .filter_map(|id| self.pointer_up(id, None, None))
            .collect()
    }

    /// Cancels all active contacts in a single `ACTION_CANCEL` frame.
    pub fn cancel_all(&mut self) -> Option<ProtoFinger> {
        if self.active.is_empty() {
            return None;
        }
        let frame = self.frame(TouchAction::Cancel as u32);
        self.active.clear();
        frame
    }
}

/// Outcome of a touch-drag update for scrollable desktop panels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TouchScrollUpdate {
    /// Contact is not being tracked as a scroll candidate.
    Ignored,
    /// Below the drag threshold; keep waiting to distinguish tap from scroll.
    Pending,
    /// Active scroll delta in scroll lines (positive `dy` scrolls up, positive
    /// `dx` scrolls right).
    Scroll {
        /// Horizontal scroll delta in lines.
        dx_lines: f32,
        /// Vertical scroll delta in lines.
        dy_lines: f32,
    },
}

/// Outcome when a touch-scroll candidate lifts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TouchScrollEnd {
    /// Contact was not tracked.
    Ignored,
    /// Movement stayed under the drag threshold; replay as a tap click.
    Tap,
    /// Contact scrolled the viewport; suppress click synthesis and optionally
    /// continue with post-release fling velocity in scroll lines per second.
    Scrolled {
        /// Horizontal lift velocity in scroll lines per second.
        vx_lines_per_sec: f32,
        /// Vertical lift velocity in scroll lines per second.
        vy_lines_per_sec: f32,
    },
}

/// Converts a single-finger touchscreen drag into scroll lines (and lift
/// velocity for inertia) for desktop panels whose UI toolkit lacks native
/// touch-drag scrolling.
#[derive(Debug, Clone)]
pub struct TouchScrollTracker {
    threshold_px: f32,
    px_per_line: f32,
    active: Option<TouchScrollContact>,
}

const VELOCITY_WINDOW_MS: u64 = 90;
const VELOCITY_MAX_SAMPLES: usize = 8;
const FLING_MIN_START_LINES_PER_SEC: f32 = 1.5;
const FLING_STOP_LINES_PER_SEC: f32 = 0.35;
const FLING_MAX_LINES_PER_SEC: f32 = 80.0;
const FLING_DECAY_PER_SEC: f32 = 4.6;

#[derive(Debug, Clone, Copy)]
struct VelocitySample {
    time_ms: u64,
    dx_lines: f32,
    dy_lines: f32,
}

#[derive(Debug, Clone)]
struct TouchScrollContact {
    pointer_id: u32,
    start_x: f32,
    start_y: f32,
    last_x: f32,
    last_y: f32,
    mode: TouchScrollMode,
    samples: Vec<VelocitySample>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TouchScrollMode {
    Pending,
    Vertical,
    Horizontal,
}

impl TouchScrollTracker {
    /// Creates a tracker with the given drag threshold and pixels-per-line
    /// ratio (both in physical pixels, already scaled for DPI).
    #[must_use]
    pub fn new(threshold_px: f32, px_per_line: f32) -> Self {
        Self {
            threshold_px: threshold_px.max(1.0),
            px_per_line: px_per_line.max(1.0),
            active: None,
        }
    }

    /// Starts tracking a new contact if none is currently active.
    /// Returns `true` when this tracker claimed `pointer_id`.
    pub fn down(&mut self, pointer_id: u32, x: f32, y: f32) -> bool {
        if self.active.is_some() {
            return false;
        }
        self.active = Some(TouchScrollContact {
            pointer_id,
            start_x: x,
            start_y: y,
            last_x: x,
            last_y: y,
            mode: TouchScrollMode::Pending,
            samples: Vec::with_capacity(VELOCITY_MAX_SAMPLES),
        });
        true
    }

    /// Feeds a contact movement update without timestamp (velocity defaults to 0).
    pub fn update(&mut self, pointer_id: u32, x: f32, y: f32) -> TouchScrollUpdate {
        self.update_at(pointer_id, x, y, 0)
    }

    /// Feeds a contact movement update with monotonic millisecond timestamp so
    /// [`Self::up_at`] can estimate post-release fling velocity.
    pub fn update_at(&mut self, pointer_id: u32, x: f32, y: f32, now_ms: u64) -> TouchScrollUpdate {
        let Some(contact) = self.active.as_mut().filter(|c| c.pointer_id == pointer_id) else {
            return TouchScrollUpdate::Ignored;
        };
        let (horiz_lines, vert_lines) = match contact.mode {
            TouchScrollMode::Pending => {
                let travel_x = (x - contact.start_x).abs();
                let travel_y = (y - contact.start_y).abs();
                if travel_x.max(travel_y) < self.threshold_px {
                    return TouchScrollUpdate::Pending;
                }
                if travel_y >= travel_x {
                    contact.mode = TouchScrollMode::Vertical;
                    let vert = (y - contact.last_y) / self.px_per_line;
                    contact.last_x = x;
                    contact.last_y = y;
                    (0.0, vert)
                } else {
                    contact.mode = TouchScrollMode::Horizontal;
                    let horiz = (x - contact.last_x) / self.px_per_line;
                    contact.last_x = x;
                    contact.last_y = y;
                    (horiz, 0.0)
                }
            }
            TouchScrollMode::Vertical => {
                let vert = (y - contact.last_y) / self.px_per_line;
                contact.last_x = x;
                contact.last_y = y;
                (0.0, vert)
            }
            TouchScrollMode::Horizontal => {
                let horiz = (x - contact.last_x) / self.px_per_line;
                contact.last_x = x;
                contact.last_y = y;
                (horiz, 0.0)
            }
        };
        if now_ms > 0 {
            record_velocity_sample(&mut contact.samples, now_ms, horiz_lines, vert_lines);
        }
        TouchScrollUpdate::Scroll {
            dx_lines: horiz_lines,
            dy_lines: vert_lines,
        }
    }

    /// Finishes tracking `pointer_id` without velocity estimation.
    pub fn up(&mut self, pointer_id: u32) -> TouchScrollEnd {
        self.up_at(pointer_id, 0)
    }

    /// Finishes tracking `pointer_id` at monotonic timestamp `now_ms`,
    /// returning lift velocity for fling inertia when the finger was still
    /// moving.
    pub fn up_at(&mut self, pointer_id: u32, now_ms: u64) -> TouchScrollEnd {
        let Some(contact) = self.active.as_ref() else {
            return TouchScrollEnd::Ignored;
        };
        if contact.pointer_id != pointer_id {
            return TouchScrollEnd::Ignored;
        }
        let contact = self.active.take().expect("checked active");
        match contact.mode {
            TouchScrollMode::Pending => TouchScrollEnd::Tap,
            TouchScrollMode::Vertical | TouchScrollMode::Horizontal => {
                let (vx, vy) = estimate_velocity(&contact.samples, now_ms);
                TouchScrollEnd::Scrolled {
                    vx_lines_per_sec: vx,
                    vy_lines_per_sec: vy,
                }
            }
        }
    }

    /// Cancels the active contact if it matches `pointer_id` (or unconditionally
    /// when `None`).
    pub fn cancel(&mut self, pointer_id: Option<u32>) {
        match (self.active.as_ref(), pointer_id) {
            (Some(c), Some(id)) if c.pointer_id == id => self.active = None,
            (_, None) => self.active = None,
            _ => {}
        }
    }
}

fn record_velocity_sample(
    samples: &mut Vec<VelocitySample>,
    now_ms: u64,
    horiz_lines: f32,
    vert_lines: f32,
) {
    let cutoff = now_ms.saturating_sub(VELOCITY_WINDOW_MS);
    samples.retain(|s| s.time_ms >= cutoff);
    if samples.len() >= VELOCITY_MAX_SAMPLES {
        samples.remove(0);
    }
    samples.push(VelocitySample {
        time_ms: now_ms,
        dx_lines: horiz_lines,
        dy_lines: vert_lines,
    });
}

fn estimate_velocity(samples: &[VelocitySample], now_ms: u64) -> (f32, f32) {
    if now_ms == 0 || samples.is_empty() {
        return (0.0, 0.0);
    }
    let cutoff = now_ms.saturating_sub(VELOCITY_WINDOW_MS);
    let recent: Vec<&VelocitySample> = samples.iter().filter(|s| s.time_ms >= cutoff).collect();
    let Some(first) = recent.first() else {
        return (0.0, 0.0);
    };
    let span_ms = now_ms.saturating_sub(first.time_ms).max(16);
    #[allow(clippy::cast_precision_loss)]
    let span_secs = span_ms as f32 / 1000.0;
    let sum_x: f32 = recent.iter().map(|s| s.dx_lines).sum();
    let sum_y: f32 = recent.iter().map(|s| s.dy_lines).sum();
    (
        (sum_x / span_secs).clamp(-FLING_MAX_LINES_PER_SEC, FLING_MAX_LINES_PER_SEC),
        (sum_y / span_secs).clamp(-FLING_MAX_LINES_PER_SEC, FLING_MAX_LINES_PER_SEC),
    )
}

/// Exponential-friction post-release scroll inertia stepper.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollFling {
    vx_lines_per_sec: f32,
    vy_lines_per_sec: f32,
}

impl ScrollFling {
    /// Starts a fling animation if the release speed is fast enough to notice.
    #[must_use]
    pub fn start(horiz_vel: f32, vert_vel: f32) -> Option<Self> {
        if !horiz_vel.is_finite() || !vert_vel.is_finite() {
            return None;
        }
        let vx = horiz_vel.clamp(-FLING_MAX_LINES_PER_SEC, FLING_MAX_LINES_PER_SEC);
        let vy = vert_vel.clamp(-FLING_MAX_LINES_PER_SEC, FLING_MAX_LINES_PER_SEC);
        if vx.hypot(vy) < FLING_MIN_START_LINES_PER_SEC {
            return None;
        }
        Some(Self {
            vx_lines_per_sec: vx,
            vy_lines_per_sec: vy,
        })
    }

    /// Advances the fling by `dt_secs` and returns the `(dx_lines, dy_lines)`
    /// scroll step, or `None` once friction has brought the motion to rest.
    pub fn step(&mut self, dt_secs: f32) -> Option<(f32, f32)> {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return None;
        }
        let dt = dt_secs.min(0.1);
        let speed = self.vx_lines_per_sec.hypot(self.vy_lines_per_sec);
        if speed < FLING_STOP_LINES_PER_SEC {
            return None;
        }
        let decay = (-FLING_DECAY_PER_SEC * dt).exp();
        // Exact integral of v0 * exp(-k * t) over [0, dt].
        let factor = (1.0 - decay) / FLING_DECAY_PER_SEC;
        let dx = self.vx_lines_per_sec * factor;
        let dy = self.vy_lines_per_sec * factor;
        self.vx_lines_per_sec *= decay;
        self.vy_lines_per_sec *= decay;
        Some((dx, dy))
    }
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

    #[test]
    fn touch_tracker_handles_multitouch_and_stale_reconciliation() {
        let mut tracker = TouchTracker::new();
        assert!(tracker.is_empty());

        let f0 = tracker.pointer_down(100, 10, 20).expect("first down");
        assert_eq!(f0.action, TouchAction::Down as u32);
        assert_eq!(f0.coords.len(), 1);
        assert_eq!(f0.coords[0].pointer_id, 0);

        // Unchanged move is suppressed.
        assert!(tracker.pointer_move(100, 10, 20).is_none());

        let f1 = tracker.pointer_down(200, 50, 60).expect("second down");
        assert_eq!(f1.action, ACTION_POINTER_DOWN | (1 << 8));
        assert_eq!(f1.coords.len(), 2);
        assert_eq!(f1.coords[1].pointer_id, 1);

        let moved = tracker.pointer_move(200, 55, 65).expect("second move");
        assert_eq!(moved.action, TouchAction::Move as u32);
        assert_eq!(moved.coords[1].x, 55);

        // Reconcile drops contact 100 when the OS lost its ended event.
        let lifted = tracker.reconcile(&[200]);
        assert_eq!(lifted.len(), 1);
        assert_eq!(lifted[0].action, ACTION_POINTER_UP);
        assert_eq!(lifted[0].coords.len(), 2);
        assert_eq!(tracker.len(), 1);

        let up = tracker
            .pointer_up(200, Some(56), Some(66))
            .expect("last up");
        assert_eq!(up.action, TouchAction::Up as u32);
        assert_eq!(up.coords.len(), 1);
        assert_eq!(up.coords[0].x, 56);
        assert!(tracker.is_empty());

        // Cancel emits ACTION_CANCEL and clears state.
        assert!(tracker.pointer_down(300, 1, 2).is_some());
        let cancelled = tracker.cancel_all().expect("cancel frame");
        assert_eq!(cancelled.action, TouchAction::Cancel as u32);
        assert!(tracker.is_empty());
        assert!(tracker.cancel_all().is_none());
    }

    #[test]
    fn touch_scroll_tracker_distinguishes_tap_axes_and_fling_velocity() {
        let mut scroller = TouchScrollTracker::new(8.0, 48.0);
        assert!(scroller.down(7, 100.0, 200.0));
        assert!(!scroller.down(8, 120.0, 220.0));
        assert_eq!(
            scroller.update_at(7, 102.0, 204.0, 1000),
            TouchScrollUpdate::Pending
        );
        assert_eq!(scroller.up_at(7, 1020), TouchScrollEnd::Tap);

        assert!(scroller.down(9, 100.0, 200.0));
        assert_eq!(
            scroller.update_at(9, 101.0, 152.0, 2000),
            TouchScrollUpdate::Scroll {
                dx_lines: 0.0,
                dy_lines: -1.0,
            }
        );
        assert_eq!(
            scroller.update_at(9, 101.0, 128.0, 2025),
            TouchScrollUpdate::Scroll {
                dx_lines: 0.0,
                dy_lines: -0.5,
            }
        );
        match scroller.up_at(9, 2040) {
            TouchScrollEnd::Scrolled {
                vx_lines_per_sec,
                vy_lines_per_sec,
            } => {
                assert_eq!(vx_lines_per_sec, 0.0);
                assert!(vy_lines_per_sec < -20.0, "got {vy_lines_per_sec}");
                let mut fling = ScrollFling::start(vx_lines_per_sec, vy_lines_per_sec)
                    .expect("fast swipe starts fling");
                let mut steps = 0;
                let mut total_y = 0.0;
                while let Some((dx, dy)) = fling.step(0.016) {
                    assert_eq!(dx, 0.0);
                    assert!(dy < 0.0);
                    total_y += dy;
                    steps += 1;
                    assert!(steps < 200, "fling must converge");
                }
                assert!(steps >= 10 && total_y < -2.0);
            }
            other => panic!("expected Scrolled, got {other:?}"),
        }
        assert_eq!(scroller.up(9), TouchScrollEnd::Ignored);

        // Pausing before lifting zeroes fling velocity so resting lifts do not drift.
        assert!(scroller.down(11, 100.0, 200.0));
        assert!(matches!(
            scroller.update_at(11, 100.0, 140.0, 3000),
            TouchScrollUpdate::Scroll { .. }
        ));
        assert_eq!(
            scroller.up_at(11, 3200),
            TouchScrollEnd::Scrolled {
                vx_lines_per_sec: 0.0,
                vy_lines_per_sec: 0.0,
            }
        );
        assert!(ScrollFling::start(0.0, 0.0).is_none());

        // Horizontal drag emits horizontal scroll lines.
        assert!(scroller.down(10, 100.0, 200.0));
        assert_eq!(
            scroller.update_at(10, 148.0, 202.0, 4000),
            TouchScrollUpdate::Scroll {
                dx_lines: 1.0,
                dy_lines: 0.0,
            }
        );
        scroller.cancel(Some(10));
        assert_eq!(scroller.up(10), TouchScrollEnd::Ignored);
    }

    #[test]
    fn wheel_scroll_controller_holds_and_releases_without_fling() {
        let mut ctrl = WheelScrollController::new();
        let events = ctrl.scroll(WheelScrollInput {
            pointer: PhonePoint { x: 540, y: 1200 },
            delta_x: 0.0,
            delta_y: -2.0,
            video_w: 1080,
            video_h: 2400,
            pixels_per_line: 96.0,
        });
        assert!(ctrl.is_active());
        assert_eq!(events.first().map(|e| e.action), Some(TouchAction::Down));
        assert!(
            events[1..]
                .iter()
                .all(|e| e.action == TouchAction::Move && e.x == 540)
        );
        assert_eq!(events.first().map(|e| e.y), Some(1296));
        assert_eq!(events.last().map(|e| e.y), Some(1104));

        // 4ms cadence (Windows): stationary Moves at ticks 8/16/24, Up at 32.
        let mut still_ticks = Vec::new();
        let mut release = None;
        for tick in 1..=32 {
            for ev in ctrl.advance(4) {
                match ev.action {
                    TouchAction::Move => still_ticks.push(tick),
                    TouchAction::Up => release = Some((tick, ev)),
                    other => panic!("unexpected event at tick {tick}: {other:?}"),
                }
            }
        }
        assert_eq!(still_ticks, vec![8, 16, 24]);
        assert_eq!(
            release,
            Some((
                32,
                WheelTouchEvent {
                    action: TouchAction::Up,
                    x: 540,
                    y: 1104,
                }
            ))
        );
        assert!(!ctrl.is_active());

        // 32ms cadence (macOS): stationary Moves at 32/64/96ms, Up at 128ms.
        let _ = ctrl.scroll(WheelScrollInput {
            pointer: PhonePoint { x: 540, y: 1200 },
            delta_x: 0.0,
            delta_y: 2.0,
            video_w: 1080,
            video_h: 2400,
            pixels_per_line: 0.0,
        });
        assert_eq!(ctrl.advance(32).len(), 1);
        assert_eq!(ctrl.advance(32).len(), 1);
        assert_eq!(ctrl.advance(32).len(), 1);
        let up = ctrl.advance(32);
        assert_eq!(up.first().map(|e| e.action), Some(TouchAction::Up));
        assert!(!ctrl.is_active());
    }

    #[test]
    fn wheel_scroll_controller_extends_rapid_notches_and_cancels_subslop() {
        let mut ctrl = WheelScrollController::new();
        let first = ctrl.scroll(WheelScrollInput {
            pointer: PhonePoint { x: 540, y: 1200 },
            delta_x: 0.0,
            delta_y: 2.0,
            video_w: 1080,
            video_h: 2400,
            pixels_per_line: 96.0,
        });
        let second = ctrl.scroll(WheelScrollInput {
            pointer: PhonePoint { x: 540, y: 1200 },
            delta_x: 0.0,
            delta_y: 2.0,
            video_w: 1080,
            video_h: 2400,
            pixels_per_line: 96.0,
        });
        assert_eq!(first.first().map(|e| e.action), Some(TouchAction::Down));
        assert!(second.iter().all(|e| e.action == TouchAction::Move));
        assert_eq!(
            ctrl.cancel(),
            Some(WheelTouchEvent {
                action: TouchAction::Cancel,
                x: 540,
                y: 1488,
            })
        );
        assert!(!ctrl.is_active());

        // Sub-slop (< 24px) drag cancels instead of tapping.
        let tiny = ctrl.scroll(WheelScrollInput {
            pointer: PhonePoint { x: 540, y: 1200 },
            delta_x: 0.0,
            delta_y: 1.0,
            video_w: 1080,
            video_h: 2400,
            pixels_per_line: 10.0,
        });
        assert_eq!(tiny.first().map(|e| e.action), Some(TouchAction::Down));
        let mut end = None;
        for _ in 0..4 {
            for ev in ctrl.advance(32) {
                if ev.action != TouchAction::Move {
                    end = Some(ev.action);
                }
            }
        }
        assert_eq!(end, Some(TouchAction::Cancel));
    }

    #[test]
    fn macos_wheel_scroll_lines_handles_notches_and_precise_deltas() {
        assert_eq!(
            macos_wheel_scroll_lines(0.0, -0.1, false, 1080, 420.0),
            (0.0, -1.0)
        );
        assert_eq!(
            macos_wheel_scroll_lines(0.1, -3.0, false, 1080, 420.0),
            (1.0, -3.0)
        );
        assert_eq!(
            macos_wheel_scroll_lines(f32::NAN, 1.0, false, 1080, 420.0),
            (0.0, 0.0)
        );
        let (px_x, px_y) = macos_wheel_scroll_lines(0.0, -24.0, true, 1080, 540.0);
        assert!((px_x - 0.0).abs() < 1e-4);
        assert!((px_y - (-0.5)).abs() < 1e-4);
    }
}
