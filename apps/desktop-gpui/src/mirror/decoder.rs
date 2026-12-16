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
//! 1. [`nv12_to_bgra`] — the decoder's NV12 output to the BGRA byte order
//!    gpui's sprite atlas expects (BT.709 limited range);
//! 2. [`transform_bgra`] — optional clockwise rotation, center-crop, and
//!    horizontal mirror flip (used by the phone camera preview);
//! 3. [`box_downscale_bgra`] — an integer box filter, so a 1080×2400 phone
//!    frame becomes a ~540×1200 image before it ever touches the UI thread.
//!
//! Everything Media Foundation runs on one thread with its own COM
//! apartment; the UI only ever sees the finished [`Frame`].

#![allow(unsafe_code)]

use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command as ProcessCommand, Stdio};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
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

/// Active backend decoding video access units on the worker thread.
enum ActiveDecoder {
    MediaFoundation(MfVideoDecoder),
    FfmpegHevc(FfmpegHevcDecoder),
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
        let shared_fit = Arc::new(Mutex::new(fit));
        let shared_transform = Arc::new(Mutex::new(FrameTransform::default()));
        let mut decoder: Option<(VideoCodec, ActiveDecoder)> = None;
        let mut seq = 0_u64;
        let mut failure: Option<String> = None;
        while let Ok(command) = rx.recv() {
            match command {
                Command::FitWithin(w, h) => {
                    if let Ok(mut g) = shared_fit.lock() {
                        *g = (w, h);
                    }
                }
                Command::SetTransform(next) => {
                    if let Ok(mut g) = shared_transform.lock() {
                        *g = next;
                    }
                }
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
                                decoder = Some((au.codec, ActiveDecoder::MediaFoundation(created)));
                            }
                            Err(error) if au.codec == VideoCodec::Hevc => {
                                match FfmpegHevcDecoder::spawn(
                                    width,
                                    height,
                                    Arc::clone(&shared_fit),
                                    Arc::clone(&shared_transform),
                                    Arc::clone(&on_frame),
                                ) {
                                    Ok(ff) => {
                                        eprintln!(
                                            "<- mirror decoder: Media Foundation HEVC unavailable ({}); using ffmpeg.exe fallback",
                                            describe(&error)
                                        );
                                        decoder = Some((au.codec, ActiveDecoder::FfmpegHevc(ff)));
                                    }
                                    Err(ff_err) => {
                                        failure = Some(format!(
                                            "手机发送的是 HEVC 视频，本机未安装系统 HEVC 解码器且未找到 ffmpeg.exe（可在 Microsoft Store 安装「HEVC 视频扩展」，或将 ffmpeg.exe 放入 PATH / 程序同目录）：MF={}; FFmpeg={ff_err}",
                                            describe(&error)
                                        ));
                                        break;
                                    }
                                }
                            }
                            Err(error) => {
                                failure =
                                    Some(format!("无法创建 H.264 解码器：{}", describe(&error)));
                                break;
                            }
                        }
                    }
                    let Some((_, active)) = decoder.as_mut() else {
                        continue;
                    };
                    match active {
                        ActiveDecoder::MediaFoundation(mf) => {
                            let mut pictures = Vec::new();
                            if let Err(error) = mf.decode(&au, &mut pictures) {
                                // A corrupt unit is not fatal: the next keyframe recovers.
                                if error.code() != MF_E_INVALIDREQUEST {
                                    eprintln!("<- mirror decode error: {}", describe(&error));
                                }
                                continue;
                            }
                            let cur_fit = shared_fit.lock().map(|g| *g).unwrap_or(fit);
                            let cur_transform =
                                shared_transform.lock().map(|g| *g).unwrap_or_default();
                            for picture in pictures {
                                let bgra = nv12_to_bgra(&picture);
                                let (transformed, tw, th) = transform_bgra(
                                    &bgra,
                                    picture.width,
                                    picture.height,
                                    cur_transform,
                                );
                                let factor = downscale_factor(tw, th, cur_fit.0, cur_fit.1);
                                let (scaled, w, h) =
                                    box_downscale_bgra(&transformed, tw, th, factor);
                                seq += 1;
                                on_frame(Frame {
                                    seq,
                                    width: w,
                                    height: h,
                                    bgra: scaled,
                                });
                            }
                        }
                        ActiveDecoder::FfmpegHevc(ff) => {
                            if let Err(err) = ff.feed(&au.annex_b) {
                                failure = Some(format!("FFmpeg HEVC 解码进程异常退出：{err}"));
                                break;
                            }
                        }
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

/// Win32 process creation flag that suppresses console windows for helper pipes.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Locates `ffmpeg.exe` next to the running executable or in `PATH`.
#[must_use]
pub fn find_ffmpeg_exe() -> Option<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        dirs.push(parent.to_path_buf());
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path_var));
    }
    find_ffmpeg_in_dirs(&dirs)
}

fn find_ffmpeg_in_dirs(dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter()
        .map(|dir| dir.join("ffmpeg.exe"))
        .find(|candidate| candidate.is_file())
}

fn ffmpeg_hevc_args(width: u32, height: u32) -> Vec<String> {
    vec![
        "-hide_banner".to_owned(),
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-fflags".to_owned(),
        "nobuffer".to_owned(),
        "-flags".to_owned(),
        "low_delay".to_owned(),
        "-f".to_owned(),
        "hevc".to_owned(),
        "-i".to_owned(),
        "pipe:0".to_owned(),
        "-f".to_owned(),
        "rawvideo".to_owned(),
        "-pix_fmt".to_owned(),
        "bgra".to_owned(),
        "-s".to_owned(),
        format!("{width}x{height}"),
        "pipe:1".to_owned(),
    ]
}

/// Software HEVC fallback using an external `ffmpeg.exe` pipe when Windows
/// lacks a registered Media Foundation HEVC decoder MFT.
struct FfmpegHevcDecoder {
    child: Child,
    stdin: Option<ChildStdin>,
    reader: Option<JoinHandle<()>>,
}

impl FfmpegHevcDecoder {
    fn spawn(
        width: u32,
        height: u32,
        fit: Arc<Mutex<(u32, u32)>>,
        transform: Arc<Mutex<FrameTransform>>,
        on_frame: Arc<dyn Fn(Frame) + Send + Sync>,
    ) -> std::result::Result<Self, String> {
        let exe = find_ffmpeg_exe().ok_or_else(|| "未找到 ffmpeg.exe".to_owned())?;
        Self::spawn_with_exe(&exe, width, height, fit, transform, on_frame)
    }

    fn spawn_with_exe(
        exe: &Path,
        width: u32,
        height: u32,
        fit: Arc<Mutex<(u32, u32)>>,
        transform: Arc<Mutex<FrameTransform>>,
        on_frame: Arc<dyn Fn(Frame) + Send + Sync>,
    ) -> std::result::Result<Self, String> {
        let mut child = ProcessCommand::new(exe)
            .args(ffmpeg_hevc_args(width, height))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|err| format!("启动 {} 失败：{err}", exe.display()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "无法打开 ffmpeg 标准输入".to_owned())?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| "无法打开 ffmpeg 标准输出".to_owned())?;

        let frame_bytes = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        let reader = std::thread::Builder::new()
            .name("mcl-ffmpeg-hevc-out".to_owned())
            .spawn(move || {
                if frame_bytes == 0 {
                    return;
                }
                let mut raw = vec![0_u8; frame_bytes];
                let mut seq = 0_u64;
                while stdout.read_exact(&mut raw).is_ok() {
                    let cur_fit = fit.lock().map(|g| *g).unwrap_or((width, height));
                    let cur_transform = transform.lock().map(|g| *g).unwrap_or_default();
                    let (transformed, tw, th) = transform_bgra(&raw, width, height, cur_transform);
                    let factor = downscale_factor(tw, th, cur_fit.0, cur_fit.1);
                    let (scaled, w, h) = box_downscale_bgra(&transformed, tw, th, factor);
                    seq += 1;
                    on_frame(Frame {
                        seq,
                        width: w,
                        height: h,
                        bgra: scaled,
                    });
                }
            })
            .ok();

        Ok(Self {
            child,
            stdin: Some(stdin),
            reader,
        })
    }

    fn feed(&mut self, annex_b: &[u8]) -> std::io::Result<()> {
        if let Some(stdin) = self.stdin.as_mut() {
            stdin.write_all(annex_b)?;
            stdin.flush()?;
        }
        Ok(())
    }
}

impl Drop for FfmpegHevcDecoder {
    fn drop(&mut self) {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(handle) = self.reader.take() {
            let _ = handle.join();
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
                // Y scaled to full range, then the BT.709 matrix (13-bit fixed point).
                let yy = (y - 16) * 1192; // 1.164 * 1024 ≈ 1192
                let r = (yy + 1836 * v + 512) >> 10; // 1.793
                let g = (yy - 547 * u - 213 * v + 512) >> 10; // 0.213 / 0.533
                let b = (yy + 2165 * u + 512) >> 10; // 2.112
                let o = o_row + col * 4;
                out[o] = clamp_u8(b);
                out[o + 1] = clamp_u8(g);
                out[o + 2] = clamp_u8(r);
                out[o + 3] = 255;
            }
        }
        out
    }

    fn clamp_u8(value: i32) -> u8 {
        value.clamp(0, 255) as u8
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

pub use pixels::{box_downscale_bgra, downscale_factor, nv12_to_bgra, transform_bgra};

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
    use super::pixels::{box_downscale_bgra, downscale_factor, nv12_to_bgra};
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
    fn finds_ffmpeg_in_search_dirs_and_builds_low_latency_args() {
        let dir = std::env::temp_dir().join(format!(
            "mcl-ffmpeg-find-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(find_ffmpeg_in_dirs(std::slice::from_ref(&dir)).is_none());
        let fake = dir.join("ffmpeg.exe");
        std::fs::write(&fake, b"").unwrap();
        assert_eq!(
            find_ffmpeg_in_dirs(std::slice::from_ref(&dir)).as_deref(),
            Some(fake.as_path())
        );
        let args = ffmpeg_hevc_args(1080, 2400);
        assert!(args.contains(&"hevc".to_owned()));
        assert!(args.contains(&"bgra".to_owned()));
        assert!(args.contains(&"1080x2400".to_owned()));
        let _ = std::fs::remove_dir_all(&dir);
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
