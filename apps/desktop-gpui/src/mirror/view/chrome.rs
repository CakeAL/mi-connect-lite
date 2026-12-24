//! Windows mirror controls. Native video is always confined to the canvas.
use super::*;
use crate::ui::{Icon, Palette};

pub(super) const RAIL: f32 = 48.;

struct Hint {
    text: SharedString,
    bounds: Option<Rc<Cell<Option<Bounds<Pixels>>>>>,
}

impl Render for Hint {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let p = ui::palette(window.appearance());
        let slot = self.bounds.clone();
        div()
            .debug_selector(|| "mirror-tooltip".into())
            .relative()
            .rounded(px(5.))
            .border_1()
            .border_color(argb(p.control_stroke))
            .bg(argb(p.bg_tertiary))
            .px(px(9.))
            .py(px(5.))
            .text_size(px(12.))
            .text_color(argb(p.text))
            .child(self.text.clone())
            .child(
                canvas(
                    move |bounds, _, _| {
                        if let Some(slot) = slot {
                            slot.set(Some(bounds));
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
    }
}

fn control(
    id: &'static str,
    icon: Icon,
    tip: impl Into<SharedString>,
    selected: bool,
    p: &Palette,
    click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let tip = tip.into();
    let (fill, hover, pressed, ink) = if selected {
        (p.accent, p.accent_hover, p.accent_pressed, p.on_accent)
    } else {
        (0, p.subtle_hover, p.subtle_pressed, p.text)
    };
    let navigation = matches!(icon, Icon::Back | Icon::Home | Icon::Recents);
    div()
        .id(id)
        .debug_selector(move || id.into())
        .size(px(if navigation { 40. } else { 36. }))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .bg(argb(fill))
        .hover(move |s| s.bg(argb(hover)))
        .active(move |s| s.bg(argb(pressed)))
        .child(ui::icon(
            icon,
            if navigation { 22. } else { 20. },
            ink,
            false,
        ))
        .tooltip(move |window, cx| {
            let bounds = window
                .root::<MirrorView>()
                .flatten()
                .map(|view| view.read(cx).tooltip_bounds.clone());
            cx.new(|_| Hint {
                text: tip.clone(),
                bounds,
            })
            .into()
        })
        .on_click(click)
        .into_any_element()
}

impl MirrorView {
    fn sound_button(&self, p: &Palette, cx: &Context<Self>) -> gpui::AnyElement {
        let muted = self.volume.gain() == 0.;
        control(
            "mirror-vol-toggle",
            if muted { Icon::Muted } else { Icon::Speaker },
            if muted { "取消静音" } else { "静音" },
            false,
            p,
            cx.listener(|this, _, _, cx| this.toggle_mute(cx)),
        )
    }

    fn pin_button(&self, p: &Palette, cx: &Context<Self>) -> gpui::AnyElement {
        control(
            "mirror-pin",
            Icon::Pin,
            if self.pinned {
                "取消置顶"
            } else {
                "窗口置顶"
            },
            self.pinned,
            p,
            cx.listener(|this, _, window, cx| this.toggle_pin(window, cx)),
        )
    }

    fn rail_toggle(&self, p: &Palette, cx: &Context<Self>) -> gpui::AnyElement {
        control(
            "mirror-rail-toggle",
            Icon::Panel,
            if self.rail_hidden {
                "展开工具栏"
            } else {
                "收起工具栏"
            },
            false,
            p,
            cx.listener(|this, _, window, cx| this.toggle_rail(window, cx)),
        )
    }

    pub(super) fn rail(&self, p: &Palette, cx: &Context<Self>) -> gpui::AnyElement {
        div()
            .id("mirror-rail")
            .w(px(RAIL))
            .h_full()
            .pt(px(8.))
            .pb(px(5.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .bg(argb(p.bg_tertiary))
            .debug_selector(|| "mirror-rail".into())
            .gap(px(6.))
            .overflow_y_scroll()
            .border_l_1()
            .border_color(argb(p.divider))
            .child(self.pin_button(p, cx))
            .child(self.sound_button(p, cx))
            .children(self.trust.locked.then(|| {
                control(
                    "mirror-lock",
                    Icon::Lock,
                    "跨设备解锁",
                    !self.trust_dismissed,
                    p,
                    cx.listener(|this, _, _, cx| {
                        this.trust_dismissed = !this.trust_dismissed;
                        cx.notify();
                    }),
                )
            }))
            .into_any_element()
    }

    pub(super) fn dock(&self, p: &Palette, cx: &Context<Self>) -> gpui::AnyElement {
        let app = self.config.is_app_window;
        let mut buttons = vec![control(
            "mirror-nav-back",
            Icon::Back,
            "返回  ·  右键",
            false,
            p,
            cx.listener(|this, _, _, _| this.send_nav_button(CommandType::Back)),
        )];
        if app {
            let next = match self.config.display_scale {
                AppDisplayScale::Native => AppDisplayScale::Tablet,
                AppDisplayScale::Tablet => AppDisplayScale::Compact,
                AppDisplayScale::Compact => AppDisplayScale::HighRes,
                AppDisplayScale::HighRes => AppDisplayScale::Native,
            };
            buttons.push(ui::button(
                "mirror-density",
                &format!("密度 {}", scale_label(self.config.display_scale)),
                ui::ButtonVariant::Standard,
                p,
                cx.listener(move |this, _, _, cx| this.apply_display_scale(next, cx)),
            ));
            buttons.push(self.sound_button(p, cx));
            if let Some(show_main) = self.config.on_show_main.clone() {
                buttons.push(control(
                    "mirror-show-main",
                    Icon::Cast,
                    "查看投屏",
                    false,
                    p,
                    cx.listener(move |_, _, _, _| show_main()),
                ));
            }
            buttons.push(self.pin_button(p, cx));
        } else {
            buttons.push(control(
                "mirror-nav-home",
                Icon::Home,
                "主页",
                false,
                p,
                cx.listener(|this, _, _, _| this.send_nav_button(CommandType::Home)),
            ));
            buttons.push(control(
                "mirror-nav-menu",
                Icon::Recents,
                "多任务",
                false,
                p,
                cx.listener(|this, _, _, _| this.send_nav_button(CommandType::Menu)),
            ));
        }
        div()
            .debug_selector(|| "mirror-dock".into())
            .relative()
            .w_full()
            .h(px(MIRROR_CHROME_H))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(argb(p.bg_tertiary))
            .border_t_1()
            .border_color(argb(p.divider))
            .child(
                div()
                    .debug_selector(|| "mirror-nav-bar".into())
                    .flex()
                    .items_center()
                    .gap(px(if app { 4. } else { 20. }))
                    .children(buttons),
            )
            .children((!app).then(|| {
                div()
                    .absolute()
                    .right(px(6.))
                    .child(self.rail_toggle(p, cx))
            }))
            .into_any_element()
    }
}
