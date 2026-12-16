//! H.264 / HEVC → BGRA frames through Media Foundation, on a worker thread.
//!
//! The phone sends Annex-B H.264 or HEVC access units (see
//! `mc_mirror::ts_demux::VideoAccessUnit`). Windows ships a software H.264
//! decoder (`CLSID_CMSH264DecoderMFT`) and supports HEVC via installed
//! Media Foundation decoders (`MFTEnumEx` for `MFVideoFormat_HEVC`, e.g.
//! Microsoft's HEVC Video Extensions or GPU vendor MFTs). This module keeps
//! the Media Foundation plumbing in one place and the pixel math in pure,
//! tested functions:
//!
//! 1. [`pixels::convert_picture`] — the phone's NV12 output to the BGRA byte
//!    order gpui's sprite atlas expects (BT.709 limited range), fused with
//!    the integer box downscale so no full-resolution BGRA intermediate is
//!    allocated;
//! 2. [`pixels::transform_bgra`] — optional clockwise rotation, center-crop,
//!    and horizontal mirror flip (used by the phone camera preview);
//! 3. [`pixels::box_downscale_bgra`] — the reference integer box filter.
//!
//! Everything Media Foundation runs on one thread with its own COM
//! apartment; the UI only ever sees the finished [`Frame`].

#![allow(unsafe_code)]

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::thread::JoinHandle;

use mc_core::camera::CameraCropRect;
use mc_mirror::ts_demux::{VideoAccessUnit, VideoCodec};
use windows::Win32::Media::MediaFoundation::{
    CMSH264DecoderMFT, IMFActivate, IMFMediaType, IMFSample, IMFTransform,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_COMPRESSED,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFSTARTUP_FULL, MFShutdown, MFStartup,
    MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE,
    MFT_ENUM_FLAG_LOCALMFT, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_H264,
    MFVideoFormat_HEVC, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::core::{HRESULT, Result};

/// `MF_E_NOT_ACCEPTING`: the decoder wants its output drained first.
const MF_E_NOT_ACCEPTING: HRESULT = HRESULT(0xC00D36B5_u32 as i32);
/// `MF_E_INVALIDREQUEST`: a malformed access unit; the next keyframe recovers.
const MF_E_INVALIDREQUEST: HRESULT = HRESULT(0xC00D36B4_u32 as i32);

/// A decoded NV12 picture: a full-resolution Y plane over an interleaved
/// half-resolution UV plane, each with its own row stride.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nv12Frame {
    /// Coded width in pixels.
    pub width: u32,
    /// Coded height in pixels.
    pub height: u32,
    /// Y plane bytes, `stride_y * height`.
    pub y: Vec<u8>,
    /// Interleaved UV plane bytes, `stride_uv * (height / 2)`.
    pub uv: Vec<u8>,
    /// Bytes per Y row.
    pub stride_y: usize,
    /// Bytes per UV row.
    pub stride_uv: usize,
}

/// A frame ready for the sprite atlas: BGRA bytes, top-down.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// Monotonic sequence number.
    pub seq: u64,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height * 4` bytes in B, G, R, A order.
    pub bgra: Vec<u8>,
}

/// Optional post-decode pixel transform (rotation, crop, horizontal mirror).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameTransform {
    /// Clockwise rotation in degrees (`0`, `90`, `180`, `270`).
    pub rotation_degrees: u16,
    /// Optional crop rectangle applied after rotation.
    pub crop: Option<CameraCropRect>,
    /// Whether to mirror horizontally (selfie camera preview).
    pub mirror_horizontal: bool,
}

/// What the worker thread is asked to do.
pub enum Command {
    /// Decode one access unit.
    Feed(VideoAccessUnit),
    /// Keep decoded frames within this box (recomputes the downscale factor).
    FitWithin(u32, u32),
    /// Update post-decode rotation / crop / mirror transform.
    SetTransform(FrameTransform),
    /// End of stream: drain and leave.
    Stop,
}

/// A running decoder thread.
pub struct Decoder {
    tx: Sender<Command>,
    join: Option<JoinHandle<()>>,
}

impl Decoder {
    /// Starts the worker thread for a `width × height` H.264 stream.
    ///
    /// `on_frame` receives every decoded picture scaled to fit
    /// `fit.0 × fit.1`; `on_error` receives a fatal description once, after
    /// which the thread ends. Creating the Media Foundation decoder happens on
    /// the worker, so a missing codec is reported, not panicked.
    pub fn spawn(
        width: u32,
        height: u32,
        fit: (u32, u32),
        on_frame: Arc<dyn Fn(Frame) + Send + Sync>,
        on_error: Arc<dyn Fn(String) + Send + Sync>,
    ) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let join = std::thread::Builder::new()
            .name("mcl-mirror-decoder".to_owned())
            .spawn(move || run(width, height, fit, rx, on_frame, on_error))
            .expect("spawn the mirror decoder thread");
        Self {
            tx,
            join: Some(join),
        }
    }

    /// Queues a command; `false` once the decoder has ended.
    pub fn send(&self, command: Command) -> bool {
        self.tx.send(command).is_ok()
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Stop);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

/// Microsoft Store URI for the OEM HEVC Video Extensions package.
pub const HEVC_EXTENSION_STORE_URL: &str = "ms-windows-store://pdp/?ProductId=9n4wgh0z6vhq";

/// Opens Microsoft Store directly on the OEM HEVC Video Extensions page.
pub fn open_hevc_extension_store() {
    let _ = std::process::Command::new("explorer")
        .arg(HEVC_EXTENSION_STORE_URL)
        .spawn();
}

/// Checks whether Windows has a registered Media Foundation HEVC decoder MFT
/// (for example Microsoft's OEM HEVC Video Extensions or a GPU vendor MFT).
///
/// Runs on a short-lived helper thread with its own COM MTA apartment so it
/// never collides with the UI thread's STA apartment.
#[must_use]
pub fn is_hevc_decoder_available() -> bool {
    std::thread::Builder::new()
        .name("mcl-hevc-probe".to_owned())
        .spawn(|| unsafe { probe_hevc_mft_available() })
        .ok()
        .and_then(|handle| handle.join().ok())
        .unwrap_or(false)
}

/// Returns `true` when an error/stop message indicates a missing HEVC decoder.
#[must_use]
pub fn is_hevc_missing_error(message: &str) -> bool {
    message.contains("HEVC")
}

unsafe fn probe_hevc_mft_available() -> bool {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if MFStartup(MF_VERSION, MFSTARTUP_FULL).is_err() {
            CoUninitialize();
            return false;
        }
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_HEVC,
        };
        let flags = MFT_ENUM_FLAG_SYNCMFT
            | MFT_ENUM_FLAG_ASYNCMFT
            | MFT_ENUM_FLAG_LOCALMFT
            | MFT_ENUM_FLAG_HARDWARE
            | MFT_ENUM_FLAG_SORTANDFILTER;
        let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0_u32;
        let available = MFTEnumEx(
            MFT_CATEGORY_VIDEO_DECODER,
            flags,
            Some(&input),
            None,
            &mut activates,
            &mut count,
        )
        .is_ok()
            && count > 0;
        if !activates.is_null() && count > 0 {
            let slice = std::slice::from_raw_parts_mut(activates, count as usize);
            for slot in slice {
                drop(slot.take());
            }
            CoTaskMemFree(Some(activates.cast()));
        }
        let _ = MFShutdown();
        CoUninitialize();
        available
    }
}

/// Thread body: owns the COM apartment and the Media Foundation lifetime.
fn run(
    width: u32,
    height: u32,
    fit: (u32, u32),
    rx: Receiver<Command>,
    on_frame: Arc<dyn Fn(Frame) + Send + Sync>,
    on_error: Arc<dyn Fn(String) + Send + Sync>,
) {
    unsafe {
        // Every Media Foundation call needs an apartment on this thread.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let started = MFStartup(MF_VERSION, MFSTARTUP_FULL).is_ok();
        if !started {
            on_error("无法初始化 Media Foundation".to_owned());
            CoUninitialize();
            return;
        }
        let mut fit = fit;
        let mut transform = FrameTransform::default();
        let mut decoder: Option<(VideoCodec, MfVideoDecoder)> = None;
        let mut seq = 0_u64;
        let mut failure: Option<String> = None;
        while let Ok(command) = rx.recv() {
            match command {
                Command::FitWithin(w, h) => fit = (w, h),
                Command::SetTransform(next) => transform = next,
                Command::Stop => break,
                Command::Feed(au) => {
                    if failure.is_some() {
                        continue;
                    }
                    let need_new = decoder.as_ref().is_none_or(|(codec, _)| *codec != au.codec);
                    if need_new {
                        decoder = None;
                        match MfVideoDecoder::new(au.codec, width, height) {
                            Ok(created) => {
                                decoder = Some((au.codec, created));
                            }
                            Err(error) => {
                                failure = Some(match au.codec {
                                    VideoCodec::Hevc => format!(
                                        "手机发送的是 HEVC 视频，但本机未安装 Windows HEVC 视频扩展（OEM），请点击下方按钮前往 Microsoft Store 安装：{}",
                                        describe(&error)
                                    ),
                                    VideoCodec::H264 => {
                                        format!("无法创建 H.264 解码器：{}", describe(&error))
                                    }
                                });
                                break;
                            }
                        }
                    }
                    let Some((_, active)) = decoder.as_mut() else {
                        continue;
                    };
                    let mut pictures = Vec::new();
                    if let Err(error) = active.decode(&au, &mut pictures) {
                        // A corrupt unit is not fatal: the next keyframe recovers.
                        if error.code() != MF_E_INVALIDREQUEST {
                            eprintln!("<- mirror decode error: {}", describe(&error));
                        }
                        continue;
                    }
                    for picture in pictures {
                        // Hot path: decode → (fused) scale → BGRA happens here,
                        // synchronously, before the next access unit is read.
                        let (scaled, w, h) = convert_picture(&picture, fit, transform);
                        seq += 1;
                        on_frame(Frame {
                            seq,
                            width: w,
                            height: h,
                            bgra: scaled,
                        });
                    }
                }
            }
        }
        drop(decoder);
        MFShutdown().ok();
        CoUninitialize();
        if let Some(message) = failure {
            on_error(message);
        }
    }
}

/// Human-readable Media Foundation failure.
fn describe(error: &windows::core::Error) -> String {
    format!("{} (0x{:08X})", error.message(), error.code().0 as u32)
}

/// The pure pixel half of the pipeline, exposed for tests.
pub mod pixels {
    use super::Nv12Frame;

    /// Largest power-of-two-free integer factor that keeps the frame within
    /// `max_w × max_h`; `1` when it already fits.
    #[must_use]
    pub fn downscale_factor(width: u32, height: u32, max_w: u32, max_h: u32) -> u32 {
        let mut factor = 1_u32;
        while width / (factor * 2) >= max_w.max(1) && height / (factor * 2) >= max_h.max(1) {
            factor *= 2;
        }
        factor
    }

    /// BT.709 limited-range NV12 → BGRA (top-down), `4 * width * height` bytes.
    #[must_use]
    pub fn nv12_to_bgra(frame: &Nv12Frame) -> Vec<u8> {
        let w = frame.width as usize;
        let h = frame.height as usize;
        let mut out = vec![0_u8; w * h * 4];
        for row in 0..h {
            let y_row = row * frame.stride_y;
            let uv_row = (row / 2) * frame.stride_uv;
            let o_row = row * w * 4;
            for col in 0..w {
                let y = i32::from(frame.y[y_row + col]);
                let uv = uv_row + (col & !1);
                let u = i32::from(frame.uv[uv]) - 128;
                let v = i32::from(frame.uv[uv + 1]) - 128;
                let o = o_row + col * 4;
                out[o..o + 4].copy_from_slice(&yuv_to_bgra(y, u, v));
            }
        }
        out
    }

    /// BT.709 limited-range YUV (U/V already biased by −128) → BGRA for one pixel.
    #[inline]
    fn yuv_to_bgra(y: i32, u: i32, v: i32) -> [u8; 4] {
        // Y scaled to full range, then the BT.709 matrix (13-bit fixed point).
        let yy = (y - 16) * 1192; // 1.164 * 1024 ≈ 1192
        let r = (yy + 1836 * v + 512) >> 10; // 1.793
        let g = (yy - 547 * u - 213 * v + 512) >> 10; // 0.213 / 0.533
        let b = (yy + 2165 * u + 512) >> 10; // 2.112
        [clamp_u8(b), clamp_u8(g), clamp_u8(r), 255]
    }

    fn clamp_u8(value: i32) -> u8 {
        value.clamp(0, 255) as u8
    }

    /// NV12 → box-downscaled BGRA in one pass.
    ///
    /// The old pipeline converted every full-resolution NV12 pixel to BGRA,
    /// copied the whole frame again, and only then averaged `factor × factor`
    /// blocks. For a 1200×2668 phone mirror at 2× that is three touches of a
    /// 12.8 MB buffer per frame. Here the Y plane is averaged per block and
    /// the matching UV samples are averaged per block, then the (much fewer)
    /// output pixels alone go through the colour matrix. No full-size BGRA
    /// intermediate is allocated.
    ///
    /// `factor` is a power of two ≥ 1 (what [`downscale_factor`] produces);
    /// anything else takes the faithful two-step fallback.
    #[must_use]
    pub fn nv12_to_bgra_scaled(frame: &Nv12Frame, factor: u32) -> (Vec<u8>, u32, u32) {
        if factor <= 1 {
            return (nv12_to_bgra(frame), frame.width, frame.height);
        }
        let f = factor as usize;
        let w = frame.width as usize;
        let h = frame.height as usize;
        if !f.is_power_of_two()
            || w < f
            || h < f
            || frame.stride_y < w
            || frame.stride_uv < w
            || frame.y.len() < frame.stride_y * h
            || frame.uv.len() < frame.stride_uv * (h / 2)
        {
            let bgra = nv12_to_bgra(frame);
            return box_downscale_bgra(&bgra, frame.width, frame.height, factor);
        }
        let out_w = w / f;
        let out_h = h / f;
        let mut out = vec![0u8; out_w * out_h * 4];
        let y_count = (f * f) as u32;
        let cf = f / 2;
        let c_count = (cf * cf) as u32;
        for oy in 0..out_h {
            let y0 = oy * f;
            let o_row = oy * out_w * 4;
            let c0y = oy * cf;
            for ox in 0..out_w {
                let x0 = ox * f;
                let mut sum_y = 0_u32;
                for dy in 0..f {
                    let row = (y0 + dy) * frame.stride_y + x0;
                    for &value in &frame.y[row..row + f] {
                        sum_y += u32::from(value);
                    }
                }
                let y = ((sum_y + y_count / 2) / y_count) as i32;
                let c0x = ox * cf;
                let mut sum_u = 0_u32;
                let mut sum_v = 0_u32;
                for dy in 0..cf {
                    let row = (c0y + dy) * frame.stride_uv + c0x * 2;
                    for pair in frame.uv[row..row + cf * 2].as_chunks::<2>().0 {
                        sum_u += u32::from(pair[0]);
                        sum_v += u32::from(pair[1]);
                    }
                }
                let u = ((sum_u + c_count / 2) / c_count) as i32 - 128;
                let v = ((sum_v + c_count / 2) / c_count) as i32 - 128;
                let o = o_row + ox * 4;
                out[o..o + 4].copy_from_slice(&yuv_to_bgra(y, u, v));
            }
        }
        (out, out_w as u32, out_h as u32)
    }

    /// Whether a transform is the identity (the common mirror path).
    fn is_identity(transform: super::FrameTransform) -> bool {
        transform.rotation_degrees.is_multiple_of(360)
            && transform.crop.is_none()
            && !transform.mirror_horizontal
    }

    /// Output dimensions of [`transform_bgra`] (without touching pixels).
    fn transformed_dimensions(
        width: u32,
        height: u32,
        transform: super::FrameTransform,
    ) -> (u32, u32) {
        let rot = transform.rotation_degrees % 360;
        let (rw, rh) = match rot {
            90 | 270 => (height, width),
            _ => (width, height),
        };
        if let Some(crop) = transform.crop {
            let cw = crop.width.min(rw.saturating_sub(crop.x)).max(1);
            let ch = crop.height.min(rh.saturating_sub(crop.y)).max(1);
            return (cw, ch);
        }
        (rw, rh)
    }

    /// Converts one decoded NV12 picture into the frame the UI expects:
    /// optional rotation/crop/mirror, box-downscaled to fit `fit`.
    ///
    /// The identity transform takes the fused single-pass path (no
    /// full-resolution BGRA intermediate). Camera transforms downscale first
    /// and apply the same rotation/crop/mirror to the smaller image; when no
    /// downscale is needed they use the straightforward full-size path.
    #[must_use]
    pub fn convert_picture(
        frame: &Nv12Frame,
        fit: (u32, u32),
        transform: super::FrameTransform,
    ) -> (Vec<u8>, u32, u32) {
        if is_identity(transform) {
            let factor = downscale_factor(frame.width, frame.height, fit.0, fit.1);
            return nv12_to_bgra_scaled(frame, factor);
        }
        let (tw, th) = transformed_dimensions(frame.width, frame.height, transform);
        let factor = downscale_factor(tw, th, fit.0, fit.1);
        if factor > 1 {
            let (small, sw, sh) = nv12_to_bgra_scaled(frame, factor);
            let scaled = super::FrameTransform {
                rotation_degrees: transform.rotation_degrees,
                crop: transform.crop.map(|crop| super::CameraCropRect {
                    x: crop.x / factor,
                    y: crop.y / factor,
                    width: (crop.width / factor).max(1),
                    height: (crop.height / factor).max(1),
                }),
                mirror_horizontal: transform.mirror_horizontal,
            };
            return transform_bgra(&small, sw, sh, scaled);
        }
        let bgra = nv12_to_bgra(frame);
        let (transformed, tw, th) = transform_bgra(&bgra, frame.width, frame.height, transform);
        let factor = downscale_factor(tw, th, fit.0, fit.1);
        box_downscale_bgra(&transformed, tw, th, factor)
    }

    /// Averages each `factor × factor` block into one pixel.
    #[must_use]
    pub fn box_downscale_bgra(
        src: &[u8],
        width: u32,
        height: u32,
        factor: u32,
    ) -> (Vec<u8>, u32, u32) {
        if factor <= 1 {
            return (src.to_vec(), width, height);
        }
        let f = factor as usize;
        let out_w = (width as usize / f).max(1);
        let out_h = (height as usize / f).max(1);
        let mut out = vec![0_u8; out_w * out_h * 4];
        let n = (f * f) as u32;
        for oy in 0..out_h {
            for ox in 0..out_w {
                let mut sum = [0_u32; 4];
                for dy in 0..f {
                    let row = (oy * f + dy) * width as usize;
                    for dx in 0..f {
                        let p = (row + ox * f + dx) * 4;
                        for c in 0..4 {
                            sum[c] += u32::from(src[p + c]);
                        }
                    }
                }
                let o = (oy * out_w + ox) * 4;
                for c in 0..4 {
                    out[o + c] = ((sum[c] + n / 2) / n) as u8;
                }
            }
        }
        (out, out_w as u32, out_h as u32)
    }

    /// Applies clockwise rotation (`0/90/180/270`), optional crop rectangle, and
    /// horizontal mirror flip to a top-down BGRA image.
    #[must_use]
    pub fn transform_bgra(
        src: &[u8],
        width: u32,
        height: u32,
        transform: super::FrameTransform,
    ) -> (Vec<u8>, u32, u32) {
        if transform.rotation_degrees.is_multiple_of(360)
            && transform.crop.is_none()
            && !transform.mirror_horizontal
        {
            return (src.to_vec(), width, height);
        }
        let rot = transform.rotation_degrees % 360;
        let (rw, rh, rotated) = match rot {
            90 => {
                let (w, h) = (width as usize, height as usize);
                let mut out = vec![0_u8; w * h * 4];
                for y in 0..h {
                    for x in 0..w {
                        let nx = h - 1 - y;
                        let ny = x;
                        let s = (y * w + x) * 4;
                        let d = (ny * h + nx) * 4;
                        out[d..d + 4].copy_from_slice(&src[s..s + 4]);
                    }
                }
                (height, width, out)
            }
            180 => {
                let (w, h) = (width as usize, height as usize);
                let mut out = vec![0_u8; w * h * 4];
                for y in 0..h {
                    for x in 0..w {
                        let s = (y * w + x) * 4;
                        let d = ((h - 1 - y) * w + (w - 1 - x)) * 4;
                        out[d..d + 4].copy_from_slice(&src[s..s + 4]);
                    }
                }
                (width, height, out)
            }
            270 => {
                let (w, h) = (width as usize, height as usize);
                let mut out = vec![0_u8; w * h * 4];
                for y in 0..h {
                    for x in 0..w {
                        let nx = y;
                        let ny = w - 1 - x;
                        let s = (y * w + x) * 4;
                        let d = (ny * h + nx) * 4;
                        out[d..d + 4].copy_from_slice(&src[s..s + 4]);
                    }
                }
                (height, width, out)
            }
            _ => (width, height, src.to_vec()),
        };

        let (cw, ch, cropped) = if let Some(crop) = transform.crop {
            let cx = crop.x.min(rw.saturating_sub(1)) as usize;
            let cy = crop.y.min(rh.saturating_sub(1)) as usize;
            let cw = crop.width.min(rw.saturating_sub(crop.x)).max(1) as usize;
            let ch = crop.height.min(rh.saturating_sub(crop.y)).max(1) as usize;
            let mut out = vec![0_u8; cw * ch * 4];
            for row in 0..ch {
                let src_start = ((cy + row) * rw as usize + cx) * 4;
                let dst_start = row * cw * 4;
                out[dst_start..dst_start + cw * 4]
                    .copy_from_slice(&rotated[src_start..src_start + cw * 4]);
            }
            (cw as u32, ch as u32, out)
        } else {
            (rw, rh, rotated)
        };

        if !transform.mirror_horizontal {
            return (cropped, cw, ch);
        }
        let (w, h) = (cw as usize, ch as usize);
        let mut flipped = vec![0_u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let s = (y * w + x) * 4;
                let d = (y * w + (w - 1 - x)) * 4;
                flipped[d..d + 4].copy_from_slice(&cropped[s..s + 4]);
            }
        }
        (flipped, cw, ch)
    }
}

pub use pixels::convert_picture;

/// The Media Foundation H.264 / HEVC video decoder MFT.
struct MfVideoDecoder {
    transform: IMFTransform,
    /// Whether the MFT allocates its own output samples.
    provides_samples: bool,
}

impl MfVideoDecoder {
    unsafe fn new(codec: VideoCodec, width: u32, height: u32) -> Result<Self> {
        unsafe { Self::create(codec, width, height) }
    }

    /// Instantiates an H.264 or HEVC decoder MFT.
    unsafe fn instantiate_mft(codec: VideoCodec) -> Result<IMFTransform> {
        unsafe {
            match codec {
                VideoCodec::H264 => {
                    CoCreateInstance(&CMSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)
                }
                VideoCodec::Hevc => Self::instantiate_hevc_mft(),
            }
        }
    }

    /// Enumerates installed Media Foundation HEVC video decoders via `MFTEnumEx`.
    unsafe fn instantiate_hevc_mft() -> Result<IMFTransform> {
        unsafe {
            let input = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_HEVC,
            };
            let flags = MFT_ENUM_FLAG_SYNCMFT
                | MFT_ENUM_FLAG_ASYNCMFT
                | MFT_ENUM_FLAG_LOCALMFT
                | MFT_ENUM_FLAG_HARDWARE
                | MFT_ENUM_FLAG_SORTANDFILTER;
            let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0_u32;
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_DECODER,
                flags,
                Some(&input),
                None,
                &mut activates,
                &mut count,
            )?;
            let mut last_err = windows::core::Error::from(HRESULT(0xC00D36B8_u32 as i32));
            let mut created: Option<IMFTransform> = None;
            if !activates.is_null() && count > 0 {
                let slice = std::slice::from_raw_parts_mut(activates, count as usize);
                for slot in slice {
                    if let Some(activate) = slot.take()
                        && created.is_none()
                    {
                        match activate.ActivateObject::<IMFTransform>() {
                            Ok(mft) => created = Some(mft),
                            Err(err) => last_err = err,
                        }
                    }
                }
                CoTaskMemFree(Some(activates.cast()));
            }
            created.ok_or(last_err)
        }
    }

    /// The body of [`Self::new`], in one `unsafe` block.
    unsafe fn create(codec: VideoCodec, width: u32, height: u32) -> Result<Self> {
        unsafe {
            let transform = Self::instantiate_mft(codec)?;
            // Microsoft and vendor decoders may advertise the asynchronous model.
            // Unlocking it is mandatory before any synchronous ProcessInput/ProcessOutput.
            if let Ok(attributes) = transform.GetAttributes()
                && attributes
                    .GetUINT32(&MF_TRANSFORM_ASYNC)
                    .is_ok_and(|value| value != 0)
            {
                attributes.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            }
            let subtype = match codec {
                VideoCodec::H264 => MFVideoFormat_H264,
                VideoCodec::Hevc => MFVideoFormat_HEVC,
            };
            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
            input.SetUINT64(
                &MF_MT_FRAME_SIZE,
                (u64::from(width) << 32) | u64::from(height),
            )?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            input.SetUINT32(&MF_MT_COMPRESSED, 1)?;
            transform.SetInputType(0, &input, 0)?;
            Self::negotiate_output(&transform)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            let info = transform.GetOutputStreamInfo(0)?;
            let provides_samples = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
            Ok(Self {
                transform,
                provides_samples,
            })
        }
    }

    /// Picks the decoder's NV12 output type (the first one offered).
    unsafe fn negotiate_output(transform: &IMFTransform) -> Result<IMFMediaType> {
        unsafe {
            let mut index = 0_u32;
            loop {
                let candidate = transform.GetOutputAvailableType(0, index)?;
                if candidate.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                    transform.SetOutputType(0, &candidate, 0)?;
                    return Ok(candidate);
                }
                index += 1;
            }
        }
    }

    /// Decodes one access unit; appends every completed picture to `out`.
    unsafe fn decode(&self, au: &VideoAccessUnit, out: &mut Vec<Nv12Frame>) -> Result<()> {
        unsafe {
            let sample = MFCreateSample()?;
            let buffer = MFCreateMemoryBuffer(au.annex_b.len().max(1) as u32)?;
            {
                let mut target: *mut u8 = std::ptr::null_mut();
                buffer.Lock(&mut target, None, None)?;
                if !target.is_null() {
                    std::ptr::copy_nonoverlapping(au.annex_b.as_ptr(), target, au.annex_b.len());
                }
                buffer.Unlock()?;
            }
            buffer.SetCurrentLength(au.annex_b.len() as u32)?;
            sample.AddBuffer(&buffer)?;
            if let Some(pts) = au.pts_90khz {
                // 90 kHz → 100 ns ticks for the sample time.
                sample.SetSampleTime((pts / 9) as i64 * 100)?;
            }
            match self.transform.ProcessInput(0, &sample, 0) {
                Ok(()) => {}
                Err(error) if error.code() == MF_E_NOT_ACCEPTING => {
                    self.drain(out)?;
                    self.transform.ProcessInput(0, &sample, 0)?;
                }
                Err(error) => return Err(error),
            }
            self.drain(out)
        }
    }

    /// Collects finished pictures until the decoder wants more input.
    unsafe fn drain(&self, out: &mut Vec<Nv12Frame>) -> Result<()> {
        unsafe {
            loop {
                let sample = if self.provides_samples {
                    None
                } else {
                    let info = self.transform.GetOutputStreamInfo(0)?;
                    let buffer = MFCreateMemoryBuffer(info.cbSize.max(1))?;
                    let sample = MFCreateSample()?;
                    sample.AddBuffer(&buffer)?;
                    Some(sample)
                };
                let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: std::mem::ManuallyDrop::new(sample),
                    dwStatus: 0,
                    pEvents: std::mem::ManuallyDrop::new(None),
                }];
                let mut status = 0_u32;
                let result = self.transform.ProcessOutput(0, &mut buffers, &mut status);
                let sample = std::mem::ManuallyDrop::take(&mut buffers[0].pSample);
                std::mem::drop(std::mem::ManuallyDrop::take(&mut buffers[0].pEvents));
                match result {
                    Ok(()) => {
                        if let Some(sample) = sample
                            && let Some(frame) = self.picture(&sample)?
                        {
                            out.push(frame);
                        }
                    }
                    Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                    Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        Self::negotiate_output(&self.transform)?;
                    }
                    Err(error) => return Err(error),
                }
            }
        }
    }

    /// Copies one output sample into an [`Nv12Frame`].
    unsafe fn picture(&self, sample: &IMFSample) -> Result<Option<Nv12Frame>> {
        unsafe {
            let Ok(buffer) = sample.ConvertToContiguousBuffer() else {
                return Ok(None);
            };
            let output = self.transform.GetOutputCurrentType(0)?;
            let size = output.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let width = (size >> 32) as u32;
            let height = (size & 0xFFFF_FFFF) as u32;
            let stride = output
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map_or(width as i32, |value| value as i32);
            let stride_y = stride.unsigned_abs() as usize;
            let stride_uv = stride_y;
            let mut source: *mut u8 = std::ptr::null_mut();
            let mut length = 0_u32;
            buffer.Lock(&mut source, None, Some(&mut length))?;
            let needed = stride_y * height as usize + stride_uv * (height as usize / 2);
            let mut frame = Nv12Frame {
                width,
                height,
                y: vec![0_u8; width as usize * height as usize],
                uv: vec![0_u8; width as usize * (height as usize / 2)],
                stride_y: width as usize,
                stride_uv: width as usize,
            };
            if !source.is_null() && length as usize >= needed {
                let bytes = std::slice::from_raw_parts(source, length as usize);
                let bottom_up = stride < 0;
                for row in 0..height as usize {
                    let source_row = if bottom_up {
                        height as usize - 1 - row
                    } else {
                        row
                    };
                    let y_src = source_row * stride_y;
                    frame.y[row * width as usize..(row + 1) * width as usize]
                        .copy_from_slice(&bytes[y_src..y_src + width as usize]);
                    if row % 2 == 0 {
                        let uv_src = stride_y * height as usize + (source_row / 2) * stride_uv;
                        let uv_dst = (row / 2) * width as usize;
                        frame.uv[uv_dst..uv_dst + width as usize]
                            .copy_from_slice(&bytes[uv_src..uv_src + width as usize]);
                    }
                }
            }
            buffer.Unlock()?;
            Ok(Some(frame))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::pixels::{
        box_downscale_bgra, downscale_factor, nv12_to_bgra, nv12_to_bgra_scaled, transform_bgra,
    };
    use super::*;

    fn nv12(width: u32, height: u32, y: u8, u: u8, v: u8) -> Nv12Frame {
        Nv12Frame {
            width,
            height,
            y: vec![y; width as usize * height as usize],
            uv: [u, v]
                .iter()
                .cycle()
                .copied()
                .take(width as usize * (height as usize / 2))
                .collect(),
            stride_y: width as usize,
            stride_uv: width as usize,
        }
    }

    #[test]
    fn nv12_converts_primary_colours_to_bgra() {
        // White: Y=235, neutral chroma.
        let white = nv12_to_bgra(&nv12(4, 2, 235, 128, 128));
        assert_eq!(&white[..4], &[255, 255, 255, 255]);
        // Black: Y=16.
        let black = nv12_to_bgra(&nv12(4, 2, 16, 128, 128));
        assert!(black[..3].iter().all(|c| *c < 12), "{:?}", &black[..4]);
        // Red: Y=81, U=90, V=240 (BT.709).
        let red = nv12_to_bgra(&nv12(4, 2, 81, 90, 240));
        assert!(
            red[2] > 200 && red[0] < 80 && red[1] < 100,
            "{:?}",
            &red[..4]
        );
    }

    #[test]
    fn downscale_picks_an_integral_factor_that_fits() {
        assert_eq!(downscale_factor(1080, 2400, 540, 1200), 2);
        assert_eq!(downscale_factor(1080, 2400, 270, 600), 4);
        assert_eq!(downscale_factor(1080, 2400, 4000, 4000), 1);
        // A viewport wider than the frame: halving would under-cover the
        // height, so the frame stays at full size and the view scales it.
        assert_eq!(downscale_factor(1080, 2400, 2000, 1200), 1);
        assert_eq!(downscale_factor(1080, 2400, 2000, 1300), 1);
    }

    #[test]
    fn box_downscale_averages_blocks() {
        // 2x2 of (0, 0, 0, 255) and (255, ...) in a checkerboard → 128.
        let mut src = Vec::new();
        for y in 0..2 {
            for x in 0..2 {
                let v = if (x + y) % 2 == 0 { 0 } else { 255 };
                src.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let (out, w, h) = box_downscale_bgra(&src, 2, 2, 2);
        assert_eq!((w, h), (1, 1));
        assert_eq!(&out[..4], &[128, 128, 128, 255]);
        let (same, w, h) = box_downscale_bgra(&src, 2, 2, 1);
        assert_eq!((w, h), (2, 2));
        assert_eq!(same, src);
    }

    #[test]
    fn fused_nv12_downscale_matches_the_two_step_pipeline() {
        // Mostly flat with one brighter 2×2 block, so the affine BT.709
        // conversion does not clip anywhere.
        let mut frame = nv12(8, 4, 100, 128, 128);
        for row in [0usize, 1] {
            for col in [0usize, 1] {
                frame.y[row * 8 + col] = 180;
            }
        }
        let (fused, w, h) = nv12_to_bgra_scaled(&frame, 2);
        assert_eq!((w, h), (4, 2));
        assert_eq!(fused.len(), 4 * 2 * 4);
        let reference = nv12_to_bgra(&frame);
        let (expected, ew, eh) = box_downscale_bgra(&reference, 8, 4, 2);
        assert_eq!((ew, eh), (w, h));
        // Averaging Y first and converting once can differ by at most one
        // level of rounding from converting first and averaging afterwards.
        for (a, b) in fused.iter().zip(expected.iter()) {
            assert!((i32::from(*a) - i32::from(*b)).abs() <= 1, "{a} vs {b}");
        }
        // A flat picture is bit-exact through both routes.
        let flat = nv12(8, 4, 81, 90, 240);
        assert_eq!(
            nv12_to_bgra_scaled(&flat, 2).0,
            box_downscale_bgra(&nv12_to_bgra(&flat), 8, 4, 2).0
        );
    }

    #[test]
    fn fused_scale_handles_other_factors() {
        let frame = nv12(10, 6, 120, 128, 128);
        let (fused, w, h) = nv12_to_bgra_scaled(&frame, 4);
        assert_eq!((w, h), (2, 1));
        assert_eq!(fused.len(), 2 * 4);
        // A non power-of-two factor takes the faithful two-step fallback.
        let (fallback, w, h) = nv12_to_bgra_scaled(&frame, 3);
        assert_eq!((w, h), (3, 2));
        assert_eq!(
            fallback,
            box_downscale_bgra(&nv12_to_bgra(&frame), 10, 6, 3).0
        );
    }

    #[test]
    fn convert_picture_fuses_identity_and_scales_before_camera_transforms() {
        let mut frame = nv12(8, 4, 120, 128, 128);
        for row in 0..4 {
            for col in 0..8 {
                frame.y[row * 8 + col] = 60 + (col * 10) as u8;
            }
        }
        let (out, w, h) = convert_picture(&frame, (4, 2), FrameTransform::default());
        assert_eq!((w, h), (4, 2));
        assert_eq!(out, nv12_to_bgra_scaled(&frame, 2).0);

        let mirrored = FrameTransform {
            rotation_degrees: 0,
            crop: None,
            mirror_horizontal: true,
        };
        let (flipped, mw, mh) = convert_picture(&frame, (4, 2), mirrored);
        assert_eq!((mw, mh), (4, 2));
        for row in 0..mh as usize {
            for col in 0..mw as usize {
                let a = (row * mw as usize + col) * 4;
                let b = (row * mw as usize + (mw as usize - 1 - col)) * 4;
                assert_eq!(&flipped[a..a + 4], &out[b..b + 4]);
            }
        }

        let rotated = FrameTransform {
            rotation_degrees: 90,
            crop: None,
            mirror_horizontal: false,
        };
        let (turned, rw, rh) = convert_picture(&frame, (2, 4), rotated);
        assert_eq!((rw, rh), (2, 4));
        assert_eq!(turned.len(), 2 * 4 * 4);
    }

    #[test]
    fn transform_bgra_rotates_crops_and_mirrors_correctly() {
        // 2x3 image with unique pixels P0..P5.
        let src: Vec<u8> = (0_u8..6).flat_map(|i| [i, i + 10, i + 20, 255]).collect();
        let (rot90, w, h) = transform_bgra(
            &src,
            2,
            3,
            FrameTransform {
                rotation_degrees: 90,
                crop: None,
                mirror_horizontal: false,
            },
        );
        assert_eq!((w, h), (3, 2));
        // Top-left after 90° CW was bottom-left (row 2, col 0 => P4).
        assert_eq!(&rot90[0..4], &[4, 14, 24, 255]);

        let (mirrored, mw, mh) = transform_bgra(
            &src,
            2,
            3,
            FrameTransform {
                rotation_degrees: 0,
                crop: Some(CameraCropRect {
                    x: 0,
                    y: 1,
                    width: 2,
                    height: 2,
                }),
                mirror_horizontal: true,
            },
        );
        assert_eq!((mw, mh), (2, 2));
        // Row 1 originally [P2, P3]; horizontally mirrored -> [P3, P2].
        assert_eq!(&mirrored[0..4], &[3, 13, 23, 255]);
        assert_eq!(&mirrored[4..8], &[2, 12, 22, 255]);
    }

    #[test]
    fn hevc_store_uri_and_probe_are_well_formed() {
        assert_eq!(
            HEVC_EXTENSION_STORE_URL,
            "ms-windows-store://pdp/?ProductId=9n4wgh0z6vhq"
        );
        assert!(is_hevc_missing_error("本机未安装 HEVC 扩展"));
        assert!(!is_hevc_missing_error("stopped"));
        // Probing Media Foundation must cleanly return a boolean without panicking.
        let _ = is_hevc_decoder_available();
    }

    /// Manual performance probe for the fused mirror conversion.
    /// Run with `cargo test --locked mirror::decoder::tests::bench -- --ignored --nocapture`.
    #[test]
    #[ignore = "manual performance probe"]
    fn bench_convert_picture_at_phone_mirror_resolution() {
        let (w, h) = (1200_u32, 2668_u32);
        let y: Vec<u8> = (0..w as usize * h as usize)
            .map(|i| ((i * 37) % 219 + 16) as u8)
            .collect();
        let uv: Vec<u8> = (0..w as usize * (h as usize / 2))
            .map(|i| ((i * 13) % 200 + 28) as u8)
            .collect();
        let frame = Nv12Frame {
            width: w,
            height: h,
            y,
            uv,
            stride_y: w as usize,
            stride_uv: w as usize,
        };
        let iterations = 30_u32;
        for fit in [(500_u32, 900_u32), (600, 1334), (1200, 2668)] {
            let start = std::time::Instant::now();
            let mut last = (0_u32, 0_u32);
            for _ in 0..iterations {
                let (out, ow, oh) = convert_picture(&frame, fit, FrameTransform::default());
                assert_eq!(out.len(), (ow * oh * 4) as usize);
                last = (ow, oh);
            }
            let ms = start.elapsed().as_secs_f64() * 1000.0 / f64::from(iterations);
            println!(
                "convert_picture {w}x{h} fit={fit:?} -> {}x{}: {ms:.2} ms/frame ({:.1} fps ceiling)",
                last.0,
                last.1,
                1000.0 / ms
            );
        }
    }

    fn annex_b_access_units(data: &[u8]) -> Vec<Vec<u8>> {
        // Split Annex-B into NAL units first, then group them into access units.
        let mut starts = Vec::new();
        let mut i = 0usize;
        while i + 3 <= data.len() {
            if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
                starts.push(i + 3);
                i += 3;
            } else if i + 4 <= data.len()
                && data[i] == 0
                && data[i + 1] == 0
                && data[i + 2] == 0
                && data[i + 3] == 1
            {
                starts.push(i + 4);
                i += 4;
            } else {
                i += 1;
            }
        }
        let mut nals: Vec<&[u8]> = Vec::new();
        for (k, &start) in starts.iter().enumerate() {
            let mut end = if k + 1 < starts.len() {
                starts[k + 1]
            } else {
                data.len()
            };
            while end > start && data[end - 1] == 0 {
                end -= 1;
            }
            if end > start {
                nals.push(&data[start..end]);
            }
        }
        let mut aus = Vec::new();
        let mut current: Vec<u8> = Vec::new();
        let mut has_vcl = false;
        for nal in nals {
            let nal_type = (nal[0] >> 1) & 0x3F;
            let is_vcl = nal_type < 32;
            let is_aud = nal_type == 35;
            let is_param = matches!(nal_type, 32..=34);
            let first_slice = is_vcl && nal.len() > 2 && (nal[2] & 0x80) != 0;
            if !current.is_empty()
                && (is_aud || (is_param && has_vcl) || (is_vcl && first_slice && has_vcl))
            {
                aus.push(std::mem::take(&mut current));
                has_vcl = false;
            }
            current.extend_from_slice(&[0, 0, 0, 1]);
            current.extend_from_slice(nal);
            if is_vcl {
                has_vcl = true;
            }
        }
        if !current.is_empty() {
            aus.push(current);
        }
        aus
    }

    /// Manual end-to-end probe: feed an Annex-B HEVC capture through the real
    /// `Decoder` worker (Media Foundation decode + fused conversion).
    /// Set `MCL_HEVC_CAPTURE` to a captured file; otherwise the test skips.
    /// Run with `cargo test --locked bench_decoder_pipeline -- --ignored --nocapture`.
    #[test]
    #[ignore = "manual end-to-end probe; needs MCL_HEVC_CAPTURE"]
    fn bench_decoder_pipeline_on_captured_phone_stream() {
        let Ok(path) = std::env::var("MCL_HEVC_CAPTURE") else {
            eprintln!("MCL_HEVC_CAPTURE not set; skipped");
            return;
        };
        let data = std::fs::read(&path).expect("read captured HEVC");
        let aus = annex_b_access_units(&data);
        assert!(aus.len() > 10, "capture has only {} AUs", aus.len());
        let count = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let last = Arc::new(std::sync::Mutex::new((0_u32, 0_u32)));
        let errors = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let count_cb = Arc::clone(&count);
        let last_cb = Arc::clone(&last);
        let errors_cb = Arc::clone(&errors);
        let decoder = Decoder::spawn(
            1200,
            2668,
            (500, 900),
            Arc::new(move |frame: Frame| {
                count_cb.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                *last_cb.lock().unwrap() = (frame.width, frame.height);
            }),
            Arc::new(move |message: String| errors_cb.lock().unwrap().push(message)),
        );
        let start = std::time::Instant::now();
        for au in &aus {
            assert!(decoder.send(Command::Feed(VideoAccessUnit {
                codec: VideoCodec::Hevc,
                pts_90khz: None,
                is_keyframe: true,
                annex_b: au.clone(),
            })));
        }
        drop(decoder);
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        let decoded = count.load(std::sync::atomic::Ordering::Relaxed);
        let dims = *last.lock().unwrap();
        let errors = errors.lock().unwrap();
        println!(
            "decoder pipeline: {decoded} frames from {} AUs in {elapsed:.1} ms = {:.2} ms/frame (dims {dims:?}, errors {:?})",
            aus.len(),
            elapsed / decoded.max(1) as f64,
            *errors
        );
        assert!(errors.is_empty(), "decoder errors: {errors:?}");
        assert!(decoded > 0, "no frames decoded");
    }

    /// End to end through Media Foundation with no phone: the system's own
    /// H.264 encoder makes a stream from synthetic NV12 frames, the decoder
    /// under test turns it back into pictures of the expected size.
    #[test]
    fn decodes_a_stream_made_by_the_system_encoder() {
        let (width, height) = (64_u32, 128_u32);
        let annex_b = match unsafe { encode_test_frames(width, height, 4) } {
            Ok(units) => units,
            Err(error) => {
                eprintln!("encoder unavailable, skipped: {error}");
                return;
            }
        };
        assert!(
            annex_b.len() >= 2,
            "the encoder produced {} units",
            annex_b.len()
        );
        let decoded = Arc::new(std::sync::Mutex::new(Vec::new()));
        let errors = Arc::new(std::sync::Mutex::new(Vec::new()));
        let decoder = Decoder::spawn(
            width,
            height,
            (540, 1200),
            {
                let decoded = Arc::clone(&decoded);
                Arc::new(move |frame: Frame| decoded.lock().unwrap().push(frame))
            },
            {
                let errors = Arc::clone(&errors);
                Arc::new(move |error: String| errors.lock().unwrap().push(error))
            },
        );
        for unit in &annex_b {
            assert!(decoder.send(Command::Feed(unit.clone())));
        }
        // Let the worker drain; Stop joins.
        drop(decoder);
        let decoded = decoded.lock().unwrap();
        assert!(
            !decoded.is_empty(),
            "no frames decoded from {} units; errors {:?}",
            annex_b.len(),
            errors.lock().unwrap()
        );
        assert_eq!((decoded[0].width, decoded[0].height), (64, 128));
        assert_eq!(decoded[0].bgra.len(), 64 * 128 * 4);
        assert!(decoded.iter().all(|f| f.bgra.iter().any(|b| *b != 0)));
    }

    /// Encodes synthetic frames with `CLSID_CMSH264EncoderMFT` (test only).
    unsafe fn encode_test_frames(
        width: u32,
        height: u32,
        count: usize,
    ) -> Result<Vec<VideoAccessUnit>> {
        unsafe {
            use windows::Win32::Media::MediaFoundation::{
                CMSH264EncoderMFT, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE,
                MFT_MESSAGE_NOTIFY_END_OF_STREAM,
            };
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
            let transform: IMFTransform =
                CoCreateInstance(&CMSH264EncoderMFT, None, CLSCTX_INPROC_SERVER)?;
            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            input.SetUINT64(
                &MF_MT_FRAME_SIZE,
                (u64::from(width) << 32) | u64::from(height),
            )?;
            input.SetUINT64(&MF_MT_FRAME_RATE, (30_u64 << 32) | 1)?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            transform.SetInputType(0, &input, 0)?;
            let output = transform.GetOutputAvailableType(0, 0)?;
            output.SetUINT32(&MF_MT_AVG_BITRATE, 2_000_000)?;
            transform.SetOutputType(0, &output, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            let mut units = Vec::new();
            let mut encode = |sample: IMFSample, end: bool| -> Result<()> {
                if !end {
                    transform.ProcessInput(0, &sample, 0)?;
                } else {
                    transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
                }
                loop {
                    let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
                        dwStreamID: 0,
                        pSample: std::mem::ManuallyDrop::new(None),
                        dwStatus: 0,
                        pEvents: std::mem::ManuallyDrop::new(None),
                    }];
                    let mut status = 0_u32;
                    let result = transform.ProcessOutput(0, &mut buffers, &mut status);
                    let sample = std::mem::ManuallyDrop::take(&mut buffers[0].pSample);
                    std::mem::drop(std::mem::ManuallyDrop::take(&mut buffers[0].pEvents));
                    match result {
                        Ok(()) => {
                            let Some(sample) = sample else { continue };
                            let buffer = sample.ConvertToContiguousBuffer()?;
                            let mut source: *mut u8 = std::ptr::null_mut();
                            let mut length = 0_u32;
                            buffer.Lock(&mut source, None, Some(&mut length))?;
                            let bytes =
                                std::slice::from_raw_parts(source, length as usize).to_vec();
                            buffer.Unlock()?;
                            units.push(VideoAccessUnit {
                                codec: VideoCodec::H264,
                                pts_90khz: None,
                                is_keyframe: false,
                                annex_b: bytes,
                            });
                        }
                        Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                            return Ok(());
                        }
                        Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                            let fresh = transform.GetOutputAvailableType(0, 0)?;
                            transform.SetOutputType(0, &fresh, 0)?;
                        }
                        Err(error) => return Err(error),
                    }
                }
            };
            for index in 0..count {
                let sample = MFCreateSample()?;
                let buffer = MFCreateMemoryBuffer(width * height * 3 / 2)?;
                {
                    let mut target: *mut u8 = std::ptr::null_mut();
                    buffer.Lock(&mut target, None, None)?;
                    let plane_y = width as usize * height as usize;
                    for (i, byte) in std::slice::from_raw_parts_mut(target, plane_y + plane_y / 2)
                        .iter_mut()
                        .enumerate()
                    {
                        *byte = if i < plane_y {
                            (index as u8 * 60).wrapping_add((i % 251) as u8)
                        } else {
                            128
                        };
                    }
                    buffer.Unlock()?;
                }
                buffer.SetCurrentLength(width * height * 3 / 2)?;
                sample.AddBuffer(&buffer)?;
                sample.SetSampleTime(index as i64 * 333_333)?;
                encode(sample, false)?;
            }
            encode(MFCreateSample()?, true)?;
            MFShutdown().ok();
            CoUninitialize();
            Ok(units)
        }
    }
}
