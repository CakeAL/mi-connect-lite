//! Platform-independent pointer mapping for mirror clients.
//!
//! Every host window showing a phone's screen faces the same three problems:
//! fit the phone's aspect ratio into the viewport without distortion, turn a
//! window coordinate into a phone pixel, and turn the host's scroll deltas
//! into Android wheel actions. The macOS client solved them inside its Swift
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

/// `f32` for a signed click count.
#[allow(clippy::cast_precision_loss)]
fn int_f(value: i32) -> f32 {
    value as f32
}

/// Carries sub-click scroll remainders between wheel events.
///
/// Windows reports the wheel in lines (typically 3 per notch, and a fraction
/// for smooth-scrolling mice), Android wants whole wheel clicks. The integer
/// part is sent, the fraction is kept for the next event — the same scheme the
/// macOS client uses for its precise deltas.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct ScrollRemainder {
    x: f32,
    y: f32,
}

impl ScrollRemainder {
    /// Folds in a scroll delta and returns the whole clicks to send per axis.
    pub fn take(&mut self, dx: f32, dy: f32) -> (i32, i32) {
        self.x += dx;
        self.y += dy;
        let whole_x = trunc_toward_zero(self.x);
        let whole_y = trunc_toward_zero(self.y);
        self.x -= int_f(whole_x);
        self.y -= int_f(whole_y);
        (whole_x, whole_y)
    }
}

/// Largest wheel magnitude sent in one remote mouse event.
///
/// Some Android views (notably `WebViews` inside article pages) ignore or clamp
/// a single wheel event carrying a huge or multi-click delta, while native
/// lists accept it. Each unit is therefore emitted as one ordinary single-click
/// wheel event, back-to-back so the gesture stays immediate.
pub const WHEEL_CHUNK_MAX: i32 = 1;

/// Pending whole wheel clicks queued across animation ticks.
///
/// Keeping the queue in the shared crate makes the sign convention, chunk cap
/// and saturation behavior testable without a window.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WheelQueue {
    x: i32,
    y: i32,
}

impl WheelQueue {
    /// Adds whole wheel clicks for later bounded ticks.
    pub fn push(&mut self, dx: i32, dy: i32) {
        self.x = self.x.saturating_add(dx);
        self.y = self.y.saturating_add(dy);
    }

    /// Whether any clicks are still waiting to be sent.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.x == 0 && self.y == 0
    }

    /// Removes up to `max_magnitude` clicks per axis for one remote event.
    pub fn take_chunk(&mut self, max_magnitude: i32) -> (i32, i32) {
        let limit = max_magnitude.max(1);
        let dx = self.x.clamp(-limit, limit);
        let dy = self.y.clamp(-limit, limit);
        self.x -= dx;
        self.y -= dy;
        (dx, dy)
    }
}

#[allow(clippy::cast_possible_truncation)]
fn trunc_toward_zero(value: f32) -> i32 {
    let truncated = if value >= 0.0 {
        value.floor()
    } else {
        value.ceil()
    };
    // A wheel delta never reaches a billion clicks; the clamp keeps the cast
    // defined for a hostile input.
    truncated.clamp(-1e9, 1e9) as i32
}

/// One wheel action with its magnitude.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WheelAction {
    /// Wheel action to send.
    pub action: MouseAction,
    /// Signed click count; the wire carries its absolute value.
    pub delta: i32,
}

/// Number of Windows wheel lines in one standard mouse-wheel detent.
///
/// GPUI's Windows backend reports wheel input in lines using the system's
/// "lines to scroll each time" setting, which defaults to three. A mirror
/// client's user-facing wheel amount is defined per detent, so line deltas
/// are normalized by this value.
pub const WHEEL_LINES_PER_DETENT: f32 = 3.0;

/// Converts line-based host scroll deltas into phone wheel clicks.
///
/// `clicks_per_detent` is the configured amount for one standard Windows
/// detent (three lines). The conversion scales proportionally, so fractional
/// lines from smooth-scrolling devices are preserved for [`ScrollRemainder`].
/// Positive values keep the host's sign convention: `dy > 0` scrolls
/// up/forward and `dx > 0` scrolls left.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn wheel_clicks_from_lines(dx: f32, dy: f32, clicks_per_detent: u32) -> (f32, f32) {
    let per_line = clicks_per_detent as f32 / WHEEL_LINES_PER_DETENT;
    (dx * per_line, dy * per_line)
}

/// Turns whole wheel clicks per axis into actions, in send order.
///
/// Sign convention (`gpui` on Windows and `AppKit` agree): positive `dy` scrolls
/// up/forward, positive `dx` scrolls left.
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
    fn scroll_remainder_sends_whole_clicks_and_keeps_the_fraction() {
        let mut rem = ScrollRemainder::default();
        // Three lines per notch on Windows: one click per notch.
        assert_eq!(rem.take(0.0, 3.0), (0, 3));
        assert_eq!(rem.take(0.0, 0.4), (0, 0));
        assert_eq!(rem.take(0.0, 0.6), (0, 1));
        // Opposite directions cancel through the remainder.
        assert_eq!(rem.take(0.0, -0.5), (0, 0));
        assert_eq!(rem.take(0.0, -0.5), (0, -1));
        assert_eq!(rem.take(1.5, 0.0), (1, 0));
        assert_eq!(rem.take(-2.0, 0.0), (-1, 0));
    }

    #[test]
    fn wheel_actions_follow_the_sign_convention() {
        assert_eq!(
            wheel_actions(0, 2),
            vec![WheelAction {
                action: MouseAction::WheelForward,
                delta: 2
            }]
        );
        assert_eq!(
            wheel_actions(0, -1),
            vec![WheelAction {
                action: MouseAction::WheelBackward,
                delta: -1
            }]
        );
        assert_eq!(
            wheel_actions(1, 0),
            vec![WheelAction {
                action: MouseAction::WheelLeft,
                delta: 1
            }]
        );
        assert_eq!(
            wheel_actions(-1, 1),
            vec![
                WheelAction {
                    action: MouseAction::WheelRight,
                    delta: -1
                },
                WheelAction {
                    action: MouseAction::WheelForward,
                    delta: 1
                },
            ]
        );
        assert_eq!(wheel_actions(0, 0), Vec::new());
    }

    #[test]
    fn windows_wheel_lines_are_amplified_and_keep_fractions() {
        // A standard Windows detent is three lines and maps to the configured
        // number of phone wheel clicks as a whole, in either direction.
        assert_eq!(wheel_clicks_from_lines(0.0, 3.0, 30), (0.0, 30.0));
        assert_eq!(wheel_clicks_from_lines(0.0, -3.0, 30), (0.0, -30.0));
        assert_eq!(wheel_clicks_from_lines(0.0, 3.0, 60), (0.0, 60.0));

        // Horizontal wheel events use the same per-detent scale.
        assert_eq!(wheel_clicks_from_lines(3.0, 0.0, 30), (30.0, 0.0));

        // Fractions of a line survive for smooth-scrolling devices; the
        // remainder accumulator turns them into whole clicks later.
        let mut rem = ScrollRemainder::default();
        let (dx, dy) = wheel_clicks_from_lines(0.0, 0.05, 30);
        assert_eq!((dx, dy), (0.0, 0.5));
        assert_eq!(rem.take(dx, dy), (0, 0));
        let (_, dy) = wheel_clicks_from_lines(0.0, 0.05, 30);
        assert_eq!(rem.take(0.0, dy), (0, 1));
    }

    #[test]
    fn wheel_queue_pays_large_amounts_out_in_small_events() {
        let mut queue = WheelQueue::default();
        assert!(queue.is_empty());
        // One default 120-line detent arrives as whole clicks, then is emitted
        // as ordinary single-click events until the full amount is preserved.
        queue.push(0, -120);
        let mut remaining = 0;
        let mut events = 0;
        while !queue.is_empty() {
            let (dx, dy) = queue.take_chunk(WHEEL_CHUNK_MAX);
            assert_eq!(dx, 0);
            assert!((-WHEEL_CHUNK_MAX..=WHEEL_CHUNK_MAX).contains(&dy));
            remaining += dy;
            events += 1;
        }
        assert_eq!(remaining, -120);
        assert_eq!(events, 120);

        // Horizontal and vertical values drain independently and keep signs.
        queue.push(7, -2);
        assert_eq!(queue.take_chunk(1), (1, -1));
        assert_eq!(queue.take_chunk(1), (1, -1));
        assert_eq!(queue.take_chunk(1), (1, 0));
        assert_eq!(queue.take_chunk(1), (1, 0));
        assert_eq!(queue.take_chunk(1), (1, 0));
        assert_eq!(queue.take_chunk(1), (1, 0));
        assert_eq!(queue.take_chunk(1), (1, 0));
        assert!(queue.is_empty());

        // Saturated additions stay representable and never wrap direction.
        queue.push(i32::MAX, i32::MIN);
        assert_eq!(queue.take_chunk(3), (3, -3));
        assert!(!queue.is_empty());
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
