//! The mirror session: `mc_daemon::native_mirror` wired to the decoder
//! and to the view.
//!
//! Three threads meet here. The control channel (`mcl-mirror`) and the WFD
//! RTSP client call back with state and access units; the decoder thread turns
//! access units into BGRA frames; the UI thread reads whatever is latest.
//! Everything crosses through [`MirrorLink`] — a send closure and a few
//! shared slots — so the view never touches the controller, and a headless
//! test can drive the view with a recording closure instead of a phone.

pub mod decoder;
pub mod view;

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use gpui::{RenderImage, Size, size};
use image::{Frame as ImageFrame, RgbaImage};
use mc_daemon::native_mirror::{
    MirrorController, MirrorInputCommand, MirrorOptions, MirrorStateEvent,
};
use mc_mirror::ts_demux::VideoAccessUnit;

/// A decoded picture ready for the sprite atlas, with its sequence number
/// so the view can tell a new frame from the one it painted.
#[derive(Clone)]
pub struct Painted {
    /// Sequence number assigned by the decoder.
    pub seq: u64,
    /// The picture.
    pub image: Arc<RenderImage>,
}

/// The latest decoded picture as the sprite atlas wants it.
pub type FrameSlot = Arc<Mutex<Option<Painted>>>;

/// What the view needs from a session: a way to send input and the slots to
/// read state and pictures from. Cheap to clone; the session outlives none of
/// its clones' needs once dropped (see [`MirrorSession`]).
#[derive(Clone)]
pub struct MirrorLink {
    /// Queues an input command for the phone.
    pub send: Arc<dyn Fn(MirrorInputCommand) + Send + Sync>,
    /// State transitions not yet folded into the view.
    pub events: Arc<Mutex<Vec<MirrorStateEvent>>>,
    /// The newest decoded frame, if any.
    pub frame: FrameSlot,
    /// The phone's video size once known (`0 × 0` before).
    pub video_size: Arc<Mutex<Size<u32>>>,
    /// Asks the decoder to keep frames within a box (on window resize).
    pub resize: Arc<dyn Fn(Size<u32>) + Send + Sync>,
}

impl MirrorLink {
    /// A link to nothing: input is discarded, no events, no frames.
    #[cfg(all(test, feature = "headless-tests"))]
    #[must_use]
    pub fn detached() -> Self {
        Self {
            send: Arc::new(|_command: MirrorInputCommand| {}),
            events: Arc::default(),
            frame: Arc::default(),
            video_size: Arc::new(Mutex::new(size(0, 0))),
            resize: Arc::new(|_size: Size<u32>| {}),
        }
    }
}

/// A running mirror session plus its decoder.
pub struct MirrorSession {
    link: MirrorLink,
    /// Owns the `MirrorController`; dropping it ends the session.
    input_thread: Option<JoinHandle<()>>,
    /// Tells the input thread to let go of the controller.
    stop: Arc<std::sync::atomic::AtomicBool>,
    decoder: Arc<Mutex<Option<decoder::Decoder>>>,
}

impl MirrorSession {
    /// Starts the session: the control channel now, the decoder once the
    /// phone has configured the stream (its coded size is only known then).
    /// Decoded frames are scaled to fit `fit`.
    pub fn start(options: MirrorOptions, fit: Size<u32>) -> Self {
        let events: Arc<Mutex<Vec<MirrorStateEvent>>> = Arc::default();
        let frame: FrameSlot = Arc::default();
        let video_size = Arc::new(Mutex::new(size(0, 0)));
        let decoder: Arc<Mutex<Option<decoder::Decoder>>> = Arc::default();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));

        let on_video = {
            let decoder = Arc::clone(&decoder);
            move |au: VideoAccessUnit| {
                if let Ok(guard) = decoder.lock()
                    && let Some(decoder) = guard.as_ref()
                {
                    decoder.send(decoder::Command::Feed(au));
                }
            }
        };
        let on_state = {
            let events = Arc::clone(&events);
            let video_size = Arc::clone(&video_size);
            let decoder = Arc::clone(&decoder);
            let frame = Arc::clone(&frame);
            let fit = (fit.width, fit.height);
            move |event: MirrorStateEvent| {
                if let MirrorStateEvent::Configured { width, height, .. } = &event
                    && let Ok(mut slot) = decoder.lock()
                    && slot.is_none()
                {
                    *slot = Some(decoder::Decoder::spawn(
                        *width,
                        *height,
                        fit,
                        make_frame_sink(Arc::clone(&frame)),
                        Arc::new(|message: String| {
                            // Surface decoder failures the only way this
                            // thread can: as a stopped session.
                            eprintln!("<- mirror decoder: {message}");
                        }),
                    ));
                }
                if let Ok(mut slot) = video_size.lock() {
                    match &event {
                        MirrorStateEvent::Configured { width, height, .. }
                        | MirrorStateEvent::Streaming { width, height, .. } => {
                            *slot = size(*width, *height);
                        }
                        _ => {}
                    }
                }
                if let Ok(mut queue) = events.lock() {
                    queue.push(event);
                }
            }
        };

        let (input_tx, input_rx) = mpsc::channel::<MirrorInputCommand>();
        let thread_stop = Arc::clone(&stop);
        let input_thread = std::thread::Builder::new()
            .name("mcl-mirror-input".to_owned())
            .spawn(move || {
                // Owns the controller: the session lives as long as this
                // thread does. send_input is a non-blocking queue put.
                let controller = MirrorController::start(options, on_video, on_state);
                loop {
                    if thread_stop.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    match input_rx.recv_timeout(std::time::Duration::from_millis(100)) {
                        Ok(command) => {
                            let _ = controller.send_input(command);
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                // Stopping joins the mirror worker (~0.4 s): off this thread's
                // caller, which may be the UI closing the window.
                std::thread::Builder::new()
                    .name("mcl-mirror-stop".to_owned())
                    .spawn(move || drop(controller))
                    .ok();
            })
            .expect("spawn the mirror input thread");

        let send: Arc<dyn Fn(MirrorInputCommand) + Send + Sync> = {
            let input_tx = Mutex::new(input_tx);
            Arc::new(move |command: MirrorInputCommand| {
                if let Ok(tx) = input_tx.lock() {
                    let _ = tx.send(command);
                }
            })
        };
        let resize: Arc<dyn Fn(Size<u32>) + Send + Sync> = {
            let decoder = Arc::clone(&decoder);
            Arc::new(move |size: Size<u32>| {
                if let Ok(guard) = decoder.lock()
                    && let Some(decoder) = guard.as_ref()
                {
                    decoder.send(decoder::Command::FitWithin(size.width, size.height));
                }
            })
        };
        Self {
            link: MirrorLink {
                send,
                events,
                frame,
                video_size,
                resize,
            },
            input_thread: Some(input_thread),
            stop,
            decoder,
        }
    }

    /// The view's handle on the session.
    #[must_use]
    pub fn link(&self) -> MirrorLink {
        self.link.clone()
    }
}

impl Drop for MirrorSession {
    fn drop(&mut self) {
        // The input thread polls a flag rather than channel closure, because
        // the view may keep a link (and so a sender) alive past this point.
        // The thread then hands the controller to a helper for the ~0.4 s
        // join, so this drop returns within one poll interval.
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(handle) = self.input_thread.take() {
            let _ = handle.join();
        }
        if let Some(decoder) = self.decoder.lock().ok().and_then(|mut g| g.take()) {
            std::thread::Builder::new()
                .name("mcl-mirror-decoder-stop".to_owned())
                .spawn(move || drop(decoder))
                .ok();
        }
    }
}

/// Wraps decoded frames as atlas images into a frame slot.
fn make_frame_sink(slot: FrameSlot) -> Arc<dyn Fn(decoder::Frame) + Send + Sync> {
    Arc::new(move |frame: decoder::Frame| {
        // The atlas reads bytes as B, G, R, A; the decoder produced exactly
        // that order, so the buffer goes in untouched.
        let Some(buffer) = RgbaImage::from_raw(frame.width, frame.height, frame.bgra) else {
            return;
        };
        let painted = Painted {
            seq: frame.seq,
            image: Arc::new(RenderImage::new(vec![ImageFrame::new(buffer)])),
        };
        if let Ok(mut current) = slot.lock() {
            current.replace(painted);
        }
    })
}
