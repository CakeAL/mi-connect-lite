//! Internal WinUI-flavoured component kit for the GPUI shell.
//!
//! One palette for both appearances, plus the small reusable set
//! (titlebar strip, switch row, action buttons) so the panel and any
//! future windows share exactly one implementation.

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

/// An action button in the standard Fluent shape: 4px radius, 32px tall,
/// subtle hover and a hairline border on the secondary style.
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
        .h(px(32.))
        .px(px(12.))
        .rounded(px(4.))
        .bg(rgb(bg))
        .flex()
        .items_center()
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

/// Win11 Pivot / NavigationView-style tab strip.
///
/// Transparent track, muted labels, and a short accent underline under the
/// selected tab — the Win11 signature, rather than a filled pill.
pub fn segmented(
    selected: u8,
    p: &Palette,
    on_select: impl Fn(u8, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    const LABELS: [&str; 4] = ["互传", "剪贴板", "账号", "设置"];
    let on_select = std::rc::Rc::new(on_select);
    let items: Vec<_> = LABELS
        .iter()
        .enumerate()
        .map(|(index, label)| {
            let Ok(index) = u8::try_from(index) else {
                return div().into_any_element();
            };
            let is_selected = index == selected;
            let fg = if is_selected { p.text } else { p.muted };
            let on_select = std::rc::Rc::clone(&on_select);
            div()
                .id(SharedString::from(format!("seg-{index}")))
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .cursor_pointer()
                .hover(|style| style.bg(rgb(p.surface_hover)))
                .on_click(move |_, window, cx| on_select(index, window, cx))
                .child(
                    div()
                        .py(px(6.))
                        .text_sm()
                        .text_color(rgb(fg))
                        .child((*label).to_owned()),
                )
                .child(
                    // 16px-wide, 3px-tall accent pill: the Pivot indicator.
                    div()
                        .w(if is_selected { px(16.) } else { px(0.) })
                        .h(px(3.))
                        .rounded_full()
                        .bg(rgb(if is_selected { p.accent } else { p.bg })),
                )
                .into_any_element()
        })
        .collect();
    div()
        .flex()
        .flex_row()
        .border_b_1()
        .border_color(rgb(p.border))
        .children(items)
        .into_any_element()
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

/// A text link that acts as a section action (Fluent HyperlinkButton).
pub fn hyperlink(
    id: SharedString,
    label: &str,
    p: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    div()
        .id(id)
        .px(px(6.))
        .py(px(3.))
        .rounded(px(4.))
        .text_xs()
        .text_color(rgb(p.accent))
        .cursor_pointer()
        .hover(|style| style.bg(rgb(p.surface_hover)))
        .on_click(on_click)
        .child(label.to_owned())
        .into_any_element()
}

/// One nearby-device card, clickable to send the picked files to it.
///
/// Fluent card: subtle fill, hairline border, a phone glyph, the advertised
/// model name as the title, and the address as secondary text. Dimmed until
/// files are picked, so it never looks clickable while it would do nothing.
pub fn peer_card(
    did: &str,
    name: &str,
    addr: &str,
    same_account: bool,
    enabled: bool,
    p: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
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
        card.cursor_pointer()
            .hover(|style| style.bg(rgb(p.surface_hover)).border_color(rgb(p.accent)))
    } else {
        card.opacity(0.55)
    };
    card.on_click(on_click).into_any_element()
}

/// Fluent accent button with a leading glyph, not stretched to full width.
pub fn accent_button(
    id: &'static str,
    glyph: &str,
    text: &str,
    enabled: bool,
    p: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    div()
        .id(id)
        .h(px(32.))
        .px(px(12.))
        .rounded(px(4.))
        .bg(rgb(p.accent))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .cursor_pointer()
        .hover(move |style| style.bg(rgb(if enabled { p.accent_hover } else { p.accent })))
        .opacity(if enabled { 1.0 } else { 0.5 })
        .on_click(on_click)
        .child(
            div()
                .text_sm()
                .text_color(rgb(p.accent_text))
                .child(glyph.to_owned()),
        )
        .child(
            div()
                .text_sm()
                .text_color(rgb(p.accent_text))
                .child(text.to_owned()),
        )
        .into_any_element()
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

/// Win11 settings-page checkbox row (square box + label + optional hint).
pub fn check_row(
    id: &'static str,
    label: &str,
    checked: bool,
    p: &Palette,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let (fill, mark) = if checked {
        (p.accent, 0xffffff)
    } else {
        (0x00000000, 0x00000000)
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
                .w(px(16.))
                .h(px(16.))
                .flex_shrink_0()
                .rounded(px(3.))
                .bg(rgb(fill))
                .border_1()
                .border_color(rgb(if checked { p.accent } else { p.muted }))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(rgb(mark))
                        .child(if checked { "✓" } else { "" }),
                ),
        )
        .child(div().text_sm().child(label.to_owned()))
        .into_any_element()
}

/// A fixed-size Fluent icon button: a 28x28 hit target with the glyph
/// centred in a square box.
///
/// Text glyphs carry their own font metrics (full-width in CJK fonts,
/// differing baselines), so sizing the button to its content makes a row of
/// them sit at different heights and widths. The fixed box plus explicit
/// centring keeps every icon button in a bar aligned.
pub fn icon_button(
    id: SharedString,
    glyph: &str,
    active: bool,
    p: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    div()
        .id(id)
        .w(px(28.))
        .h(px(28.))
        .flex_shrink_0()
        .rounded(px(4.))
        .bg(rgb(if active { p.surface_hover } else { p.bg }))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|style| style.bg(rgb(p.surface_hover)))
        .on_click(on_click)
        .child(
            div()
                .w(px(16.))
                .h(px(16.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(rgb(if active { p.text } else { p.muted }))
                .child(glyph.to_owned()),
        )
        .into_any_element()
}

/// Bottom status bar: log toggle on the left, version and quit on the right.
///
/// Every interactive glyph goes through [`icon_button`] so the row's icons
/// share one box size, one centre line and one optical weight.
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
        .child(icon_button(
            SharedString::from("status-log"),
            "▤",
            log_open,
            p,
            on_log,
        ))
        .child(
            div()
                .text_xs()
                .text_color(rgb(if log_open { p.text } else { p.muted }))
                .child("日志"),
        )
        .child(div().flex_1())
        .child(
            div()
                .pr(px(8.))
                .text_xs()
                .text_color(rgb(p.muted))
                .child(version.to_owned()),
        )
        .child(icon_button(
            SharedString::from("status-quit"),
            "⏻",
            false,
            p,
            on_quit,
        ))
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
