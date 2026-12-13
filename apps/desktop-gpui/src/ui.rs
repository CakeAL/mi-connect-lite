//! Internal WinUI-flavoured component kit for the GPUI shell.
//!
//! One palette for both appearances, plus the small reusable set
//! (titlebar strip, switch row, action buttons) so the panel and any
//! future windows share exactly one implementation.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, App, ClickEvent, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, WindowAppearance, div,
    ease_out_quint, px, rgb,
};

/// One colour scheme for every surface the panel paints.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    /// Window background.
    pub bg: u32,
    /// Cards and log surface.
    pub surface: u32,
    /// Surface hover background.
    pub surface_hover: u32,
    /// Hairline dividers and switch track.
    pub border: u32,
    /// Primary text.
    pub text: u32,
    /// Secondary text.
    pub muted: u32,
    /// Accent (primary button, active switch).
    pub accent: u32,
    /// Accent hover background.
    pub accent_hover: u32,
    /// Text on top of the accent.
    pub accent_text: u32,
    /// Switch knob.
    pub knob: u32,
    /// Log line text.
    pub log_text: u32,
    /// Info level pill background.
    pub log_info_bg: u32,
    /// Info level pill text.
    pub log_info_fg: u32,
    /// Success level pill background.
    pub log_success_bg: u32,
    /// Success level pill text.
    pub log_success_fg: u32,
    /// Warn level pill background.
    pub log_warn_bg: u32,
    /// Warn level pill text.
    pub log_warn_fg: u32,
    /// Error level pill background.
    pub log_error_bg: u32,
    /// Error level pill text.
    pub log_error_fg: u32,
    /// QR quiet-zone card background.
    pub qr_card: u32,
    /// Hyperlink-ish action text.
    pub link: u32,
    /// Dashed drop-zone border.
    pub dashed: u32,
    /// Success status dot ("online").
    pub success: u32,
    /// Destructive action (stop / sign out) fill.
    pub danger: u32,
    /// App icon tile gradient start (orange).
    pub tile_a: u32,
    /// App icon tile gradient end (red).
    pub tile_b: u32,
}

/// Windows 11 Fluent dark palette.
const DARK: Palette = Palette {
    bg: 0x202020,
    surface: 0x272727,
    surface_hover: 0x2d2d2d,
    border: 0x2d2d2d,
    text: 0xffffff,
    muted: 0x9d9d9d,
    // Win11 dark uses a light accent with dark text on it.
    accent: 0x60cdff,
    accent_hover: 0x5abfef,
    accent_text: 0x000000,
    knob: 0xffffff,
    log_text: 0xcfcfcf,
    log_info_bg: 0x2a3542,
    log_info_fg: 0x8ab4f8,
    log_success_bg: 0x1d3b2a,
    log_success_fg: 0x6ee7a0,
    log_warn_bg: 0x3d3520,
    log_warn_fg: 0xf5c451,
    log_error_bg: 0x4a2222,
    log_error_fg: 0xff8a80,
    qr_card: 0xffffff,
    link: 0x6cb2ff,
    dashed: 0x8a8a8a,
    success: 0x6ccb5f,
    danger: 0xc42b1c,
    tile_a: 0xff8a3d,
    tile_b: 0xe8402a,
};

/// Windows 11 Fluent light palette.
const LIGHT: Palette = Palette {
    bg: 0xf3f3f3,
    surface: 0xffffff,
    surface_hover: 0xf9f9f9,
    border: 0xe5e5e5,
    text: 0x1a1a1a,
    muted: 0x5d5d5d,
    accent: 0x005fb8,
    accent_hover: 0x1a6fc4,
    accent_text: 0xffffff,
    knob: 0xffffff,
    log_text: 0x1a1a1a,
    log_info_bg: 0xe6effd,
    log_info_fg: 0x0b57d0,
    log_success_bg: 0xe6f4ea,
    log_success_fg: 0x0f6b3c,
    log_warn_bg: 0xfdf3d9,
    log_warn_fg: 0x8a6100,
    log_error_bg: 0xfde8e8,
    log_error_fg: 0xb3261e,
    qr_card: 0xffffff,
    link: 0x0067c0,
    dashed: 0x8a8a8a,
    success: 0x107c10,
    danger: 0xc42b1c,
    tile_a: 0xff8a3d,
    tile_b: 0xe8402a,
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
    let dot = if running { 0x32d74b } else { p.muted };
    let glyph = if close_hovered { p.text } else { p.muted };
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
                .child(div().w(px(9.)).h(px(9.)).rounded_full().bg(rgb(dot)))
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child("MiConnect Lite"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.muted))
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

/// The close glyph: a square, centred ✕ rendered with the UI font.
///
/// Win11 draws a crisp thin cross; the system font's ✕ at this size is the
/// closest match without a vector path API, and it stays centred at any DPI.
fn close_glyph(colour: u32) -> gpui::AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgb(colour))
        .text_size(px(10.))
        .child("✕")
        .into_any_element()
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
            Self::Info => p.log_info_bg,
            Self::Success => p.log_success_bg,
            Self::Warn => p.log_warn_bg,
            Self::Error => p.log_error_bg,
        }
    }

    /// Pill text colour for this level.
    fn pill_fg(self, p: &Palette) -> u32 {
        match self {
            Self::Info => p.log_info_fg,
            Self::Success => p.log_success_fg,
            Self::Warn => p.log_warn_fg,
            Self::Error => p.log_error_fg,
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
                .bg(rgb(level.pill_bg(p)))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(level.pill_fg(p)))
                        .child(level.label()),
                ),
        )
        .child(
            div()
                .flex_1()
                .text_xs()
                .text_color(rgb(p.log_text))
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
                        .bg(rgb(p.accent))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(rgb(p.accent_text))
                        .text_xs()
                        .child((i + 1).to_string()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.text))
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

/// A settings-style row with a switch on the right; the whole row toggles.
pub fn switch_row(
    id: &'static str,
    title: &str,
    subtitle: &str,
    on: bool,
    p: &Palette,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let track = if on { p.accent } else { p.border };
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .cursor_pointer()
        .on_click(on_toggle)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(div().text_sm().child(title.to_owned()))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.muted))
                        .child(subtitle.to_owned()),
                ),
        )
        .child(
            div()
                .w(px(40.))
                .h(px(22.))
                .rounded_full()
                .bg(rgb(track))
                .relative()
                .child(
                    div()
                        .absolute()
                        .top(px(2.))
                        .w(px(18.))
                        .h(px(18.))
                        .rounded_full()
                        .bg(rgb(p.knob))
                        .with_animation(
                            (id, if on { 1_u32 } else { 0_u32 }),
                            Animation::new(std::time::Duration::from_millis(150))
                                .with_easing(ease_out_quint()),
                            move |el, delta| {
                                // Slide from the previous side to the current one.
                                let x = if on {
                                    2.0 + 16.0 * delta
                                } else {
                                    18.0 - 16.0 * delta
                                };
                                el.left(px(x))
                            },
                        ),
                ),
        )
        .into_any_element()
}

/// Shared shape for the two action buttons.
pub struct ButtonStyle {
    /// Background colour.
    pub bg: u32,
    /// Hover background colour.
    pub bg_hover: u32,
    /// Text colour.
    pub fg: u32,
    /// Border colour (none for primary).
    pub border: Option<u32>,
}

/// Primary (accent) action button style.
#[must_use]
pub fn primary_button_style(p: &Palette) -> ButtonStyle {
    ButtonStyle {
        bg: p.accent,
        bg_hover: p.accent_hover,
        fg: p.accent_text,
        border: None,
    }
}

/// Secondary (surface) action button style.
#[must_use]
pub fn secondary_button_style(p: &Palette) -> ButtonStyle {
    ButtonStyle {
        bg: p.surface,
        bg_hover: p.surface_hover,
        fg: p.text,
        border: Some(p.border),
    }
}

/// How an action button shares the row it sits in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonFill {
    /// Stretch to fill the available width (the footer pairs).
    Grow,
    /// Size to the label, for buttons that sit beside other content.
    Fit,
}

/// An action button in the standard Fluent shape: 4px radius, 32px tall,
/// subtle hover and a hairline border on the secondary style.
pub fn button(
    id: &'static str,
    text: &str,
    style: &ButtonStyle,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    button_with(id, text, style, ButtonFill::Grow, on_click)
}

/// A button whose width behaviour is chosen by the caller.
///
/// The settings page wants `Fit` for 更改… so the secondary action does not
/// eat half the row; the footer pair wants `Grow` so the two split evenly.
pub fn button_with(
    id: &'static str,
    text: &str,
    style: &ButtonStyle,
    fill: ButtonFill,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let (bg, bg_hover, fg) = (style.bg, style.bg_hover, style.fg);
    let mut b = div()
        .id(id)
        .h(px(32.))
        .px(px(14.))
        .rounded(px(4.))
        .bg(rgb(bg))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(bg_hover)))
        .on_click(on_click)
        .child(div().text_sm().text_color(rgb(fg)).child(text.to_owned()));
    b = match fill {
        ButtonFill::Grow => b.flex_1(),
        ButtonFill::Fit => b.flex_shrink_0(),
    };
    if let Some(border) = style.border {
        b = b.border_1().border_color(rgb(border));
    }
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
        .bg(rgb(p.tile_b))
        .border_2()
        .border_color(rgb(p.tile_a))
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgb(0xffffff))
        .text_size(px(size * 0.5))
        .child("⇄")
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
                                .child(div().w(px(7.)).h(px(7.)).rounded_full().bg(rgb(p.success)))
                                .child(div().text_xs().text_color(rgb(p.success)).child("在线"))
                                .into_any_element()
                        } else {
                            div()
                                .text_xs()
                                .text_color(rgb(p.muted))
                                .child("未运行")
                                .into_any_element()
                        }),
                )
                .child(div().text_xs().text_color(rgb(p.muted)).child(line.detail)),
        )
        .child(
            div()
                .id("header-action")
                .px(px(12.))
                .py(px(5.))
                .rounded(px(14.))
                .bg(rgb(stop_bg))
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(stop_bg)).opacity(0.86))
                .on_click(on_action)
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(0xffffff))
                        .child(action_label),
                ),
        )
        .into_any_element()
}

/// Win11 Pivot / NavigationView-style tab strip with an animated indicator.
///
/// The accent underline is one element positioned under the selected tab,
/// and it *slides* between tabs (220ms, ease-out) instead of blinking out on
/// one tab and in on another. Label colour cross-fades over the same span.
///
/// `previous` is the tab that was selected last render; pass the same value
/// as `selected` on first paint so there is no phantom slide.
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
    let ind_w = 16.0;

    let items: Vec<_> = LABELS
        .iter()
        .enumerate()
        .map(|(index, label)| {
            let Ok(index) = u8::try_from(index) else {
                return div().into_any_element();
            };
            let is_selected = index == selected;
            let was_selected = index == previous;
            // Cross-fade the label: it was muted before, full colour now.
            let from = if was_selected { p.text } else { p.muted };
            let to = if is_selected { p.text } else { p.muted };
            let on_select = std::rc::Rc::clone(&on_select);
            div()
                .id(SharedString::from(format!("seg-{index}")))
                .w(px(seg_w))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|style| style.bg(rgb(p.surface_hover)))
                .on_click(move |_, window, cx| on_select(index, window, cx))
                .child(
                    div()
                        .text_sm()
                        .child((*label).to_owned())
                        // The label colour cross-fades over the slide.
                        .with_animation(
                            ("seg-label", usize::from(index)),
                            Animation::new(Duration::from_millis(220))
                                .with_easing(ease_out_quint()),
                            move |el, delta| el.text_color(rgb(mix(from, to, delta))),
                        ),
                )
                .into_any_element()
        })
        .collect();

    // One indicator, animated from the old tab's centre to the new one.
    let from_x = seg_w * f32::from(previous) + (seg_w - ind_w) / 2.0;
    let to_x = seg_w * f32::from(selected) + (seg_w - ind_w) / 2.0;
    let indicator = div()
        .id("seg-indicator")
        .absolute()
        .bottom(px(0.))
        .w(px(ind_w))
        .h(px(3.))
        .rounded_full()
        .bg(rgb(p.accent))
        .with_animation(
            ("seg-indicator", usize::from(selected)),
            Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint()),
            move |el, delta| el.left(px(from_x + (to_x - from_x) * delta)),
        );

    div()
        .relative()
        .w(px(track_w))
        .h(px(34.))
        .border_b_1()
        .border_color(rgb(p.border))
        .child(div().w_full().h_full().flex().flex_row().children(items))
        .child(indicator)
        .into_any_element()
}

/// Linear blend of two 0xRRGGBB colours.
fn mix(from: u32, to: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |shift: u32| {
        let a = ((from >> shift) & 0xff) as f32;
        let b = ((to >> shift) & 0xff) as f32;
        ((a + (b - a) * t).round() as u32) << shift
    };
    ch(16) | ch(8) | ch(0)
}

/// Section title with an optional trailing action link.
pub fn section_header(
    title: &str,
    action: Option<(&'static str, SectionAction)>,
    p: &Palette,
) -> gpui::AnyElement {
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
    if let Some((label, handler)) = action {
        row = row.child(
            div()
                .id("section-action")
                .text_xs()
                .text_color(rgb(p.link))
                .cursor_pointer()
                .on_click(handler)
                .child(label),
        );
    }
    row.into_any_element()
}

/// Boxed click handler so section headers can be built without turbofish.
pub type SectionAction = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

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
        .bg(rgb(colour))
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

/// One nearby-device card, clickable to send the picked files to it.
///
/// Fluent card: subtle fill, hairline border, a phone glyph, the advertised
/// model name as the title, and the address as secondary text. Dimmed until
/// files are picked, so it never looks clickable while it would do nothing.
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
    let mut title = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .child(div().text_sm().child(name.to_owned()));
    if same_account {
        title = title.child(
            div()
                .px(px(5.))
                .py(px(1.))
                .rounded(px(3.))
                .bg(rgb(p.log_success_bg))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.log_success_fg))
                        .child("同账号"),
                ),
        );
    }
    let mut card = div()
        .id(SharedString::from(format!("peer-{did}")))
        .relative()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.))
        .px(px(10.))
        .py(px(8.))
        .rounded(px(6.))
        .bg(rgb(p.surface))
        .border_1()
        .border_color(rgb(p.border))
        // The listener lives on the container (so it sees the pointer over
        // any part of the card); the fade layer goes first so content paints
        // above it and keeps receiving clicks.
        .on_hover(hover.1)
        .child(hover_fill(
            &format!("peer-{did}"),
            hover.0,
            p.surface_hover,
            6.0,
        ))
        .child(
            // Phone glyph: outlined handset with a speaker slit.
            div()
                .w(px(15.))
                .h(px(24.))
                .flex_shrink_0()
                .rounded(px(3.5))
                .border_2()
                .border_color(rgb(p.accent))
                .flex()
                .items_end()
                .justify_center()
                .pb(px(2.))
                .child(div().w(px(4.)).h(px(1.5)).rounded_full().bg(rgb(p.accent))),
        )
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
                        .text_color(rgb(p.muted))
                        .child(format!("{did} · {addr}")),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgb(if enabled { p.accent } else { p.muted }))
                .child("发送 ⇢"),
        );
    card = if enabled {
        // Pointer only; the tint is the animated overlay, not :hover.
        card.cursor_pointer()
    } else {
        card.opacity(0.55)
    };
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
            .child(div().text_size(px(18.)).text_color(rgb(p.muted)).child("⇧"))
            .child(div().text_xs().text_color(rgb(p.muted)).child(if busy {
                "正在发送…"
            } else {
                "拖拽文件到这里，或点击下方「选择文件」"
            }))
    } else {
        let rows: Vec<_> = picked
            .iter()
            .map(|name| {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(div().text_xs().text_color(rgb(p.accent)).child("▤"))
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
        .bg(rgb(if hover { p.log_info_bg } else { p.surface }))
        .border_2()
        .border_color(rgb(if hover { p.accent } else { p.dashed }))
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
                .text_color(rgb(p.muted))
                .w(px(14.))
                .flex()
                .justify_center()
                .child(if direction_inbound { "↓" } else { "↑" }),
        )
        .child(div().flex_1().text_sm().child(name.to_owned()))
        .child(
            div()
                .text_xs()
                .text_color(rgb(p.muted))
                .child(size.to_owned()),
        )
        .into_any_element()
}

/// A read-only Fluent text field: 32px tall, 4px radius, hairline border.
///
/// Win11 fields are a fixed height with the text vertically centred; building
/// them from padding makes adjacent rows different heights, which is why the
/// two settings fields previously did not line up with their buttons.
pub fn text_field(value: &str, p: &Palette) -> gpui::AnyElement {
    div()
        .w_full()
        .h(px(32.))
        .px(px(11.))
        .rounded(px(4.))
        .bg(rgb(p.surface))
        .border_1()
        .border_color(rgb(p.border))
        .flex()
        .items_center()
        .child(
            div()
                .text_sm()
                .text_color(rgb(p.text))
                .child(value.to_owned()),
        )
        .into_any_element()
}

/// A vector check mark, drawn as a stroked path.
///
/// The font glyph was too small, sat off-centre and carried the CJK font's
/// weight, so it never matched Win11's check. This draws the two strokes
/// directly, from the bounds the layout hands to `paint`.
struct CheckGlyph {
    /// Side of the square the glyph is drawn in.
    size: f32,
    /// Stroke colour.
    colour: u32,
}

impl gpui::IntoElement for CheckGlyph {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl gpui::Element for CheckGlyph {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> (gpui::LayoutId, ()) {
        let side = px(self.size);
        let layout = window.request_layout(
            gpui::Style {
                size: gpui::Size {
                    width: side.into(),
                    height: side.into(),
                },
                ..Default::default()
            },
            None,
            cx,
        );
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector: Option<&gpui::InspectorElementId>,
        _bounds: gpui::Bounds<gpui::Pixels>,
        _request_layout: &mut (),
        _window: &mut Window,
        _cx: &mut gpui::App,
    ) {
    }

    fn paint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<gpui::Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        _cx: &mut gpui::App,
    ) {
        let side = f32::from(bounds.size.width);
        let origin = bounds.origin;
        let at = |x: f32, y: f32| {
            gpui::point(
                gpui::px(f32::from(origin.x) + side * x),
                gpui::px(f32::from(origin.y) + side * y),
            )
        };
        // Win11 proportions: joint low-left, long stroke to the upper right.
        let mut builder = gpui::PathBuilder::stroke(gpui::px(side * 0.11));
        builder.move_to(at(0.20, 0.50));
        builder.line_to(at(0.42, 0.72));
        builder.line_to(at(0.82, 0.28));
        if let Ok(path) = builder.build() {
            window.paint_path(path, rgb(self.colour));
        }
    }
}

/// A vector power glyph: an open ring with a stroke through the top.
///
/// The ⏻ character is full-width in CJK fonts, so its size and baseline
/// differ from the version text beside it and the pair never lines up.
struct PowerGlyph {
    /// Side of the square the glyph is drawn in.
    size: f32,
    /// Stroke colour.
    colour: u32,
}

impl gpui::IntoElement for PowerGlyph {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl gpui::Element for PowerGlyph {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> (gpui::LayoutId, ()) {
        let side = px(self.size);
        let layout = window.request_layout(
            gpui::Style {
                size: gpui::Size {
                    width: side.into(),
                    height: side.into(),
                },
                ..Default::default()
            },
            None,
            cx,
        );
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector: Option<&gpui::InspectorElementId>,
        _bounds: gpui::Bounds<gpui::Pixels>,
        _request_layout: &mut (),
        _window: &mut Window,
        _cx: &mut gpui::App,
    ) {
    }

    fn paint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<gpui::Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        _cx: &mut gpui::App,
    ) {
        let side = f32::from(bounds.size.width);
        let (cx0, cy0) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
        let r = side * 0.34;
        let center = gpui::point(gpui::px(cx0 + side / 2.0), gpui::px(cy0 + side * 0.58));
        // Open ring: the arc stops short of the top so the stem can pass.
        let mut ring = gpui::PathBuilder::stroke(gpui::px(side * 0.11));
        ring.move_to(gpui::point(
            gpui::px(f32::from(center.x) - r * 0.94),
            gpui::px(f32::from(center.y) - r * 0.34),
        ));
        for step in 0..=32 {
            let t = step as f32 / 32.0;
            // Sweep from upper-left around the bottom to upper-right.
            let angle = std::f32::consts::PI * (0.72 + 1.56 * t);
            ring.line_to(gpui::point(
                gpui::px(f32::from(center.x) + r * angle.cos()),
                gpui::px(f32::from(center.y) + r * angle.sin()),
            ));
        }
        if let Ok(path) = ring.build() {
            window.paint_path(path, rgb(self.colour));
        }
        // The stem runs from above the ring down into its opening.
        let mut stem = gpui::PathBuilder::stroke(gpui::px(side * 0.11));
        stem.move_to(gpui::point(
            gpui::px(f32::from(center.x)),
            gpui::px(cy0 + side * 0.12),
        ));
        stem.line_to(gpui::point(
            gpui::px(f32::from(center.x)),
            gpui::px(f32::from(center.y) - r * 0.10),
        ));
        if let Ok(path) = stem.build() {
            window.paint_path(path, rgb(self.colour));
        }
    }
}

/// A Win11 Fluent checkbox row: 4px-radius box, hairline outline when clear,
/// accent fill with a drawn check when set, plus the label on one line.
///
/// The check is two rotated bars rather than a ✕/✓ glyph: font coverage for
/// those varies by CJK font, so a glyph can render at the wrong size or
/// weight, while geometry is identical in every theme and at every DPI.
pub fn check_row(
    id: &'static str,
    label: &str,
    checked: bool,
    p: &Palette,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    // Fluent specifics: the clear state is a light outline, not a dark one;
    // the set state is accent-filled with a white mark and no outline.
    let (fill, outline, mark) = if checked {
        (p.accent, p.accent, p.accent_text)
    } else {
        (0x0000_0000, p.border, p.accent_text)
    };
    // A stroked path, not a glyph: the ✓ character is too small, sits
    // off-centre and takes the CJK font's weight, which never matched Win11.
    let check = CheckGlyph {
        size: 12.0,
        colour: mark,
    };
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(9.))
        .py(px(4.))
        .cursor_pointer()
        .on_click(on_toggle)
        .child(
            div()
                .w(px(18.))
                .h(px(18.))
                .flex_shrink_0()
                .rounded(px(4.))
                .bg(rgb(fill))
                .border_1()
                .border_color(rgb(outline))
                .flex()
                .items_center()
                .justify_center()
                .children(if checked { vec![check] } else { Vec::new() }),
        )
        .child(div().text_sm().child(label.to_owned()))
        .into_any_element()
}

/// One glyph-plus-caption pair laid out on a single baseline.
///
/// The macOS status bar puts the document glyph immediately left of 日志 with
/// both sharing one text line. Sizing the glyph into a fixed square box (the
/// previous attempt) lifts it off that line, so here glyph and caption are
/// just two text runs in one flex row.
pub fn status_link(
    id: SharedString,
    glyph: &str,
    caption: &str,
    active: bool,
    p: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let fg = if active { p.text } else { p.muted };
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
        .hover(|style| style.bg(rgb(p.surface_hover)))
        .on_click(on_click)
        // Both runs share text_xs and one line height, so the glyph sits on
        // the caption's baseline instead of floating above it.
        .child(
            div()
                .text_xs()
                .line_height(px(16.))
                .text_color(rgb(fg))
                .child(glyph.to_owned()),
        )
        .child(
            div()
                .text_xs()
                .line_height(px(16.))
                .text_color(rgb(fg))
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
        .border_color(rgb(p.border))
        .child(status_link(
            SharedString::from("status-log"),
            "▤",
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
                        .text_color(rgb(p.muted))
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
                        .hover(|style| style.bg(rgb(p.surface_hover)))
                        .on_click(on_quit)
                        // ⏻ is a full-width CJK glyph: it renders at a
                        // different size and baseline from the version text,
                        // which is why the pair never lined up. Drawn instead.
                        .child(PowerGlyph {
                            size: 14.0,
                            colour: p.muted,
                        }),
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
}
