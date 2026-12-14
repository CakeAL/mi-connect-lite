//! Internal WinUI-flavoured component kit for the GPUI shell.
//!
//! One palette for both appearances, plus the small reusable set
//! (titlebar strip, switch row, action buttons) so the panel and any
//! future windows share exactly one implementation.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, App, ClickEvent, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, WindowAppearance, div,
    ease_out_quint, px, rgba,
};

/// Renders a WinUI `#AARRGGBB` colour value.
///
/// WinUI theme resources write alpha first; gpui's `rgba` reads alpha *last*
/// (`0xRRGGBBAA`). Passing the tokens straight through turned
/// `ControlFillColorDefault #B3FFFFFF` into opaque cyan and
/// `TextFillColorPrimary #E4000000` into fully transparent, which is exactly
/// how the panel lost its text. Every token in [`Palette`] goes through here.
pub fn argb(argb: u32) -> gpui::Rgba {
    rgba(argb.rotate_left(8))
}

/// One colour scheme for every surface the panel paints.
///
/// Every value is a WinUI 3 theme resource, transcribed from
/// `Common_themeresources_any.xaml` (`Light` and `Default` = Dark dictionaries)
/// so the shell uses the same colours the real Win11 controls do. Colours are
/// stored as `0xAARRGGBB` and rendered through `rgba`, because most of them are
/// semi-transparent overlays on the window background — `rgb` would drop the
/// alpha and turn e.g. `ControlFillColorDefault` into an opaque block.
///
/// The accent is Windows 11's default blue ramp; Fluent fills with Dark1 in
/// the light theme and Light2 in the dark theme, with hover and pressed as the
/// same colour at 0.9 and 0.8 opacity.
///
/// This is the full token set the Win11 controls reference, kept whole so a
/// control can take the token the spec names instead of improvising; a few
/// are not read yet.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    /// `SolidBackgroundFillColorBase` — the window background.
    pub bg: u32,
    /// `SolidBackgroundFillColorSecondary` — a slightly recessed band.
    pub bg_secondary: u32,
    /// `SolidBackgroundFillColorTertiary` — the most raised solid background.
    pub bg_tertiary: u32,
    /// `LayerFillColorDefault` — a card or flyout surface over the background.
    pub layer: u32,
    /// `LayerFillColorAlt` — an opaque layer (the QR card needs a true white).
    pub layer_alt: u32,
    /// `CardStrokeColorDefault` — a card's outline.
    pub card_stroke: u32,
    /// `DividerStrokeColorDefault` — hairline separators.
    pub divider: u32,
    /// `ControlFillColorDefault` — a control at rest.
    pub control: u32,
    /// `ControlFillColorSecondary` — a control the pointer is over.
    pub control_hover: u32,
    /// `ControlFillColorTertiary` — a control being pressed.
    pub control_pressed: u32,
    /// `ControlFillColorDisabled`.
    pub control_disabled: u32,
    /// `ControlAltFillColorSecondary` — an empty checkbox at rest.
    pub control_alt: u32,
    /// `ControlAltFillColorTertiary` — an empty checkbox under the pointer.
    pub control_alt_hover: u32,
    /// `ControlAltFillColorQuarternary` — an empty checkbox being pressed.
    pub control_alt_pressed: u32,
    /// `ControlStrokeColorDefault` — a control's outline at rest.
    pub control_stroke: u32,
    /// `ControlStrokeColorSecondary` — a control's outline under the pointer.
    pub control_stroke_secondary: u32,
    /// `ControlStrongStrokeColorDefault` — an empty checkbox / unfocused field.
    pub control_strong_stroke: u32,
    /// `SubtleFillColorSecondary` — an icon button / hyperlink under the pointer.
    pub subtle_hover: u32,
    /// `SubtleFillColorTertiary` — an icon button being pressed.
    pub subtle_pressed: u32,
    /// `TextFillColorPrimary`.
    pub text: u32,
    /// `TextFillColorSecondary` — captions and secondary text.
    pub text_secondary: u32,
    /// `TextFillColorTertiary` — placeholders and the most de-emphasised text.
    pub text_tertiary: u32,
    /// `TextFillColorDisabled`.
    pub text_disabled: u32,
    /// `AccentFillColorDefault` — the accent fill at rest.
    pub accent: u32,
    /// `AccentFillColorHover` — accent at 0.9 opacity.
    pub accent_hover: u32,
    /// `AccentFillColorPressed` — accent at 0.8 opacity.
    pub accent_pressed: u32,
    /// `AccentFillColorSecondary` — a checked box under the pointer
    /// (Dark2 in the light theme, Light3 in the dark one).
    pub accent_secondary: u32,
    /// `AccentFillColorTertiary` — a checked box being pressed
    /// (Dark3 in the light theme, Light1 in the dark one).
    pub accent_tertiary: u32,
    /// `AccentFillColorDisabled`.
    pub accent_disabled: u32,
    /// `AccentTextFillColorPrimary` — accent *text* such as a hyperlink.
    /// One step darker than the fill accent (Dark2 / Light3) so it stays
    /// readable on the background rather than inside its own fill.
    pub accent_text: u32,
    /// `AccentTextFillColorSecondary` — accent text under the pointer.
    pub accent_text_hover: u32,
    /// `AccentTextFillColorTertiary` — accent text being pressed.
    pub accent_text_pressed: u32,
    /// `TextOnAccentFillColorPrimary` — text on an accent fill.
    pub on_accent: u32,
    /// `TextOnAccentFillColorSecondary` — secondary text on an accent fill.
    pub on_accent_secondary: u32,
    /// `SystemFillColorSuccess`.
    pub success: u32,
    /// `SystemFillColorCritical`.
    pub critical: u32,
    /// `SystemFillColorCaution`.
    pub caution: u32,
    /// `SystemFillColorSuccessBackground` — tint behind a success badge.
    pub success_bg: u32,
    /// `SystemFillColorCriticalBackground` — tint behind an error badge.
    pub critical_bg: u32,
    /// `SystemFillColorCautionBackground` — tint behind a warning badge.
    pub caution_bg: u32,
    /// `FocusStrokeColorOuter` — the outer ring of a focused control.
    pub focus_outer: u32,
    /// `FocusStrokeColorInner` — the inner ring of a focused control.
    pub focus_inner: u32,
}

/// Windows 11 Fluent dark theme (`Default` dictionary).
const DARK: Palette = Palette {
    bg: 0xF3202020,
    bg_secondary: 0xF31C1C1C,
    bg_tertiary: 0xF3282828,
    layer: 0x4C3A3A3A,
    layer_alt: 0xFF2C2C2C,
    card_stroke: 0x19000000,
    divider: 0x15FFFFFF,
    control: 0x0FFFFFFF,
    control_hover: 0x15FFFFFF,
    control_pressed: 0x08FFFFFF,
    control_disabled: 0x0BFFFFFF,
    control_alt: 0x19000000,
    control_alt_hover: 0x0BFFFFFF,
    control_alt_pressed: 0x12FFFFFF,
    control_stroke: 0x12FFFFFF,
    control_stroke_secondary: 0x18FFFFFF,
    control_strong_stroke: 0x8BFFFFFF,
    subtle_hover: 0x0FFFFFFF,
    subtle_pressed: 0x0AFFFFFF,
    text: 0xFFFFFFFF,
    text_secondary: 0xC5FFFFFF,
    text_tertiary: 0x87FFFFFF,
    text_disabled: 0x5DFFFFFF,
    accent: 0xFF60CDFF,
    accent_hover: 0xE660CDFF,
    accent_pressed: 0xCC60CDFF,
    accent_secondary: 0xFF80DDFF,
    accent_tertiary: 0xFF0093F9,
    accent_text: 0xFF80DDFF,
    accent_text_hover: 0xFF60CDFF,
    accent_text_pressed: 0xFF0093F9,
    accent_disabled: 0x28FFFFFF,
    on_accent: 0xFF000000,
    on_accent_secondary: 0x80000000,
    success: 0xFF6CCB5F,
    critical: 0xFFFF99A4,
    caution: 0xFFFCE100,
    success_bg: 0x1A6CCB5F,
    critical_bg: 0x1AFF99A4,
    caution_bg: 0x1AFCE100,
    focus_outer: 0xFFFFFFFF,
    focus_inner: 0xB3000000,
};

/// Windows 11 Fluent light theme (`Light` dictionary).
const LIGHT: Palette = Palette {
    bg: 0xFFF3F3F3,
    bg_secondary: 0xFFEEEEEE,
    bg_tertiary: 0xFFF9F9F9,
    layer: 0x80FFFFFF,
    layer_alt: 0xFFFFFFFF,
    card_stroke: 0x0F000000,
    divider: 0x0F000000,
    control: 0xB3FFFFFF,
    control_hover: 0x80F9F9F9,
    control_pressed: 0x4DF9F9F9,
    control_disabled: 0x4DF9F9F9,
    control_alt: 0x06000000,
    control_alt_hover: 0x0F000000,
    control_alt_pressed: 0x18000000,
    control_stroke: 0x0F000000,
    control_stroke_secondary: 0x29000000,
    control_strong_stroke: 0x72000000,
    subtle_hover: 0x09000000,
    subtle_pressed: 0x06000000,
    text: 0xE4000000,
    text_secondary: 0x9E000000,
    text_tertiary: 0x72000000,
    text_disabled: 0x5C000000,
    accent: 0xFF005FB8,
    accent_hover: 0xE6005FB8,
    accent_pressed: 0xCC005FB8,
    accent_secondary: 0xFF003E92,
    accent_tertiary: 0xFF001A68,
    accent_text: 0xFF003E92,
    accent_text_hover: 0xFF001A68,
    accent_text_pressed: 0xFF4A87D8,
    accent_disabled: 0x37000000,
    on_accent: 0xFFFFFFFF,
    on_accent_secondary: 0xB3FFFFFF,
    success: 0xFF0F7B0F,
    critical: 0xFFC42B1C,
    caution: 0xFF9D5D00,
    success_bg: 0x1A0F7B0F,
    critical_bg: 0x1AC42B1C,
    caution_bg: 0x1A9D5D00,
    focus_outer: 0xE4000000,
    focus_inner: 0xB3FFFFFF,
};

/// Picks the palette for the current window appearance.
#[must_use]
pub fn palette(appearance: WindowAppearance) -> &'static Palette {
    match appearance {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => &DARK,
        _ => &LIGHT,
    }
}

/// Titlebar height in DIPs (standard Win11 caption strip).
pub const TITLEBAR_H: f32 = 32.0;
/// Caption button width in DIPs.
pub const CAPTION_W: f32 = 46.0;
/// Panel design width in DIPs (used for titlebar hit tests).
pub const PANEL_W: f32 = 420.0;
/// Panel design height in DIPs.
pub const PANEL_H: f32 = 680.0;

/// The shared titlebar strip: drag zone + close window control.
///
/// Window control areas are declared on the divs so gpui reports them
/// through WM_NCHITTEST and the OS handles dragging/closing natively.
/// `close_hovered` is state driven through `on_close_hover`: gpui hover
/// refinements do not cascade colour into child text runs, so the white
/// glyph on the red hover background has to come from render state.
pub fn titlebar(
    status: &str,
    running: bool,
    p: &Palette,
    close_hovered: bool,
    on_close_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let dot = if running { 0x32d74b } else { p.text_secondary };
    let glyph = if close_hovered {
        p.text
    } else {
        p.text_secondary
    };
    div()
        .h(px(TITLEBAR_H))
        .flex()
        .flex_row()
        .child(
            div()
                .window_control_area(gpui::WindowControlArea::Drag)
                .flex_1()
                .h_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .pl(px(12.))
                .child(div().w(px(9.)).h(px(9.)).rounded_full().bg(argb(dot)))
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child("MiConnect Lite"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(argb(p.text_secondary))
                        .child(status.to_owned()),
                ),
        )
        .child(
            // Notification-style close: no backdrop at all, hovered or not.
            // Win11 only changes the glyph's own opacity, so we pick the
            // colour for the current hover state instead of layering a fill.
            div()
                .id("caption-close")
                .window_control_area(gpui::WindowControlArea::Close)
                .w(px(CAPTION_W))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_hover(on_close_hover)
                .child(close_glyph(glyph)),
        )
        .into_any_element()
}

/// The caption close glyph: Microsoft's `dismiss` icon, tinted by the caller.
fn close_glyph(colour: u32) -> gpui::AnyElement {
    icon(Icon::Dismiss, 12.0, colour, false)
}

/// Colour of a log line's level tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    /// Routine progress.
    Info,
    /// A transfer or login completed.
    Success,
    /// Something the user should notice.
    Warn,
    /// A failure.
    Error,
}

impl LogLevel {
    /// Short tag rendered before the message.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Info => "信息",
            Self::Success => "完成",
            Self::Warn => "注意",
            Self::Error => "错误",
        }
    }

    /// Pill background for this level.
    fn pill_bg(self, p: &Palette) -> u32 {
        match self {
            Self::Info => p.layer_alt,
            Self::Success => p.success_bg,
            Self::Warn => p.caution_bg,
            Self::Error => p.critical_bg,
        }
    }

    /// Pill text colour for this level.
    fn pill_fg(self, p: &Palette) -> u32 {
        match self {
            Self::Info => p.accent,
            Self::Success => p.success,
            Self::Warn => p.caution,
            Self::Error => p.critical,
        }
    }
}

/// One log row: a small coloured level pill followed by the message.
///
/// The row centres vertically so the pill and the message text share one
/// baseline regardless of the pill's padding.
pub fn log_row(level: LogLevel, message: &str, p: &Palette) -> gpui::AnyElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .child(
            div()
                .flex_shrink_0()
                .px(px(5.))
                .py(px(1.))
                .rounded(px(3.))
                .bg(argb(level.pill_bg(p)))
                .child(
                    div()
                        .text_xs()
                        .text_color(argb(level.pill_fg(p)))
                        .child(level.label()),
                ),
        )
        .child(
            div()
                .flex_1()
                .text_xs()
                .text_color(argb(p.text_secondary))
                .child(message.to_owned()),
        )
        .into_any_element()
}

/// A numbered, guided step list (e.g. the login instructions).
pub fn step_list(steps: &[&str], p: &Palette) -> gpui::AnyElement {
    let items: Vec<gpui::AnyElement> = steps
        .iter()
        .enumerate()
        .map(|(i, text)| {
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(8.))
                .child(
                    div()
                        .w(px(16.))
                        .h(px(16.))
                        .rounded_full()
                        .bg(argb(p.accent))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(argb(p.on_accent))
                        .text_xs()
                        .child((i + 1).to_string()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(argb(p.text))
                        .child((*text).to_owned()),
                )
                .into_any_element()
        })
        .collect();
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .children(items)
        .into_any_element()
}

/// Win11 `ToggleSwitch` metrics from `ToggleSwitch_themeresources.xaml`:
/// a 40x20 track with a fully rounded 10px radius, a 12x12 knob inset 4px
/// from the active edge, and a 1px outer border while off.
const SWITCH_W: f32 = 40.0;
const SWITCH_H: f32 = 20.0;
const SWITCH_KNOB: f32 = 12.0;
/// Where the knob sits when off / on (track width minus knob, halved).
const SWITCH_INSET: f32 = (SWITCH_H - SWITCH_KNOB) / 2.0;

/// A settings-style row with a Win11 toggle switch on the right.
///
/// Colours follow the spec: off is `ControlAltFillColorSecondary` with a
/// `ControlStrongStroke` border, on is `AccentFillColorDefault`; both step to
/// the Secondary/Tertiary accent on hover/press. The knob slides over 150ms.
pub fn switch_row(
    id: &'static str,
    title: &str,
    subtitle: &str,
    on: bool,
    p: &Palette,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let (track, track_hover, track_pressed, border) = if on {
        (p.accent, p.accent_secondary, p.accent_tertiary, p.accent)
    } else {
        (
            p.control_alt,
            p.control_alt_hover,
            p.control_alt_pressed,
            p.control_strong_stroke,
        )
    };
    let knob = if on { p.on_accent } else { p.text_secondary };
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .min_h(px(32.))
        .cursor_pointer()
        .on_click(on_toggle)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_sm()
                        .line_height(px(20.))
                        .text_color(argb(p.text))
                        .child(title.to_owned()),
                )
                .child(
                    div()
                        .text_xs()
                        .line_height(px(16.))
                        .text_color(argb(p.text_secondary))
                        .child(subtitle.to_owned()),
                ),
        )
        .child(
            // The track is a stateful element so hover/pressed apply to it,
            // while the click still lands on the whole row.
            div()
                .id(SharedString::from(format!("{id}-track")))
                .w(px(SWITCH_W))
                .h(px(SWITCH_H))
                .flex_shrink_0()
                .rounded(px(SWITCH_H / 2.0))
                .bg(argb(track))
                .border_1()
                .border_color(argb(border))
                .hover(move |s| s.bg(argb(track_hover)))
                .active(move |s| s.bg(argb(track_pressed)))
                .relative()
                .child(
                    div()
                        .absolute()
                        .top(px(SWITCH_INSET - 1.0))
                        .w(px(SWITCH_KNOB))
                        .h(px(SWITCH_KNOB))
                        .rounded_full()
                        .bg(argb(knob))
                        .with_animation(
                            (id, if on { 1_u32 } else { 0_u32 }),
                            Animation::new(Duration::from_millis(150))
                                .with_easing(ease_out_quint()),
                            move |el, delta| {
                                // Inside the 1px border the knob travels between
                                // the inset and (width - inset - knob).
                                let lo = SWITCH_INSET - 1.0;
                                let hi = SWITCH_W - SWITCH_INSET - SWITCH_KNOB + 1.0;
                                let x = if on {
                                    lo + (hi - lo) * delta
                                } else {
                                    hi - (hi - lo) * delta
                                };
                                el.left(px(x))
                            },
                        ),
                ),
        )
        .into_any_element()
}

/// The Win11 button flavours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonVariant {
    /// `AccentFillColorDefault` — the one recommended action.
    Accent,
    /// `ControlFillColorDefault` with a `ControlStrokeColorDefault` outline.
    Standard,
    /// `SystemFillColorCritical` background — a destructive action.
    Critical,
}

/// How an action button shares the row it sits in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonFill {
    /// Stretch to fill the available width (the footer pairs).
    Grow,
    /// Size to the label, for buttons that sit beside other content.
    Fit,
}

impl ButtonVariant {
    /// `(fill, text, outline)` at rest.
    fn rest(self, p: &Palette) -> (u32, u32, Option<u32>) {
        match self {
            Self::Accent => (p.accent, p.on_accent, None),
            Self::Standard => (p.control, p.text, Some(p.control_stroke)),
            Self::Critical => (p.critical, p.on_accent, None),
        }
    }

    /// Fill under the pointer.
    fn hover(self, p: &Palette) -> u32 {
        match self {
            Self::Accent => p.accent_hover,
            Self::Standard => p.control_hover,
            // WinUI's critical button lightens its background on hover.
            Self::Critical => p.critical,
        }
    }

    /// Fill while pressed.
    fn pressed(self, p: &Palette) -> u32 {
        match self {
            Self::Accent => p.accent_pressed,
            Self::Standard => p.control_pressed,
            Self::Critical => p.critical,
        }
    }
}

/// Win11 button metrics: 32px tall, 4px corner radius, 14px text, with the
/// pointer-over and pressed states taken from the Fluent colour tokens.
const BTN_H: f32 = 32.0;
const BTN_RADIUS: f32 = 4.0;

/// A button that stretches to fill its row.
pub fn button(
    id: &'static str,
    text: &str,
    variant: ButtonVariant,
    p: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    button_with(id, text, variant, ButtonFill::Grow, p, on_click)
}

/// A button whose width behaviour is chosen by the caller.
///
/// The settings page wants `Fit` for 更改… so the action does not eat half the
/// row; the footer pair wants `Grow` so the two split evenly.
pub fn button_with(
    id: &'static str,
    text: &str,
    variant: ButtonVariant,
    fill: ButtonFill,
    p: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let (bg, fg, outline) = variant.rest(p);
    let bg_hover = variant.hover(p);
    let bg_pressed = variant.pressed(p);
    let mut b = div()
        .id(id)
        .h(px(BTN_H))
        .px(px(11.))
        .min_w(px(BTN_H + BTN_H / 2.0))
        .rounded(px(BTN_RADIUS))
        .bg(argb(bg))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(argb(bg_hover)))
        .active(move |s| s.bg(argb(bg_pressed)))
        .on_click(on_click)
        .child(
            div()
                .text_sm()
                .line_height(px(20.))
                .text_color(argb(fg))
                .child(text.to_owned()),
        );
    if let Some(outline) = outline {
        b = b.border_1().border_color(argb(outline));
    }
    b = match fill {
        ButtonFill::Grow => b.flex_1(),
        ButtonFill::Fit => b.flex_shrink_0(),
    };
    b.into_any_element()
}

/// Brand tile: the orange/red rounded square with the share glyph.
fn brand_tile(size: f32, p: &Palette) -> gpui::AnyElement {
    let s = px(size);
    div()
        .w(s)
        .h(s)
        .flex_shrink_0()
        .rounded(px(size * 0.26))
        .bg(argb(p.critical))
        .border_2()
        .border_color(argb(p.accent))
        .flex()
        .items_center()
        .justify_center()
        .text_color(argb(0xffffff))
        .text_size(px(size * 0.5))
        .child(icon(Icon::ArrowSync, size * 0.52, 0xffffff, true))
        .into_any_element()
}

/// One line of the status header.
struct HeaderLine {
    /// Main text.
    title: String,
    /// True when the receiver is up (paints the green dot and 在线).
    online: bool,
    /// Secondary detail: DID · 端口 · 账号.
    detail: String,
    /// Stop/Start button label and fill.
    action: (&'static str, u32),
}

/// Header card: brand, name + status, and the start/stop pill.
///
/// The macOS app puts the service identity at the very top of every tab; this
/// is the same block in Fluent clothing.
pub fn status_header(
    title: &str,
    online: bool,
    detail: &str,
    action: (&'static str, u32),
    p: &Palette,
    on_action: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let line = HeaderLine {
        title: title.to_owned(),
        online,
        detail: detail.to_owned(),
        action,
    };
    let (action_label, action_bg) = line.action;
    let stop_bg = action_bg;
    // Accent hover/pressed are the same hue at 0.9 / 0.8 opacity (Fluent rule).
    let with_alpha = |colour: u32, alpha: u32| (colour & 0x00FF_FFFF) | (alpha << 24);
    let stop_hover = with_alpha(stop_bg, 0xE6);
    let stop_pressed = with_alpha(stop_bg, 0xCC);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.))
        .child(brand_tile(40., p))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(7.))
                        .child(
                            div()
                                .text_size(px(16.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(line.title),
                        )
                        .child(if line.online {
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.))
                                .child(div().w(px(7.)).h(px(7.)).rounded_full().bg(argb(p.success)))
                                .child(div().text_xs().text_color(argb(p.success)).child("在线"))
                                .into_any_element()
                        } else {
                            div()
                                .text_xs()
                                .text_color(argb(p.text_secondary))
                                .child("未运行")
                                .into_any_element()
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(argb(p.text_secondary))
                        .child(line.detail),
                ),
        )
        .child(
            div()
                .id("header-action")
                .h(px(24.))
                .px(px(12.))
                .rounded(px(12.))
                .bg(argb(stop_bg))
                .cursor_pointer()
                // Tint the fill only: dimming the whole element (the previous
                // `.opacity`) also faded the label, which Fluent never does.
                .hover(move |s| s.bg(argb(stop_hover)))
                .active(move |s| s.bg(argb(stop_pressed)))
                .on_click(on_action)
                .child(
                    div()
                        .text_xs()
                        .text_color(argb(0xffffff))
                        .child(action_label),
                ),
        )
        .into_any_element()
}

/// Win11 `Pivot` metrics from `Pivot_themeresources.xaml`.
const PIVOT_FONT: f32 = 24.0;
const PIVOT_H: f32 = 48.0;
/// `SelectedPipe`: 3px tall, stretched across the whole header, 2px up from
/// the bottom edge.
const PIVOT_PIPE_H: f32 = 3.0;
const PIVOT_PIPE_BOTTOM: f32 = 2.0;

/// A Win11 `Pivot` header: 24px SemiLight labels in the secondary text colour,
/// the selected one in the primary colour, and a 3px accent bar that spans the
/// full width of the selected header and *slides* between headers.
///
/// The pointer-over state only darkens the label (`BaseMediumHigh`); the Pivot
/// itself paints no hover background, so neither does this.
///
/// `previous` is the header selected on the previous render; pass `selected`
/// on first paint so the bar does not slide in from nowhere.
pub fn segmented(
    selected: u8,
    previous: u8,
    p: &Palette,
    on_select: impl Fn(u8, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    const LABELS: [&str; 4] = ["互传", "剪贴板", "账号", "设置"];
    let on_select = std::rc::Rc::new(on_select);
    let track_w = PANEL_W - 28.0;
    let seg_w = track_w / LABELS.len() as f32;

    let items: Vec<_> = LABELS
        .iter()
        .enumerate()
        .map(|(index, label)| {
            let Ok(index) = u8::try_from(index) else {
                return div().into_any_element();
            };
            let is_selected = index == selected;
            let was_selected = index == previous;
            // Label colour cross-fades from the previous state to the new one.
            let from = if was_selected {
                p.text
            } else {
                p.text_secondary
            };
            let to = if is_selected {
                p.text
            } else {
                p.text_secondary
            };
            let on_select = std::rc::Rc::clone(&on_select);
            div()
                .id(SharedString::from(format!("seg-{index}")))
                .w(px(seg_w))
                .h(px(PIVOT_H))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_click(move |_, window, cx| on_select(index, window, cx))
                .child(
                    div()
                        .text_size(px(PIVOT_FONT))
                        .line_height(px(PIVOT_H))
                        .font_weight(gpui::FontWeight::LIGHT)
                        .child((*label).to_owned())
                        // The label colour cross-fades over the slide.
                        .with_animation(
                            ("seg-label", usize::from(index)),
                            Animation::new(Duration::from_millis(220))
                                .with_easing(ease_out_quint()),
                            move |el, delta| el.text_color(argb(mix(from, to, delta))),
                        ),
                )
                .into_any_element()
        })
        .collect();

    // The bar starts under the previously selected header and slides under the
    // newly selected one; its width eases across with it.
    let from_x = seg_w * f32::from(previous);
    let to_x = seg_w * f32::from(selected);
    let indicator = div()
        .id("seg-indicator")
        .absolute()
        .bottom(px(PIVOT_PIPE_BOTTOM))
        .h(px(PIVOT_PIPE_H))
        .rounded(px(1.5))
        .bg(argb(p.accent))
        .with_animation(
            ("seg-indicator", usize::from(selected)),
            Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint()),
            move |el, delta| el.left(px(from_x + (to_x - from_x) * delta)).w(px(seg_w)),
        );

    div()
        .relative()
        .w(px(track_w))
        .h(px(PIVOT_H))
        .child(div().w_full().h_full().flex().flex_row().children(items))
        .child(indicator)
        .into_any_element()
}

/// Linear blend of two 0xAARRGGBB colours.
fn mix(from: u32, to: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |shift: u32| {
        let a = ((from >> shift) & 0xff) as f32;
        let b = ((to >> shift) & 0xff) as f32;
        ((a + (b - a) * t).round() as u32) << shift
    };
    ch(24) | ch(16) | ch(8) | ch(0)
}

/// A click handler boxed so it can be stored in a struct.
pub type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// What a section header's trailing action looks like.
pub struct HeaderAction {
    /// Optional leading icon.
    pub icon: Option<Icon>,
    /// Label text.
    pub label: &'static str,
    /// Click handler.
    pub handler: ClickHandler,
}

/// Section title with an optional trailing action, Fluent style: an icon plus
/// a short label, sized to its content rather than stretched.
pub fn section_header(title: &str, action: Option<HeaderAction>, p: &Palette) -> gpui::AnyElement {
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_sm()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(title.to_owned()),
        );
    if let Some(action) = action {
        let HeaderAction {
            icon: glyph,
            label,
            handler,
        } = action;
        // Win11 HyperlinkButton: accent *text* colour, no fill at rest, and the
        // Subtle fill tokens only while hovered or pressed.
        let mut button = div()
            .id("section-action")
            .h(px(28.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|style| style.bg(argb(p.subtle_hover)))
            .active(|style| style.bg(argb(p.subtle_pressed)))
            .on_click(handler);
        if let Some(glyph) = glyph {
            button = button.child(icon(glyph, 14.0, p.accent_text, false));
        }
        button = button.child(
            div()
                .text_sm()
                .line_height(px(20.))
                .text_color(argb(p.accent_text))
                .child(label),
        );
        row = row.child(button);
    }
    row.into_any_element()
}

/// Shared hover flag for [`hover_fill`].
pub type HoverFlag = std::rc::Rc<std::cell::Cell<bool>>;

/// A new hover flag, initially clear.
#[must_use]
pub fn hover_flag() -> HoverFlag {
    std::rc::Rc::new(std::cell::Cell::new(false))
}

/// Stable 64-bit hash of a string, for deriving element ids from borrowed keys.
fn stable_hash(key: &str) -> usize {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut hasher);
    hasher.finish() as usize
}

/// A Fluent hover tint that *fades* in and out instead of snapping.
///
/// gpui's `.hover()` pseudo-class applies instantly, which reads as a flicker
/// next to Win11's ~100ms transitions. This paints a tinted layer and
/// animates its opacity; the animation id includes the hover state, so
/// entering plays the fade-in and leaving plays the fade-out.
///
/// Place it as the *first* child of a `relative()` container, before the
/// content, so it sits underneath and never intercepts clicks. The caller
/// owns the flag: set it from a `cx.listener` on the outer element (the
/// ui layer has no view to notify on its own).
pub fn hover_fill(key: &str, flag: &HoverFlag, colour: u32, radius: f32) -> gpui::AnyElement {
    let hovered = flag.get();
    // Element ids must be stable across frames for the animation to be
    // tracked; hash the key so callers can pass borrowed strings.
    let id = stable_hash(key);
    div()
        .id(SharedString::from(format!("hover-{id}")))
        .absolute()
        .size_full()
        .rounded(px(radius))
        .bg(argb(colour))
        // Encode the hover state into the id: a new id restarts the
        // animation, which is what makes leave play the reverse fade.
        .with_animation(
            ("hover", id ^ usize::from(hovered)),
            Animation::new(Duration::from_millis(110)).with_easing(ease_out_quint()),
            move |el, delta| el.opacity(if hovered { delta } else { 1.0 - delta }),
        )
        .into_any_element()
}

/// What a device card needs to know about its peer.
pub struct PeerCardInfo<'a> {
    /// Short device id.
    pub did: &'a str,
    /// Advertised model or name.
    pub name: &'a str,
    /// `ip:port` shown as secondary text.
    pub addr: &'a str,
    /// Whether the peer shares the signed-in Xiaomi account.
    pub same_account: bool,
    /// Whether clicking would send (files staged, nothing in flight).
    pub enabled: bool,
}

/// Win11 `Card` metrics: an 8px radius and the `CardStrokeColorDefault` hairline.
const CARD_RADIUS: f32 = 8.0;

/// A Win11 `InfoBadge`: a pill in one of the system fills with matching text.
///
/// Fluent renders badges as `SystemFillColor*Background` behind
/// `SystemFillColor*` text, 12px tall text in a fully rounded shape.
pub fn info_badge(text: &str, bg: u32, fg: u32) -> gpui::AnyElement {
    div()
        .h(px(16.))
        .px(px(6.))
        .rounded(px(8.))
        .bg(argb(bg))
        .flex()
        .items_center()
        .child(
            div()
                .text_size(px(11.))
                .line_height(px(16.))
                .text_color(argb(fg))
                .child(text.to_owned()),
        )
        .into_any_element()
}

/// One nearby-device card, clickable to send the picked files to it.
///
/// A Win11 `Card` — `LayerFillColorDefault` fill, `CardStrokeColorDefault`
/// outline, 8px radius — with Microsoft's phone icon, the advertised model
/// name, and an `InfoBadge` for same-account peers. Disabled cards keep their
/// structure and use the disabled text colour rather than a blanket opacity.
pub fn peer_card(
    info: PeerCardInfo<'_>,
    p: &Palette,
    hover: (&HoverFlag, impl Fn(&bool, &mut Window, &mut App) + 'static),
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let PeerCardInfo {
        did,
        name,
        addr,
        same_account,
        enabled,
    } = info;
    let (title_fg, detail_fg, icon_fg) = if enabled {
        (p.text, p.text_secondary, p.accent_text)
    } else {
        (p.text_disabled, p.text_disabled, p.text_disabled)
    };
    let mut title = div().flex().flex_row().items_center().gap(px(6.)).child(
        div()
            .text_sm()
            .line_height(px(20.))
            .text_color(argb(title_fg))
            .child(name.to_owned()),
    );
    if same_account {
        title = title.child(info_badge("同账号", p.success_bg, p.success));
    }
    let mut card = div()
        .id(SharedString::from(format!("peer-{did}")))
        .relative()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.))
        .px(px(12.))
        .py(px(10.))
        .rounded(px(CARD_RADIUS))
        .bg(argb(p.layer))
        .border_1()
        .border_color(argb(p.card_stroke))
        // The listener lives on the container so it sees the pointer over any
        // part of the card; the fade layer is painted first so the content
        // above it keeps receiving clicks.
        .on_hover(hover.1)
        .child(hover_fill(
            &format!("peer-{did}"),
            hover.0,
            p.control_hover,
            CARD_RADIUS,
        ))
        .child(icon(Icon::Phone, 20.0, icon_fg, false))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(title)
                .child(
                    div()
                        .text_xs()
                        .line_height(px(16.))
                        .text_color(argb(detail_fg))
                        .child(format!("{did} · {addr}")),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .text_sm()
                .line_height(px(20.))
                .text_color(argb(if enabled {
                    p.accent_text
                } else {
                    p.text_disabled
                }))
                .child("发送")
                .child(icon(
                    Icon::ArrowUpload,
                    16.0,
                    if enabled {
                        p.accent_text
                    } else {
                        p.text_disabled
                    },
                    false,
                )),
        );
    if enabled {
        card = card.cursor_pointer();
    }
    card.on_click(on_click).into_any_element()
}

/// The send box: a native drop target that lists what is staged or being
/// dragged, or explains how to pick files.
///
/// `hover` is true while the pointer is over the box, which during an
/// Explorer drag means the drop would land here; the box then switches from a
/// dashed outline to an accent border.
pub fn send_box(picked: &[String], busy: bool, hover: bool, p: &Palette) -> gpui::AnyElement {
    let body = if picked.is_empty() {
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.))
            .child(icon(Icon::ArrowSync, 18.0, p.text_secondary, false))
            .child(
                div()
                    .text_xs()
                    .text_color(argb(p.text_secondary))
                    .child(if busy {
                        "正在发送…"
                    } else {
                        "拖拽文件到这里，或点击下方「选择文件」"
                    }),
            )
    } else {
        let rows: Vec<_> = picked
            .iter()
            .map(|name| {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(icon(Icon::DocumentText, 13.0, p.accent, false))
                    .child(div().text_sm().child(name.clone()))
            })
            .collect();
        div().w_full().flex().flex_col().gap(px(3.)).children(rows)
    };
    div()
        .w_full()
        .min_h(px(76.))
        .py(px(10.))
        .px(px(12.))
        .rounded(px(6.))
        // Accent fill + solid border on hover is the Fluent drop affordance.
        .bg(argb(if hover { p.layer_alt } else { p.layer }))
        .border_2()
        .border_color(argb(if hover {
            p.accent
        } else {
            p.control_strong_stroke
        }))
        .flex()
        .flex_col()
        .justify_center()
        .child(body)
        .into_any_element()
}

/// One row of the transfer history.
pub fn transfer_row(
    direction_inbound: bool,
    name: &str,
    size: &str,
    p: &Palette,
) -> gpui::AnyElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .py(px(5.))
        .child(
            div()
                .text_xs()
                .text_color(argb(p.text_secondary))
                .w(px(14.))
                .flex()
                .justify_center()
                .child(if direction_inbound { "↓" } else { "↑" }),
        )
        .child(div().flex_1().text_sm().child(name.to_owned()))
        .child(
            div()
                .text_xs()
                .text_color(argb(p.text_secondary))
                .child(size.to_owned()),
        )
        .into_any_element()
}

/// Win11 `TextBox` metrics: 32px tall with a 4px corner radius.
const FIELD_H: f32 = 32.0;
const FIELD_RADIUS: f32 = 4.0;

/// A read-only Win11 text field.
///
/// Fluent's text fields have no plain outline: `TextControlElevationBorderBrush`
/// is a 2px vertical gradient from `ControlStrokeColorDefault` to
/// `ControlStrongStrokeColorDefault`, which reads as a slightly heavier line
/// along the bottom edge. A uniform border cannot express that, so this paints
/// the light stroke all round and overlays a 1px strong stroke on the bottom.
pub fn text_field(value: &str, p: &Palette) -> gpui::AnyElement {
    div()
        .relative()
        .w_full()
        .h(px(FIELD_H))
        .px(px(11.))
        .rounded(px(FIELD_RADIUS))
        .bg(argb(p.control))
        .border_1()
        .border_color(argb(p.control_stroke))
        .flex()
        .items_center()
        .child(
            div()
                .text_sm()
                .line_height(px(20.))
                .text_color(argb(p.text))
                .child(value.to_owned()),
        )
        // The heavier bottom edge.
        .child(
            div()
                .absolute()
                .bottom(px(0.))
                .left(px(1.))
                .right(px(1.))
                .h(px(1.))
                .bg(argb(p.control_strong_stroke)),
        )
        .into_any_element()
}

/// The set of Fluent System Icons the shell uses.
///
/// These are Microsoft's own icons (MIT), vendored under `assets/icons`. The
/// Regular weight is the resting state and the Filled weight marks an active
/// or selected control, which is the Fluent convention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    /// A tick, for checked boxes.
    Checkmark,
    /// Power, for quitting.
    Power,
    /// A page, for the log drawer.
    DocumentText,
    /// A circular pair of arrows, for refresh and reconnect.
    ArrowSync,
    /// A plus, for add actions.
    Add,
    /// An X, for dismissing.
    Dismiss,
    /// A phone, for a discovered device.
    Phone,

    /// An up arrow, for sending.
    ArrowUpload,
}

impl Icon {
    /// Asset path of this icon in the requested weight.
    #[must_use]
    pub const fn path(self, filled: bool) -> &'static str {
        match (self, filled) {
            (Self::Checkmark, false) => "icons/checkmark-regular.svg",
            (Self::Checkmark, true) => "icons/checkmark-filled.svg",
            (Self::Power, false) => "icons/power-regular.svg",
            (Self::Power, true) => "icons/power-filled.svg",
            (Self::DocumentText, false) => "icons/document-text-regular.svg",
            (Self::DocumentText, true) => "icons/document-text-filled.svg",
            (Self::ArrowSync, false) => "icons/arrow-sync-regular.svg",
            (Self::ArrowSync, true) => "icons/arrow-sync-filled.svg",
            (Self::Add, false) => "icons/add-regular.svg",
            (Self::Add, true) => "icons/add-filled.svg",
            (Self::Dismiss, false) => "icons/dismiss-regular.svg",
            (Self::Dismiss, true) => "icons/dismiss-filled.svg",
            (Self::Phone, false) => "icons/phone-regular.svg",
            (Self::Phone, true) => "icons/phone-filled.svg",

            (Self::ArrowUpload, false) => "icons/arrow-upload-regular.svg",
            (Self::ArrowUpload, true) => "icons/arrow-upload-filled.svg",
        }
    }
}

/// Renders a Fluent icon at `size`, tinted with `colour`.
///
/// gpui tints an SVG with the element's `text_color`, so the same asset works
/// in both themes without shipping per-theme copies.
pub fn icon(icon: Icon, size: f32, colour: u32, filled: bool) -> gpui::AnyElement {
    gpui::svg()
        .path(icon.path(filled))
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .text_color(argb(colour))
        .into_any_element()
}

/// Win11 `CheckBox` metrics.
const CHECK_SIZE: f32 = 20.0;
const CHECK_RADIUS: f32 = 4.0;
const CHECK_GLYPH: f32 = 12.0;

/// A Win11 checkbox row, following `CheckBox_themeresources.xaml`:
///
/// | state | fill | outline |
/// | --- | --- | --- |
/// | unchecked | `ControlAltFillColorSecondary` | `ControlStrongStroke` |
/// | unchecked, hovered | `ControlAltFillColorTertiary` | `ControlStrongStroke` |
/// | unchecked, pressed | `ControlAltFillColorQuarternary` | `ControlStrongStrokeDisabled` |
/// | checked | `AccentFillColorDefault` | `AccentFillColorDefault` |
/// | checked, hovered | `AccentFillColorSecondary` | same |
/// | checked, pressed | `AccentFillColorTertiary` | same |
///
/// The glyph is Microsoft's `checkmark` icon at the spec's 12px and fades in
/// over 150ms. The whole row is the hit target, as in WinUI.
pub fn check_row(
    id: &'static str,
    label: &str,
    checked: bool,
    p: &Palette,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let (fill, fill_hover, fill_pressed, outline, outline_pressed) = if checked {
        (
            p.accent,
            p.accent_secondary,
            p.accent_tertiary,
            p.accent,
            p.accent,
        )
    } else {
        (
            p.control_alt,
            p.control_alt_hover,
            p.control_alt_pressed,
            p.control_strong_stroke,
            p.text_disabled,
        )
    };
    let glyph = checked.then(|| {
        // `svg()` is a Styled element, so the fade wraps it directly.
        gpui::svg()
            .path(Icon::Checkmark.path(true))
            .w(px(CHECK_GLYPH))
            .h(px(CHECK_GLYPH))
            .text_color(argb(p.on_accent))
            .with_animation(
                "check",
                Animation::new(Duration::from_millis(150)).with_easing(ease_out_quint()),
                |el, delta| el.opacity(delta),
            )
            .into_any_element()
    });
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.))
        .min_h(px(32.))
        .cursor_pointer()
        .on_click(on_toggle)
        .child(
            // `active` needs a stateful element, hence the id.
            div()
                .id(SharedString::from(format!("{id}-box")))
                .w(px(CHECK_SIZE))
                .h(px(CHECK_SIZE))
                .flex_shrink_0()
                .rounded(px(CHECK_RADIUS))
                .bg(argb(fill))
                .border_1()
                .border_color(argb(outline))
                .hover(move |s| s.bg(argb(fill_hover)))
                .active(move |s| s.bg(argb(fill_pressed)).border_color(argb(outline_pressed)))
                .flex()
                .items_center()
                .justify_center()
                .children(glyph),
        )
        .child(
            div()
                .text_sm()
                .line_height(px(20.))
                .text_color(argb(p.text))
                .child(label.to_owned()),
        )
        .into_any_element()
}

/// A Win11 icon-plus-caption button: no fill at rest, `SubtleFillColorSecondary`
/// under the pointer and `SubtleFillColorTertiary` while pressed.
///
/// `SubtleFillColor` rather than `ControlFillColor` is what distinguishes an
/// icon button from a filled one in Fluent — a bare glyph must not look like a
/// box until the pointer is over it.
pub fn status_link(
    id: SharedString,
    glyph: Icon,
    caption: &str,
    active: bool,
    p: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let fg = if active { p.text } else { p.text_secondary };
    // An open drawer keeps its toggle tinted, like a selected Pivot header.
    let rest = if active {
        p.subtle_pressed
    } else {
        0x0000_0000
    };
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .px(px(6.))
        .h(px(28.))
        .rounded(px(4.))
        .cursor_pointer()
        .bg(argb(rest))
        .hover(|style| style.bg(argb(p.subtle_hover)))
        .active(|style| style.bg(argb(p.subtle_pressed)))
        .on_click(on_click)
        // An icon asset plus a text run in one row; the icon is a fixed box,
        // so the pair aligns regardless of the caption's font metrics.
        .child(icon(glyph, 14.0, fg, active))
        .child(
            div()
                .text_xs()
                .line_height(px(16.))
                .text_color(argb(fg))
                .child(caption.to_owned()),
        )
        .into_any_element()
}

/// Bottom status bar, laid out like the macOS app's: 日志 on the left,
/// version and the power glyph on the right, all on one text line.
pub fn status_bar(
    version: &str,
    log_open: bool,
    p: &Palette,
    on_log: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_quit: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    div()
        .h(px(36.))
        .flex()
        .flex_row()
        .items_center()
        .pl(px(6.))
        .pr(px(6.))
        .border_t_1()
        .border_color(argb(p.divider))
        .child(status_link(
            SharedString::from("status-log"),
            Icon::DocumentText,
            "日志",
            log_open,
            p,
            on_log,
        ))
        .child(div().flex_1())
        // Version and quit are one right-hand group: the version is plain
        // text on the same 16px line as the glyph, so they cannot drift.
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .text_xs()
                        .line_height(px(16.))
                        .text_color(argb(p.text_secondary))
                        .child(version.to_owned()),
                )
                .child(
                    div()
                        .id(SharedString::from("status-quit"))
                        .w(px(28.))
                        .h(px(28.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|style| style.bg(argb(p.subtle_hover)))
                        .active(|style| style.bg(argb(p.subtle_pressed)))
                        .on_click(on_quit)
                        .child(icon(Icon::Power, 14.0, p.text_secondary, false)),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_follows_window_appearance() {
        assert_eq!(
            palette(WindowAppearance::Dark).bg,
            palette(WindowAppearance::VibrantDark).bg,
        );
        assert_ne!(
            palette(WindowAppearance::Dark).bg,
            palette(WindowAppearance::Light).bg
        );
    }

    /// WinUI writes alpha first, gpui reads it last. Getting this backwards
    /// once turned the panel cyan and invisible, so it is pinned by tests.
    #[test]
    fn argb_keeps_alpha_in_the_last_byte() {
        // ControlFillColorDefault (light): 70% white.
        let c = argb(0xB3FF_FFFF);
        assert!((c.r - 1.0).abs() < 1e-6);
        assert!((c.a - 0xB3 as f32 / 255.0).abs() < 1e-6, "alpha {}", c.a);
    }

    #[test]
    fn argb_reads_text_primary_as_near_black() {
        // TextFillColorPrimary (light) is #E4000000.
        let c = argb(0xE400_0000);
        assert!(c.r < 1e-6 && c.g < 1e-6 && c.b < 1e-6);
        assert!((c.a - 0xE4 as f32 / 255.0).abs() < 1e-6, "alpha {}", c.a);
    }

    #[test]
    fn accent_hover_and_pressed_step_down_in_alpha() {
        let p = palette(WindowAppearance::Light);
        assert_eq!(p.accent & 0x00FF_FFFF, p.accent_hover & 0x00FF_FFFF);
        assert!((p.accent_hover >> 24) < (p.accent >> 24));
        assert!((p.accent_pressed >> 24) < (p.accent_hover >> 24));
    }

    #[test]
    fn text_tokens_are_visible_in_both_themes() {
        for appearance in [WindowAppearance::Light, WindowAppearance::Dark] {
            let p = palette(appearance);
            for colour in [p.text, p.text_secondary, p.accent, p.on_accent] {
                assert_ne!(colour >> 24, 0, "token {colour:#010X} is fully transparent");
            }
        }
    }

    /// WCAG relative luminance of a token, after `argb` resolves its alpha.
    ///
    /// Compositing matters: a 70%-opaque white layer over the dark background
    /// is a different colour from solid white, so the contrast maths has to
    /// blend first. This is the check that would have caught the byte-order bug
    /// immediately, since invisible text has no contrast at all.
    /// Flattens a possibly semi-transparent colour over an opaque one.
    fn over(fg: (f32, f32, f32, f32), bg: (f32, f32, f32, f32)) -> (f32, f32, f32, f32) {
        let (fr, fg_, fb, fa) = fg;
        let (br, bg_, bb, _) = bg;
        (
            fr * fa + br * (1.0 - fa),
            fg_ * fa + bg_ * (1.0 - fa),
            fb * fa + bb * (1.0 - fa),
            1.0,
        )
    }

    fn channels(colour: u32) -> (f32, f32, f32, f32) {
        let c = argb(colour);
        (c.r, c.g, c.b, c.a)
    }

    fn relative_luminance(c: (f32, f32, f32, f32)) -> f32 {
        let linear = |v: f32| {
            if v <= 0.039_28 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(c.0) + 0.7152 * linear(c.1) + 0.0722 * linear(c.2)
    }

    /// Contrast of `fg` on `surface`, where `surface` may itself be a
    /// semi-transparent layer over `base`.
    ///
    /// Both steps matter: a field's `ControlFillColorDefault` is only ~6%
    /// white, so treating it as an opaque colour would compare white text
    /// against white. Flattening it onto the window background first is what
    /// makes the number match what the screen shows.
    fn contrast(fg: u32, surface: u32, base: u32) -> f32 {
        let backdrop = over(channels(surface), channels(base));
        let front = over(channels(fg), backdrop);
        let (a, b) = (relative_luminance(front), relative_luminance(backdrop));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// Every text token must stay readable on the surface it sits on.
    ///
    /// Without this, a channel-order mistake can make text fully transparent
    /// while every unit test still passes — which is exactly what happened.
    #[test]
    fn text_stays_readable_on_every_background() {
        for appearance in [WindowAppearance::Light, WindowAppearance::Dark] {
            let p = palette(appearance);
            for (label, fg, surface, base) in [
                ("text on background", p.text, p.bg, p.bg),
                ("secondary text on background", p.text_secondary, p.bg, p.bg),
                ("text on a card", p.text, p.layer, p.bg),
                ("secondary text on a card", p.text_secondary, p.layer, p.bg),
                ("label on an accent fill", p.on_accent, p.accent, p.bg),
                ("accent text on background", p.accent_text, p.bg, p.bg),
                ("text in a field", p.text, p.control, p.bg),
            ] {
                let ratio = contrast(fg, surface, base);
                assert!(
                    ratio >= 3.0,
                    "{appearance:?}: {label} has contrast {ratio:.2}:1"
                );
            }
        }
    }
}
