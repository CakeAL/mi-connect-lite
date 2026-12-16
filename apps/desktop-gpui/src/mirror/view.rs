//! The mirror window: phone screen or standalone application window with
//! pointer/touch/scroll/pinch, keyboard & IME + paste, bottom navigation bar,
//! window pinning, local audio volume, display density presets, recent app
//! picker / app relay, cross-device file drag-and-drop, and Windows Hello unlock.

use std::cell::Cell;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext, Bounds, Context, Corners, Entity, EntityInputHandler, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, KeyUpEvent, MouseButton, ParentElement, Pixels,
    Render, ScrollDelta, SharedString, Size, StatefulInteractiveElement, Styled, UTF16Selection,
    Window, canvas, div, point, px, rgba, size,
};
use mc_clipboard::pasteboard::{Pasteboard, SystemPasteboard};
use mc_core::mirror::{AppDisplayScale, app_viewport_for_logical_size};
use mc_daemon::native_mirror::{
    DragFileEntry, MirrorInputCommand, MirrorOptions, MirrorStateEvent, PhoneApp,
};
use mc_mirror::input::{
    FitRect, PhonePoint, PinchTransform, android_key, escape_command, fit_rect, to_phone_point,
    touchpad_scroll_pixels, trackpad_pinch_scale, wheel_swipe_path,
};
use mc_mirror::wire::{CommandType, DragAction, FingerCoord, ProtoFinger, TouchAction};

use crate::input::{TextInput, TextInputEvent};

use super::{MirrorLink, MirrorSession, SubscreenSession};

/// How often the view polls for a new frame or state, in milliseconds.
///
/// A frame can only be painted after a tick has noticed it. With live 30–60 fps
/// mirror streams and a render pass that itself takes several milliseconds, a
/// 16 ms poll landed near 30–35 Hz painted frames; 4 ms leaves headroom for a
/// 60 Hz display and keeps the extra queueing delay small. The poll is cheap
/// when there is nothing new (it only locks the frame slot / event queue).
const TICK_MS: u64 = 4;
/// Ticker beats between synthetic finger moves (one 4ms beat). Moves are still
/// separate timestamped events beyond Android's touch slop, but the wheel is
/// immediate instead of feeling artificially animated/slow.
const SCROLL_MOVE_TICKS: u32 = 1;
/// Ticker beats to keep the finger stationary before lifting (32 × 4ms =
/// 128ms). Android's VelocityTracker horizon is ~100ms; releasing sooner made
/// it launch a slow post-wheel fling when the synthetic finger lifted.
const SCROLL_HOLD_TICKS: u32 = 32;
/// Re-send the endpoint as stationary Move samples during the hold so the
/// phone explicitly observes zero velocity before Up.
const SCROLL_STILL_SAMPLE_TICKS: u32 = 8;
/// Minimum quiet gap between separate scroll gestures (4 × 4ms = 16ms).
const SCROLL_RESTART_TICKS: u32 = 4;
/// Bottom dock tray height from macOS `MirrorWindowLayout`: the only chrome
/// inside the Windows mirror client area (the native title bar is outside it).
const MIRROR_CHROME_H: f32 = 54.0;
/// Initial standalone-app canvas follows macOS's 3:2 tablet shape. GPUI's
/// window bounds are the client area on Windows (the native titlebar is
/// outside), so add only the bottom dock to the 960×640 canvas.
pub(crate) const APP_WINDOW_WIDTH: f32 = 960.0;
pub(crate) const APP_WINDOW_CANVAS_HEIGHT: f32 = 640.0;
pub(crate) const APP_WINDOW_HEIGHT: f32 = APP_WINDOW_CANVAS_HEIGHT + MIRROR_CHROME_H;
static NEXT_DRAG_SESSION_ID: AtomicU64 = AtomicU64::new(1);

/// A touch drag played over real time by the 4ms ticker. Keeping one finger
/// down while wheel input continues lets consecutive notches extend the same
/// move instead of producing a burst of rapid tap-like Down/Up pairs.
struct ScrollGesture {
    points: Vec<PhonePoint>,
    next_move: usize,
    move_ticks: u32,
    hold_ticks: u32,
    holding: bool,
}

/// Live geometry for a continuous Windows Precision Touchpad pinch.
struct TrackpadPinchState {
    transform: PinchTransform,
    scale: f32,
    points: [PhonePoint; 2],
}

/// One continuously moving precision-touchpad scroll finger. Fractional phone
/// pixels accumulate between GPUI events instead of being rounded away.
struct TrackpadScrollState {
    x: f32,
    y: f32,
    sent: PhonePoint,
}

/// Content size for a primary mirror window after the phone rotates.
///
/// Mirrors the macOS client's `fittedContentSize`: prefer the current canvas
/// height, preserve the phone aspect ratio, cap the width to 86% of the usable
/// display, and keep at least the normal window minimum for very narrow
/// phones. `restore` is the portrait content size captured before entering
/// landscape, restored verbatim (clamped to the display) on the way back.
fn fitted_mirror_content_size(
    phone_w: u32,
    phone_h: u32,
    _current_w: f32,
    current_h: f32,
    visible_w: f32,
    visible_h: f32,
    restore: Option<(f32, f32)>,
) -> (f32, f32) {
    let margin = 12.0;
    let max_w = (visible_w - 2.0 * margin).max(320.0);
    let max_h = (visible_h - 2.0 * margin).max(540.0);
    if let Some((w, h)) = restore {
        let scale = (max_w / w).min(max_h / h).min(1.0);
        return ((w * scale).round(), (h * scale).round());
    }
    let phone_ratio = phone_w as f32 / phone_h.max(1) as f32;
    let aspect = phone_ratio.clamp(0.25, 4.0);
    let max_canvas_w = (visible_w * 0.86).max(320.0);
    let max_canvas_h = (visible_h - 2.0 * margin - MIRROR_CHROME_H).max(300.0);
    let mut canvas_h = (current_h - MIRROR_CHROME_H).clamp(300.0, max_canvas_h);
    let mut canvas_w = canvas_h * aspect;
    if canvas_w > max_canvas_w {
        let scale = max_canvas_w / canvas_w;
        canvas_w *= scale;
        canvas_h *= scale;
    }
    (
        canvas_w.max(320.0).round(),
        (canvas_h + MIRROR_CHROME_H).max(540.0).round(),
    )
}

/// Configuration describing what kind of mirror window [`MirrorView`] displays.
#[derive(Clone)]
pub struct MirrorWindowConfig {
    /// Window title (also used by Win32 `HWND_TOPMOST` pin lookup).
    pub title: String,
    /// Phone display name.
    pub peer_name: String,
    /// Initial local audio volume (`0.0` muted .. `1.0`).
    pub initial_volume: f32,
    /// Shared Settings volume (IEEE-754 bits of `0.0..=1.0`), applied live to
    /// every open mirror window and standalone-app window.
    pub default_volume: Arc<AtomicU32>,
    /// Inbox directory where files dragged out from the phone are saved.
    pub inbox_dir: PathBuf,
    /// Whether this window is a standalone application / relay subscreen.
    pub is_app_window: bool,
    /// Active display scale preset for standalone app windows.
    pub display_scale: AppDisplayScale,
    /// Whether Windows Hello biometric unlock is enabled in Settings.
    pub windows_hello_enabled: bool,
    /// Whether the Windows OEM HEVC Video Extension (or another HEVC MFT) is installed.
    pub hevc_available: bool,
    /// Optional peer mirror options for querying recent apps from the toolbar.
    pub query_options: Option<MirrorOptions>,
    /// Optional callback invoked when the user changes display scale or default volume.
    pub on_scale_changed: Option<Arc<dyn Fn(AppDisplayScale) + Send + Sync>>,
    /// Optional callback to show the main mirror window (used from app-relay windows).
    pub on_show_main: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Default for MirrorWindowConfig {
    fn default() -> Self {
        Self {
            title: "投屏".to_owned(),
            peer_name: "小米手机".to_owned(),
            initial_volume: crate::settings::DEFAULT_MIRROR_VOLUME,
            default_volume: Arc::new(AtomicU32::new(
                crate::settings::DEFAULT_MIRROR_VOLUME.to_bits(),
            )),
            inbox_dir: crate::settings::Settings::default_inbox_dir(),
            is_app_window: false,
            display_scale: AppDisplayScale::default(),
            windows_hello_enabled: true,
            hevc_available: true,
            query_options: None,
            on_scale_changed: None,
            on_show_main: None,
        }
    }
}

/// Ownership of the underlying streaming session(s); held purely for RAII Drop.
#[allow(dead_code)]
pub enum SessionOwner {
    /// Primary phone screen mirror.
    Primary(MirrorSession),
    /// Standalone application or relay subscreen (optionally keeping a hidden primary session alive).
    Subscreen {
        /// Active subscreen session.
        subscreen: SubscreenSession,
        /// Optional primary session kept alive solely to host this subscreen.
        backing_primary: Option<MirrorSession>,
    },
}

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

/// Trust / biometric lock state reported by the phone.
#[derive(Debug, Clone, Default)]
struct TrustUiState {
    locked: bool,
    bound: bool,
    authenticating: bool,
    message: String,
}

/// Active outgoing PC -> phone drag state.
struct ActiveDragIn {
    session_id: u64,
    files: Vec<DragFileEntry>,
    last_x: i32,
    last_y: i32,
}

/// Received dragged-out file notice from the phone.
struct DragOutNotice {
    filename: String,
    saved_path: PathBuf,
}

/// Asynchronous slot carrying the result of `query_recent`.
type RecentAppsSlot = Arc<std::sync::Mutex<Option<Result<Vec<PhoneApp>, String>>>>;

/// The mirror window's root view.
pub struct MirrorView {
    config: MirrorWindowConfig,
    focus_handle: FocusHandle,
    link: MirrorLink,
    /// The session this window owns, if any; dropped with the window.
    owner: Option<SessionOwner>,
    phase: Phase,
    /// Phone video size as of the last render.
    video: Size<u32>,
    /// Whether the last observed phone shape was landscape (`None` before the
    /// first configured video size). Orientation changes trigger a window fit.
    last_auto_landscape: Option<bool>,
    /// Primary-mirror content size captured before rotating to landscape.
    portrait_content_size: Option<(f32, f32)>,
    /// Fitted picture rectangle inside the canvas, written by prepaint.
    fit: Rc<Cell<FitRect>>,
    /// Canvas bounds in window coordinates, written by prepaint.
    canvas: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Canvas size last handed to the decoder, so resizes are forwarded once.
    fitted_for: Rc<Cell<Size<u32>>>,
    /// Physical-pixel canvas size last handed to the decoder. GPUI paints
    /// logical bounds, but at 150%/175% DPI those cover far more real pixels;
    /// the decoder must fit that physical box or the framebuffer is upscaled.
    decoder_fit: Rc<Cell<Size<u32>>>,
    /// Last logical canvas size reported to `ResizeApplication` (app windows only).
    last_app_resize: Rc<Cell<Size<u32>>>,
    /// Debounce timer for sending `ResizeApplication` after edge drag.
    pending_app_resize_at: Option<Instant>,
    /// Whether the first standalone-app stream has forced a tablet viewport
    /// correction (HyperOS may ignore the viewport in the initial Open request).
    initial_app_viewport_synced: bool,
    /// The atlas image painted by the previous frame, dropped by the next.
    painted: Rc<Cell<Option<Arc<gpui::RenderImage>>>>,
    /// Sequence of the frame last painted.
    painted_seq: Rc<Cell<u64>>,
    /// Whether the left button is down on the phone.
    pressed: bool,
    /// In-progress, ticker-paced wheel-to-touch gesture.
    scroll_gesture: Option<ScrollGesture>,
    /// Raw wheel lines received while a gesture cannot be extended (usually
    /// because the synthetic finger reached the screen edge).
    scroll_pending_lines: (f32, f32),
    /// Phone-pixel position of the latest wheel event, used to anchor the next
    /// gesture once the previous one has lifted.
    scroll_pointer: (i32, i32),
    /// Prevent an immediate second Down after an Up (double-tap suppression).
    scroll_cooldown_ticks: u32,
    /// Continuous precision-touchpad scroll finger while GPUI reports Pixels.
    trackpad_scroll: Option<TrackpadScrollState>,
    /// Active native touchpad pinch transform, or `None` outside a gesture.
    trackpad_pinch: Option<TrackpadPinchState>,
    /// Whether the window is pinned always-on-top.
    pinned: bool,
    /// Current local audio playback volume (`0.0` muted .. `1.0`).
    volume: f32,
    /// Settings volume observed on the previous ticker pass; a change there
    /// (not a toolbar mute) is applied to this window.
    last_settings_volume: f32,
    /// Last non-zero volume remembered when muting.
    unmuted_volume: f32,
    /// Current lock/trust state from `Duo_Screen_Trust`.
    trust: TrustUiState,
    /// Active outgoing PC -> phone drag-over session.
    active_drag: Option<ActiveDragIn>,
    /// Transient status banner inside the mirror window (drag status / app errors).
    notice: Option<(String, Instant)>,
    /// Most recent file dragged out from the phone, with "show in Explorer" shortcut.
    drag_out_file: Option<DragOutNotice>,
    /// Whether the Recent Apps / Package launcher drawer is open.
    app_picker_open: bool,
    /// A subscreen requested while the primary was still connecting or the
    /// phone was locked; opened automatically as soon as mirror is ready.
    pending_subscreen: Option<(String, String)>,
    /// Recently used phone apps fetched via `query_recent`.
    recent_apps: RecentAppsSlot,
    /// Whether `query_recent` is currently loading.
    recent_loading: bool,
    /// Manual Android package name input inside the Recent Apps drawer.
    package_input: Entity<TextInput>,
    /// Marked IME range (minimal stub so Windows IME commits reach `replace_text_in_range`).
    ime_marked: Option<String>,
    /// Text already committed by the WM_KEYDOWN path; consumes the duplicate
    /// WM_CHAR that Windows posts for the same printable key.
    pending_text_echo: Option<String>,
    /// Whether the missing-HEVC warning bar has been dismissed for this window.
    hevc_warning_dismissed: bool,
}

impl Focusable for MirrorView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl MirrorView {
    /// Builds the view with explicit window configuration and starts the repaint ticker.
    pub fn new_with_config(
        link: MirrorLink,
        config: MirrorWindowConfig,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_volume = config.initial_volume.clamp(0.0, 1.0);
        let unmuted_volume = if initial_volume > 0.01 {
            initial_volume
        } else {
            0.8
        };
        let package_input =
            cx.new(|cx| TextInput::new("mirror-pkg-input", "", "输入包名，如 com.tencent.mm", cx));
        cx.subscribe(
            &package_input,
            |this, _input, event: &TextInputEvent, cx| {
                if let TextInputEvent::Submitted(pkg) = event {
                    let pkg = pkg.trim().to_owned();
                    if !pkg.is_empty() {
                        this.launch_subscreen(pkg.clone(), pkg, cx);
                    }
                }
            },
        )
        .detach();

        cx.spawn(async move |this, cx| {
            let mut last_report = Instant::now();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(TICK_MS))
                    .await;
                let _ = this.update(cx, |view, cx| {
                    let mut dirty = view.fold_events();
                    view.advance_scroll_gesture();
                    if view.try_open_pending_subscreen(cx) {
                        dirty = true;
                    }
                    let settings_volume =
                        f32::from_bits(view.config.default_volume.load(Ordering::Relaxed));
                    if (settings_volume - view.last_settings_volume).abs() > 0.000_1 {
                        view.last_settings_volume = settings_volume;
                        view.apply_volume(settings_volume);
                        dirty = true;
                    }
                    if view.maybe_send_debounced_app_resize() {
                        dirty = true;
                    }
                    if view
                        .notice
                        .as_ref()
                        .is_some_and(|(_, exp)| Instant::now() >= *exp)
                    {
                        view.notice = None;
                        dirty = true;
                    }
                    if view.recent_loading
                        && view.recent_apps.lock().ok().is_some_and(|g| g.is_some())
                    {
                        view.recent_loading = false;
                        dirty = true;
                    }
                    if dirty || view.new_frame_arrived() {
                        cx.notify();
                    }
                });
                if last_report.elapsed() >= Duration::from_secs(2) {
                    last_report = Instant::now();
                    if let Some(line) = super::diag::take_summary() {
                        crate::logger::write_line("INFO", &line);
                    }
                }
            }
        })
        .detach();

        Self {
            config,
            focus_handle: cx.focus_handle(),
            link,
            owner: None,
            phase: Phase::Connecting,
            video: size(0, 0),
            last_auto_landscape: None,
            portrait_content_size: None,
            fit: Rc::new(Cell::new(FitRect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            })),
            canvas: Rc::new(Cell::new(None)),
            fitted_for: Rc::new(Cell::new(size(0, 0))),
            decoder_fit: Rc::new(Cell::new(size(0, 0))),
            last_app_resize: Rc::new(Cell::new(size(0, 0))),
            pending_app_resize_at: None,
            initial_app_viewport_synced: false,
            painted: Rc::new(Cell::new(None)),
            painted_seq: Rc::new(Cell::new(0)),
            pressed: false,
            scroll_gesture: None,
            scroll_pending_lines: (0.0, 0.0),
            scroll_pointer: (0, 0),
            scroll_cooldown_ticks: 0,
            trackpad_scroll: None,
            trackpad_pinch: None,
            pinned: false,
            volume: initial_volume,
            last_settings_volume: initial_volume,
            unmuted_volume,
            trust: TrustUiState::default(),
            active_drag: None,
            notice: None,
            drag_out_file: None,
            app_picker_open: false,
            pending_subscreen: None,
            recent_apps: Arc::default(),
            recent_loading: false,
            package_input,
            ime_marked: None,
            pending_text_echo: None,
            hevc_warning_dismissed: false,
        }
    }

    /// Fits the primary mirror window to a portrait/landscape phone rotation.
    ///
    /// The decoded picture already uses the new aspect through `fit_rect`; the
    /// missing piece was the window itself staying in its original tall shape,
    /// leaving a tiny landscape strip between huge black bars.
    fn maybe_fit_phone_orientation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.config.is_app_window || self.video.width == 0 || self.video.height == 0 {
            return;
        }
        let landscape = self.video.width > self.video.height;
        let first = self.last_auto_landscape.is_none();
        let previous = self.last_auto_landscape.replace(landscape);
        if !first && previous == Some(landscape) {
            return;
        }
        let size = window.viewport_size();
        let restore = if landscape {
            self.portrait_content_size = Some((f32::from(size.width), f32::from(size.height)));
            None
        } else if first {
            // First portrait frame: fit the opening window to the phone aspect
            // too, otherwise the default 420-wide window leaves side bars.
            None
        } else {
            self.portrait_content_size.take()
        };
        let phone = self.video;
        window.defer(cx, move |window, cx| {
            let Some(display) = window.display(cx) else {
                return;
            };
            let visible = display.visible_bounds();
            let current = window.viewport_size();
            let (content_w, content_h) = fitted_mirror_content_size(
                phone.width,
                phone.height,
                f32::from(current.width),
                f32::from(current.height),
                f32::from(visible.size.width),
                f32::from(visible.size.height),
                restore,
            );
            crate::tray::fit_own_window_content(window, content_w, content_h);
        });
    }

    /// Builds the view around a live primary mirror session it owns.
    pub fn with_session(
        session: MirrorSession,
        config: MirrorWindowConfig,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::new_with_config(session.link(), config, cx);
        view.owner = Some(SessionOwner::Primary(session));
        view
    }

    /// Builds the view around a standalone application or app-relay subscreen.
    pub fn with_subscreen(
        subscreen: SubscreenSession,
        backing_primary: Option<MirrorSession>,
        config: MirrorWindowConfig,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::new_with_config(subscreen.link(), config, cx);
        view.owner = Some(SessionOwner::Subscreen {
            subscreen,
            backing_primary,
        });
        view
    }

    /// The phase as the last render saw it.
    #[cfg(all(test, feature = "headless-tests"))]
    #[must_use]
    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    /// Folds pending session events into the phase, trust, and drag states.
    pub fn fold_events(&mut self) -> bool {
        let events = self
            .link
            .events
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default();
        let mut changed = !events.is_empty();
        for event in &events {
            self.phase.apply(event);
            match event {
                MirrorStateEvent::TrustStatus {
                    locked,
                    bound,
                    authenticating,
                    message,
                    ..
                } => {
                    self.trust = TrustUiState {
                        locked: *locked,
                        bound: *bound,
                        authenticating: *authenticating,
                        message: message.clone(),
                    };
                }
                MirrorStateEvent::TrustAuthRequest {
                    request_id,
                    operation,
                    payload_hex,
                    ..
                } => {
                    crate::mirror::spawn_trust_auth_response(
                        *request_id,
                        operation,
                        payload_hex,
                        self.config.windows_hello_enabled,
                        Arc::clone(&self.link.send),
                    );
                }
                MirrorStateEvent::DragStatus { phase, message, .. } => {
                    if phase == "failed" || phase == "cancelled" {
                        self.set_notice(message.clone());
                    }
                }
                MirrorStateEvent::DragFileReceived { filename, path, .. } => {
                    let src = PathBuf::from(path);
                    let dest = self.publish_dragged_file(&src, filename);
                    self.drag_out_file = Some(DragOutNotice {
                        filename: filename.clone(),
                        saved_path: dest,
                    });
                    self.set_notice(format!("已从手机拖出文件：{filename}"));
                }
                MirrorStateEvent::DragFromPhone {
                    action,
                    text: Some(text),
                    ..
                } if action == "start" && !text.is_empty() => {
                    let _ = SystemPasteboard::new().write_text_local_only(text);
                    self.set_notice("已将手机拖出文本复制到剪贴板".to_owned());
                }
                _ => {}
            }
        }
        if let Ok(current) = self.link.video_size.lock()
            && *current != self.video
        {
            self.video = *current;
            changed = true;
        }
        changed |= self.sync_initial_app_viewport();
        changed
    }

    fn publish_dragged_file(&self, staged: &std::path::Path, filename: &str) -> PathBuf {
        let dir = &self.config.inbox_dir;
        let _ = std::fs::create_dir_all(dir);
        let safe_name = std::path::Path::new(filename).file_name().map_or_else(
            || "dragged-file".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
        let mut target = dir.join(&safe_name);
        if target.exists() {
            let stem = target
                .file_stem()
                .map_or_else(|| "file".to_owned(), |s| s.to_string_lossy().into_owned());
            let ext = target
                .extension()
                .map(|e| format!(".{}", e.to_string_lossy()))
                .unwrap_or_default();
            for n in 1..1000 {
                let candidate = dir.join(format!("{stem} ({n}){ext}"));
                if !candidate.exists() {
                    target = candidate;
                    break;
                }
            }
        }
        if std::fs::copy(staged, &target).is_ok() {
            let _ = std::fs::remove_file(staged);
            target
        } else {
            staged.to_path_buf()
        }
    }

    fn set_notice(&mut self, msg: String) {
        self.notice = Some((msg, Instant::now() + Duration::from_secs(5)));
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

    /// Queues raw wheel lines as a normal, timed one-finger swipe. Some Android
    /// WebView pages ignore injected wheel events entirely, while every scroll
    /// container handles touch drags. Ticker pacing is essential: injecting a
    /// zero-duration Down/Move/Up sequence looks like a tap or double-tap and
    /// creates a huge fling velocity, which is why scrolling felt too fast.
    fn queue_wheel_scroll(&mut self, x: i32, y: i32, delta_x: f32, delta_y: f32) {
        if !delta_x.is_finite() || !delta_y.is_finite() || (delta_x == 0.0 && delta_y == 0.0) {
            return;
        }
        self.scroll_pointer = (x, y);
        // Extend the finger path while it is already down and still has room
        // to move. This lets rapid notches become one continuous drag rather
        // than multiple tap-like gestures.
        if self.scroll_gesture.is_some() && self.extend_scroll_gesture(delta_x, delta_y) {
            return;
        }
        self.scroll_pending_lines.0 += delta_x;
        self.scroll_pending_lines.1 += delta_y;
        if self.scroll_gesture.is_none() && self.scroll_cooldown_ticks == 0 {
            self.start_pending_scroll();
        }
    }

    fn extend_scroll_gesture(&mut self, delta_x: f32, delta_y: f32) -> bool {
        let Some(gesture) = self.scroll_gesture.as_ref() else {
            return false;
        };
        // Anchor at the already-planned destination, not at the lagging
        // emitted sample: rapid notches must add to the pending travel instead
        // of replanning over distance that has not been played yet.
        let Some(&current) = gesture.points.last() else {
            return false;
        };
        let extension = wheel_swipe_path(
            current.x,
            current.y,
            delta_x,
            delta_y,
            self.video.width,
            self.video.height,
        );
        let Some(&entered) = extension.first() else {
            return false;
        };
        let offset_x = current.x - entered.x;
        let offset_y = current.y - entered.y;
        let max_x = self.video.width.saturating_sub(1).min(i32::MAX as u32) as i32;
        let max_y = self.video.height.saturating_sub(1).min(i32::MAX as u32) as i32;
        let mut translated = Vec::with_capacity(extension.len().saturating_sub(1));
        for point in extension.iter().skip(1) {
            let next = PhonePoint {
                x: point.x.saturating_add(offset_x),
                y: point.y.saturating_add(offset_y),
            };
            if next.x < 0 || next.y < 0 || next.x > max_x || next.y > max_y {
                return false;
            }
            translated.push(next);
        }
        if translated.is_empty() {
            return false;
        }
        if let Some(gesture) = self.scroll_gesture.as_mut() {
            gesture.points.extend(translated);
            gesture.holding = false;
            gesture.hold_ticks = 0;
        }
        true
    }

    fn start_pending_scroll(&mut self) {
        let (delta_x, delta_y) = std::mem::take(&mut self.scroll_pending_lines);
        let (x, y) = self.scroll_pointer;
        let points = wheel_swipe_path(x, y, delta_x, delta_y, self.video.width, self.video.height);
        let Some((&first, rest)) = points.split_first() else {
            // Fractional lines rounded to zero pixels: retain them so a later
            // event can cross the one-pixel threshold.
            self.scroll_pending_lines.0 += delta_x;
            self.scroll_pending_lines.1 += delta_y;
            return;
        };
        if rest.is_empty() {
            return;
        }
        self.send(MirrorInputCommand::Touch {
            action: TouchAction::Down,
            x: first.x,
            y: first.y,
        });
        self.scroll_gesture = Some(ScrollGesture {
            points,
            next_move: 1,
            move_ticks: 0,
            hold_ticks: 0,
            holding: false,
        });
    }

    fn advance_scroll_gesture(&mut self) {
        let mut outgoing = Vec::new();
        let mut finished = false;
        if let Some(gesture) = self.scroll_gesture.as_mut() {
            if gesture.next_move < gesture.points.len() {
                gesture.move_ticks += 1;
                if gesture.move_ticks >= SCROLL_MOVE_TICKS {
                    let point = gesture.points[gesture.next_move];
                    outgoing.push(MirrorInputCommand::Touch {
                        action: TouchAction::Move,
                        x: point.x,
                        y: point.y,
                    });
                    gesture.next_move += 1;
                    gesture.move_ticks = 0;
                    if gesture.next_move == gesture.points.len() {
                        gesture.holding = true;
                        gesture.hold_ticks = 0;
                    }
                }
            } else if gesture.holding {
                gesture.hold_ticks += 1;
                if let Some(&last) = gesture.points.last() {
                    if gesture.hold_ticks >= SCROLL_HOLD_TICKS {
                        outgoing.push(MirrorInputCommand::Touch {
                            action: TouchAction::Up,
                            x: last.x,
                            y: last.y,
                        });
                        finished = true;
                    } else if gesture.hold_ticks.is_multiple_of(SCROLL_STILL_SAMPLE_TICKS) {
                        outgoing.push(MirrorInputCommand::Touch {
                            action: TouchAction::Move,
                            x: last.x,
                            y: last.y,
                        });
                    }
                }
            }
        }
        for command in outgoing {
            self.send(command);
        }
        if finished {
            self.scroll_gesture = None;
            self.scroll_cooldown_ticks = SCROLL_RESTART_TICKS;
            return;
        }
        self.scroll_cooldown_ticks = self.scroll_cooldown_ticks.saturating_sub(1);
        let has_pending = self.scroll_pending_lines.0 != 0.0 || self.scroll_pending_lines.1 != 0.0;
        if self.scroll_gesture.is_none() && has_pending && self.scroll_cooldown_ticks == 0 {
            self.start_pending_scroll();
        }
    }

    fn cancel_scroll_gesture(&mut self) {
        let had_gesture = self.scroll_gesture.is_some();
        if let Some(gesture) = self.scroll_gesture.take() {
            let index = gesture
                .next_move
                .saturating_sub(1)
                .min(gesture.points.len().saturating_sub(1));
            let Some(&last) = gesture.points.get(index) else {
                self.scroll_pending_lines = (0.0, 0.0);
                return;
            };
            self.send(MirrorInputCommand::Touch {
                action: TouchAction::Up,
                x: last.x,
                y: last.y,
            });
        }
        self.scroll_pending_lines = (0.0, 0.0);
        self.scroll_cooldown_ticks = if had_gesture { SCROLL_RESTART_TICKS } else { 0 };
    }

    fn send_nav_button(&self, command_type: CommandType) {
        self.send(MirrorInputCommand::Command {
            command_type,
            down: true,
        });
        self.send(MirrorInputCommand::Command {
            command_type,
            down: false,
        });
    }

    fn toggle_pin(&mut self, cx: &mut Context<Self>) {
        self.pinned = !self.pinned;
        let _ = crate::tray::set_window_topmost_by_title(&self.config.title, self.pinned);
        cx.notify();
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        let next = if self.volume > 0.01 {
            self.unmuted_volume = self.volume;
            0.0
        } else {
            self.unmuted_volume.clamp(0.2, 1.0)
        };
        self.apply_volume(next);
        cx.notify();
    }

    /// Changes the local playback volume for this window and its audio worker.
    fn apply_volume(&mut self, volume: f32) {
        let volume = volume.clamp(0.0, 1.0);
        self.volume = volume;
        if volume > 0.01 {
            self.unmuted_volume = volume;
        }
        (self.link.set_volume)(volume);
    }

    fn cycle_volume(&mut self, cx: &mut Context<Self>) {
        let next = if self.volume < 0.01 {
            0.35
        } else if self.volume < 0.5 {
            0.70
        } else if self.volume < 0.9 {
            1.0
        } else {
            0.0
        };
        self.apply_volume(next);
        cx.notify();
    }

    fn apply_display_scale(&mut self, scale: AppDisplayScale, cx: &mut Context<Self>) {
        self.config.display_scale = scale;
        if let Some(cb) = &self.config.on_scale_changed {
            cb(scale);
        }
        if self.config.is_app_window {
            let canvas_sz = self.canvas.get().map_or(
                (
                    mc_core::mirror::APP_WINDOW_DEFAULT_LOGICAL_WIDTH,
                    mc_core::mirror::APP_WINDOW_DEFAULT_LOGICAL_HEIGHT,
                ),
                |b| {
                    (
                        f64::from(f32::from(b.size.width)),
                        f64::from(f32::from(b.size.height)),
                    )
                },
            );
            let viewport = app_viewport_for_logical_size(canvas_sz.0, canvas_sz.1, scale);
            self.send(MirrorInputCommand::ResizeApplication {
                width: viewport.width,
                height: viewport.height,
                density: viewport.density,
            });
            self.set_notice(format!(
                "显示密度：{}（{}×{}）",
                scale_label(scale),
                viewport.width,
                viewport.height
            ));
        }
        cx.notify();
    }

    fn maybe_send_debounced_app_resize(&mut self) -> bool {
        if !self.config.is_app_window {
            return false;
        }
        let Some(deadline) = self.pending_app_resize_at else {
            return false;
        };
        if Instant::now() < deadline {
            return false;
        }
        self.pending_app_resize_at = None;
        let Some(bounds) = self.canvas.get() else {
            return false;
        };
        let w = f32::from(bounds.size.width).round().max(1.0) as u32;
        let h = f32::from(bounds.size.height).round().max(1.0) as u32;
        if self.last_app_resize.get() == size(w, h) {
            return false;
        }
        self.last_app_resize.set(size(w, h));
        let vp =
            app_viewport_for_logical_size(f64::from(w), f64::from(h), self.config.display_scale);
        self.send(MirrorInputCommand::ResizeApplication {
            width: vp.width,
            height: vp.height,
            density: vp.density,
        });
        true
    }

    /// HyperOS can ignore the requested size/density on the initial
    /// `RequestAppScreen(Open)` and create its default virtual display, which
    /// leaves parts of the app in phone layout. The macOS client immediately
    /// follows the first Streaming event with a same-orientation type-12
    /// Resize that re-applies the saved tablet density/viewport. Do the same
    /// once per standalone window, before its first decoded frame is shown.
    fn sync_initial_app_viewport(&mut self) -> bool {
        if !self.config.is_app_window || self.initial_app_viewport_synced {
            return false;
        }
        if !matches!(self.phase, Phase::Streaming { .. }) {
            return false;
        }
        let Some(bounds) = self.canvas.get() else {
            return false;
        };
        let w = f32::from(bounds.size.width).round().max(1.0) as u32;
        let h = f32::from(bounds.size.height).round().max(1.0) as u32;
        let viewport =
            app_viewport_for_logical_size(f64::from(w), f64::from(h), self.config.display_scale);
        self.last_app_resize.set(size(w, h));
        self.pending_app_resize_at = None;
        self.initial_app_viewport_synced = true;
        self.send(MirrorInputCommand::ResizeApplication {
            width: viewport.width,
            height: viewport.height,
            density: viewport.density,
        });
        true
    }

    /// Opens the recent-apps drawer if it is not showing yet. Called by the
    /// device-card「独立应用」entry after raising or creating the mirror window.
    pub fn open_app_picker(&mut self, cx: &mut Context<Self>) {
        if !self.app_picker_open {
            self.toggle_app_picker(cx);
        }
    }

    /// Runs an app or relay request from an existing primary mirror window.
    /// It is deferred until the phone is streaming and unlocked.
    pub(crate) fn request_subscreen(
        &mut self,
        package: String,
        label: String,
        cx: &mut Context<Self>,
    ) {
        self.launch_subscreen(package, label, cx);
    }

    fn toggle_app_picker(&mut self, cx: &mut Context<Self>) {
        self.app_picker_open = !self.app_picker_open;
        if self.app_picker_open
            && !self.recent_loading
            && let Some(opts) = self.config.query_options.clone()
        {
            self.recent_loading = true;
            if let Ok(mut slot) = self.recent_apps.lock() {
                *slot = None;
            }
            let slot = Arc::clone(&self.recent_apps);
            std::thread::Builder::new()
                .name("mcl-query-recent".to_owned())
                .spawn(move || {
                    let result = mc_daemon::native_mirror::query_recent(&opts)
                        .map_err(|err| err.to_string());
                    if let Ok(mut guard) = slot.lock() {
                        *guard = Some(result);
                    }
                })
                .ok();
        }
        cx.notify();
    }

    /// Whether the primary is streaming and the phone keyguard is cleared, so
    /// requesting an app subscreen will open the app rather than the lock screen.
    fn app_launch_ready(&self) -> bool {
        matches!(self.phase, Phase::Streaming { .. })
            && !self.trust.locked
            && !self.trust.authenticating
    }

    /// Opens a subscreen that was requested while the phone was still
    /// connecting or locked; called from the repaint ticker after folding events.
    fn try_open_pending_subscreen(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.app_launch_ready() {
            return false;
        }
        let Some((package, label)) = self.pending_subscreen.take() else {
            return false;
        };
        self.open_subscreen_now(package, label, cx);
        true
    }

    fn launch_subscreen(&mut self, package: String, label: String, cx: &mut Context<Self>) {
        if !self.app_launch_ready() {
            let waiting_for_unlock = self.trust.locked || self.trust.authenticating;
            self.app_picker_open = false;
            self.pending_subscreen = Some((package, label));
            self.set_notice(if waiting_for_unlock {
                "手机已锁屏，请先完成跨端解锁或解锁手机，解锁后会自动打开应用".to_owned()
            } else {
                "手机投屏还在连接，就绪后会自动打开应用".to_owned()
            });
            cx.notify();
            return;
        }
        self.open_subscreen_now(package, label, cx);
    }

    fn open_subscreen_now(&mut self, package: String, label: String, cx: &mut Context<Self>) {
        let Some(opener) = self.link.open_subscreen.clone() else {
            self.set_notice("请从主投屏窗口打开独立应用".to_owned());
            cx.notify();
            return;
        };
        let scale = self.config.display_scale;
        let viewport = mc_core::mirror::initial_app_viewport(scale);
        let title = if label.is_empty() {
            format!("应用接力 · {}", self.config.peer_name)
        } else {
            format!("{label} · {}", self.config.peer_name)
        };
        let win_w = APP_WINDOW_WIDTH;
        let win_h = APP_WINDOW_HEIGHT;
        let volume = self.volume;
        let sub_config = MirrorWindowConfig {
            title: title.clone(),
            peer_name: self.config.peer_name.clone(),
            initial_volume: volume,
            default_volume: Arc::clone(&self.config.default_volume),
            inbox_dir: self.config.inbox_dir.clone(),
            is_app_window: true,
            display_scale: scale,
            windows_hello_enabled: self.config.windows_hello_enabled,
            hevc_available: self.config.hevc_available,
            query_options: None,
            on_scale_changed: self.config.on_scale_changed.clone(),
            on_show_main: self.config.on_show_main.clone(),
        };
        self.app_picker_open = false;
        match opener(
            package,
            viewport,
            volume,
            size(APP_WINDOW_WIDTH as u32, APP_WINDOW_CANVAS_HEIGHT as u32),
        ) {
            Ok(subsession) => {
                let bounds =
                    gpui::Bounds::new(point(px(160.), px(120.)), size(px(win_w), px(win_h)));
                let opened = cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        window_min_size: Some(size(px(360.), px(360.))),
                        is_resizable: true,
                        show: true,
                        kind: gpui::WindowKind::Normal,
                        titlebar: Some(gpui::TitlebarOptions {
                            title: Some(title.into()),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    move |_window, cx| {
                        cx.new(|cx| MirrorView::with_subscreen(subsession, None, sub_config, cx))
                    },
                );
                cx.spawn(async move |this, cx| {
                    if let Err(error) = opened.await {
                        let _ = this.update(cx, |view, cx| {
                            view.set_notice(format!("无法创建独立应用窗口：{error}"));
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            Err(error) => {
                self.set_notice(format!("无法打开应用窗口：{error}"));
            }
        }
        cx.notify();
    }

    fn send_touch_frame(&self, action: u32, points: &[PhonePoint]) {
        self.send(MirrorInputCommand::TouchFrame(ProtoFinger {
            session_id: 0,
            screen_id: 0,
            action,
            coords: points
                .iter()
                .enumerate()
                .map(|(index, point)| FingerCoord {
                    x: point.x,
                    y: point.y,
                    pointer_id: i32::try_from(index).unwrap_or(0),
                })
                .collect(),
            x_precision: 1,
            y_precision: 1,
            pointer_count: i32::try_from(points.len()).unwrap_or(0),
        }));
    }

    fn cancel_trackpad_scroll(&mut self) {
        if let Some(state) = self.trackpad_scroll.take() {
            self.send(MirrorInputCommand::Touch {
                action: TouchAction::Cancel,
                x: state.sent.x,
                y: state.sent.y,
            });
        }
    }

    fn cancel_trackpad_pinch(&mut self) {
        if let Some(state) = self.trackpad_pinch.take() {
            self.send_touch_frame(TouchAction::Cancel as u32, &state.points);
        }
    }

    /// Native precision-touchpad scrolling is already a stream of pixel deltas
    /// at the trackpad's refresh rate. Forward it as a live drag immediately
    /// (no wheel lines, no ticker animation) exactly like the macOS client's
    /// trackpad branch; Android performs the normal fling on release.
    fn handle_trackpad_scroll(
        &mut self,
        x: i32,
        y: i32,
        delta_x: f32,
        delta_y: f32,
        phase: gpui::TouchPhase,
        view_w: f32,
    ) {
        if self.pressed || self.trackpad_pinch.is_some() {
            return;
        }
        use gpui::TouchPhase;
        match phase {
            TouchPhase::Started => {
                self.cancel_scroll_gesture();
                self.cancel_trackpad_scroll();
                self.trackpad_scroll = Some(TrackpadScrollState {
                    x: x as f32,
                    y: y as f32,
                    sent: PhonePoint { x, y },
                });
                self.send(MirrorInputCommand::Touch {
                    action: TouchAction::Down,
                    x,
                    y,
                });
            }
            TouchPhase::Moved => {
                if self.trackpad_scroll.is_none() {
                    self.cancel_scroll_gesture();
                    self.trackpad_scroll = Some(TrackpadScrollState {
                        x: x as f32,
                        y: y as f32,
                        sent: PhonePoint { x, y },
                    });
                    self.send(MirrorInputCommand::Touch {
                        action: TouchAction::Down,
                        x,
                        y,
                    });
                }
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                if let Some(state) = self.trackpad_scroll.take() {
                    let action = if phase == TouchPhase::Cancelled {
                        TouchAction::Cancel
                    } else {
                        TouchAction::Up
                    };
                    self.send(MirrorInputCommand::Touch {
                        action,
                        x: state.sent.x,
                        y: state.sent.y,
                    });
                }
                return;
            }
        }
        let (move_x, move_y) = touchpad_scroll_pixels(delta_x, delta_y, self.video.width, view_w);
        let Some(state) = self.trackpad_scroll.as_mut() else {
            return;
        };
        let max_x = self.video.width.saturating_sub(1).min(i32::MAX as u32) as f32;
        let max_y = self.video.height.saturating_sub(1).min(i32::MAX as u32) as f32;
        state.x = (state.x + move_x).clamp(0.0, max_x);
        state.y = (state.y + move_y).clamp(0.0, max_y);
        let next = PhonePoint {
            x: state.x.round() as i32,
            y: state.y.round() as i32,
        };
        if next != state.sent {
            state.sent = next;
            self.send(MirrorInputCommand::Touch {
                action: TouchAction::Move,
                x: next.x,
                y: next.y,
            });
        }
    }

    /// Native Windows Precision Touchpad pinch. GPUI's DirectManipulation
    /// backend emits an incremental `PinchEvent::delta` per update; port the
    /// macOS two-finger transform so zoom-in spreads and zoom-out closes the
    /// fingers around the cursor while staying inside the phone screen.
    fn handle_trackpad_pinch(&mut self, event: &gpui::PinchEvent) {
        use gpui::TouchPhase;
        const ACTION_POINTER_DOWN: u32 = 5;
        const ACTION_POINTER_UP: u32 = 6;
        match event.phase {
            TouchPhase::Started => {
                if self.pressed || self.trackpad_pinch.is_some() {
                    return;
                }
                let Some((x, y)) = self.phone_point(event.position) else {
                    return;
                };
                self.cancel_scroll_gesture();
                self.cancel_trackpad_scroll();
                let transform = PinchTransform::new(x, y, self.video.width, self.video.height);
                let points = transform.points(1.0);
                self.send_touch_frame(TouchAction::Down as u32, &points[..1]);
                self.send_touch_frame(ACTION_POINTER_DOWN | (1 << 8), &points);
                self.trackpad_pinch = Some(TrackpadPinchState {
                    transform,
                    scale: 1.0,
                    points,
                });
            }
            TouchPhase::Moved => {
                let Some(state) = self.trackpad_pinch.as_mut() else {
                    return;
                };
                let scale = trackpad_pinch_scale(state.scale, event.delta);
                let points = state.transform.points(scale);
                state.scale = scale;
                if points != state.points {
                    state.points = points;
                    self.send_touch_frame(TouchAction::Move as u32, &points);
                }
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                let Some(state) = self.trackpad_pinch.take() else {
                    return;
                };
                if event.phase == TouchPhase::Cancelled {
                    self.send_touch_frame(TouchAction::Cancel as u32, &state.points);
                } else {
                    self.send_touch_frame(ACTION_POINTER_UP | (1 << 8), &state.points);
                    self.send_touch_frame(TouchAction::Up as u32, &state.points[..1]);
                }
            }
        }
    }

    fn send_pinch_gesture(&self, cx: i32, cy: i32, zoom_in: bool) {
        const ACTION_POINTER_DOWN: u32 = 5;
        const ACTION_POINTER_UP: u32 = 6;
        let span_start = if zoom_in { 90 } else { 180 };
        let span_end = if zoom_in { 180 } else { 90 };
        let w = self.video.width.max(1) as i32;
        let clamp_x = |x: i32| x.clamp(0, w - 1);
        let frame = |action: u32, dx: i32| {
            MirrorInputCommand::TouchFrame(ProtoFinger {
                session_id: 0,
                screen_id: 0,
                action,
                coords: vec![
                    FingerCoord {
                        x: clamp_x(cx - dx),
                        y: cy,
                        pointer_id: 0,
                    },
                    FingerCoord {
                        x: clamp_x(cx + dx),
                        y: cy,
                        pointer_id: 1,
                    },
                ],
                x_precision: 1,
                y_precision: 1,
                pointer_count: 2,
            })
        };
        self.send(frame(TouchAction::Down as u32, span_start));
        self.send(frame(ACTION_POINTER_DOWN | (1 << 8), span_start));
        self.send(frame(TouchAction::Move as u32, (span_start + span_end) / 2));
        self.send(frame(TouchAction::Move as u32, span_end));
        self.send(frame(ACTION_POINTER_UP | (1 << 8), span_end));
        self.send(frame(TouchAction::Up as u32, span_end));
    }

    fn handle_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        // When the manual package input inside the app picker has focus, let it own keystrokes.
        if self.app_picker_open {
            return;
        }
        self.pending_text_echo = None;
        let key = event.keystroke.key.as_str();
        let ctrl = event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
        let shift = event.keystroke.modifiers.shift;
        let alt = event.keystroke.modifiers.alt;

        // Standalone app display density shortcuts: Ctrl+- / Ctrl+= / Ctrl+0.
        if ctrl && self.config.is_app_window {
            match key {
                "-" | "_" => {
                    self.apply_display_scale(self.config.display_scale.smaller_ui(), cx);
                    return;
                }
                "=" | "+" => {
                    self.apply_display_scale(self.config.display_scale.larger_ui(), cx);
                    return;
                }
                "0" => {
                    self.apply_display_scale(AppDisplayScale::default(), cx);
                    return;
                }
                _ => {}
            }
        }

        // Navigation shortcuts (Windows equivalent of macOS multi-finger swipe).
        if alt {
            match key {
                "left" => {
                    self.send_nav_button(CommandType::Back);
                    return;
                }
                "up" => {
                    self.send_nav_button(CommandType::Menu);
                    return;
                }
                "down" => {
                    self.send_nav_button(CommandType::Home);
                    return;
                }
                _ => {}
            }
        }

        if key == "escape" {
            self.send_nav_button(escape_command());
            return;
        }

        // Ctrl+V pastes local clipboard UTF-8 text straight into the phone.
        if ctrl && key == "v" {
            let text = cx
                .read_from_clipboard()
                .and_then(|item| item.text())
                .or_else(|| SystemPasteboard::new().read_text().ok().flatten());
            if let Some(text) = text
                && !text.is_empty()
            {
                self.send(MirrorInputCommand::Key {
                    code: 0,
                    meta: 0,
                    down: true,
                    text,
                });
            }
            return;
        }

        // Match macOS `interpretKeyEvents`: printable text is committed as
        // text (keycode 0) so EditTexts accept letters, digits and IME output.
        // Hardware keycodes remain for navigation/editing keys and shortcuts.
        if let Some(ch) = printable_key_char(&event.keystroke, ctrl, alt) {
            self.send(MirrorInputCommand::Key {
                code: 0,
                meta: 0,
                down: true,
                text: ch.to_owned(),
            });
            self.pending_text_echo = Some(ch.to_owned());
        } else if let Some(ak) = android_key(key, shift, ctrl) {
            self.send(MirrorInputCommand::Key {
                code: ak.code,
                meta: ak.meta,
                down: true,
                text: String::new(),
            });
        }
    }

    fn handle_key_up(&mut self, event: &KeyUpEvent) {
        if self.app_picker_open {
            return;
        }
        let key = event.keystroke.key.as_str();
        let ctrl = event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
        let shift = event.keystroke.modifiers.shift;
        if printable_key_char(&event.keystroke, ctrl, event.keystroke.modifiers.alt).is_some() {
            // Printed text was committed on key-down and has no hardware key-up.
            return;
        }
        if let Some(ak) = android_key(key, shift, ctrl) {
            self.send(MirrorInputCommand::Key {
                code: ak.code,
                meta: ak.meta,
                down: false,
                text: String::new(),
            });
        }
    }

    fn handle_drag_move(
        &mut self,
        event: &gpui::DragMoveEvent<gpui::ExternalPaths>,
        cx: &mut Context<Self>,
    ) {
        let Some((x, y)) = self.phone_point(event.event.position) else {
            if let Some(drag) = self.active_drag.take() {
                self.send(MirrorInputCommand::Drag {
                    session_id: drag.session_id,
                    action: DragAction::Leave,
                    x: drag.last_x,
                    y: drag.last_y,
                    files: Vec::new(),
                    text: None,
                });
            }
            return;
        };
        if let Some(drag) = self.active_drag.as_mut() {
            drag.last_x = x;
            drag.last_y = y;
            let session_id = drag.session_id;
            self.send(MirrorInputCommand::Drag {
                session_id,
                action: DragAction::Move,
                x,
                y,
                files: Vec::new(),
                text: None,
            });
        } else {
            let expanded = mc_daemon::native_send::expand_send_paths(event.drag(cx).paths());
            let entries: Vec<DragFileEntry> = expanded
                .into_iter()
                .filter_map(|p| {
                    let size = std::fs::metadata(&p).ok()?.len();
                    let name = p.file_name()?.to_string_lossy().into_owned();
                    Some(DragFileEntry {
                        path: p.to_string_lossy().into_owned(),
                        name,
                        size,
                    })
                })
                .collect();
            if entries.is_empty() {
                return;
            }
            let session_id = NEXT_DRAG_SESSION_ID.fetch_add(1, Ordering::Relaxed);
            self.send(MirrorInputCommand::Drag {
                session_id,
                action: DragAction::Start,
                x,
                y,
                files: entries.clone(),
                text: None,
            });
            self.send(MirrorInputCommand::Drag {
                session_id,
                action: DragAction::Enter,
                x,
                y,
                files: entries.clone(),
                text: None,
            });
            self.active_drag = Some(ActiveDragIn {
                session_id,
                files: entries,
                last_x: x,
                last_y: y,
            });
        }
    }

    fn handle_drop(&mut self, paths: &gpui::ExternalPaths, cx: &mut Context<Self>) {
        let drag = self.active_drag.take();
        let (session_id, x, y, files) = if let Some(d) = drag {
            (d.session_id, d.last_x, d.last_y, d.files)
        } else {
            let expanded = mc_daemon::native_send::expand_send_paths(paths.paths());
            let entries: Vec<DragFileEntry> = expanded
                .into_iter()
                .filter_map(|p| {
                    let size = std::fs::metadata(&p).ok()?.len();
                    let name = p.file_name()?.to_string_lossy().into_owned();
                    Some(DragFileEntry {
                        path: p.to_string_lossy().into_owned(),
                        name,
                        size,
                    })
                })
                .collect();
            if entries.is_empty() {
                return;
            }
            let sid = NEXT_DRAG_SESSION_ID.fetch_add(1, Ordering::Relaxed);
            let cx_pt = (self.video.width / 2) as i32;
            let cy_pt = (self.video.height / 2) as i32;
            self.send(MirrorInputCommand::Drag {
                session_id: sid,
                action: DragAction::Start,
                x: cx_pt,
                y: cy_pt,
                files: entries.clone(),
                text: None,
            });
            (sid, cx_pt, cy_pt, entries)
        };
        self.send(MirrorInputCommand::Drag {
            session_id,
            action: DragAction::Drop,
            x,
            y,
            files,
            text: None,
        });
        cx.notify();
    }
}

impl EntityInputHandler for MirrorView {
    fn text_for_range(
        &mut self,
        _range: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        *actual_range = Some(0..0);
        Some(String::new())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.ime_marked
            .as_ref()
            .map(|s| 0..s.encode_utf16().count())
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.ime_marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.ime_marked = None;
        let clean: String = new_text.chars().filter(|ch| !ch.is_control()).collect();
        if clean.is_empty() {
            return;
        }
        // WM_CHAR repeats the character that WM_KEYDOWN's `key_char` already
        // committed. Consume only that exact echo; IME commits arrive here
        // directly and are forwarded as text.
        if self
            .pending_text_echo
            .take()
            .is_some_and(|echo| echo == clean)
        {
            return;
        }
        if !self.app_picker_open {
            self.send(MirrorInputCommand::Key {
                code: 0,
                meta: 0,
                down: true,
                text: clean,
            });
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.pending_text_echo = None;
        self.ime_marked = (!new_text.is_empty()).then(|| new_text.to_owned());
    }

    fn bounds_for_range(
        &mut self,
        _range: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(bounds)
    }

    fn character_index_for_point(
        &mut self,
        _point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(0)
    }
}

/// Printable text carried by a GPUI keystroke, matching the macOS
/// `NSTextInputClient` path that commits text rather than a hardware keycode.
fn printable_key_char(keystroke: &gpui::Keystroke, ctrl: bool, alt: bool) -> Option<&str> {
    if ctrl || alt {
        return None;
    }
    let ch = keystroke.key_char.as_deref()?;
    (!ch.is_empty() && !ch.chars().all(char::is_control)).then_some(ch)
}

const fn scale_label(scale: AppDisplayScale) -> &'static str {
    match scale {
        AppDisplayScale::Native => "省电 2×",
        AppDisplayScale::Tablet => "均衡 3×",
        AppDisplayScale::Compact => "高清 3.6×",
        AppDisplayScale::HighRes => "超紧凑 4×",
    }
}

fn tool_btn(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let bg: u32 = if active { 0xFF0078D4 } else { 0xFF282828 };
    let hover: u32 = if active { 0xFF1A86D9 } else { 0xFF383838 };
    let id = id.into();
    let debug_id = id.clone();
    div()
        .id(id)
        .debug_selector(move || debug_id.into())
        .px(px(8.))
        .h(px(24.))
        .rounded(px(4.))
        .bg(rgba(bg.rotate_left(8)))
        .hover(move |s| s.bg(rgba(hover.rotate_left(8))))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_size(px(11.5))
        .text_color(rgba(0xFFFFFFFF))
        .on_click(on_click)
        .child(label.into())
        .into_any_element()
}

/// One equal-width control inside the bottom dock, modelled after the macOS
/// client's glass `.fillEqually` toolbar: a 32px pill in a 38px rounded tray.
fn dock_btn(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    // GPUI colours are 0xRRGGBBAA. Keep this dock low-saturation and close to
    // macOS graphite glass: barely-there neutral pills, white-on-hover, and a
    // restrained blue tint (not a saturated fill) only for a toggled-on control.
    const REST: u32 = 0xFFFFFF0A;
    const HOVER: u32 = 0xFFFFFF1F;
    const ACTIVE: u32 = 0x5B8DEF2E;
    const ACTIVE_HOVER: u32 = 0x5B8DEF47;
    let (bg, hover) = if active {
        (ACTIVE, ACTIVE_HOVER)
    } else {
        (REST, HOVER)
    };
    let label_colour = if active {
        0xE3EEFFFF_u32
    } else {
        0xF3F4F6FF_u32
    };
    let id = id.into();
    let debug_id = id.clone();
    div()
        .id(id)
        .debug_selector(move || debug_id.into())
        .flex_1()
        .min_w(px(0.))
        .h(px(32.))
        .rounded(px(16.))
        .bg(rgba(bg))
        .hover(move |s| s.bg(rgba(hover)))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_size(px(12.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgba(label_colour))
        .on_click(on_click)
        .child(label.into())
        .into_any_element()
}

impl Render for MirrorView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        self.fold_events();
        self.maybe_fit_phone_orientation(_window, cx);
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
        let decoder_fit = Rc::clone(&self.decoder_fit);
        let painted = Rc::clone(&self.painted);
        let painted_seq = Rc::clone(&self.painted_seq);
        let link = self.link.clone();
        let is_app_window = self.config.is_app_window;
        let prev_size = fitted_for.get();
        let resize_flag = Rc::new(Cell::new(false));
        let resize_flag_prepaint = Rc::clone(&resize_flag);

        let picture = canvas(
            move |bounds, window, _cx| {
                let view_w = f32::from(bounds.size.width);
                let view_h = f32::from(bounds.size.height);
                fit_cell.set(fit_rect(view_w, view_h, video.width, video.height));
                canvas_cell.set(Some(bounds));
                let logical_w = view_w.max(1.0) as u32;
                let logical_h = view_h.max(1.0) as u32;
                // Decode for the real device-pixel target, not logical DIPs.
                // At 175% scaling a 403-DIP canvas is ~705 physical pixels;
                // fitting 540px there forces visible upscaling and blur.
                let scale = window.scale_factor();
                let physical_w = (view_w * scale).round().max(1.0) as u32;
                let physical_h = (view_h * scale).round().max(1.0) as u32;
                if decoder_fit.get().width != physical_w || decoder_fit.get().height != physical_h {
                    decoder_fit.set(size(physical_w, physical_h));
                    (link.resize)(size(physical_w, physical_h));
                }
                if fitted_for.get().width != logical_w || fitted_for.get().height != logical_h {
                    fitted_for.set(size(logical_w, logical_h));
                    if is_app_window && prev_size.width > 0 {
                        resize_flag_prepaint.set(true);
                    }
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
                let _ = window.paint_image(
                    target,
                    target,
                    Corners::default(),
                    Arc::clone(&frame.image),
                    0,
                    false,
                );
                painted_seq.set(frame.seq);
                super::diag::record_paint(frame.seq);
                if let Some(previous) = painted.replace(Some(frame.image)) {
                    let _ = window.drop_image(previous);
                }
            },
        );
        if is_app_window {
            let cur = self.fitted_for.get();
            if cur.width > 0
                && cur != self.last_app_resize.get()
                && self.pending_app_resize_at.is_none()
            {
                if self.last_app_resize.get().width == 0 {
                    self.last_app_resize.set(cur);
                } else {
                    self.pending_app_resize_at = Some(Instant::now() + Duration::from_millis(280));
                }
            }
        }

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
                        .text_color(rgba(0xFFFFFFFF))
                        .child(title),
                );
            if let Some(detail) = phase.detail() {
                column = column.child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(20.))
                        .text_color(rgba(0xC8C8C8FF))
                        .text_center()
                        .max_w(px(360.))
                        .child(detail),
                );
            }
            if let Phase::Stopped(reason) = &phase
                && super::decoder::is_hevc_missing_error(reason)
            {
                column = column.child(div().pt(px(8.)).child(tool_btn(
                    "mirror-overlay-install-hevc",
                    "前往 Microsoft Store 安装 HEVC 扩展（OEM）",
                    true,
                    cx.listener(|_, _, _, _| {
                        super::decoder::open_hevc_extension_store();
                    }),
                )));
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

        let hevc_bar: Option<gpui::AnyElement> =
            (!self.config.hevc_available && !self.hevc_warning_dismissed).then(|| {
                div()
                    .debug_selector(|| "mirror-hevc-warning".into())
                    .w_full()
                    .px(px(10.))
                    .py(px(6.))
                    .bg(rgba(0x362814FF))
                    .border_b_1()
                    .border_color(rgba(0x664B20FF))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(px(12.))
                            .text_color(rgba(0xFFE2A8FF))
                            .child(
                                "未检测到 Windows HEVC 视频扩展，手机输出 HEVC 画面时将无法解码",
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(4.))
                            .child(tool_btn(
                                "mirror-install-hevc",
                                "前往商店安装",
                                true,
                                cx.listener(|_, _, _, _| {
                                    super::decoder::open_hevc_extension_store();
                                }),
                            ))
                            .child(tool_btn(
                                "mirror-dismiss-hevc",
                                "忽略",
                                false,
                                cx.listener(|this, _, _, cx| {
                                    this.hevc_warning_dismissed = true;
                                    cx.notify();
                                }),
                            )),
                    )
                    .into_any_element()
            });

        // Trust / Windows Hello unlock bar shown when the phone reports keyguard locked.
        let trust_bar: Option<gpui::AnyElement> = self.trust.locked.then(|| {
            let label = if self.trust.authenticating {
                "正在验证 Windows Hello…".to_owned()
            } else if !self.trust.message.is_empty() {
                self.trust.message.clone()
            } else {
                "手机当前处于锁屏状态".to_owned()
            };
            let bound = self.trust.bound;
            div()
                .w_full()
                .px(px(10.))
                .py(px(6.))
                .bg(rgba(0x2B2418FF))
                .border_b_1()
                .border_color(rgba(0x524222FF))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgba(0xFFE5A3FF))
                        .child(label),
                )
                .child(tool_btn(
                    "mirror-trust-action",
                    if bound {
                        "Windows Hello 解锁"
                    } else {
                        "绑定跨端解锁"
                    },
                    true,
                    cx.listener(move |this, _, _, cx| {
                        if bound {
                            this.send(MirrorInputCommand::TrustUnlock { unlock_ui: true });
                        } else {
                            this.send(MirrorInputCommand::TrustBind { unlock_ui: true });
                        }
                        this.trust.authenticating = true;
                        cx.notify();
                    }),
                ))
                .into_any_element()
        });

        // Recent Apps / Package Name launcher panel overlay.
        let app_picker_overlay: Option<gpui::AnyElement> = self.app_picker_open.then(|| {
            let mut items: Vec<gpui::AnyElement> = Vec::new();
            items.push(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgba(0xFFFFFFFF))
                            .child("打开手机独立应用窗口"),
                    )
                    .child(tool_btn(
                        "picker-close",
                        "关闭",
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.app_picker_open = false;
                            cx.notify();
                        }),
                    ))
                    .into_any_element(),
            );
            items.push(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_1().child(self.package_input.clone()))
                    .child(tool_btn(
                        "picker-open-pkg",
                        "打开",
                        true,
                        cx.listener(|this, _, _, cx| {
                            let pkg = this.package_input.read(cx).text().trim().to_owned();
                            if !pkg.is_empty() {
                                this.launch_subscreen(pkg.clone(), pkg, cx);
                            }
                        }),
                    ))
                    .child(tool_btn(
                        "picker-relay",
                        "应用接力",
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.launch_subscreen(String::new(), String::new(), cx);
                        }),
                    ))
                    .into_any_element(),
            );
            if self.recent_loading {
                items.push(
                    div()
                        .text_size(px(12.))
                        .text_color(rgba(0xAAAAAAFF))
                        .child("正在拉取手机最近应用…")
                        .into_any_element(),
                );
            } else if let Ok(guard) = self.recent_apps.lock()
                && let Some(result) = guard.as_ref()
            {
                match result {
                    Ok(apps) if !apps.is_empty() => {
                        let buttons: Vec<gpui::AnyElement> = apps
                            .iter()
                            .take(12)
                            .enumerate()
                            .map(|(idx, app)| {
                                let pkg = app.package.clone();
                                let label = if app.name.is_empty() {
                                    app.package.clone()
                                } else {
                                    app.name.clone()
                                };
                                let btn_label = label.clone();
                                tool_btn(
                                    SharedString::from(format!("recent-app-{idx}")),
                                    btn_label,
                                    false,
                                    cx.listener(move |this, _, _, cx| {
                                        this.launch_subscreen(pkg.clone(), label.clone(), cx);
                                    }),
                                )
                            })
                            .collect();
                        items.push(
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .gap(px(6.))
                                .children(buttons)
                                .into_any_element(),
                        );
                    }
                    Ok(_) => {
                        items.push(
                            div()
                                .text_size(px(12.))
                                .text_color(rgba(0xAAAAAAFF))
                                .child("未拉取到最近应用，请直接输入包名或点「应用接力」")
                                .into_any_element(),
                        );
                    }
                    Err(err) => {
                        items.push(
                            div()
                                .text_size(px(12.))
                                .text_color(rgba(0xFF99A4FF))
                                .child(format!("拉取最近应用失败：{err}"))
                                .into_any_element(),
                        );
                    }
                }
            }
            div()
                .absolute()
                .top(px(8.))
                .left(px(12.))
                .right(px(12.))
                .p(px(12.))
                .rounded(px(8.))
                .bg(rgba(0x222222F2))
                .border_1()
                .border_color(rgba(0x404040FF))
                .flex()
                .flex_col()
                .gap(px(8.))
                .children(items)
                .into_any_element()
        });

        // macOS-style bottom dock. There is no top toolbar: Android navigation,
        // local audio, density and pin controls all live in one glass tray
        // anchored to the bottom edge. The primary screen keeps Back/Home/
        // Recents; standalone app windows use the macOS app-window set (Back,
        // density, audio, pin, optional show-main).
        let mut dock_items: Vec<gpui::AnyElement> = Vec::new();
        dock_items.push(dock_btn(
            "mirror-nav-back",
            "◁ 返回",
            false,
            cx.listener(|this, _, _, _| this.send_nav_button(CommandType::Back)),
        ));
        if !self.config.is_app_window {
            dock_items.push(dock_btn(
                "mirror-nav-home",
                "○ 主页",
                false,
                cx.listener(|this, _, _, _| this.send_nav_button(CommandType::Home)),
            ));
            dock_items.push(dock_btn(
                "mirror-nav-menu",
                "□ 多任务",
                false,
                cx.listener(|this, _, _, _| this.send_nav_button(CommandType::Menu)),
            ));
        }
        if self.config.is_app_window {
            let next_scale = match self.config.display_scale {
                AppDisplayScale::Native => AppDisplayScale::Tablet,
                AppDisplayScale::Tablet => AppDisplayScale::Compact,
                AppDisplayScale::Compact => AppDisplayScale::HighRes,
                AppDisplayScale::HighRes => AppDisplayScale::Native,
            };
            dock_items.push(dock_btn(
                "mirror-density",
                format!("密度 {}", scale_label(self.config.display_scale)),
                false,
                cx.listener(move |this, _, _, cx| this.apply_display_scale(next_scale, cx)),
            ));
        }
        let vol_label = if self.volume <= 0.01 {
            "已静音".to_owned()
        } else {
            format!(
                "音量 {}%",
                crate::settings::mirror_volume_percent(self.volume)
            )
        };
        dock_items.push(dock_btn(
            "mirror-vol-toggle",
            vol_label,
            false,
            cx.listener(|this, _, _, cx| this.cycle_volume(cx)),
        ));
        dock_items.push(dock_btn(
            "mirror-mute-btn",
            if self.volume > 0.01 {
                "静音"
            } else {
                "开声"
            },
            false,
            cx.listener(|this, _, _, cx| this.toggle_mute(cx)),
        ));
        if self.config.is_app_window
            && let Some(show_main) = self.config.on_show_main.clone()
        {
            dock_items.push(dock_btn(
                "mirror-show-main",
                "查看投屏",
                false,
                cx.listener(move |_this, _, _, _cx| show_main()),
            ));
        }
        dock_items.push(dock_btn(
            "mirror-pin",
            if self.pinned { "已置顶" } else { "置顶" },
            self.pinned,
            cx.listener(|this, _, _, cx| this.toggle_pin(cx)),
        ));

        let dock_bar = div()
            .debug_selector(|| "mirror-dock".into())
            .w_full()
            .h(px(MIRROR_CHROME_H))
            .flex_shrink_0()
            .px(px(10.))
            .flex()
            .items_center()
            .child(
                div()
                    .debug_selector(|| "mirror-nav-bar".into())
                    .w_full()
                    .h(px(38.))
                    .rounded(px(19.))
                    .bg(rgba(0x2B2D31F2))
                    .border_1()
                    .border_color(rgba(0xFFFFFF1F))
                    .px(px(10.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .children(dock_items),
            );

        let drag_out_bar: Option<gpui::AnyElement> = self.drag_out_file.as_ref().map(|item| {
            let path = item.saved_path.clone();
            let fallback = self.config.inbox_dir.clone();
            let name = item.filename.clone();
            div()
                .w_full()
                .px(px(10.))
                .py(px(5.))
                .bg(rgba(0x1E2A1EFF))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgba(0xC6F6C6FF))
                        .text_ellipsis()
                        .child(format!("已接收拖出文件：{name}")),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(4.))
                        .child(tool_btn(
                            "drag-out-reveal",
                            "定位文件",
                            true,
                            cx.listener(move |_, _, _, _| {
                                crate::tray::reveal_in_explorer(&path, &fallback);
                            }),
                        ))
                        .child(tool_btn(
                            "drag-out-dismiss",
                            "关闭",
                            false,
                            cx.listener(|this, _, _, cx| {
                                this.drag_out_file = None;
                                cx.notify();
                            }),
                        )),
                )
                .into_any_element()
        });

        let notice_bar: Option<gpui::AnyElement> = self.notice.as_ref().map(|(msg, _)| {
            div()
                .w_full()
                .px(px(10.))
                .py(px(4.))
                .bg(rgba(0x1F2630FF))
                .text_size(px(11.5))
                .text_color(rgba(0xB8DCFFFF))
                .child(msg.clone())
                .into_any_element()
        });

        let screen_area = div()
            .id("mirror-screen")
            .relative()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    this.cancel_scroll_gesture();
                    this.cancel_trackpad_scroll();
                    this.cancel_trackpad_pinch();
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
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _event: &gpui::MouseDownEvent, _window, _cx| {
                    this.send_nav_button(CommandType::Back);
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
                    // Mouse wheel lines use the shared bounded swipe helper;
                    // precision-touchpad pixels are a continuous native stream
                    // and are forwarded immediately as live Move events, like
                    // the macOS trackpad branch.
                    match event.delta {
                        ScrollDelta::Lines(delta) => {
                            if event.modifiers.control && delta.y.abs() > 0.05 {
                                this.send_pinch_gesture(x, y, delta.y > 0.0);
                                return;
                            }
                            if !this.pressed {
                                this.queue_wheel_scroll(x, y, delta.x, delta.y);
                            }
                        }
                        ScrollDelta::Pixels(delta) => {
                            let dx = f32::from(delta.x);
                            let dy = f32::from(delta.y);
                            if event.modifiers.control && dy.abs() > 0.05 {
                                this.send_pinch_gesture(x, y, dy > 0.0);
                                return;
                            }
                            let Some(bounds) = this.canvas.get() else {
                                return;
                            };
                            this.handle_trackpad_scroll(
                                x,
                                y,
                                dx,
                                dy,
                                event.touch_phase,
                                f32::from(bounds.size.width),
                            );
                        }
                    }
                }),
            )
            .on_pinch(cx.listener(|this, event: &gpui::PinchEvent, _window, _cx| {
                this.handle_trackpad_pinch(event);
            }))
            .on_drag_move(cx.listener(
                |this, event: &gpui::DragMoveEvent<gpui::ExternalPaths>, _window, cx| {
                    this.handle_drag_move(event, cx);
                },
            ))
            .on_drop(
                cx.listener(|this, paths: &gpui::ExternalPaths, _window, cx| {
                    this.handle_drop(paths, cx);
                }),
            )
            .child(picture.w_full().h_full())
            .children(overlay)
            .children(app_picker_overlay);

        let ime_focus = self.focus_handle.clone();
        let ime_view = cx.entity();
        let ime_sink = canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                window.handle_input(
                    &ime_focus,
                    gpui::ElementInputHandler::new(bounds, ime_view.clone()),
                    cx,
                );
            },
        )
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .size_full();

        div()
            .id("mirror-root")
            .track_focus(&self.focus_handle)
            .key_context("Mirror")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgba(0x101010FF))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                this.handle_key_down(event, cx);
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, _window, _cx| {
                this.handle_key_up(event);
            }))
            .child(ime_sink)
            .children(hevc_bar)
            .children(trust_bar)
            .children(notice_bar)
            .children(drag_out_bar)
            .child(screen_area)
            .child(dock_bar)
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
    use mc_mirror::wire::{CommandType, TouchAction};
    use std::sync::Mutex;

    /// The drawn view with its recording link.
    struct Harness {
        view: Entity<MirrorView>,
        cx: &'static mut VisualTestContext,
        link: MirrorLink,
        sent: Arc<Mutex<Vec<MirrorInputCommand>>>,
        volumes: Arc<Mutex<Vec<f32>>>,
        opened: Arc<Mutex<Vec<String>>>,
        _serial: std::sync::MutexGuard<'static, ()>,
    }

    impl Harness {
        fn new() -> Self {
            Self::with_config(
                MirrorWindowConfig::default(),
                gpui::size(px(420.), px(950.)),
            )
        }

        fn new_standalone_app() -> Self {
            let config = MirrorWindowConfig {
                is_app_window: true,
                display_scale: AppDisplayScale::Compact,
                ..Default::default()
            };
            Self::with_config(
                config,
                gpui::size(px(APP_WINDOW_WIDTH), px(APP_WINDOW_HEIGHT)),
            )
        }

        fn with_config(config: MirrorWindowConfig, window_size: gpui::Size<gpui::Pixels>) -> Self {
            let serial = headless_serial();
            let sent: Arc<Mutex<Vec<MirrorInputCommand>>> = Arc::default();
            let mut link = MirrorLink::detached();
            let recorder = Arc::clone(&sent);
            link.send = Arc::new(move |command: MirrorInputCommand| {
                if let Ok(mut queue) = recorder.lock() {
                    queue.push(command);
                }
            });
            let volumes: Arc<Mutex<Vec<f32>>> = Arc::default();
            let volume_recorder = Arc::clone(&volumes);
            link.set_volume = Arc::new(move |volume: f32| {
                if let Ok(mut queue) = volume_recorder.lock() {
                    queue.push(volume);
                }
            });
            let opened: Arc<Mutex<Vec<String>>> = Arc::default();
            let opened_recorder = Arc::clone(&opened);
            link.open_subscreen = Some(Arc::new(move |package, _viewport, _volume, _fit| {
                if let Ok(mut queue) = opened_recorder.lock() {
                    queue.push(package);
                }
                Err("test opener".to_owned())
            }));
            let mut cx = TestAppContext::single();
            let for_view = link.clone();
            let (view, _) =
                cx.add_window_view(|_window, cx| MirrorView::new_with_config(for_view, config, cx));
            let handle = cx.update(|app| app.windows().into_iter().next().expect("window"));
            let cx = VisualTestContext::from_window(handle, &cx).into_mut();
            cx.simulate_resize(window_size);
            cx.run_until_parked();
            let mut harness = Self {
                view,
                cx,
                link,
                sent,
                volumes,
                opened,
                _serial: serial,
            };
            harness.draw();
            harness
        }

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

        fn launch(&mut self, package: &str, label: &str) {
            let view = self.view.clone();
            let package = package.to_owned();
            let label = label.to_owned();
            self.cx.update(|_, app| {
                view.update(app, |view, cx| {
                    view.launch_subscreen(package, label, cx);
                });
            });
        }

        /// Advances the view's repaint ticker by one interval.
        fn tick(&mut self) {
            self.cx
                .executor()
                .advance_clock(Duration::from_millis(TICK_MS + 1));
            self.cx.run_until_parked();
            self.draw();
        }

        /// Advances the real-time ticker until the queued scroll gesture has
        /// released (and any edge backlog has played). Returns ticks elapsed.
        fn finish_scroll_gesture(&mut self) -> usize {
            let busy = |h: &Self| {
                h.cx.read(|app| {
                    let view = h.view.read(app);
                    view.scroll_gesture.is_some()
                        || view.scroll_pending_lines.0 != 0.0
                        || view.scroll_pending_lines.1 != 0.0
                        || view.scroll_cooldown_ticks > 0
                })
            };
            let mut ticks = 0;
            while busy(self) && ticks < 500 {
                self.tick();
                ticks += 1;
            }
            assert!(!busy(self), "animated scroll gesture did not finish");
            ticks
        }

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
                    codec: "hevc".to_owned(),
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
    fn landscape_rotation_grows_the_window_and_restores_the_portrait_size() {
        // First portrait frame: trim a 420-wide default window to the phone's
        // aspect instead of leaving the 1080/2400 canvas letterboxed sideways.
        let (portrait_w, portrait_h) =
            fitted_mirror_content_size(1080, 2400, 420.0, 950.0, 1920.0, 1040.0, None);
        assert!(portrait_w < 420.0 && portrait_w > 390.0, "{portrait_w}");
        assert!((portrait_h - 950.0).abs() < 1.0, "{portrait_h}");
        assert!(
            (portrait_w / (portrait_h - MIRROR_CHROME_H) - 1080.0 / 2400.0).abs() < 0.002,
            "portrait canvas fills the window width: {portrait_w}x{portrait_h}"
        );

        let (w, h) = fitted_mirror_content_size(2400, 1080, 420.0, 950.0, 1920.0, 1040.0, None);
        assert!(w > h, "landscape window should be wider than tall: {w}x{h}");
        assert!(
            w <= 1920.0 * 0.86 + 1.0,
            "width stays inside the display cap: {w}"
        );
        assert!(h < 950.0, "landscape trades height for width: {h}");
        assert!(
            (w / (h - MIRROR_CHROME_H) - 2400.0 / 1080.0).abs() < 0.02,
            "canvas keeps the phone aspect: {w}x{h}"
        );

        // Rotating back returns to the exact pre-landscape content size.
        let restored = fitted_mirror_content_size(
            1080,
            2400,
            1651.0,
            813.0,
            1920.0,
            1040.0,
            Some((420.0, 950.0)),
        );
        assert_eq!(restored, (420.0, 950.0));
    }

    #[test]
    fn standalone_app_forces_tablet_viewport_after_first_stream() {
        let mut h = Harness::new_standalone_app();
        let canvas =
            h.cx.read(|app| h.view.read(app).canvas_bounds())
                .expect("app canvas laid out");
        assert_eq!(
            (canvas.size.width.as_f32(), canvas.size.height.as_f32()),
            (960.0, 640.0)
        );
        assert!(
            !h.commands()
                .iter()
                .any(|cmd| matches!(cmd, MirrorInputCommand::ResizeApplication { .. })),
            "no viewport is sent before the virtual display is streaming"
        );

        h.streaming();
        let resizes: Vec<_> = h
            .commands()
            .into_iter()
            .filter_map(|cmd| match cmd {
                MirrorInputCommand::ResizeApplication {
                    width,
                    height,
                    density,
                } => Some((width, height, density)),
                _ => None,
            })
            .collect();
        let expected = app_viewport_for_logical_size(960.0, 640.0, AppDisplayScale::Compact);
        assert_eq!(
            resizes,
            vec![(expected.width, expected.height, expected.density)],
            "HyperOS ignores Open density; the first stream forces the saved 180-dpi tablet viewport"
        );
        assert_eq!(
            (expected.width, expected.height, expected.density),
            (3456, 2304, 180)
        );
        assert!(
            h.cx.read(|app| h.view.read(app).initial_app_viewport_synced),
            "initial correction is marked applied"
        );

        // Neither the next repaint nor the debounce ticker duplicates it.
        h.sent.lock().unwrap().clear();
        h.tick();
        assert!(
            !h.commands()
                .iter()
                .any(|cmd| matches!(cmd, MirrorInputCommand::ResizeApplication { .. })),
            "identical viewport is not resent"
        );
    }

    #[test]
    fn mirror_controls_live_in_one_bottom_dock_with_no_top_toolbar() {
        let h = Harness::new();
        assert!(
            h.cx.debug_bounds("mirror-toolbar").is_none(),
            "the old top toolbar must not be rendered"
        );
        let dock = h.cx.debug_bounds("mirror-dock").expect("bottom dock");
        let tray = h.cx.debug_bounds("mirror-nav-bar").expect("bottom tray");
        let canvas =
            h.cx.read(|app| h.view.read(app).canvas_bounds())
                .expect("canvas");
        assert!((f32::from(dock.size.height) - 54.0).abs() < 0.6);
        assert!((f32::from(tray.size.height) - 38.0).abs() < 0.6);
        assert!(
            (f32::from(dock.origin.y) - f32::from(canvas.origin.y + canvas.size.height)).abs()
                < 0.6
        );
        assert!((f32::from(dock.origin.y + dock.size.height) - 950.0).abs() < 0.6);
        for id in [
            "mirror-nav-back",
            "mirror-nav-home",
            "mirror-nav-menu",
            "mirror-vol-toggle",
            "mirror-mute-btn",
            "mirror-pin",
        ] {
            let button =
                h.cx.debug_bounds(id)
                    .unwrap_or_else(|| panic!("missing {id}"));
            assert!(
                f32::from(button.origin.y) >= f32::from(dock.origin.y)
                    && f32::from(button.origin.y + button.size.height)
                        <= f32::from(dock.origin.y + dock.size.height),
                "{id} {button:?} must be inside the bottom dock {dock:?}"
            );
        }
    }

    #[test]
    fn size_changed_events_toggle_auto_landscape_and_keep_the_portrait_size() {
        let mut h = Harness::new();
        h.streaming();
        let view = h.view.clone();
        let orientation = |h: &mut Harness| {
            h.cx.read(|app| {
                let view = view.read(app);
                (view.last_auto_landscape, view.portrait_content_size)
            })
        };
        assert_eq!(orientation(&mut h).0, Some(false));

        *h.link.video_size.lock().unwrap() = size(2400, 1080);
        h.link.events.lock().unwrap().extend([
            MirrorStateEvent::Configured {
                session_id: 1,
                screen_id: 1,
                width: 2400,
                height: 1080,
                mirror_port: 7236,
                is_landscape: true,
            },
            MirrorStateEvent::Streaming {
                width: 2400,
                height: 1080,
                codec: "hevc".to_owned(),
            },
        ]);
        h.draw();
        let (landscape, portrait) = orientation(&mut h);
        assert_eq!(landscape, Some(true));
        assert!(portrait.is_some(), "portrait size is saved before growing");

        *h.link.video_size.lock().unwrap() = size(1080, 2400);
        h.link.events.lock().unwrap().extend([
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
                codec: "hevc".to_owned(),
            },
        ]);
        h.draw();
        let (portrait_again, restore) = orientation(&mut h);
        assert_eq!(portrait_again, Some(false));
        assert!(restore.is_none(), "the saved portrait size was consumed");
    }

    #[test]
    fn overlay_follows_the_session_state() {
        let mut h = Harness::new();
        let phase = |h: &Harness| h.cx.read(|app| h.view.read(app).phase().clone());
        assert_eq!(phase(&h), Phase::Connecting);
        assert!(h.cx.read(|app| h.view.read(app).shows_overlay(false)));

        h.link
            .events
            .lock()
            .unwrap()
            .push(MirrorStateEvent::AwaitingPhoneConfirmation);
        h.draw();
        assert_eq!(phase(&h), Phase::AwaitingPhone);

        h.streaming();
        assert_eq!(
            phase(&h),
            Phase::Streaming {
                width: 1080,
                height: 2400,
                codec: "hevc".to_owned()
            }
        );
        h.push_frame(1);
        h.draw();
        assert!(!h.cx.read(|app| h.view.read(app).shows_overlay(true)));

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
    }

    #[test]
    fn pointer_keyboard_and_navigation_forward_to_phone() {
        let mut h = Harness::new();
        h.streaming();
        let canvas =
            h.cx.read(|app| h.view.read(app).canvas_bounds())
                .expect("canvas laid out");
        assert_eq!(
            (canvas.size.width, canvas.size.height),
            (px(420.), px(896.))
        );
        let centre = canvas.center();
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
        h.cx.simulate_mouse_up(centre, MouseButton::Left, Modifiers::none());

        // Keyboard input: Enter and Escape -> Back.
        h.sent.lock().unwrap().clear();
        h.cx.simulate_event(KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: Modifiers::none(),
                key: "enter".to_owned(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        });
        h.cx.simulate_event(KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: Modifiers::none(),
                key: "escape".to_owned(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        });
        let cmds = h.commands();
        assert!(matches!(
            cmds[0],
            MirrorInputCommand::Key {
                code: 66,
                down: true,
                ..
            }
        ));
        assert_eq!(
            cmds[1],
            MirrorInputCommand::Command {
                command_type: CommandType::Back,
                down: true
            }
        );
        assert_eq!(
            cmds[2],
            MirrorInputCommand::Command {
                command_type: CommandType::Back,
                down: false
            }
        );

        // A wheel tick passes its raw lines to the shared swipe helper and
        // becomes a normal touch drag centred under the cursor. Positive lines
        // move the finger downward. One ordinary 3-line Windows detent travels
        // 72 phone pixels, close to the macOS wheel feel, with no user
        // gain or lines-per-detent conversion. The gesture is paced over real
        // time: initially only Down is sent, then Move samples every 4ms tick,
        // a 24ms hold, and finally Up. Fast enough to feel immediate while
        // every movement is still a separate timestamped Android touch event.
        let assert_swipe = |commands: &[MirrorInputCommand], from_y: i32, to_y: i32| {
            let touches: Vec<_> = commands
                .iter()
                .map(|command| {
                    let MirrorInputCommand::Touch { action, x, y } = command else {
                        panic!("wheel must emit only touch gestures: {command:?}");
                    };
                    (*action, *x, *y)
                })
                .collect();
            assert!(touches.len() >= 5, "gesture has intermediate move samples");
            assert_eq!(touches.first().map(|t| t.0), Some(TouchAction::Down));
            assert_eq!(touches.last().map(|t| t.0), Some(TouchAction::Up));
            assert!(
                touches[1..touches.len() - 1]
                    .iter()
                    .all(|touch| touch.0 == TouchAction::Move)
            );
            assert!(touches.iter().all(|touch| touch.1 == 540));
            assert_eq!(touches.first().map(|t| t.2), Some(from_y));
            assert_eq!(touches.last().map(|t| t.2), Some(to_y));
            let rising = from_y < to_y;
            assert!(touches.windows(2).all(|pair| {
                if rising {
                    pair[0].2 <= pair[1].2
                } else {
                    pair[0].2 >= pair[1].2
                }
            }));
        };
        h.sent.lock().unwrap().clear();
        h.cx.simulate_event(gpui::ScrollEvent {
            position: centre,
            delta: ScrollDelta::Lines(gpui::point(0.0, 2.0)),
            modifiers: Modifiers::none(),
            touch_phase: TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        assert_eq!(
            h.commands(),
            vec![MirrorInputCommand::Touch {
                action: TouchAction::Down,
                x: 540,
                y: 1176
            }],
            "wheel down starts a drag; it does not emit an instant tap"
        );
        let ticks = h.finish_scroll_gesture();
        assert!(
            ticks >= 12,
            "paced drag has distinct moves and a release hold: {ticks} ticks"
        );
        assert_swipe(&h.commands(), 1176, 1224);
        assert!(
            h.commands()
                .iter()
                .filter(|command| matches!(
                    command,
                    MirrorInputCommand::Touch {
                        action: TouchAction::Move,
                        y: 1224,
                        ..
                    }
                ))
                .count()
                >= 3,
            "endpoint is re-sent as stationary Moves to zero the phone's fling velocity"
        );

        // Three lines are one standard Windows detent: 3 × 24 = 72 pixels.
        h.sent.lock().unwrap().clear();
        h.cx.simulate_event(gpui::ScrollEvent {
            position: centre,
            delta: ScrollDelta::Lines(gpui::point(0.0, 3.0)),
            modifiers: Modifiers::none(),
            touch_phase: TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        assert_eq!(
            h.commands().first(),
            Some(&MirrorInputCommand::Touch {
                action: TouchAction::Down,
                x: 540,
                y: 1164
            })
        );
        h.finish_scroll_gesture();
        assert_swipe(&h.commands(), 1164, 1236);

        // Precision touchpad pixel deltas are a continuous native stream and
        // bypass both wheel lines and ticker animation. Each GPUI phase maps
        // immediately to Down/Move/Up with 1080/420 view-to-phone scaling.
        h.sent.lock().unwrap().clear();
        h.cx.simulate_event(gpui::ScrollEvent {
            position: centre,
            delta: ScrollDelta::Pixels(gpui::point(px(0.0), px(12.0))),
            modifiers: Modifiers::none(),
            touch_phase: TouchPhase::Started,
            source: gpui::ScrollSource::Pointer,
        });
        assert_eq!(
            h.commands(),
            vec![
                MirrorInputCommand::Touch {
                    action: TouchAction::Down,
                    x: 540,
                    y: 1200
                },
                MirrorInputCommand::Touch {
                    action: TouchAction::Move,
                    x: 540,
                    y: 1231
                }
            ],
            "trackpad starts dragging and moves on the same event, without waiting for the ticker"
        );
        h.cx.simulate_event(gpui::ScrollEvent {
            position: centre,
            delta: ScrollDelta::Pixels(gpui::point(px(0.0), px(8.0))),
            modifiers: Modifiers::none(),
            touch_phase: TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        h.cx.simulate_event(gpui::ScrollEvent {
            position: centre,
            delta: ScrollDelta::Pixels(gpui::point(px(0.0), px(0.0))),
            modifiers: Modifiers::none(),
            touch_phase: TouchPhase::Ended,
            source: gpui::ScrollSource::Pointer,
        });
        assert_eq!(
            h.commands(),
            vec![
                MirrorInputCommand::Touch {
                    action: TouchAction::Down,
                    x: 540,
                    y: 1200
                },
                MirrorInputCommand::Touch {
                    action: TouchAction::Move,
                    x: 540,
                    y: 1231
                },
                MirrorInputCommand::Touch {
                    action: TouchAction::Move,
                    x: 540,
                    y: 1251
                },
                MirrorInputCommand::Touch {
                    action: TouchAction::Up,
                    x: 540,
                    y: 1251
                }
            ]
        );
        assert!(h.cx.read(|app| h.view.read(app).trackpad_scroll.is_none()));
    }

    #[test]
    fn printable_keys_and_ime_commits_reach_phone_once() {
        let mut h = Harness::new();
        h.streaming();
        let view = h.view.clone();
        let focus = h.cx.read(|app| h.view.read(app).focus_handle.clone());
        h.cx.update(|window, app| window.focus(&focus, app));

        // Printable letters are committed as text (Android keycode 0), like
        // macOS NSTextInputClient.insertText, not as an empty hardware key.
        h.cx.simulate_event(KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: Modifiers::none(),
                key: "a".to_owned(),
                key_char: Some("a".to_owned()),
            },
            is_held: false,
            prefer_character_input: false,
        });
        assert_eq!(
            h.commands(),
            vec![MirrorInputCommand::Key {
                code: 0,
                meta: 0,
                down: true,
                text: "a".to_owned()
            }]
        );
        // The Windows WM_CHAR echo duplicates the key-down character unless
        // consumed here.
        h.cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.replace_text_in_range(None, "a", window, cx);
            });
        });
        assert_eq!(h.commands().len(), 1, "the character is committed once");

        // A pure WM_CHAR (e.g. Chinese IME commit) does not go through
        // key_char and must still be forwarded as text.
        h.cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.replace_text_in_range(None, "你", window, cx);
            });
        });
        assert_eq!(
            h.commands().last(),
            Some(&MirrorInputCommand::Key {
                code: 0,
                meta: 0,
                down: true,
                text: "你".to_owned()
            })
        );
        // A hardware key-up for printed text must not emit an unmatched key-up.
        h.sent.lock().unwrap().clear();
        h.cx.simulate_event(KeyUpEvent {
            keystroke: gpui::Keystroke {
                modifiers: Modifiers::none(),
                key: "a".to_owned(),
                key_char: Some("a".to_owned()),
            },
        });
        assert!(h.commands().is_empty());
    }

    #[test]
    fn rapid_wheel_notches_extend_one_smooth_drag_without_repeated_taps() {
        let mut h = Harness::new();
        h.streaming();
        let centre =
            h.cx.read(|app| h.view.read(app).canvas_bounds())
                .expect("canvas laid out")
                .center();
        h.sent.lock().unwrap().clear();
        for _ in 0..3 {
            h.cx.simulate_event(gpui::ScrollEvent {
                position: centre,
                delta: ScrollDelta::Lines(gpui::point(0.0, 2.0)),
                modifiers: Modifiers::none(),
                touch_phase: TouchPhase::Moved,
                source: gpui::ScrollSource::Pointer,
            });
        }
        let touches: Vec<_> = h
            .commands()
            .into_iter()
            .map(|command| match command {
                MirrorInputCommand::Touch { action, x, y } => (action, x, y),
                other => panic!("unexpected non-touch scroll command: {other:?}"),
            })
            .collect();
        assert_eq!(
            touches,
            vec![(TouchAction::Down, 540, 1176)],
            "rapid notches extend the pending path without another Down"
        );
        let ticks = h.finish_scroll_gesture();
        assert!(
            ticks >= 22,
            "three notches remain paced over separate ticks"
        );
        let touches: Vec<_> = h
            .commands()
            .into_iter()
            .filter_map(|command| match command {
                MirrorInputCommand::Touch { action, x, y } => Some((action, x, y)),
                _ => None,
            })
            .collect();
        assert!(touches.iter().all(|touch| touch.1 == 540));
        assert_eq!(
            touches.iter().filter(|t| t.0 == TouchAction::Down).count(),
            1,
            "the whole burst is one finger-down gesture, not three taps"
        );
        assert_eq!(touches.iter().filter(|t| t.0 == TouchAction::Up).count(), 1);
        assert_eq!(
            touches.first().map(|t| (t.0, t.2)),
            Some((TouchAction::Down, 1176))
        );
        assert_eq!(
            touches.last().map(|t| (t.0, t.2)),
            Some((TouchAction::Up, 1320))
        );
        assert!(touches.iter().filter(|t| t.0 == TouchAction::Move).count() >= 18);
        assert!(touches.windows(2).all(|pair| pair[0].2 <= pair[1].2));
    }

    #[test]
    fn native_trackpad_pinch_sends_continuous_two_finger_transform() {
        let mut h = Harness::new();
        h.streaming();
        let centre =
            h.cx.read(|app| h.view.read(app).canvas_bounds())
                .expect("canvas laid out")
                .center();
        let frames = |h: &Harness| -> Vec<ProtoFinger> {
            h.commands()
                .into_iter()
                .filter_map(|command| match command {
                    MirrorInputCommand::TouchFrame(frame) => Some(frame),
                    _ => None,
                })
                .collect()
        };
        let span = |frame: &ProtoFinger| -> i64 {
            let first = frame.coords[0];
            let second = frame.coords[1];
            i64::from((first.x - second.x).abs()) + i64::from((first.y - second.y).abs())
        };
        h.sent.lock().unwrap().clear();
        h.cx.simulate_event(gpui::PinchEvent {
            position: centre,
            delta: 0.0,
            modifiers: Modifiers::none(),
            phase: TouchPhase::Started,
        });
        let started = frames(&h);
        assert_eq!(started.len(), 2);
        assert_eq!(started[0].action, TouchAction::Down as u32);
        assert_eq!(started[0].coords.len(), 1);
        assert_eq!(started[0].pointer_count, 1);
        assert_eq!(started[1].action, 5 | (1 << 8));
        assert_eq!(started[1].coords.len(), 2);
        assert_eq!(started[1].pointer_count, 2);
        let rest_span = span(&started[1]);
        assert!(rest_span > 400, "macOS-style wide initial pinch span");

        h.sent.lock().unwrap().clear();
        h.cx.simulate_event(gpui::PinchEvent {
            position: centre,
            delta: 0.1,
            modifiers: Modifiers::none(),
            phase: TouchPhase::Moved,
        });
        let zoom_in = frames(&h);
        assert_eq!(zoom_in.len(), 1);
        assert_eq!(zoom_in[0].action, TouchAction::Move as u32);
        assert_eq!(zoom_in[0].coords.len(), 2);
        assert!(
            span(&zoom_in[0]) > rest_span,
            "positive delta spreads fingers"
        );

        h.sent.lock().unwrap().clear();
        h.cx.simulate_event(gpui::PinchEvent {
            position: centre,
            delta: 0.0,
            modifiers: Modifiers::none(),
            phase: TouchPhase::Ended,
        });
        let ended = frames(&h);
        assert_eq!(ended.len(), 2);
        assert_eq!(ended[0].action, 6 | (1 << 8));
        assert_eq!(ended[0].coords.len(), 2);
        assert_eq!(ended[1].action, TouchAction::Up as u32);
        assert_eq!(ended[1].coords.len(), 1);
        assert!(h.cx.read(|app| h.view.read(app).trackpad_pinch.is_none()));

        // A separate gesture can pinch inward: the span shrinks below rest.
        h.sent.lock().unwrap().clear();
        h.cx.simulate_event(gpui::PinchEvent {
            position: centre,
            delta: 0.0,
            modifiers: Modifiers::none(),
            phase: TouchPhase::Started,
        });
        h.sent.lock().unwrap().clear();
        h.cx.simulate_event(gpui::PinchEvent {
            position: centre,
            delta: -0.2,
            modifiers: Modifiers::none(),
            phase: TouchPhase::Moved,
        });
        let zoom_out = frames(&h);
        assert_eq!(zoom_out.len(), 1);
        assert!(
            span(&zoom_out[0]) < rest_span,
            "negative delta closes fingers"
        );
    }

    #[test]
    fn mirror_audio_defaults_audible_and_settings_volume_applies_live() {
        let mut h = Harness::new();
        let view = h.view.clone();
        let volume = |h: &mut Harness| h.cx.read(|app| view.read(app).volume);
        let applied = |h: &Harness| h.volumes.lock().map(|q| q.clone()).unwrap_or_default();

        // A fresh window starts at full local volume instead of the old mute.
        assert_eq!(volume(&mut h).to_bits(), 1.0_f32.to_bits());
        assert!(applied(&h).is_empty());

        // Typing a Settings percentage updates the already-open window's
        // audio worker; no reopen is needed to hear the change.
        h.cx.update(|_, app| {
            view.update(app, |view, _| {
                view.config
                    .default_volume
                    .store(0.55_f32.to_bits(), Ordering::Relaxed);
            });
        });
        h.cx.executor()
            .advance_clock(Duration::from_millis(TICK_MS + 1));
        h.cx.run_until_parked();
        h.draw();
        assert_eq!(volume(&mut h).to_bits(), 0.55_f32.to_bits());
        let volumes = applied(&h);
        assert!(
            volumes
                .last()
                .is_some_and(|value| value.to_bits() == 0.55_f32.to_bits()),
            "audio worker volumes: {volumes:?}"
        );

        // An explicit 0% choice through Settings really mutes the live worker.
        h.cx.update(|_, app| {
            view.update(app, |view, _| {
                view.config.default_volume.store(0, Ordering::Relaxed);
            });
        });
        h.cx.executor()
            .advance_clock(Duration::from_millis(TICK_MS + 1));
        h.cx.run_until_parked();
        h.draw();
        assert!(volume(&mut h) <= 0.000_1);
        assert!(applied(&h).last().is_some_and(|value| *value <= 0.000_1));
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
        h.cx.simulate_resize(gpui::size(px(300.), px(670.)));
        h.draw();
        h.draw();
        // The headless window is at 2x scale: the decoder receives the real
        // 600×1232 device-pixel canvas, not the 300×616 logical box.
        assert_eq!(*sizes.lock().unwrap(), vec![gpui::size(600, 1232)]);
    }

    #[test]
    fn app_and_relay_launch_wait_for_streaming_and_unlock() {
        let mut h = Harness::new();

        // The user picked QQ while the primary was still connecting. Opening
        // it now would request an app display before the main display exists.
        h.launch("com.tencent.mobileqq", "QQ");
        h.tick();
        assert!(
            h.opened.lock().unwrap().is_empty(),
            "must not request a subscreen before the primary is streaming"
        );

        h.streaming();
        h.tick();
        assert_eq!(
            *h.opened.lock().unwrap(),
            vec!["com.tencent.mobileqq".to_owned()],
            "the queued QQ launch runs once the primary is streaming and unlocked"
        );

        // App relay is the empty-package action. A locked phone must receive
        // the unlock flow first; switching tasks on the keyguard would move
        // the lock screen to the new window.
        h.link
            .events
            .lock()
            .unwrap()
            .push(MirrorStateEvent::TrustStatus {
                locked: true,
                bound: true,
                enable_status: 1,
                authenticating: false,
                message: "手机已锁屏".to_owned(),
            });
        h.draw();
        h.launch("", "");
        h.tick();
        assert_eq!(
            h.opened.lock().unwrap().len(),
            1,
            "relay must stay queued while the phone is locked"
        );

        h.link
            .events
            .lock()
            .unwrap()
            .push(MirrorStateEvent::TrustStatus {
                locked: false,
                bound: true,
                enable_status: 1,
                authenticating: false,
                message: String::new(),
            });
        h.draw();
        h.tick();
        assert_eq!(
            *h.opened.lock().unwrap(),
            vec!["com.tencent.mobileqq".to_owned(), String::new()],
            "relay opens after the phone unlocks"
        );
    }
}
