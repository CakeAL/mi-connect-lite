//! Lightweight atomics for per-stage mirror timings, folded into the
//! persistent log every couple of seconds by the mirror window ticker.
//!
//! These only add relaxed atomic operations to the hot path; formatting and
//! file I/O happen on the UI thread once per report window.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static AU_COUNT: AtomicU64 = AtomicU64::new(0);
static AU_BYTES: AtomicU64 = AtomicU64::new(0);
static DECODED: AtomicU64 = AtomicU64::new(0);
static QUEUE_WAIT_NS: AtomicU64 = AtomicU64::new(0);
static QUEUE_MAX_NS: AtomicU64 = AtomicU64::new(0);
static DECODE_NS: AtomicU64 = AtomicU64::new(0);
static DECODE_CALLS: AtomicU64 = AtomicU64::new(0);
static DECODE_ERRORS: AtomicU64 = AtomicU64::new(0);
static DROPPED_INPUT: AtomicU64 = AtomicU64::new(0);
static CONVERT_NS: AtomicU64 = AtomicU64::new(0);
static CONVERT_CALLS: AtomicU64 = AtomicU64::new(0);
static PAINT_COUNT: AtomicU64 = AtomicU64::new(0);
static PAINT_AGE_NS: AtomicU64 = AtomicU64::new(0);
static PAINT_AGE_MAX_NS: AtomicU64 = AtomicU64::new(0);
static LAST_REPORT: Mutex<Option<Instant>> = Mutex::new(None);
/// Most recently produced frame `(seq, ready_at)` so the render path can
/// report how long a frame waited before it was painted.
static LAST_READY: Mutex<Option<(u64, Instant)>> = Mutex::new(None);

/// Counts one access unit arriving from the WFD receiver.
pub fn record_au(bytes: usize) {
    AU_COUNT.fetch_add(1, Ordering::Relaxed);
    AU_BYTES.fetch_add(bytes as u64, Ordering::Relaxed);
}

/// Time an access unit spent queued between the WFD callback and the decoder
/// thread picking it up.
pub fn record_queue_wait(wait: Duration) {
    let ns = wait.as_nanos() as u64;
    QUEUE_WAIT_NS.fetch_add(ns, Ordering::Relaxed);
    QUEUE_MAX_NS.fetch_max(ns, Ordering::Relaxed);
}

/// Time spent inside Media Foundation `ProcessInput`/`ProcessOutput` (and the
/// GPU→staging readback when the DXVA path is active).
pub fn record_decode(took: Duration) {
    DECODE_NS.fetch_add(took.as_nanos() as u64, Ordering::Relaxed);
    DECODE_CALLS.fetch_add(1, Ordering::Relaxed);
}

/// Counts one Media Foundation decode error (waiting for recovery keyframe).
pub fn record_decode_error() {
    DECODE_ERRORS.fetch_add(1, Ordering::Relaxed);
}

/// Counts one non-keyframe access unit dropped because the decoder queue was full.
pub fn record_input_dropped() {
    DROPPED_INPUT.fetch_add(1, Ordering::Relaxed);
}

/// Time spent in the fused NV12 → scaled BGRA conversion.
pub fn record_convert(took: Duration) {
    CONVERT_NS.fetch_add(took.as_nanos() as u64, Ordering::Relaxed);
    CONVERT_CALLS.fetch_add(1, Ordering::Relaxed);
}

/// Counts one completed picture produced by the decoder thread.
pub fn record_decoded() {
    DECODED.fetch_add(1, Ordering::Relaxed);
}

/// Notes when a finished frame was placed in the shared frame slot.
pub fn record_frame_ready(seq: u64) {
    if let Ok(mut guard) = LAST_READY.lock() {
        *guard = Some((seq, Instant::now()));
    }
}

/// Notes that the render path painted `seq` and how old that picture is.
pub fn record_paint(seq: u64) {
    let age = LAST_READY
        .lock()
        .ok()
        .and_then(|guard| {
            guard
                .filter(|(ready_seq, _)| *ready_seq == seq)
                .map(|(_, at)| at.elapsed())
        })
        .unwrap_or_default();
    let ns = age.as_nanos() as u64;
    PAINT_COUNT.fetch_add(1, Ordering::Relaxed);
    PAINT_AGE_NS.fetch_add(ns, Ordering::Relaxed);
    PAINT_AGE_MAX_NS.fetch_max(ns, Ordering::Relaxed);
}

fn take(counter: &AtomicU64) -> u64 {
    counter.swap(0, Ordering::Relaxed)
}

/// Formats and resets the current reporting window. Returns `None` when no
/// mirror activity has been recorded.
pub fn take_summary() -> Option<String> {
    let au = take(&AU_COUNT);
    let bytes = take(&AU_BYTES);
    let decoded = take(&DECODED);
    let queue_wait = take(&QUEUE_WAIT_NS);
    let queue_max = take(&QUEUE_MAX_NS);
    let decode_ns = take(&DECODE_NS);
    let decode_calls = take(&DECODE_CALLS);
    let decode_errors = take(&DECODE_ERRORS);
    let dropped_input = take(&DROPPED_INPUT);
    let convert_ns = take(&CONVERT_NS);
    let convert_calls = take(&CONVERT_CALLS);
    let painted = take(&PAINT_COUNT);
    let paint_age = take(&PAINT_AGE_NS);
    let paint_max = take(&PAINT_AGE_MAX_NS);

    let now = Instant::now();
    let elapsed = {
        let mut last = LAST_REPORT.lock().ok()?;
        let elapsed = last.map_or(2.0, |at| now.duration_since(at).as_secs_f64());
        *last = Some(now);
        elapsed
    };
    if au == 0 && decoded == 0 && painted == 0 && decode_calls == 0 {
        return None;
    }
    let secs = elapsed.max(0.001);
    let mut out = format!(
        "投屏耗时 {secs:.1}s：收 {au} AU（{:.1} fps，{:.0} KB/s）",
        au as f64 / secs,
        bytes as f64 / 1024.0 / secs
    );
    if decode_calls > 0 {
        out.push_str(&format!(
            " | 解码 {} 次 {:.2} ms/次",
            decode_calls,
            decode_ns as f64 / 1_000_000.0 / decode_calls as f64
        ));
    }
    if decode_errors > 0 || dropped_input > 0 {
        out.push_str(&format!(
            " | 异常 err={decode_errors} qdrop={dropped_input}"
        ));
    }
    if queue_wait > 0 || queue_max > 0 {
        out.push_str(&format!(
            " | 排队平均 {:.1} ms 最大 {:.1} ms",
            queue_wait as f64 / 1_000_000.0 / au.max(1) as f64,
            queue_max as f64 / 1_000_000.0
        ));
    }
    if convert_calls > 0 {
        out.push_str(&format!(
            " | 缩放转色 {} 帧 {:.2} ms/帧",
            convert_calls,
            convert_ns as f64 / 1_000_000.0 / convert_calls as f64
        ));
    }
    out.push_str(&format!(
        " | 解出 {decoded} 帧（{:.1} fps）",
        decoded as f64 / secs
    ));
    if painted > 0 {
        out.push_str(&format!(
            " | 上屏 {painted} 帧（{:.1} fps）平均帧龄 {:.0} ms 最大 {:.0} ms",
            painted as f64 / secs,
            paint_age as f64 / 1_000_000.0 / painted as f64,
            paint_max as f64 / 1_000_000.0
        ));
    }
    Some(out)
}
