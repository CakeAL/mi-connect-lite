//! Native phone camera session: wires `mc_daemon::native_camera::run_stream`
//! to the shared Media Foundation H.264/HEVC decoder and [`view::CameraView`].

pub mod view;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use gpui::{RenderImage, Size, size};
use image::{Frame as ImageFrame, RgbaImage};
use mc_core::camera::CameraPresentation;
use mc_daemon::native_camera::{CameraSessionCommand, CameraStreamEvent, Lens, run_stream};
use mc_identity::cloud_cert::IdentityCertBundle;
use mc_mirror::ts_demux::VideoAccessUnit;
use mc_proto::did::DidShort;

use crate::mirror::decoder::{self, FrameTransform};
use crate::mirror::{FrameSlot, Painted};

/// Handle shared between the live camera session and [`view::CameraView`].
#[derive(Clone)]
pub struct CameraLink {
    /// Queues a control command for the running camera session.
    pub send: Arc<dyn Fn(CameraSessionCommand) + Send + Sync>,
    /// Queued session lifecycle/metadata events.
    pub events: Arc<Mutex<Vec<CameraStreamEvent>>>,
    /// Latest decoded frame ready for `canvas::paint_image`.
    pub frame: FrameSlot,
    /// Current presentation transform applied on the decoder thread.
    pub set_transform: Arc<dyn Fn(FrameTransform) + Send + Sync>,
    /// Resizes the decoder's fit box when the window resizes.
    pub resize: Arc<dyn Fn(Size<u32>) + Send + Sync>,
    /// Current stream/presented frame size.
    pub video_size: Arc<Mutex<Size<u32>>>,
}

impl CameraLink {
    /// Detached link for headless UI tests.
    #[cfg(all(test, feature = "headless-tests"))]
    #[must_use]
    pub fn detached() -> Self {
        Self {
            send: Arc::new(|_| {}),
            events: Arc::default(),
            frame: Arc::default(),
            set_transform: Arc::new(|_| {}),
            resize: Arc::new(|_| {}),
            video_size: Arc::new(Mutex::new(size(0, 0))),
        }
    }
}

/// Owns the camera streaming worker thread and its video decoder.
pub struct CameraSession {
    link: CameraLink,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    decoder: Arc<Mutex<Option<decoder::Decoder>>>,
}

impl CameraSession {
    /// Starts a live phone camera stream (preferring front lens automatically).
    pub fn start(
        identity: DidShort,
        device_name: String,
        peer: SocketAddr,
        bundle: IdentityCertBundle,
        fit: Size<u32>,
    ) -> Self {
        let events: Arc<Mutex<Vec<CameraStreamEvent>>> = Arc::default();
        let frame: FrameSlot = Arc::default();
        let video_size = Arc::new(Mutex::new(size(1920, 1080)));
        let decoder_slot: Arc<Mutex<Option<decoder::Decoder>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (cmd_tx, cmd_rx) = mpsc::channel::<CameraSessionCommand>();

        let transform_state = Arc::new(Mutex::new(FrameTransform::default()));

        // Spawn decoder eagerly for 1920x1080; it switches between H.264 and HEVC
        // automatically on the first VideoAccessUnit.
        let error_events = Arc::clone(&events);
        let frame_slot = Arc::clone(&frame);
        let video_size_frame = Arc::clone(&video_size);
        let decoder = decoder::Decoder::spawn(
            1920,
            1080,
            (fit.width, fit.height),
            Arc::new(move |decoded: decoder::Frame| {
                if let Ok(mut sz) = video_size_frame.lock() {
                    *sz = size(decoded.width, decoded.height);
                }
                let Some(buffer) = RgbaImage::from_raw(decoded.width, decoded.height, decoded.bgra)
                else {
                    return;
                };
                let painted = Painted {
                    seq: decoded.seq,
                    image: Some(Arc::new(RenderImage::new(vec![ImageFrame::new(buffer)]))),
                };
                if let Ok(mut current) = frame_slot.lock() {
                    current.replace(painted);
                }
            }),
            Arc::new(move |message: String| {
                if let Ok(mut q) = error_events.lock() {
                    q.push(CameraStreamEvent::Error { message });
                }
            }),
        );
        if let Ok(mut guard) = decoder_slot.lock() {
            *guard = Some(decoder);
        }

        let worker_stop = Arc::clone(&stop);
        let worker_events = Arc::clone(&events);
        let worker_decoder = Arc::clone(&decoder_slot);
        let worker_transform = Arc::clone(&transform_state);
        let worker = std::thread::Builder::new()
            .name("mcl-camera-session".to_owned())
            .spawn(move || {
                let video_decoder = Arc::clone(&worker_decoder);
                let on_video = move |au: VideoAccessUnit| {
                    if let Ok(guard) = video_decoder.lock()
                        && let Some(dec) = guard.as_ref()
                    {
                        dec.send(decoder::Command::Feed(au));
                    }
                };
                let event_decoder = Arc::clone(&worker_decoder);
                let event_transform = Arc::clone(&worker_transform);
                let event_queue = Arc::clone(&worker_events);
                let error_emitted = Arc::new(AtomicBool::new(false));
                let event_error_emitted = Arc::clone(&error_emitted);
                let on_event = move |event: CameraStreamEvent| {
                    if matches!(event, CameraStreamEvent::Error { .. }) {
                        event_error_emitted.store(true, Ordering::Release);
                    }
                    if let CameraStreamEvent::OrientationChanged { presentation, .. } = &event {
                        apply_presentation(&event_transform, &event_decoder, *presentation);
                    }
                    if let Ok(mut q) = event_queue.lock() {
                        q.push(event);
                    }
                };
                if let Err(err) = run_stream(
                    identity,
                    &device_name,
                    peer,
                    &bundle,
                    Lens::Auto,
                    &worker_stop,
                    &cmd_rx,
                    on_video,
                    on_event,
                ) && !error_emitted.load(Ordering::Acquire)
                    && let Ok(mut q) = worker_events.lock()
                {
                    q.push(CameraStreamEvent::Error {
                        message: err.to_string(),
                    });
                }
            })
            .ok();

        let send: Arc<dyn Fn(CameraSessionCommand) + Send + Sync> = {
            let tx = Mutex::new(cmd_tx);
            Arc::new(move |cmd: CameraSessionCommand| {
                if let Ok(guard) = tx.lock() {
                    let _ = guard.send(cmd);
                }
            })
        };
        let set_transform: Arc<dyn Fn(FrameTransform) + Send + Sync> = {
            let dec = Arc::clone(&decoder_slot);
            let state = Arc::clone(&transform_state);
            Arc::new(move |next: FrameTransform| {
                if let Ok(mut guard) = state.lock() {
                    *guard = next;
                }
                if let Ok(guard) = dec.lock()
                    && let Some(d) = guard.as_ref()
                {
                    d.send(decoder::Command::SetTransform(next));
                }
            })
        };
        let resize: Arc<dyn Fn(Size<u32>) + Send + Sync> = {
            let dec = Arc::clone(&decoder_slot);
            Arc::new(move |sz: Size<u32>| {
                if let Ok(guard) = dec.lock()
                    && let Some(d) = guard.as_ref()
                {
                    d.send(decoder::Command::FitWithin(sz.width, sz.height));
                }
            })
        };

        Self {
            link: CameraLink {
                send,
                events,
                frame,
                set_transform,
                resize,
                video_size,
            },
            stop,
            worker,
            decoder: decoder_slot,
        }
    }

    /// Returns a cloneable link handle for the camera view.
    #[must_use]
    pub fn link(&self) -> CameraLink {
        self.link.clone()
    }
}

impl Drop for CameraSession {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        (self.link.send)(CameraSessionCommand::Stop);
        if let Some(handle) = self.worker.take() {
            std::thread::Builder::new()
                .name("mcl-camera-stop".to_owned())
                .spawn(move || {
                    let _ = handle.join();
                })
                .ok();
        }
        if let Some(dec) = self.decoder.lock().ok().and_then(|mut g| g.take()) {
            std::thread::Builder::new()
                .name("mcl-camera-dec-stop".to_owned())
                .spawn(move || drop(dec))
                .ok();
        }
    }
}

fn apply_presentation(
    state: &Arc<Mutex<FrameTransform>>,
    decoder: &Arc<Mutex<Option<decoder::Decoder>>>,
    presentation: CameraPresentation,
) {
    let next = if let Ok(mut guard) = state.lock() {
        guard.rotation_degrees = presentation.rotation_degrees;
        guard.crop = presentation.crop_rect;
        *guard
    } else {
        FrameTransform {
            rotation_degrees: presentation.rotation_degrees,
            crop: presentation.crop_rect,
            mirror_horizontal: false,
        }
    };
    if let Ok(guard) = decoder.lock()
        && let Some(dec) = guard.as_ref()
    {
        dec.send(decoder::Command::SetTransform(next));
    }
}
