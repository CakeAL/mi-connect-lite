//! Direct multi-touch `WM_POINTER*` subclass for Windows mirror windows.
//!
//! Because mirror video renders through an in-window DirectComposition visual
//! rather than a separate popup HWND, every `WM_POINTER*` contact lands directly
//! on the GPUI mirror window. Contacts inside the fitted phone video rectangle
//! feed the shared Rust [`mc_mirror::input::TouchTracker`] (supporting full
//! multi-touch), while contacts outside the video rectangle (such as the side
//! rail) fall through to [`crate::touch::TouchScrollController`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mc_core::mirror::{AspectLockBounds, ResizeEdge, aspect_locked_outer_rect};
use mc_daemon::native_mirror::MirrorInputCommand;
use mc_mirror::input::{FitRect, PhonePoint, TouchTracker, to_phone_point};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, ScreenToClient,
};
use windows::Win32::UI::Input::Pointer::{
    GetPointerInfo, POINTER_FLAG_CANCELED, POINTER_FLAG_INCONTACT, POINTER_INFO,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindowRect, PT_PEN, PT_TOUCH, SetForegroundWindow, WM_ACTIVATE,
    WM_CANCELMODE, WM_KILLFOCUS, WM_NCDESTROY, WM_POINTERCAPTURECHANGED, WM_POINTERDOWN,
    WM_POINTERUP, WM_POINTERUPDATE, WM_SIZING, WM_TIMER, WMSZ_BOTTOM, WMSZ_BOTTOMLEFT,
    WMSZ_BOTTOMRIGHT, WMSZ_LEFT, WMSZ_RIGHT, WMSZ_TOP, WMSZ_TOPLEFT, WMSZ_TOPRIGHT,
};

use super::MirrorLink;
use crate::touch::{DISABLE_TABLET_GESTURES, TouchScrollController, dpi_scale};

const SUBCLASS_ID: usize = 0x4D43_4C02;
const DUPLICATE_CLICK_WINDOW: Duration = Duration::from_millis(200);
const DUPLICATE_CLICK_RADIUS_LOGICAL: f32 = 28.0;
const WA_INACTIVE: usize = 0;
const WM_POINTERACTIVATE: u32 = 0x024B;
const PA_ACTIVATE: isize = 1;
const WM_TABLET_QUERYSYSTEMGESTURESTATUS: u32 = 0x02CC;

/// Returns whether a mouse-down right after a direct touch lift is likely a
/// duplicate synthesized click for the same contact.
pub fn is_duplicate_post_touch_click(
    last_up: Option<(Instant, f32, f32)>,
    x: f32,
    y: f32,
    now: Instant,
) -> bool {
    let Some((at, lx, ly)) = last_up else {
        return false;
    };
    if now.saturating_duration_since(at) >= DUPLICATE_CLICK_WINDOW {
        return false;
    }
    let dx = x - lx;
    let dy = y - ly;
    dx * dx + dy * dy <= DUPLICATE_CLICK_RADIUS_LOGICAL * DUPLICATE_CLICK_RADIUS_LOGICAL
}

/// Latest logical canvas placement and video size synced from `MirrorView`.
#[derive(Debug, Clone, Copy)]
pub struct MirrorTouchGeometry {
    /// Canvas left edge in window logical coordinates.
    pub origin_x: f32,
    /// Canvas top edge in window logical coordinates.
    pub origin_y: f32,
    /// Fitted video rectangle in canvas logical coordinates.
    pub fit: FitRect,
    /// Phone video width in pixels.
    pub video_w: u32,
    /// Phone video height in pixels.
    pub video_h: u32,
    /// Whether interactive window resizing must lock to the video aspect ratio.
    pub lock_aspect: bool,
    /// Logical width occupied by non-canvas chrome (e.g. side rail).
    pub chrome_w_logical: f32,
    /// Logical height occupied by non-canvas chrome (bottom dock + banners).
    pub chrome_h_logical: f32,
}

impl Default for MirrorTouchGeometry {
    fn default() -> Self {
        Self {
            origin_x: 0.0,
            origin_y: 0.0,
            fit: FitRect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            },
            video_w: 0,
            video_h: 0,
            lock_aspect: false,
            chrome_w_logical: 0.0,
            chrome_h_logical: 0.0,
        }
    }
}

struct MirrorTouchState {
    geometry: Arc<Mutex<MirrorTouchGeometry>>,
    link: MirrorLink,
    tracker: TouchTracker,
    active: Arc<AtomicBool>,
    last_up: Arc<Mutex<Option<(Instant, f32, f32)>>>,
    chrome_scroll: TouchScrollController,
}

impl MirrorTouchState {
    fn sync_active(&self) {
        self.active
            .store(!self.tracker.is_empty(), Ordering::Relaxed);
    }

    fn cancel_everything(&mut self, hwnd: HWND) {
        send_frame(&self.link, self.tracker.cancel_all());
        self.sync_active();
        self.chrome_scroll.cancel_all(hwnd);
    }

    fn record_up(&self, hwnd: HWND, screen_pt: POINT) {
        let mut client = screen_pt;
        let _ = unsafe { ScreenToClient(hwnd, &raw mut client) };
        let scale = dpi_scale(hwnd);
        if let Ok(mut guard) = self.last_up.lock() {
            *guard = Some((
                Instant::now(),
                client.x as f32 / scale,
                client.y as f32 / scale,
            ));
        }
    }

    fn finish_video_contact(&mut self, hwnd: HWND, host_id: u64, screen_pt: POINT) {
        let geometry = self.geometry.lock().map(|g| *g).unwrap_or_default();
        let pt = screen_to_phone(hwnd, screen_pt, geometry, true);
        let frame = self
            .tracker
            .pointer_up(host_id, pt.map(|p| p.x), pt.map(|p| p.y));
        self.sync_active();
        if self.tracker.is_empty() {
            self.record_up(hwnd, screen_pt);
        }
        send_frame(&self.link, frame);
    }
}

fn pointer_touch_info(wparam: WPARAM) -> Option<POINTER_INFO> {
    let pointer_id = (wparam.0 & 0xFFFF) as u32;
    let mut info = POINTER_INFO::default();
    unsafe { GetPointerInfo(pointer_id, &raw mut info) }.ok()?;
    matches!(info.pointerType, PT_TOUCH | PT_PEN).then_some(info)
}

fn screen_to_phone(
    hwnd: HWND,
    screen_pt: POINT,
    geometry: MirrorTouchGeometry,
    clamp_to_fit: bool,
) -> Option<PhonePoint> {
    if geometry.fit.is_empty() || geometry.video_w == 0 || geometry.video_h == 0 {
        return None;
    }
    let mut client = screen_pt;
    let _ = unsafe { ScreenToClient(hwnd, &raw mut client) };
    let scale = dpi_scale(hwnd);
    let mut local_x = client.x as f32 / scale - geometry.origin_x;
    let mut local_y = client.y as f32 / scale - geometry.origin_y;
    if clamp_to_fit {
        let max_x = (geometry.fit.x + geometry.fit.w - 0.5).max(geometry.fit.x);
        let max_y = (geometry.fit.y + geometry.fit.h - 0.5).max(geometry.fit.y);
        local_x = local_x.clamp(geometry.fit.x, max_x);
        local_y = local_y.clamp(geometry.fit.y, max_y);
    }
    to_phone_point(
        local_x,
        local_y,
        geometry.fit,
        geometry.video_w,
        geometry.video_h,
    )
}

fn resize_edge_from_wmsz(wmsz: u32) -> Option<ResizeEdge> {
    match wmsz {
        WMSZ_LEFT => Some(ResizeEdge::Left),
        WMSZ_RIGHT => Some(ResizeEdge::Right),
        WMSZ_TOP => Some(ResizeEdge::Top),
        WMSZ_BOTTOM => Some(ResizeEdge::Bottom),
        WMSZ_TOPLEFT => Some(ResizeEdge::TopLeft),
        WMSZ_TOPRIGHT => Some(ResizeEdge::TopRight),
        WMSZ_BOTTOMLEFT => Some(ResizeEdge::BottomLeft),
        WMSZ_BOTTOMRIGHT => Some(ResizeEdge::BottomRight),
        _ => None,
    }
}

fn lock_sizing_rect(hwnd: HWND, edge: ResizeEdge, geometry: MirrorTouchGeometry, rect: &mut RECT) {
    if !geometry.lock_aspect || geometry.video_w == 0 || geometry.video_h == 0 {
        return;
    }
    let mut outer = RECT::default();
    let mut client = RECT::default();
    if unsafe { GetWindowRect(hwnd, &raw mut outer).is_err() }
        || unsafe { GetClientRect(hwnd, &raw mut client).is_err() }
    {
        return;
    }
    let nc_w = ((outer.right - outer.left) - (client.right - client.left)).max(0);
    let nc_h = ((outer.bottom - outer.top) - (client.bottom - client.top)).max(0);
    let scale = dpi_scale(hwnd);
    let chrome_w = nc_w + (geometry.chrome_w_logical.max(0.0) * scale).round() as i32;
    let chrome_h = nc_h + (geometry.chrome_h_logical.max(0.0) * scale).round() as i32;
    let min_canvas = (220.0 * scale).round().max(120.0) as i32;

    let work_area = unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>()).unwrap_or(0),
            ..Default::default()
        };
        GetMonitorInfoW(monitor, &raw mut info)
            .as_bool()
            .then_some([
                info.rcWork.left,
                info.rcWork.top,
                info.rcWork.right,
                info.rcWork.bottom,
            ])
    };

    let adjusted = aspect_locked_outer_rect(
        [rect.left, rect.top, rect.right, rect.bottom],
        edge,
        AspectLockBounds {
            phone_w: geometry.video_w,
            phone_h: geometry.video_h,
            chrome_w,
            chrome_h,
            min_canvas_w: min_canvas,
            min_canvas_h: min_canvas,
            work_area,
        },
    );
    rect.left = adjusted[0];
    rect.top = adjusted[1];
    rect.right = adjusted[2];
    rect.bottom = adjusted[3];
}

fn send_frame(link: &MirrorLink, frame: Option<mc_mirror::wire::ProtoFinger>) {
    if let Some(frame) = frame {
        (link.send)(MirrorInputCommand::TouchFrame(frame));
    }
}

unsafe extern "system" fn mirror_touch_subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _uid: usize,
    ref_data: usize,
) -> LRESULT {
    let ptr = ref_data as *mut MirrorTouchState;
    if ptr.is_null() {
        return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    }
    let state = unsafe { &mut *ptr };

    match msg {
        WM_NCDESTROY => {
            state.active.store(false, Ordering::Relaxed);
            state.chrome_scroll.stop_fling(hwnd);
            unsafe {
                let _ = RemoveWindowSubclass(hwnd, Some(mirror_touch_subclass), SUBCLASS_ID);
                drop(Box::from_raw(ptr));
            }
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_SIZING => {
            if let Some(edge) = resize_edge_from_wmsz(wparam.0 as u32)
                && lparam.0 != 0
            {
                let geometry = state.geometry.lock().map(|g| *g).unwrap_or_default();
                if geometry.lock_aspect && geometry.video_w > 0 && geometry.video_h > 0 {
                    let rect = unsafe { &mut *(lparam.0 as *mut RECT) };
                    lock_sizing_rect(hwnd, edge, geometry, rect);
                    return LRESULT(1);
                }
            }
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_TABLET_QUERYSYSTEMGESTURESTATUS => DISABLE_TABLET_GESTURES,
        WM_POINTERACTIVATE => {
            if pointer_touch_info(wparam).is_some() {
                return LRESULT(PA_ACTIVATE);
            }
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_KILLFOCUS | WM_CANCELMODE => {
            state.cancel_everything(hwnd);
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_ACTIVATE if (wparam.0 & 0xFFFF) == WA_INACTIVE => {
            state.cancel_everything(hwnd);
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_TIMER => {
            if let Some(res) = state
                .chrome_scroll
                .handle_message(hwnd, msg, wparam, lparam)
            {
                return res;
            }
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_POINTERDOWN => {
            let Some(info) = pointer_touch_info(wparam) else {
                return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            };
            let geometry = state.geometry.lock().map(|g| *g).unwrap_or_default();
            if let Some(pt) = screen_to_phone(hwnd, info.ptPixelLocation, geometry, false) {
                state.chrome_scroll.stop_fling(hwnd);
                if state.tracker.is_empty() {
                    unsafe {
                        let _ = SetForegroundWindow(hwnd);
                    }
                }
                let frame = state
                    .tracker
                    .pointer_down(u64::from(info.pointerId), pt.x, pt.y);
                state.sync_active();
                send_frame(&state.link, frame);
                return LRESULT(0);
            }
            if let Some(res) = state
                .chrome_scroll
                .handle_message(hwnd, msg, wparam, lparam)
            {
                return res;
            }
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_POINTERUPDATE => {
            let Some(info) = pointer_touch_info(wparam) else {
                return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            };
            let host_id = u64::from(info.pointerId);
            if !state.tracker.contains(host_id) {
                if let Some(res) = state
                    .chrome_scroll
                    .handle_message(hwnd, msg, wparam, lparam)
                {
                    return res;
                }
                return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            }
            if info.pointerFlags.0 & POINTER_FLAG_CANCELED.0 != 0 {
                send_frame(&state.link, state.tracker.cancel_all());
                state.sync_active();
                return LRESULT(0);
            }
            if info.pointerFlags.0 & POINTER_FLAG_INCONTACT.0 == 0 {
                state.finish_video_contact(hwnd, host_id, info.ptPixelLocation);
                return LRESULT(0);
            }
            let geometry = state.geometry.lock().map(|g| *g).unwrap_or_default();
            if let Some(pt) = screen_to_phone(hwnd, info.ptPixelLocation, geometry, true) {
                send_frame(&state.link, state.tracker.pointer_move(host_id, pt.x, pt.y));
            }
            LRESULT(0)
        }
        WM_POINTERUP => {
            let Some(info) = pointer_touch_info(wparam) else {
                return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            };
            let host_id = u64::from(info.pointerId);
            if !state.tracker.contains(host_id) {
                if let Some(res) = state
                    .chrome_scroll
                    .handle_message(hwnd, msg, wparam, lparam)
                {
                    return res;
                }
                return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            }
            state.finish_video_contact(hwnd, host_id, info.ptPixelLocation);
            LRESULT(0)
        }
        WM_POINTERCAPTURECHANGED => {
            let host_id = u64::from((wparam.0 & 0xFFFF) as u32);
            if state.tracker.contains(host_id) {
                send_frame(&state.link, state.tracker.pointer_up(host_id, None, None));
                state.sync_active();
                return LRESULT(0);
            }
            let _ = state
                .chrome_scroll
                .handle_message(hwnd, msg, wparam, lparam);
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        _ => unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) },
    }
}

/// Installs the direct multi-touch subclass on a mirror window HWND.
pub fn install_mirror_touch(
    raw_hwnd: isize,
    geometry: Arc<Mutex<MirrorTouchGeometry>>,
    link: MirrorLink,
    active: Arc<AtomicBool>,
    last_up: Arc<Mutex<Option<(Instant, f32, f32)>>>,
) {
    if raw_hwnd == 0 {
        return;
    }
    let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
    let state = Box::into_raw(Box::new(MirrorTouchState {
        geometry,
        link,
        tracker: TouchTracker::new(),
        active,
        last_up,
        chrome_scroll: TouchScrollController::new(dpi_scale(hwnd)),
    }));
    let ok = unsafe {
        SetWindowSubclass(
            hwnd,
            Some(mirror_touch_subclass),
            SUBCLASS_ID,
            state as usize,
        )
    };
    if !ok.as_bool() {
        unsafe { drop(Box::from_raw(state)) };
    }
}
