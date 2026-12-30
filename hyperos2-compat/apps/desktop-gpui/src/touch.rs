//! Touch-drag-to-scroll subclass with inertial fling for Windows GPUI windows.
//!
//! `gpui_platform_windows` / `gpui-fast-windows` only hooks DirectManipulation
//! for `PT_TOUCHPAD` and ignores `WM_POINTER*` (`PT_TOUCH` / `PT_PEN`) events.
//! Subclassing scrollable windows translates single-finger drags into smooth
//! wheel scrolling with post-release fling inertia, while replaying short taps
//! (with a preceding `WM_MOUSEMOVE`) so menus, dropdowns, buttons, and tabs
//! remain responsive on touchscreens.

use mc_mirror::input::{ScrollFling, TouchScrollEnd, TouchScrollTracker, TouchScrollUpdate};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::Pointer::{
    GetPointerInfo, POINTER_FLAG_CANCELED, POINTER_FLAG_INCONTACT, POINTER_INFO,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    KillTimer, PT_PEN, PT_TOUCH, PostMessageW, SPI_GETWHEELSCROLLLINES,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SendMessageW, SetTimer, SystemParametersInfoW,
    WHEEL_DELTA, WM_ACTIVATE, WM_CANCELMODE, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_POINTERCAPTURECHANGED,
    WM_POINTERDOWN, WM_POINTERUP, WM_POINTERUPDATE, WM_TIMER,
};

const SUBCLASS_ID: usize = 0x4D43_4C01;
const FLING_TIMER_ID: usize = 0x4D43_4C11;
const FLING_TICK_MS: u32 = 16;
const MK_LBUTTON: usize = 0x0001;
const WA_INACTIVE: usize = 0;
const WM_POINTERACTIVATE: u32 = 0x024B;
const PA_ACTIVATE: isize = 1;
const WM_TABLET_QUERYSYSTEMGESTURESTATUS: u32 = 0x02CC;
const TABLET_DISABLE_PRESSANDHOLD: isize = 0x0000_0001;
const TABLET_DISABLE_PENTAPFEEDBACK: isize = 0x0000_0008;
const TABLET_DISABLE_PENBARRELFEEDBACK: isize = 0x0000_0010;
const TABLET_DISABLE_FLICKS: isize = 0x0001_0000;
const BASE_DRAG_THRESHOLD_DIPS: f32 = 8.0;
const BASE_PX_PER_LINE_DIPS: f32 = 30.0;

/// Win32 tablet gesture flags disabling press-and-hold right-click circles and
/// system flicks that otherwise hijack touchscreen drags and long presses.
pub(crate) const DISABLE_TABLET_GESTURES: LRESULT = LRESULT(
    TABLET_DISABLE_PRESSANDHOLD
        | TABLET_DISABLE_PENTAPFEEDBACK
        | TABLET_DISABLE_PENBARRELFEEDBACK
        | TABLET_DISABLE_FLICKS,
);

/// Per-window touch-scroll and post-release fling controller.
///
/// Embedded both by [`install_touch_scroll`] (for the main panel and popup
/// pickers) and by the mirror touch subclass (for scrolling controls outside
/// the phone video rectangle, such as the side rail).
pub(crate) struct TouchScrollController {
    tracker: TouchScrollTracker,
    remainder_x: f32,
    remainder_y: f32,
    last_scale: f32,
    fling: Option<ScrollFling>,
    fling_anchor: POINT,
    last_fling_ms: u64,
}

impl TouchScrollController {
    pub(crate) fn new(scale: f32) -> Self {
        Self {
            tracker: TouchScrollTracker::new(
                BASE_DRAG_THRESHOLD_DIPS * scale,
                BASE_PX_PER_LINE_DIPS * scale,
            ),
            remainder_x: 0.0,
            remainder_y: 0.0,
            last_scale: scale,
            fling: None,
            fling_anchor: POINT::default(),
            last_fling_ms: 0,
        }
    }

    fn sync_scale(&mut self, scale: f32) {
        if (self.last_scale - scale).abs() > 0.05 {
            self.tracker = TouchScrollTracker::new(
                BASE_DRAG_THRESHOLD_DIPS * scale,
                BASE_PX_PER_LINE_DIPS * scale,
            );
            self.remainder_x = 0.0;
            self.remainder_y = 0.0;
            self.last_scale = scale;
        }
    }

    pub(crate) fn stop_fling(&mut self, hwnd: HWND) {
        if self.fling.take().is_some() {
            unsafe {
                let _ = KillTimer(Some(hwnd), FLING_TIMER_ID);
            }
        }
        self.remainder_x = 0.0;
        self.remainder_y = 0.0;
    }

    pub(crate) fn cancel_all(&mut self, hwnd: HWND) {
        self.tracker.cancel(None);
        self.stop_fling(hwnd);
    }

    fn start_fling(&mut self, hwnd: HWND, anchor: POINT, vx: f32, vy: f32) {
        self.stop_fling(hwnd);
        let Some(fling) = ScrollFling::start(vx, vy) else {
            return;
        };
        self.fling = Some(fling);
        self.fling_anchor = anchor;
        self.last_fling_ms = now_ms();
        unsafe {
            let _ = SetTimer(Some(hwnd), FLING_TIMER_ID, FLING_TICK_MS, None);
        }
    }

    fn finish_contact(&mut self, hwnd: HWND, info: POINTER_INFO) -> Option<LRESULT> {
        match self.tracker.up_at(info.pointerId, now_ms()) {
            TouchScrollEnd::Ignored => None,
            TouchScrollEnd::Tap => {
                self.stop_fling(hwnd);
                replay_tap(hwnd, info.ptPixelLocation);
                Some(LRESULT(0))
            }
            TouchScrollEnd::Scrolled {
                vx_lines_per_sec,
                vy_lines_per_sec,
            } => {
                self.start_fling(
                    hwnd,
                    info.ptPixelLocation,
                    vx_lines_per_sec,
                    vy_lines_per_sec,
                );
                Some(LRESULT(0))
            }
        }
    }

    /// Processes a Win32 message; returns `Some(lresult)` when handled.
    pub(crate) fn handle_message(
        &mut self,
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        _lparam: LPARAM,
    ) -> Option<LRESULT> {
        match msg {
            WM_TABLET_QUERYSYSTEMGESTURESTATUS => Some(DISABLE_TABLET_GESTURES),
            WM_POINTERACTIVATE => pointer_info(wparam).map(|_| LRESULT(PA_ACTIVATE)),
            WM_KILLFOCUS | WM_CANCELMODE => {
                self.cancel_all(hwnd);
                None
            }
            WM_ACTIVATE if (wparam.0 & 0xFFFF) == WA_INACTIVE => {
                self.cancel_all(hwnd);
                None
            }
            WM_TIMER if wparam.0 == FLING_TIMER_ID => {
                let now = now_ms();
                let dt = now.saturating_sub(self.last_fling_ms).max(1) as f32 / 1000.0;
                self.last_fling_ms = now;
                let step = self.fling.as_mut().and_then(|fling| fling.step(dt));
                if let Some((dx, dy)) = step {
                    send_wheel_delta(hwnd, self.fling_anchor, dx, dy, self);
                } else {
                    self.stop_fling(hwnd);
                }
                Some(LRESULT(0))
            }
            WM_POINTERDOWN => {
                let info = pointer_info(wparam)?;
                self.stop_fling(hwnd);
                self.sync_scale(dpi_scale(hwnd));
                self.tracker
                    .down(
                        info.pointerId,
                        info.ptPixelLocation.x as f32,
                        info.ptPixelLocation.y as f32,
                    )
                    .then_some(LRESULT(0))
            }
            WM_POINTERUPDATE => {
                let info = pointer_info(wparam)?;
                if info.pointerFlags.0 & POINTER_FLAG_CANCELED.0 != 0 {
                    self.tracker.cancel(Some(info.pointerId));
                    self.stop_fling(hwnd);
                    return Some(LRESULT(0));
                }
                if info.pointerFlags.0 & POINTER_FLAG_INCONTACT.0 == 0 {
                    return self.finish_contact(hwnd, info);
                }
                match self.tracker.update_at(
                    info.pointerId,
                    info.ptPixelLocation.x as f32,
                    info.ptPixelLocation.y as f32,
                    now_ms(),
                ) {
                    TouchScrollUpdate::Ignored => None,
                    TouchScrollUpdate::Pending => Some(LRESULT(0)),
                    TouchScrollUpdate::Scroll { dx_lines, dy_lines } => {
                        send_wheel_delta(hwnd, info.ptPixelLocation, dx_lines, dy_lines, self);
                        Some(LRESULT(0))
                    }
                }
            }
            WM_POINTERUP => {
                let info = pointer_info(wparam)?;
                self.finish_contact(hwnd, info)
            }
            WM_POINTERCAPTURECHANGED => {
                let pointer_id = (wparam.0 & 0xFFFF) as u32;
                self.tracker.cancel(Some(pointer_id));
                self.stop_fling(hwnd);
                None
            }
            _ => None,
        }
    }
}

fn now_ms() -> u64 {
    unsafe { GetTickCount64() }
}

pub(crate) fn dpi_scale(hwnd: HWND) -> f32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        1.0
    } else {
        (dpi as f32 / 96.0).max(1.0)
    }
}

fn wheel_scroll_lines() -> f32 {
    let mut lines: u32 = 3;
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWHEELSCROLLLINES,
            0,
            Some((&raw mut lines).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if ok.is_ok() && lines > 0 && lines <= 20 {
        lines as f32
    } else {
        3.0
    }
}

fn pack_point_lparam(x: i32, y: i32) -> LPARAM {
    let lo = (x as i16) as u16 as usize;
    let hi = (y as i16) as u16 as usize;
    LPARAM(((hi << 16) | lo) as isize)
}

fn pointer_info(wparam: WPARAM) -> Option<POINTER_INFO> {
    let pointer_id = (wparam.0 & 0xFFFF) as u32;
    let mut info = POINTER_INFO::default();
    unsafe { GetPointerInfo(pointer_id, &raw mut info) }.ok()?;
    matches!(info.pointerType, PT_TOUCH | PT_PEN).then_some(info)
}

fn send_wheel_delta(
    hwnd: HWND,
    screen_pt: POINT,
    dx_lines: f32,
    dy_lines: f32,
    state: &mut TouchScrollController,
) {
    let units_per_line = WHEEL_DELTA as f32 / wheel_scroll_lines();
    let lparam = pack_point_lparam(screen_pt.x, screen_pt.y);

    if dy_lines.abs() > f32::EPSILON {
        state.remainder_y += dy_lines;
        let units = (state.remainder_y * units_per_line).round() as i32;
        if units != 0 {
            state.remainder_y -= units as f32 / units_per_line;
            let clamped = units.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
            let wparam = WPARAM(((clamped as u16) as usize) << 16);
            unsafe {
                let _ = SendMessageW(hwnd, WM_MOUSEWHEEL, Some(wparam), Some(lparam));
            }
        }
    }

    if dx_lines.abs() > f32::EPSILON {
        state.remainder_x += dx_lines;
        let units = (state.remainder_x * units_per_line).round() as i32;
        if units != 0 {
            state.remainder_x -= units as f32 / units_per_line;
            // Windows horizontal wheel uses positive = scroll right, which GPUI
            // negates (`-wparam.signed_hiword()`); negate here so dragging right
            // moves content right.
            let clamped = (-units).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
            let wparam = WPARAM(((clamped as u16) as usize) << 16);
            unsafe {
                let _ = SendMessageW(hwnd, WM_MOUSEHWHEEL, Some(wparam), Some(lparam));
            }
        }
    }
}

fn replay_tap(hwnd: HWND, screen_pt: POINT) {
    let mut client = screen_pt;
    let _ = unsafe { ScreenToClient(hwnd, &raw mut client) };
    let lparam = pack_point_lparam(client.x, client.y);
    unsafe {
        // Sync GPUI's hover hitbox to the tap location before button-down so
        // menu rows, dropdown items, and buttons fire reliably on touchscreens.
        let _ = PostMessageW(Some(hwnd), WM_MOUSEMOVE, WPARAM(0), lparam);
        let _ = PostMessageW(Some(hwnd), WM_LBUTTONDOWN, WPARAM(MK_LBUTTON), lparam);
        let _ = PostMessageW(Some(hwnd), WM_LBUTTONUP, WPARAM(0), lparam);
    }
}

unsafe extern "system" fn panel_touch_subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _uid: usize,
    ref_data: usize,
) -> LRESULT {
    let ptr = ref_data as *mut TouchScrollController;
    if ptr.is_null() {
        return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    }
    let state = unsafe { &mut *ptr };

    if msg == WM_NCDESTROY {
        state.stop_fling(hwnd);
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(panel_touch_subclass), SUBCLASS_ID);
            drop(Box::from_raw(ptr));
        }
        return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    }

    if let Some(result) = state.handle_message(hwnd, msg, wparam, lparam) {
        return result;
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

/// Installs the `WM_POINTER*` touch-drag-to-scroll subclass on any scrollable
/// GPUI window HWND (main panel, app picker, etc.).
pub fn install_touch_scroll(raw_hwnd: isize) {
    if raw_hwnd == 0 {
        return;
    }
    let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
    let state = Box::into_raw(Box::new(TouchScrollController::new(dpi_scale(hwnd))));
    let ok = unsafe {
        SetWindowSubclass(
            hwnd,
            Some(panel_touch_subclass),
            SUBCLASS_ID,
            state as usize,
        )
    };
    if !ok.as_bool() {
        unsafe { drop(Box::from_raw(state)) };
    }
}

/// Installs the `WM_POINTER*` touch-drag-to-scroll subclass directly from a
/// GPUI window reference.
pub fn install_touch_scroll_for_window(window: &gpui::Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::Win32(raw) = handle.as_raw()
    {
        install_touch_scroll(raw.hwnd.get());
    }
}
