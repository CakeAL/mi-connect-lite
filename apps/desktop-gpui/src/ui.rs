//! Internal WinUI-flavoured component kit for the GPUI shell.
//!
//! One palette for both appearances, plus the small reusable set
//! (titlebar strip, switch row, action buttons) so the panel and any
//! future windows share exactly one implementation.

use gpui::{
    Animation, AnimationExt, App, ClickEvent, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, WindowAppearance, div, ease_out_quint, px, rgb,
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
}

/// Windows 11 Fluent dark palette.
const DARK: Palette = Palette {
    bg: 0x202020,
    surface: 0x2b2b30,
    surface_hover: 0x333338,
    border: 0x38383d,
    text: 0xf1f1f3,
    muted: 0x9d9da6,
    accent: 0x2f6feb,
    accent_hover: 0x3d7df2,
    accent_text: 0xffffff,
    knob: 0xf5f5f7,
    log_text: 0xbcbcc4,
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
};

/// Windows 11 Fluent light palette.
const LIGHT: Palette = Palette {
    bg: 0xf3f3f3,
    surface: 0xffffff,
    surface_hover: 0xf7f7f7,
    border: 0xe0e0e0,
    text: 0x1a1a1a,
    muted: 0x5d5d5d,
    accent: 0x0067c0,
    accent_hover: 0x1a75c9,
    accent_text: 0xffffff,
    knob: 0xffffff,
    log_text: 0x4a4a4a,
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
pub const PANEL_W: f32 = 380.0;
/// Panel design height in DIPs.
pub const PANEL_H: f32 = 560.0;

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

/// Panel footer: signed-in avatar row, or a plain signed-out hint.
///
/// `name` is the masked account id; its first character seeds the letter
/// avatar (Xiaomi shows no avatar over this API). `on_sign_out` runs when
/// the user clicks the sign-out button; ignored while signed out.
pub fn account_footer(
    name: Option<&str>,
    p: &Palette,
    on_sign_out: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let Some(name) = name else {
        return div()
            .text_xs()
            .text_color(rgb(p.muted))
            .child("未登录（仅支持陌生设备确认接收）")
            .into_any_element();
    };

    // Letter avatar: first visible character, accent-tinted circle.
    let initial = name
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_string())
        .unwrap_or_else(|| "?".to_owned());

    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .w(px(28.))
                .h(px(28.))
                .rounded_full()
                .bg(rgb(p.accent))
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(p.accent_text))
                .text_xs()
                .child(initial),
        )
        .child(
            div()
                .flex_1()
                .text_xs()
                .text_color(rgb(p.text))
                .child(format!("{name} · 已登录")),
        )
        .child(
            div()
                .id("sign-out")
                .px(px(8.))
                .py(px(3.))
                .rounded(px(4.))
                .text_xs()
                .text_color(rgb(p.muted))
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(p.surface_hover)).text_color(rgb(p.text)))
                .on_click(on_sign_out)
                .child("退出登录"),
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

/// An action button.
pub fn button(
    id: &'static str,
    text: &str,
    style: &ButtonStyle,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let (bg, bg_hover, fg) = (style.bg, style.bg_hover, style.fg);
    let mut b = div()
        .id(id)
        .flex_1()
        .py(px(7.))
        .rounded(px(6.))
        .bg(rgb(bg))
        .flex()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(bg_hover)))
        .on_click(on_click)
        .child(div().text_sm().text_color(rgb(fg)).child(text.to_owned()));
    if let Some(border) = style.border {
        b = b.border_1().border_color(rgb(border));
    }
    b.into_any_element()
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
