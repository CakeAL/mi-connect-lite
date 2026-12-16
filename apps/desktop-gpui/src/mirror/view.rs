//! The mirror window: the phone's picture fitted into the viewport, the
//! session state as an overlay, and the pointer mapped onto the phone.
//!
//! Rendering goes through `canvas` + `paint_image`: every decoded frame is a
//! fresh atlas texture, so the previous one is dropped as the new one is
//! painted — without that the atlas grows by a texture per frame. Pointer
//! events are translated with `mc_mirror::input`, the same functions the
//! macOS client uses, and sent through the link; the view holds no I/O of its
//! own, which is what lets a headless test drive it end to end.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    Bounds, Context, Corners, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels,
    Render, ScrollDelta, Size, Styled, Window, canvas, div, point, px, size,
};
use mc_daemon::native_mirror::{MirrorInputCommand, MirrorStateEvent};
use mc_mirror::input::{FitRect, ScrollRemainder, fit_rect, to_phone_point, wheel_actions};
use mc_mirror::wire::TouchAction;

use super::MirrorLink;

/// How often the view looks for a new frame or state, in milliseconds.
const TICK_MS: u64 = 33;

/// What the window shows about the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// Connecting the control channel.
    Connecting,
    /// The phone is asking the user to allow mirroring.
    AwaitingPhone,
    /// Pictures are arriving.
    Streaming {
        /// Video width in pixels.
        width: u32,
        /// Video height in pixels.
        height: u32,
        /// `"h264"` or `"hevc"`.
        codec: String,
    },
    /// The session ended; carries the reason.
    Stopped(String),
}

impl Phase {
    /// Headline for the overlay.
    #[must_use]
    pub fn title(&self) -> &'static str {
        match self {
            Self::Connecting => "正在连接手机…",
            Self::AwaitingPhone => "请在手机上允许投屏",
            Self::Streaming { .. } => "等待画面…",
            Self::Stopped(_) => "投屏已结束",
        }
    }

    /// A line under the headline, if the state needs one.
    #[must_use]
    pub fn detail(&self) -> Option<String> {
        match self {
            Self::Connecting => Some("手机与电脑需在同一网络，并登录同一小米账号".to_owned()),
            Self::AwaitingPhone => Some("手机上会弹出「允许投屏」确认，点允许后开始".to_owned()),
            Self::Streaming {
                width,
                height,
                codec,
            } => Some(format!("{width} × {height} · {codec}")),
            Self::Stopped(reason) if reason == "stopped" => None,
            Self::Stopped(reason) => Some(reason.clone()),
        }
    }

    /// Folds one session event into the phase.
    fn apply(&mut self, event: &MirrorStateEvent) {
        match event {
            MirrorStateEvent::Connecting => *self = Self::Connecting,
            MirrorStateEvent::AwaitingPhoneConfirmation => *self = Self::AwaitingPhone,
            MirrorStateEvent::Configured { .. } => {
                if matches!(self, Self::Stopped(_)) {
                    *self = Self::Connecting;
                }
            }
            MirrorStateEvent::Streaming {
                width,
                height,
                codec,
            } => {
                *self = Self::Streaming {
                    width: *width,
                    height: *height,
                    codec: codec.clone(),
                };
            }
            MirrorStateEvent::Stopped { reason } => *self = Self::Stopped(reason.clone()),
            _ => {}
        }
    }
}

/// The mirror window's root view.
pub struct MirrorView {
    link: MirrorLink,
    /// The session this window owns, if any; dropped with the window.
    owner: Option<super::MirrorSession>,
    phase: Phase,
    /// Phone video size as of the last render.
    video: Size<u32>,
    /// Fitted picture rectangle inside the canvas, written by prepaint.
    fit: Rc<Cell<FitRect>>,
    /// Canvas bounds in window coordinates, written by prepaint.
    canvas: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Canvas size last handed to the decoder, so resizes are forwarded once.
    fitted_for: Rc<Cell<Size<u32>>>,
    /// The atlas image painted by the previous frame, dropped by the next.
    painted: Rc<Cell<Option<Arc<gpui::RenderImage>>>>,
    /// Sequence of the frame last painted.
    painted_seq: Rc<Cell<u64>>,
    /// Whether the left button is down on the phone.
    pressed: bool,
    scroll: ScrollRemainder,
}

impl MirrorView {
    /// Builds the view on a link and starts the repaint ticker.
    pub fn new(link: MirrorLink, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(TICK_MS))
                    .await;
                let _ = this.update(cx, |view, cx| {
                    view.fold_events();
                    if view.new_frame_arrived() {
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        Self {
            link,
            owner: None,
            phase: Phase::Connecting,
            video: size(0, 0),
            fit: Rc::new(Cell::new(FitRect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            })),
            canvas: Rc::new(Cell::new(None)),
            fitted_for: Rc::new(Cell::new(size(0, 0))),
            painted: Rc::new(Cell::new(None)),
            painted_seq: Rc::new(Cell::new(0)),
            pressed: false,
            scroll: ScrollRemainder::default(),
        }
    }

    /// Builds the view around a live session it owns: closing the window
    /// ends the session.
    pub fn with_session(session: super::MirrorSession, cx: &mut Context<Self>) -> Self {
        let mut view = Self::new(session.link(), cx);
        view.owner = Some(session);
        view
    }

    /// The phase as the last render saw it.
    #[cfg(all(test, feature = "headless-tests"))]
    #[must_use]
    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    /// Folds pending session events into the phase and video size.
    pub fn fold_events(&mut self) {
        let events = self
            .link
            .events
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default();
        for event in &events {
            self.phase.apply(event);
        }
        if let Ok(current) = self.link.video_size.lock() {
            self.video = *current;
        }
    }

    /// Whether the state overlay is on screen: everything but a streaming
    /// session with a picture on it.
    #[must_use]
    pub fn shows_overlay(&self, has_frame: bool) -> bool {
        !(matches!(self.phase, Phase::Streaming { .. }) && has_frame)
    }

    /// Whether a frame newer than the painted one is waiting.
    #[must_use]
    pub fn new_frame_arrived(&self) -> bool {
        self.link
            .frame
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|frame| frame.seq))
            .is_some_and(|seq| seq != self.painted_seq.get())
    }

    /// Phone pixel under a window point, or `None` outside the picture.
    #[must_use]
    pub fn phone_point(&self, position: gpui::Point<Pixels>) -> Option<(i32, i32)> {
        let canvas = self.canvas.get()?;
        let local_x = f32::from(position.x - canvas.origin.x);
        let local_y = f32::from(position.y - canvas.origin.y);
        let fit = self.fit.get();
        to_phone_point(local_x, local_y, fit, self.video.width, self.video.height)
            .map(|point| (point.x, point.y))
    }

    /// Canvas bounds in window coordinates (for tests).
    #[cfg(all(test, feature = "headless-tests"))]
    #[must_use]
    pub fn canvas_bounds(&self) -> Option<Bounds<Pixels>> {
        self.canvas.get()
    }

    fn send(&self, command: MirrorInputCommand) {
        (self.link.send)(command);
    }
}

impl Render for MirrorView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        self.fold_events();
        let frame = self
            .link
            .frame
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().cloned());
        let has_frame = frame.is_some();
        let video = self.video;
        let fit_cell = Rc::clone(&self.fit);
        let paint_fit_cell = Rc::clone(&self.fit);
        let canvas_cell = Rc::clone(&self.canvas);
        let fitted_for = Rc::clone(&self.fitted_for);
        let painted = Rc::clone(&self.painted);
        let painted_seq = Rc::clone(&self.painted_seq);
        let link = self.link.clone();
        let picture = canvas(
            move |bounds, _window, _cx| {
                let view_w = f32::from(bounds.size.width);
                let view_h = f32::from(bounds.size.height);
                fit_cell.set(fit_rect(view_w, view_h, video.width, video.height));
                canvas_cell.set(Some(bounds));
                // Forward a resize to the decoder once per size so frames are
                // produced near the size they are shown at.
                let max_w = view_w.max(1.0) as u32;
                let max_h = view_h.max(1.0) as u32;
                if fitted_for.get().width != max_w || fitted_for.get().height != max_h {
                    fitted_for.set(size(max_w, max_h));
                    (link.resize)(size(max_w, max_h));
                }
                video
            },
            move |bounds, video, window, _cx| {
                if video.width == 0 {
                    return;
                }
                let Some(frame) = frame else {
                    return;
                };
                let fit = paint_fit_cell.get();
                let target = Bounds {
                    origin: point(bounds.origin.x + px(fit.x), bounds.origin.y + px(fit.y)),
                    size: size(px(fit.w), px(fit.h)),
                };
                // Paint the new frame before dropping the old one, so the
                // atlas never holds two copies of the stream.
                let _ = window.paint_image(
                    target,
                    target,
                    Corners::default(),
                    Arc::clone(&frame.image),
                    0,
                    false,
                );
                painted_seq.set(frame.seq);
                if let Some(previous) = painted.replace(Some(frame.image)) {
                    let _ = window.drop_image(previous);
                }
            },
        );

        let overlay: Option<gpui::AnyElement> = if self.shows_overlay(has_frame) {
            let phase = self.phase.clone();
            let title = match &phase {
                Phase::Streaming { .. } => "等待画面…".to_owned(),
                other => other.title().to_owned(),
            };
            let mut column = div()
                .debug_selector(|| "mirror-overlay".into())
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(18.))
                        .line_height(px(26.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(gpui::rgba(0xFFFFFFFF))
                        .child(title),
                );
            if let Some(detail) = phase.detail() {
                column = column.child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(20.))
                        .text_color(gpui::rgba(0xFFC8C8C8))
                        .text_center()
                        .max_w(px(360.))
                        .child(detail),
                );
            }
            Some(
                div()
                    .absolute()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(column)
                    .into_any_element(),
            )
        } else {
            None
        };

        div()
            .id("mirror-root")
            .key_context("Mirror")
            // A flex column, not a block: Taffy only positions the absolute
            // overlay against a flex container; under a block parent it was
            // laid out in flow *below* the canvas, so the window showed an
            // empty dark surface with no status text.
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(gpui::rgba(0xFF101010))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, _window, _cx| {
                    if let Some((x, y)) = this.phone_point(event.position) {
                        this.pressed = true;
                        this.send(MirrorInputCommand::Touch {
                            action: TouchAction::Down,
                            x,
                            y,
                        });
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseUpEvent, _window, _cx| {
                    if this.pressed {
                        this.pressed = false;
                        if let Some((x, y)) = this.phone_point(event.position) {
                            this.send(MirrorInputCommand::Touch {
                                action: TouchAction::Up,
                                x,
                                y,
                            });
                        }
                    }
                }),
            )
            .on_mouse_move(
                cx.listener(|this, event: &gpui::MouseMoveEvent, _window, _cx| {
                    if this.pressed
                        && let Some((x, y)) = this.phone_point(event.position)
                    {
                        this.send(MirrorInputCommand::Touch {
                            action: TouchAction::Move,
                            x,
                            y,
                        });
                    }
                }),
            )
            .on_scroll(
                cx.listener(|this, event: &gpui::ScrollEvent, _window, _cx| {
                    let Some((x, y)) = this.phone_point(event.position) else {
                        return;
                    };
                    let (dx, dy) = match event.delta {
                        ScrollDelta::Lines(delta) => (delta.x, delta.y),
                        ScrollDelta::Pixels(delta) => {
                            (f32::from(delta.x) / 40.0, f32::from(delta.y) / 40.0)
                        }
                        // A page-mode wheel notch arrives as one page (gpui-fast's
                        // Windows backend). Send it with the same weight as the
                        // three lines a notch produces in Windows' default mode.
                        ScrollDelta::Pages(delta) => (delta.x * 3.0, delta.y * 3.0),
                    };
                    let (whole_x, whole_y) = this.scroll.take(dx, dy);
                    for action in wheel_actions(whole_x, whole_y) {
                        this.send(MirrorInputCommand::Mouse {
                            action: action.action,
                            x,
                            y,
                            scroll_delta: action.delta.unsigned_abs() as i32,
                        });
                    }
                }),
            )
            .child(picture.w_full().h_full())
            .children(overlay)
    }
}

/// Headless tests: the real `MirrorView` on a recording link, driven through
/// gpui's test platform with no window shown and no phone involved.
#[cfg(all(test, feature = "headless-tests"))]
mod tests {
    use super::*;
    use crate::app::headless_serial;
    use gpui::{Entity, Modifiers, ScrollDelta, TestAppContext, TouchPhase, VisualTestContext};
    use image::{Frame as ImageFrame, Rgba, RgbaImage};
    use mc_daemon::native_mirror::{MirrorInputCommand, MirrorStateEvent};
    use mc_mirror::wire::{MouseAction, TouchAction};
    use std::sync::Mutex;

    /// The drawn view with its recording link.
    struct Harness {
        view: Entity<MirrorView>,
        cx: &'static mut VisualTestContext,
        link: MirrorLink,
        sent: Arc<Mutex<Vec<MirrorInputCommand>>>,
        _serial: std::sync::MutexGuard<'static, ()>,
    }

    impl Harness {
        fn new() -> Self {
            let serial = headless_serial();
            let sent: Arc<Mutex<Vec<MirrorInputCommand>>> = Arc::default();
            let mut link = MirrorLink::detached();
            let recorder = Arc::clone(&sent);
            link.send = Arc::new(move |command: MirrorInputCommand| {
                if let Ok(mut queue) = recorder.lock() {
                    queue.push(command);
                }
            });
            let mut cx = TestAppContext::single();
            let for_view = link.clone();
            let (view, _) = cx.add_window_view(|_window, cx| MirrorView::new(for_view, cx));
            let handle = cx.update(|app| app.windows().into_iter().next().expect("window"));
            let cx = VisualTestContext::from_window(handle, &cx).into_mut();
            cx.simulate_resize(gpui::size(px(420.), px(880.)));
            cx.run_until_parked();
            let mut harness = Self {
                view,
                cx,
                link,
                sent,
                _serial: serial,
            };
            harness.draw();
            harness
        }

        /// Redraws: the view is marked dirty first, because gpui caches a
        /// view's element tree until it is notified.
        fn draw(&mut self) {
            let view = self.view.clone();
            self.cx.update(|window, cx| {
                view.update(cx, |_, cx| cx.notify());
                let _clear = window.draw(cx);
            });
            self.cx.run_until_parked();
        }

        fn commands(&self) -> Vec<MirrorInputCommand> {
            self.sent.lock().map(|q| q.clone()).unwrap_or_default()
        }

        /// A phone that has finished configuring and is streaming 1080×2400.
        fn streaming(&mut self) {
            {
                let mut slot = self.link.video_size.lock().unwrap();
                *slot = gpui::size(1080, 2400);
            }
            self.link.events.lock().unwrap().extend([
                MirrorStateEvent::Configured {
                    session_id: 1,
                    screen_id: 1,
                    width: 1080,
                    height: 2400,
                    mirror_port: 7236,
                    is_landscape: false,
                },
                MirrorStateEvent::Streaming {
                    width: 1080,
                    height: 2400,
                    codec: "h264".to_owned(),
                },
            ]);
            self.draw();
        }

        fn push_frame(&mut self, seq: u64) {
            let image = Arc::new(gpui::RenderImage::new(vec![ImageFrame::new(
                RgbaImage::from_pixel(4, 8, Rgba([10, 20, 30, 255])),
            )]));
            *self.link.frame.lock().unwrap() = Some(crate::mirror::Painted { seq, image });
        }
    }

    #[test]
    fn overlay_follows_the_session_state() {
        let mut h = Harness::new();
        let phase = |h: &Harness| h.cx.read(|app| h.view.read(app).phase().clone());
        assert_eq!(phase(&h), Phase::Connecting);
        assert!(h.cx.read(|app| h.view.read(app).shows_overlay(false)));
        // The overlay really is on top of the canvas, centred — not laid out
        // below it as a block child once was.
        let overlay = h.cx.debug_bounds("mirror-overlay").expect("overlay drawn");
        assert!(
            overlay.center().x == px(210.) && overlay.center().y == px(440.),
            "the overlay is centred in the canvas: {overlay:?}"
        );

        h.link
            .events
            .lock()
            .unwrap()
            .push(MirrorStateEvent::AwaitingPhoneConfirmation);
        h.draw();
        assert_eq!(phase(&h), Phase::AwaitingPhone);
        assert!(h.cx.read(|app| h.view.read(app).shows_overlay(false)));

        h.streaming();
        assert_eq!(
            phase(&h),
            Phase::Streaming {
                width: 1080,
                height: 2400,
                codec: "h264".to_owned()
            }
        );
        // Streaming but no picture yet: the overlay stays, saying so.
        assert!(h.cx.read(|app| h.view.read(app).shows_overlay(false)));
        assert!(!h.cx.read(|app| h.view.read(app).new_frame_arrived()));

        h.push_frame(1);
        assert!(
            h.cx.read(|app| h.view.read(app).new_frame_arrived()),
            "a fresh frame is waiting"
        );
        h.draw();
        assert!(
            !h.cx.read(|app| h.view.read(app).shows_overlay(true)),
            "picture on, overlay off"
        );
        assert!(
            !h.cx.read(|app| h.view.read(app).new_frame_arrived()),
            "painted"
        );

        h.link
            .events
            .lock()
            .unwrap()
            .push(MirrorStateEvent::Stopped {
                reason: "phone denied mirror permission".to_owned(),
            });
        h.draw();
        assert_eq!(
            phase(&h),
            Phase::Stopped("phone denied mirror permission".to_owned())
        );
        assert!(h.cx.read(|app| h.view.read(app).shows_overlay(true)));
    }

    #[test]
    fn pointer_maps_onto_the_phone() {
        let mut h = Harness::new();
        h.streaming();
        let canvas =
            h.cx.read(|app| h.view.read(app).canvas_bounds())
                .expect("canvas laid out");
        assert_eq!(
            (canvas.size.width, canvas.size.height),
            (px(420.), px(880.))
        );
        // 1080×2400 in 420×880: full height, a 396px column centred (12px bars).
        let centre = gpui::point(px(210.), px(440.));
        h.cx.simulate_mouse_move(centre, None, Modifiers::none());
        h.cx.simulate_mouse_down(centre, MouseButton::Left, Modifiers::none());
        assert_eq!(
            h.commands(),
            vec![MirrorInputCommand::Touch {
                action: TouchAction::Down,
                x: 540,
                y: 1200
            }]
        );
        // Drag right by 39.6px = 108 phone pixels.
        let dragged = gpui::point(px(249.6), px(440.));
        h.cx.simulate_mouse_move(dragged, Some(MouseButton::Left), Modifiers::none());
        assert_eq!(
            h.commands()[1],
            MirrorInputCommand::Touch {
                action: TouchAction::Move,
                x: 648,
                y: 1200
            }
        );
        h.cx.simulate_mouse_up(dragged, MouseButton::Left, Modifiers::none());
        assert_eq!(
            h.commands()[2],
            MirrorInputCommand::Touch {
                action: TouchAction::Up,
                x: 648,
                y: 1200
            }
        );
        // Moving without the button pressed sends nothing.
        h.cx.simulate_mouse_move(centre, None, Modifiers::none());
        assert_eq!(h.commands().len(), 3);

        // Three lines of wheel = one forward click at the pointer.
        h.cx.simulate_event(gpui::ScrollEvent {
            position: centre,
            delta: ScrollDelta::Lines(gpui::point(0.0, 3.0)),
            modifiers: Modifiers::none(),
            touch_phase: TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        assert_eq!(
            h.commands()[3],
            MirrorInputCommand::Mouse {
                action: MouseAction::WheelForward,
                x: 540,
                y: 1200,
                scroll_delta: 3
            }
        );
        // A fractional scroll is carried, not sent.
        h.cx.simulate_event(gpui::ScrollEvent {
            position: centre,
            delta: ScrollDelta::Lines(gpui::point(-1.0, 0.4)),
            modifiers: Modifiers::none(),
            touch_phase: TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        let commands = h.commands();
        assert_eq!(commands.len(), 5);
        assert_eq!(
            commands[4],
            MirrorInputCommand::Mouse {
                action: MouseAction::WheelRight,
                x: 540,
                y: 1200,
                scroll_delta: 1
            }
        );

        // gpui-fast's Windows backend emits a page-mode wheel notch (SPI
        // scroll setting) as one page. Normalize it to the three line units
        // a line-mode notch produces.
        h.cx.simulate_event(gpui::ScrollEvent {
            position: centre,
            delta: ScrollDelta::Pages(gpui::point(0.0, 1.0)),
            modifiers: Modifiers::none(),
            touch_phase: TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        assert_eq!(
            h.commands()[5],
            MirrorInputCommand::Mouse {
                action: MouseAction::WheelForward,
                x: 540,
                y: 1200,
                scroll_delta: 3
            }
        );

        // A click on the pillar box is not forwarded.
        h.sent.lock().unwrap().clear();
        let bar = gpui::point(px(5.), px(440.));
        h.cx.simulate_mouse_move(bar, None, Modifiers::none());
        h.cx.simulate_mouse_down(bar, MouseButton::Left, Modifiers::none());
        h.cx.simulate_mouse_up(bar, MouseButton::Left, Modifiers::none());
        assert!(h.commands().is_empty(), "{:?}", h.commands());
    }

    #[test]
    fn resize_is_forwarded_to_the_decoder_once_per_size() {
        let mut h = Harness::new();
        let sizes: Arc<Mutex<Vec<gpui::Size<u32>>>> = Arc::default();
        let recorded = Arc::clone(&sizes);
        let view = h.view.clone();
        h.cx.update(|_, app| {
            view.update(app, |view, _cx| {
                view.link.resize = Arc::new(move |size: gpui::Size<u32>| {
                    recorded.lock().unwrap().push(size);
                });
            });
        });
        // The harness already laid the view out at 420×880 with the detached
        // (silent) resize hook, so only later sizes reach the recorder.
        h.cx.simulate_resize(gpui::size(px(300.), px(600.)));
        h.draw();
        h.draw();
        assert_eq!(*sizes.lock().unwrap(), vec![gpui::size(300, 600)]);
        h.cx.simulate_resize(gpui::size(px(500.), px(500.)));
        h.draw();
        h.draw();
        assert_eq!(
            *sizes.lock().unwrap(),
            vec![gpui::size(300, 600), gpui::size(500, 500)]
        );
    }
}
