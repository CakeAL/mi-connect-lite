//! Win32 notification-area icon for the GPUI shell.
//!
//! The tray owns a hidden message window on its own thread. Left click
//! raises the GPUI panel window, right click opens a small menu with an
//! exit entry that asks the GPUI loop to shut down gracefully.

use std::collections::VecDeque;
use std::os::windows::process::CommandExt as _;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use windows::Win32::Foundation::{
    CloseHandle, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, PROCESS_NAME_FORMAT,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    ILCreateFromPathW, ILFindLastID, ILFree, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO,
    NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFY_ICON_DATA_FLAGS, NOTIFY_ICON_INFOTIP_FLAGS,
    NOTIFYICONDATAW, SHOpenFolderAndSelectItems, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, BringWindowToTop, CW_USEDEFAULT, CallNextHookEx, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyMenu, DispatchMessageW, EnumWindows, FindWindowW, GA_PARENT, GA_ROOT,
    GetAncestor, GetClassNameW, GetClientRect, GetCursorPos, GetForegroundWindow, GetMessageW,
    GetWindowRect, GetWindowThreadProcessId, HICON, HWND_NOTOPMOST, HWND_TOPMOST, IMAGE_ICON,
    IsWindowVisible, LR_LOADFROMFILE, LoadImageW, MENU_ITEM_FLAGS, MSLLHOOKSTRUCT, PostMessageW,
    RegisterClassW, SPI_GETCLIENTAREAANIMATION, SPI_GETWORKAREA, SW_HIDE, SW_SHOW, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SetForegroundWindow, SetWindowPos, SetWindowsHookExW, ShowWindow, SystemParametersInfoW,
    TPM_BOTTOMALIGN, TPM_RETURNCMD, TPM_RIGHTALIGN, TRACK_POPUP_MENU_FLAGS, TrackPopupMenuEx,
    TranslateMessage, UnhookWindowsHookEx, WH_MOUSE_LL, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONUP, WNDCLASSW, WindowFromPoint,
};
use windows::core::{BOOL, PCWSTR, w};

/// Set when the tray menu asks the app to exit; the close interceptor then
/// lets the window go instead of hiding it.
pub static QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);
static APP_QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);
static SHELF_CLOSE_REQUESTED: AtomicBool = AtomicBool::new(false);

/// The resident GPUI panel lives for the lifetime of this process.
static PANEL_HWND: OnceLock<isize> = OnceLock::new();

/// Base message id for tray callback events.
const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
/// Internal watcher hook used to exercise the shelf in diagnostics.
const WM_SHELF_SHOW: u32 = WM_APP + 2;
/// Ends a shelf preview the same way releasing a drag does.
const WM_SHELF_HIDE: u32 = WM_APP + 3;
/// Win32 power broadcast sent to top-level windows when the system suspends or wakes.
const WM_POWERBROADCAST: u32 = 0x0218;
/// System resumed from sleep/hibernation following user activity.
const PBT_APMRESUMESUSPEND: usize = 0x0007;
/// System resumed automatically from a low-power state.
const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;
/// Menu command: show the panel.
const CMD_SHOW: usize = 1;
/// Menu command: open the floating quick-send drop shelf.
const CMD_SHELF: usize = 3;
/// Menu command: quit the app.
const CMD_QUIT: usize = 2;

/// Window title of the compact drag-and-drop send shelf.
pub const SHELF_TITLE: &str = "MiConnectLite 快传";

/// Whether the global file-drag hook may pop the floating quick-send shelf.
static DROP_SHELF_ENABLED: AtomicBool = AtomicBool::new(true);
/// A file drag is in progress: the poll loop should show the send shelf.
static SHELF_SHOW_REQUESTED: AtomicBool = AtomicBool::new(false);
/// The user released a drag that had shown the shelf.
static SHELF_RELEASE_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Configuration controlling global file-drag detection for the quick-send shelf.
#[derive(Debug, Clone)]
struct DropShelfHookConfig {
    hotzone_enabled: bool,
    extra_sources: Vec<String>,
}

impl Default for DropShelfHookConfig {
    fn default() -> Self {
        Self {
            hotzone_enabled: false,
            extra_sources: Vec::new(),
        }
    }
}

static DROP_SHELF_CONFIG: OnceLock<std::sync::Mutex<DropShelfHookConfig>> = OnceLock::new();

fn drop_shelf_config() -> &'static std::sync::Mutex<DropShelfHookConfig> {
    DROP_SHELF_CONFIG.get_or_init(|| std::sync::Mutex::new(DropShelfHookConfig::default()))
}

/// Updates the global quick-send shelf toggle, corner-hotzone switch, and
/// user-configured third-party file manager class/process names.
pub fn set_drop_shelf_config(enabled: bool, hotzone_enabled: bool, extra_sources: &[String]) {
    DROP_SHELF_ENABLED.store(enabled, Ordering::SeqCst);
    let mut cfg = drop_shelf_config()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    cfg.hotzone_enabled = hotzone_enabled;
    cfg.extra_sources = extra_sources.to_vec();
}

/// State of the left-button gesture followed by the global mouse hook.
#[derive(Default)]
struct DragTracker {
    machine: mc_core::drag_source::GlobalDragStateMachine,
    top_hwnd: isize,
    work_area: Option<mc_core::drag_source::WindowRect>,
    dpi_scale: f32,
    last_sys_drag_probe_ms: u64,
    cached_proc: Option<(u32, Option<String>)>,
}

static DRAG_TRACKER: OnceLock<std::sync::Mutex<DragTracker>> = OnceLock::new();

fn drag_tracker() -> &'static std::sync::Mutex<DragTracker> {
    DRAG_TRACKER.get_or_init(|| std::sync::Mutex::new(DragTracker::default()))
}

fn rect_from_win32(rect: RECT) -> mc_core::drag_source::WindowRect {
    mc_core::drag_source::WindowRect {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    }
}

unsafe fn query_window_rect(hwnd: HWND) -> Option<mc_core::drag_source::WindowRect> {
    if hwnd.0.is_null() {
        return None;
    }
    let mut rect = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rect) }
        .ok()
        .map(|()| rect_from_win32(rect))
}

unsafe fn collect_window_classes(hwnd: HWND) -> Vec<String> {
    let mut classes = Vec::with_capacity(6);
    let mut current = hwnd;
    for _ in 0..8 {
        if current.0.is_null() {
            break;
        }
        let mut buf = [0_u16; 64];
        let len = unsafe { GetClassNameW(current, &mut buf) };
        if len > 0 {
            classes.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        let parent = unsafe { GetAncestor(current, GA_PARENT) };
        if parent == current || parent.0.is_null() {
            break;
        }
        current = parent;
    }
    classes
}

unsafe fn process_name_for_hwnd(
    hwnd: HWND,
    cache: &mut Option<(u32, Option<String>)>,
) -> Option<String> {
    let mut pid = 0_u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
    if let Some((cached_pid, cached_name)) = cache
        && *cached_pid == pid
    {
        return cached_name.clone();
    }
    let resolved = unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
            .ok()
            .and_then(|handle| {
                let mut buf = [0_u16; 260];
                let mut len = buf.len() as u32;
                let ok = QueryFullProcessImageNameW(
                    handle,
                    PROCESS_NAME_FORMAT(0),
                    windows::core::PWSTR(buf.as_mut_ptr()),
                    &mut len,
                )
                .is_ok();
                let _ = CloseHandle(handle);
                if !ok || len == 0 {
                    return None;
                }
                let full = String::from_utf16_lossy(&buf[..len as usize]);
                std::path::Path::new(&full)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_owned)
            })
    };
    *cache = Some((pid, resolved.clone()));
    resolved
}

unsafe fn work_area_for_point(pt: POINT) -> Option<mc_core::drag_source::WindowRect> {
    let monitor = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    if !monitor.is_invalid() {
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(monitor, &mut info).as_bool() } {
            return Some(rect_from_win32(info.rcWork));
        }
    }
    let mut area = RECT::default();
    unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut area as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .ok()
    .map(|()| rect_from_win32(area))
}

unsafe fn is_sys_drag_image_visible() -> bool {
    let Ok(hwnd) = (unsafe { FindWindowW(w!("SysDragImage"), PCWSTR::null()) }) else {
        return false;
    };
    !hwnd.0.is_null() && unsafe { IsWindowVisible(hwnd).as_bool() }
}

/// Global low-level mouse hook: detects file drags across Explorer, built-in
/// and user-configured third-party file managers, generic OLE `SysDragImage`
/// sessions, and the bottom-right quick-send hotzone. Never blocks input.
unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && DROP_SHELF_ENABLED.load(Ordering::Relaxed) {
        let message = wparam.0 as u32;
        if matches!(message, WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP) {
            let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
            match message {
                WM_LBUTTONDOWN => {
                    let start = unsafe { WindowFromPoint(info.pt) };
                    let top = if start.0.is_null() {
                        HWND::default()
                    } else {
                        let root = unsafe { GetAncestor(start, GA_ROOT) };
                        if root.0.is_null() { start } else { root }
                    };
                    let classes = unsafe { collect_window_classes(start) };
                    let class_refs: Vec<&str> = classes.iter().map(String::as_str).collect();
                    let top_rect = unsafe { query_window_rect(top) };
                    let dpi_scale = if top.0.is_null() {
                        1.0
                    } else {
                        crate::touch::dpi_scale(top)
                    };
                    let work_area = unsafe { work_area_for_point(info.pt) };
                    let (hotzone_enabled, extra_sources) = {
                        let cfg = drop_shelf_config()
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        (cfg.hotzone_enabled, cfg.extra_sources.clone())
                    };
                    let mut tracker = drag_tracker()
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let proc_name = if top.0.is_null() {
                        None
                    } else {
                        unsafe { process_name_for_hwnd(top, &mut tracker.cached_proc) }
                    };
                    tracker.top_hwnd = top.0 as isize;
                    tracker.work_area = work_area;
                    tracker.dpi_scale = dpi_scale;
                    tracker.last_sys_drag_probe_ms = 0;
                    let probe = mc_core::drag_source::DragSourceProbe {
                        class_names: &class_refs,
                        process_name: proc_name.as_deref(),
                        top_rect,
                        cursor_x: info.pt.x,
                        cursor_y: info.pt.y,
                        dpi_scale,
                    };
                    tracker
                        .machine
                        .on_button_down(&probe, &extra_sources, hotzone_enabled);
                }
                WM_MOUSEMOVE => {
                    let triggered = {
                        let mut tracker = drag_tracker()
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if !tracker.machine.should_probe_move(info.pt.x, info.pt.y) {
                            false
                        } else {
                            let top = HWND(tracker.top_hwnd as *mut core::ffi::c_void);
                            let current_rect = unsafe { query_window_rect(top) };
                            let now_ms = unsafe { GetTickCount64() };
                            let sys_drag =
                                if now_ms.saturating_sub(tracker.last_sys_drag_probe_ms) >= 35 {
                                    tracker.last_sys_drag_probe_ms = now_ms;
                                    unsafe { is_sys_drag_image_visible() }
                                } else {
                                    false
                                };
                            let work_area = tracker.work_area;
                            let dpi_scale = tracker.dpi_scale.max(1.0);
                            tracker.machine.on_move(
                                info.pt.x,
                                info.pt.y,
                                current_rect,
                                sys_drag,
                                work_area,
                                dpi_scale,
                            )
                        }
                    };
                    if triggered {
                        SHELF_SHOW_REQUESTED.store(true, Ordering::SeqCst);
                        notify_ui_wake();
                    }
                }
                WM_LBUTTONUP => {
                    let released = {
                        let mut tracker = drag_tracker()
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        tracker.top_hwnd = 0;
                        tracker.machine.on_button_up()
                    };
                    if released {
                        SHELF_RELEASE_REQUESTED.store(true, Ordering::SeqCst);
                        notify_ui_wake();
                    }
                }
                _ => {}
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Consumes the show request produced by a detected file drag.
pub fn take_shelf_show_request() -> bool {
    SHELF_SHOW_REQUESTED.swap(false, Ordering::SeqCst)
}

/// Consumes the mouse-release request that ends a file drag.
pub fn take_shelf_release_request() -> bool {
    SHELF_RELEASE_REQUESTED.swap(false, Ordering::SeqCst)
}

/// Whether the tray menu asked for an exit.
#[must_use]
pub fn quit_requested() -> bool {
    QUIT_REQUESTED.load(Ordering::SeqCst)
}

/// Requests an ordinary GPUI shutdown. The main-thread poller consumes this
/// flag and calls `cx.quit()`; posting `WM_QUIT` from the tray thread skips
/// window teardown and can hang while the quick-send shelf is alive.
pub(crate) fn request_app_quit() {
    QUIT_REQUESTED.store(true, Ordering::SeqCst);
    APP_QUIT_REQUESTED.store(true, Ordering::SeqCst);
    notify_ui_wake();
}

/// Consumes a tray-initiated application quit request on the GPUI thread.
pub fn take_app_quit_request() -> bool {
    APP_QUIT_REQUESTED.swap(false, Ordering::SeqCst)
}

/// Requests the main-thread poller to hide the quick-send shelf.
pub(crate) fn request_shelf_close() {
    SHELF_CLOSE_REQUESTED.store(true, Ordering::SeqCst);
    notify_ui_wake();
}

/// Consumes a pending shelf close request.
pub fn take_shelf_close_request() -> bool {
    SHELF_CLOSE_REQUESTED.swap(false, Ordering::SeqCst)
}

/// Starts the tray icon thread.
pub fn start() -> Result<(), String> {
    let icon_path = write_icon_file()?;
    std::thread::Builder::new()
        .name("mcl-tray".to_owned())
        .spawn(move || tray_thread(icon_path))
        .map_err(|error| format!("无法启动托盘线程：{error}"))?;
    Ok(())
}

static UI_WAKE: OnceLock<(std::sync::Mutex<bool>, std::sync::Condvar)> = OnceLock::new();

fn ui_wake_pair() -> &'static (std::sync::Mutex<bool>, std::sync::Condvar) {
    UI_WAKE.get_or_init(|| (std::sync::Mutex::new(false), std::sync::Condvar::new()))
}

/// Wakes the main GPUI poller immediately when tray input or worker events arrive.
pub fn notify_ui_wake() {
    let (lock, cv) = ui_wake_pair();
    if let Ok(mut pending) = lock.lock() {
        *pending = true;
        cv.notify_all();
    }
}

/// Blocks on the background executor thread until [`notify_ui_wake`] fires or `timeout` elapses.
pub fn wait_ui_wake(timeout: std::time::Duration) {
    let (lock, cv) = ui_wake_pair();
    if let Ok(mut pending) = lock.lock() {
        if !*pending {
            let result = cv.wait_timeout(pending, timeout);
            if let Ok((guard, _)) = result {
                pending = guard;
            } else {
                return;
            }
        }
        *pending = false;
    }
}

/// Applies Win11 rounded corners and transient Mica/Acrylic backdrop safely
/// (older Windows builds ignore unsupported DWM attributes gracefully).
fn apply_win11_panel_chrome(hwnd: HWND) {
    use windows::Win32::Graphics::Dwm::{
        DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMSBT_TRANSIENTWINDOW,
        DWMWCP_ROUND, DwmSetWindowAttribute,
    };
    let corner = DWMWCP_ROUND;
    let backdrop = DWMSBT_TRANSIENTWINDOW;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast(),
            u32::try_from(std::mem::size_of_val(&corner)).unwrap_or(4),
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&raw const backdrop).cast(),
            u32::try_from(std::mem::size_of_val(&backdrop)).unwrap_or(4),
        );
    }
}

/// Bind the main window once, before the tray thread starts.
pub fn bind_panel(window: &gpui::Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::Win32(raw) = handle.as_raw()
    {
        let hwnd = raw.hwnd.get();
        let _ = PANEL_HWND.set(hwnd);
        apply_win11_panel_chrome(HWND(hwnd as *mut core::ffi::c_void));
        crate::touch::install_touch_scroll(hwnd);
    }
}

/// The shelf window belonging to this process, if it has been created yet.
fn own_shelf_hwnd() -> Option<HWND> {
    let title = to_wide(SHELF_TITLE);
    let hwnd = unsafe { FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) }.ok()?;
    let mut pid = 0_u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    (pid == std::process::id() && !hwnd.0.is_null()).then_some(hwnd)
}

/// Whether the drag-and-drop shelf is currently on screen.
#[must_use]
pub fn is_shelf_window_visible() -> bool {
    own_shelf_hwnd().is_some_and(|hwnd| unsafe { IsWindowVisible(hwnd).as_bool() })
}

/// Whether the main panel is currently on screen.
#[must_use]
pub fn is_panel_window_visible() -> bool {
    find_panel_hwnd().is_some_and(|hwnd| unsafe { IsWindowVisible(hwnd).as_bool() })
}

/// Shows the send shelf fixed in the bottom-right corner of the primary work
/// area, topmost over normal windows, without taking focus away from the
/// window the file is being dragged from.
pub fn show_shelf_window() {
    let Some(hwnd) = own_shelf_hwnd() else {
        return;
    };
    unsafe {
        // Position and size explicitly in physical pixels. `SetWindowPos`
        // takes the outer window rect, while GPUI lays the view out for the
        // client area; add the invisible DWM frame so the `SHELF_W x SHELF_H`
        // DIP content fits without clipping.
        let mut area = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut area as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) as f32;
        let scale = if dpi > 0.0 { dpi / 96.0 } else { 1.0 };
        let width = (crate::drop_shelf::SHELF_W * scale).round() as i32;
        let height = (crate::drop_shelf::SHELF_H * scale).round() as i32;
        let mut outer = RECT::default();
        let mut client = RECT::default();
        let _ = GetWindowRect(hwnd, &mut outer);
        let _ = GetClientRect(hwnd, &mut client);
        let frame_w = ((outer.right - outer.left) - (client.right - client.left)).max(0);
        let frame_h = ((outer.bottom - outer.top) - (client.bottom - client.top)).max(0);
        let outer_width = width + frame_w;
        let outer_height = height + frame_h;
        // Always pin the quick-send shelf to the bottom-right corner of the
        // primary work area instead of following the last tray click (which
        // moves into Windows' hidden overflow flyout when collapsed).
        let margin = (8.0 * scale).round() as i32;
        let popup_gap = (12.0 * scale).round() as i32;
        let mut x = area.right - outer_width - popup_gap;
        let mut y = area.bottom - outer_height - popup_gap;
        if x < area.left + margin {
            x = area.left + margin;
        }
        if x + outer_width > area.right - margin {
            x = area.right - outer_width - margin;
        }
        if y < area.top + margin {
            y = area.top + margin;
        }
        if y + outer_height > area.bottom - margin {
            y = area.bottom - outer_height - margin;
        }
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            outer_width,
            outer_height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

fn fit_axis(origin: i32, extent: i32, start: i32, end: i32) -> i32 {
    origin.clamp(start, (end - extent).max(start))
}

/// Centre a rotated phone or keep the video anchored when expanding the toolbar.
/// Move only as far as needed to fit the monitor's work area.
pub fn fit_own_window_content(
    window: &mut gpui::Window,
    content_width: f32,
    content_height: f32,
    centre: bool,
) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };

    let hwnd = {
        let Ok(handle) = window.window_handle() else {
            return false;
        };
        let RawWindowHandle::Win32(raw) = handle.as_raw() else {
            return false;
        };
        HWND(raw.hwnd.get() as *mut core::ffi::c_void)
    };
    unsafe {
        let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd);
        let scale = if dpi > 0 {
            f64::from(dpi) / 96.0
        } else {
            f64::from(window.scale_factor())
        };
        let mut outer = RECT::default();
        let mut client = RECT::default();
        if GetWindowRect(hwnd, &mut outer).is_err() || GetClientRect(hwnd, &mut client).is_err() {
            return false;
        }
        let frame_w = ((outer.right - outer.left) - (client.right - client.left)).max(0);
        let frame_h = ((outer.bottom - outer.top) - (client.bottom - client.top)).max(0);
        let target_w =
            ((f64::from(content_width.max(1.0)) * scale).round() as i32).saturating_add(frame_w);
        let target_h =
            ((f64::from(content_height.max(1.0)) * scale).round() as i32).saturating_add(frame_h);

        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>()).unwrap_or(0),
            ..Default::default()
        };
        let mut work = RECT::default();
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some((&mut work as *mut RECT).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
        } else {
            work = info.rcWork;
        }

        let (left, top) = if centre {
            (
                (outer.left + outer.right - target_w) / 2,
                (outer.top + outer.bottom - target_h) / 2,
            )
        } else {
            (outer.left, outer.top)
        };
        let x = fit_axis(left, target_w, work.left, work.right);
        let y = fit_axis(top, target_h, work.top, work.bottom);
        // Move only here; let GPUI's own `Window::resize` change the size. A
        // synchronous SetWindowPos resize re-enters GPUI's renderer resize
        // from inside the effect cycle and left the swap chain/UI at a stale
        // size (white area after shrinking back from landscape). GPUI's resize
        // queues the native size change on its foreground executor, so the
        // renderer, input hitboxes and window bounds always agree.
        let moved = SetWindowPos(
            hwnd,
            None,
            x,
            y,
            0,
            0,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE,
        )
        .is_ok();
        if !moved {
            return false;
        }
    }
    window.resize(gpui::size(
        gpui::px(content_width.max(1.0)),
        gpui::px(content_height.max(1.0)),
    ));
    true
}

/// Hides the send shelf; the window and its view stay alive for the next drag.
pub fn hide_shelf_window() {
    if let Some(hwnd) = own_shelf_hwnd() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

/// Tray thread body: register the class, add the icon, pump messages.
fn tray_thread(icon_path: PathBuf) {
    eprintln!("[tray] 线程已启动");
    unsafe {
        let class_name = w!("MclTrayHost");
        let hinstance = HINSTANCE(GetModuleHandleW(None).expect("GetModuleHandleW failed").0);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(tray_wndproc),
            lpszClassName: class_name,
            hInstance: hinstance,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            w!("MclTrayHost"),
            WINDOW_STYLE(0),
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            0,
            0,
            None,
            None,
            Some(hinstance),
            None,
        )
        .expect("CreateWindowExW for tray host");

        let hicon = LoadImageW(
            None,
            PCWSTR(to_wide(&icon_path.to_string_lossy()).as_ptr()),
            IMAGE_ICON,
            32,
            32,
            LR_LOADFROMFILE,
        )
        .unwrap_or_default();

        let mut tips = [0_u16; 128];
        for (slot, unit) in tips.iter_mut().zip("MiConnectLite".encode_utf16()) {
            *slot = unit;
        }
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NOTIFY_ICON_DATA_FLAGS(NIF_MESSAGE.0 | NIF_ICON.0 | NIF_TIP.0),
            uCallbackMessage: WM_TRAY_CALLBACK,
            hIcon: HICON(hicon.0),
            szTip: tips,
            ..Default::default()
        };
        let added = Shell_NotifyIconW(NIM_ADD, &nid);
        eprintln!("[tray] Shell_NotifyIconW = {:?}", added);
        if !added.as_bool() {
            eprintln!("<- 托盘图标注册失败");
            return;
        }
        eprintln!("[tray] 图标已注册");
        TRAY_HWND.store(hwnd.0 as isize, std::sync::atomic::Ordering::SeqCst);

        // The tray thread owns a message loop, which a low-level mouse hook
        // needs. The hook only records drag state and never swallows input.
        let mouse_hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), Some(hinstance), 0).ok();
        if mouse_hook.is_none() {
            eprintln!("<- 全局拖拽监测不可用");
        }

        let mut msg = Default::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if let Some(hook) = mouse_hook {
            let _ = UnhookWindowsHookEx(hook);
        }
        nid.uFlags = NOTIFY_ICON_DATA_FLAGS(NIF_MESSAGE.0);
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

/// The tray host window procedure.
unsafe extern "system" fn tray_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_SHELF_SHOW {
        SHELF_SHOW_REQUESTED.store(true, Ordering::SeqCst);
        notify_ui_wake();
        return LRESULT(0);
    }
    if msg == WM_SHELF_HIDE {
        SHELF_RELEASE_REQUESTED.store(true, Ordering::SeqCst);
        notify_ui_wake();
        return LRESULT(0);
    }
    if msg == WM_POWERBROADCAST && matches!(wparam.0, PBT_APMRESUMESUSPEND | PBT_APMRESUMEAUTOMATIC)
    {
        WAKE_REQUESTED.store(true, Ordering::SeqCst);
        notify_ui_wake();
        return LRESULT(1);
    }
    if msg == WM_TRAY_CALLBACK {
        match (lparam.0 & 0xFFFF) as u32 {
            WM_LBUTTONUP => {
                eprintln!("[tray] 左键消息到达");
                toggle_panel();
            }
            WM_RBUTTONUP => unsafe { show_menu(hwnd) },
            _ => {}
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Requests the gpui main loop to reveal the panel.
///
/// The poll loop positions the window first and only then shows it, so the
/// panel never paints a frame at its creation position before moving, and
/// the view plays its open animation on that first visible frame.
pub(crate) fn show_panel() {
    SHOW_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
    notify_ui_wake();
}

/// Consumes a pending show request (polled from the gpui main loop).
pub fn take_show_request() -> bool {
    SHOW_REQUESTED.swap(false, std::sync::atomic::Ordering::SeqCst)
}

static SHOW_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

// Resolve the click on the UI thread, where a closing panel can be reopened.
static TOGGLE_REQUESTED: AtomicBool = AtomicBool::new(false);

pub(crate) fn take_toggle_request() -> bool {
    TOGGLE_REQUESTED.swap(false, Ordering::SeqCst)
}

/// Consumes a pending system-wake notification delivered via `WM_POWERBROADCAST`.
pub fn take_wake_request() -> bool {
    WAKE_REQUESTED.swap(false, Ordering::SeqCst)
}

static WAKE_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Whether Windows has visual animations enabled (Settings → Accessibility →
/// Visual effects). Off means the user asked for no motion, so the panel
/// shows and hides instantly instead.
#[must_use]
pub fn animations_enabled() -> bool {
    let mut enabled = BOOL(0);
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    ok.is_ok() && enabled.as_bool()
}

/// Screen coordinates of the last tray click (the tray icon position).
static CLICK_X: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static CLICK_Y: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// Consumes the last tray-click position (physical pixels).
#[must_use]
pub fn take_click_point() -> Option<(i32, i32)> {
    let x = CLICK_X.swap(0, Ordering::SeqCst);
    let y = CLICK_Y.swap(0, Ordering::SeqCst);
    if x == 0 && y == 0 { None } else { Some((x, y)) }
}

/// Tray host window, stored once the icon is registered so other threads can
/// raise balloon notifications through it.
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);

/// Action requested when the user clicks a Windows toast notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToastActivation {
    /// Open a synced phone application in a standalone mirror window.
    OpenPhoneApp {
        /// Target phone short DID when known.
        peer_did: String,
        /// Target phone socket address (`ip:port`) when known.
        peer_addr: String,
        /// Source Android package name (e.g. `com.tencent.mm`).
        package_name: String,
        /// Human-readable app name (e.g. `微信`).
        app_name: String,
    },
    /// Open Windows Explorer and select the received file(s).
    RevealFiles {
        /// Received file paths to select inside their containing folder.
        paths: Vec<PathBuf>,
        /// Containing directory fallback if the files were moved or removed.
        fallback_dir: PathBuf,
    },
    /// Copy synced clipboard text back to the local pasteboard and show Clipboard.
    CopyClipboardText {
        /// Text to copy.
        text: String,
    },
    /// Bring the main panel forward and open a named tab (`"share"`, `"clipboard"`, `"notifications"`).
    OpenTab {
        /// Target tab identifier.
        tab: String,
    },
    /// Accept or reject a pending incoming file transfer offer.
    RespondFileOffer {
        /// Correlation ID matching `ServiceCommand::RespondFileOffer`.
        offer_id: u64,
        /// `true` to accept, `false` to reject.
        accept: bool,
    },
}

static TOAST_ACTIVATIONS: OnceLock<std::sync::Mutex<Vec<ToastActivation>>> = OnceLock::new();
type RetainedToast = (
    Option<String>,
    windows::UI::Notifications::ToastNotification,
);

/// Keeps recent interactive `WinRT` `ToastNotification` COM objects alive so
/// clicks from Windows 11 Notification Center still fire `Activated`.
static ACTIVE_TOASTS: OnceLock<std::sync::Mutex<VecDeque<RetainedToast>>> = OnceLock::new();

const MAX_RETAINED_TOASTS: usize = 16;

fn toast_activations() -> &'static std::sync::Mutex<Vec<ToastActivation>> {
    TOAST_ACTIVATIONS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

fn retain_toast(tag: Option<&str>, toast: windows::UI::Notifications::ToastNotification) {
    let queue = ACTIVE_TOASTS.get_or_init(|| std::sync::Mutex::new(VecDeque::new()));
    let Ok(mut guard) = queue.lock() else {
        return;
    };
    if let Some(tag) = tag {
        guard.retain(|(existing, _)| existing.as_deref() != Some(tag));
    }
    while guard.len() >= MAX_RETAINED_TOASTS {
        guard.pop_front();
    }
    guard.push_back((tag.map(str::to_owned), toast));
}

/// Drains any pending Windows toast notification clicks.
#[must_use]
pub fn take_toast_activations() -> Vec<ToastActivation> {
    toast_activations()
        .lock()
        .map(|mut q| std::mem::take(&mut *q))
        .unwrap_or_default()
}

/// Windows toast notification permission state reported by `ToastNotifier::Setting`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationPermission {
    /// Notifications are enabled and allowed to show banners.
    Enabled,
    /// Disabled specifically for MiConnectLite in Windows Settings.
    DisabledForApp,
    /// Disabled globally by the user (or Focus Assist / Do Not Disturb).
    DisabledForUser,
    /// Blocked by enterprise Group Policy.
    DisabledByPolicy,
    /// Could not query WinRT toast notifier (e.g. headless test or missing AUMID).
    Unknown,
}

impl NotificationPermission {
    /// Human-readable warning text when notifications cannot pop banners, or `None` when OK.
    #[must_use]
    pub const fn warning(self) -> Option<&'static str> {
        match self {
            Self::Enabled | Self::Unknown => None,
            Self::DisabledForApp => Some("Windows 设置中已关闭 MiConnectLite 的通知横幅权限"),
            Self::DisabledForUser => Some("系统全局通知已关闭，无法弹出通知横幅"),
            Self::DisabledByPolicy => Some("系统组策略已禁用应用通知横幅"),
        }
    }
}

/// Queries Windows' `ToastNotifier.Setting` to detect disabled toast permissions.
#[must_use]
pub fn check_notification_permission() -> NotificationPermission {
    use windows::UI::Notifications::{NotificationSetting, ToastNotificationManager};
    use windows::core::HSTRING;

    let Ok(notifier) = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(
        crate::APP_USER_MODEL_ID,
    )) else {
        return NotificationPermission::Unknown;
    };
    match notifier.Setting() {
        Ok(NotificationSetting::Enabled) => NotificationPermission::Enabled,
        Ok(NotificationSetting::DisabledForApplication) => NotificationPermission::DisabledForApp,
        Ok(NotificationSetting::DisabledForUser) => NotificationPermission::DisabledForUser,
        Ok(NotificationSetting::DisabledByGroupPolicy) => NotificationPermission::DisabledByPolicy,
        _ => NotificationPermission::Unknown,
    }
}

/// Registers this unpackaged app's AUMID under the current user.
///
/// Windows silently drops WinRT toasts from an unpackaged desktop app that has
/// only called `SetCurrentProcessExplicitAppUserModelID` but never registered
/// the AUMID (`HKCU\Software\Classes\AppUserModelId\<id>`); the toast call can
/// even return success. The registration also gives the app its name/icon
/// under Settings → Notifications.
pub fn register_app_identity() {
    use windows::Win32::Foundation::WIN32_ERROR;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegSetValueExW,
    };
    use windows::core::{HSTRING, PCWSTR, w};

    unsafe {
        let subkey = HSTRING::from(format!(
            "Software\\Classes\\AppUserModelId\\{}",
            crate::APP_USER_MODEL_ID
        ));
        let mut key = HKEY::default();
        let status = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &subkey,
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        );
        if status != WIN32_ERROR(0) {
            return;
        }
        let write = |name: PCWSTR, value: &str| {
            let mut data: Vec<u8> = value.encode_utf16().flat_map(u16::to_le_bytes).collect();
            data.extend_from_slice(&[0, 0]);
            let _ = RegSetValueExW(key, name, None, REG_SZ, Some(&data));
        };
        write(w!("DisplayName"), "MiConnectLite");
        if let Ok(exe) = std::env::current_exe() {
            write(w!("IconUri"), &exe.to_string_lossy());
        }
        write(w!("IconBackgroundColor"), "FF0078D4");
        let _ = RegCloseKey(key);
    }
}

/// Built-in Windows notification `.wav` files in `%SystemRoot%\Media`, listed
/// by their original Windows filenames.
pub fn list_windows_notification_sounds() -> Vec<(String, String)> {
    const CANDIDATES: &[&str] = &[
        "Windows Notify System Generic",
        "Windows Notify Messaging",
        "Windows Notify Email",
        "Windows Notify Calendar",
        "Windows Notify",
        "Windows Balloon",
        "Windows Ding",
        "Windows Foreground",
        "Windows Message Nudge",
        "Windows Proximity Notification",
        "chimes",
        "chord",
        "ding",
        "notify",
        "tada",
    ];
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let media_dir = root.join("Media");
    let mut found: Vec<(String, String)> = CANDIDATES
        .iter()
        .filter_map(|name| {
            let path = media_dir.join(format!("{name}.wav"));
            path.is_file()
                .then(|| ((*name).to_owned(), path.to_string_lossy().into_owned()))
        })
        .collect();
    if found.is_empty() {
        found = CANDIDATES
            .iter()
            .map(|name| {
                let path = media_dir.join(format!("{name}.wav"));
                ((*name).to_owned(), path.to_string_lossy().into_owned())
            })
            .collect();
    }
    found
}

/// Plays the user's configured notification sound asynchronously via Win32
/// `PlaySoundW` (system sound alias or custom `.wav` file).
pub fn play_notification_sound(prefs: &mc_core::notification_center::NotificationPreferences) {
    use mc_core::notification_center::NotificationSound;
    use windows::Win32::Media::Audio::{
        PlaySoundW, SND_ALIAS, SND_ASYNC, SND_FILENAME, SND_NODEFAULT,
    };

    if !prefs.sound_enabled {
        return;
    }
    match &prefs.sound {
        NotificationSound::CustomFile(path) => {
            let trimmed = path.trim();
            if !trimmed.is_empty() && std::path::Path::new(trimmed).is_file() {
                let wide = to_wide(trimmed);
                let ok = unsafe {
                    PlaySoundW(
                        PCWSTR(wide.as_ptr()),
                        None,
                        SND_FILENAME | SND_ASYNC | SND_NODEFAULT,
                    )
                }
                .as_bool();
                if ok {
                    return;
                }
            }
            let fallback = to_wide(
                mc_core::notification_center::SystemSoundPreset::Default.windows_sound_alias(),
            );
            unsafe {
                let _ = PlaySoundW(
                    PCWSTR(fallback.as_ptr()),
                    None,
                    SND_ALIAS | SND_ASYNC | SND_NODEFAULT,
                );
            }
        }
        NotificationSound::System(preset) => {
            let alias = to_wide(preset.windows_sound_alias());
            unsafe {
                let _ = PlaySoundW(
                    PCWSTR(alias.as_ptr()),
                    None,
                    SND_ALIAS | SND_ASYNC | SND_NODEFAULT,
                );
            }
        }
    }
}

/// Shows a Windows 11 system toast honoring the user's custom sound settings.
pub fn notify_system_with_prefs(
    title: &str,
    body: &str,
    prefs: &mc_core::notification_center::NotificationPreferences,
    tag: Option<&str>,
    group: Option<&str>,
    force_silent: bool,
    activation: Option<ToastActivation>,
) {
    use mc_core::notification_center::NotificationSound;

    let play_custom_wav =
        !force_silent && prefs.sound_enabled && prefs.custom_sound_path().is_some();
    let silent = force_silent || !prefs.sound_enabled || play_custom_wav;
    let audio_src = if silent {
        None
    } else {
        match &prefs.sound {
            NotificationSound::System(preset) => Some(preset.windows_toast_audio_uri()),
            NotificationSound::CustomFile(_) => None,
        }
    };
    notify_with_options(
        title,
        body,
        ToastOptions {
            tag,
            group,
            silent,
            audio_src,
            activation,
        },
    );
    if play_custom_wav {
        play_notification_sound(prefs);
    }
}

/// Shows or updates a Windows 11 native Toast with a live `<progress>` bar and
/// real-time speed label (`24.6 MB/s`) during file transfer.
pub fn notify_transfer_progress(progress: &mc_core::file_notification::TransferProgress) {
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
    use windows::core::HSTRING;

    let xml = build_progress_toast_xml(progress);
    let _ = (|| -> windows::core::Result<()> {
        let doc = XmlDocument::new()?;
        doc.LoadXml(&HSTRING::from(xml.as_str()))?;
        let toast = ToastNotification::CreateToastNotification(&doc)?;
        let _ = toast.SetTag(&HSTRING::from(progress.transfer_id.as_str()));
        let _ = toast.SetGroup(&HSTRING::from(
            mc_core::file_notification::NOTIFICATION_GROUP,
        ));
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(
            crate::APP_USER_MODEL_ID,
        ))?;
        notifier.Show(&toast)?;
        Ok(())
    })();
}

fn build_progress_toast_xml(progress: &mc_core::file_notification::TransferProgress) -> String {
    let heading = match progress.direction {
        mc_core::file_notification::TransferDirection::Receive => "正在接收文件",
        mc_core::file_notification::TransferDirection::Send => "正在发送文件",
    };
    let value = if progress.total_bytes > 0 {
        format!("{:.3}", f64::from(progress.percent) / 100.0)
    } else {
        "indeterminate".to_owned()
    };
    let speed = if progress.bytes_per_sec > 0 {
        progress.speed_text.as_str()
    } else {
        "传输中…"
    };
    format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><progress title=\"{}\" value=\"{}\" valueStringOverride=\"{}\" status=\"{}\"/></binding></visual><audio silent=\"true\"/></toast>",
        escape_xml(heading),
        escape_xml(&progress.filename),
        value,
        escape_xml(speed),
        escape_xml(&progress.progress_text),
    )
}

struct ToastOptions<'a> {
    tag: Option<&'a str>,
    group: Option<&'a str>,
    silent: bool,
    audio_src: Option<&'a str>,
    activation: Option<ToastActivation>,
}

fn build_toast_xml_with_audio(
    title: &str,
    body: &str,
    silent: bool,
    audio_src: Option<&str>,
) -> String {
    let audio = if silent {
        "<audio silent=\"true\"/>".to_owned()
    } else if let Some(src) = audio_src {
        format!("<audio src=\"{}\"/>", escape_xml(src))
    } else {
        String::new()
    };
    format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual>{audio}</toast>",
        escape_xml(title),
        escape_xml(body),
    )
}

#[cfg_attr(not(test), allow(dead_code))]
fn build_toast_xml(title: &str, body: &str, silent: bool) -> String {
    build_toast_xml_with_audio(title, body, silent, None)
}

fn notify_with_options(title: &str, body: &str, options: ToastOptions<'_>) {
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::Foundation::TypedEventHandler;
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
    use windows::core::{HSTRING, IInspectable};

    let xml = build_toast_xml_with_audio(title, body, options.silent, options.audio_src);

    let result = (|| -> windows::core::Result<()> {
        let doc = XmlDocument::new()?;
        doc.LoadXml(&HSTRING::from(xml.as_str()))?;
        let toast = ToastNotification::CreateToastNotification(&doc)?;
        if let Some(tag) = options.tag {
            let _ = toast.SetTag(&HSTRING::from(tag));
        }
        if let Some(group) = options.group {
            let _ = toast.SetGroup(&HSTRING::from(group));
        }
        let interactive = options.activation.is_some();
        if let Some(target) = options.activation {
            let handler =
                TypedEventHandler::<ToastNotification, IInspectable>::new(move |_sender, _args| {
                    if let Ok(mut queue) = toast_activations().lock() {
                        queue.push(target.clone());
                    }
                    Ok(())
                });
            let _ = toast.Activated(&handler);
        }
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(
            crate::APP_USER_MODEL_ID,
        ))?;
        notifier.Show(&toast)?;
        if interactive {
            retain_toast(options.tag, toast);
        }
        Ok(())
    })();
    if result.is_err() {
        // Fall back to the tray balloon so the user still gets *something*.
        notify_balloon(title, body);
    }
}

/// Escapes the five XML entities so a filename cannot break the toast payload.
fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Legacy `NIF_INFO` balloon, used only if the WinRT toast path fails.
fn notify_balloon(title: &str, body: &str) {
    let raw = TRAY_HWND.load(std::sync::atomic::Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NOTIFY_ICON_DATA_FLAGS(NIF_INFO.0),
        ..Default::default()
    };
    for (slot, unit) in nid.szInfo.iter_mut().zip(body.encode_utf16()) {
        *slot = unit;
    }
    for (slot, unit) in nid.szInfoTitle.iter_mut().zip(title.encode_utf16()) {
        *slot = unit;
    }
    nid.dwInfoFlags = NOTIFY_ICON_INFOTIP_FLAGS(NIIF_INFO.0);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

/// Left click toggles: visible panels hide, hidden ones show.
///
/// The click point is captured because the panel is anchored to the tray
/// icon: the window centres horizontally on it and sits just above.
pub(crate) fn toggle_panel() {
    let mut point = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut point);
    }
    CLICK_X.store(point.x, Ordering::SeqCst);
    CLICK_Y.store(point.y, Ordering::SeqCst);
    TOGGLE_REQUESTED.fetch_xor(true, Ordering::SeqCst);
    notify_ui_wake();
}

/// Hides the panel window (used by the close interceptor).
pub fn hide_panel() {
    if let Some(hwnd) = find_panel_hwnd() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

/// Ensures the main panel is visible and brought to the foreground (e.g. when
/// clicking a notification card that opens a tab in the main panel).
pub fn show_panel_window() {
    let Some(hwnd) = find_panel_hwnd() else {
        return;
    };
    let visible = unsafe { IsWindowVisible(hwnd).as_bool() };
    if !visible {
        position_panel_near(None);
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
    }
    activate_panel_window();
}

/// Restores foreground focus to the still-visible main panel after a file
/// drag that started while it was open ends.
pub fn activate_panel_window() {
    if let Some(hwnd) = find_panel_hwnd() {
        unsafe {
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            if GetForegroundWindow() == hwnd {
                return;
            }
            // SetForegroundWindow alone can be denied after a cross-process
            // OLE drag: the foreground window belongs to Explorer. Fall back to
            // attaching to its input queue briefly so focus can return.
            let foreground = GetForegroundWindow();
            let mut foreground_pid = 0_u32;
            let foreground_thread = GetWindowThreadProcessId(foreground, Some(&mut foreground_pid));
            let current_thread = GetCurrentThreadId();
            let attached = foreground_thread != 0
                && foreground_thread != current_thread
                && AttachThreadInput(current_thread, foreground_thread, true).as_bool();
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            if attached {
                let _ = AttachThreadInput(current_thread, foreground_thread, false);
            }
        }
    }
}

/// Resting position of the panel in DIPs: bottom-right of the primary work
/// area, leaving a small margin so it sits just above the tray.
///
/// Uses the work area rather than the full display bounds so the panel never
/// hides behind the taskbar, and the system DPI so the result is in the same
/// logical coordinate space the window is created in.
#[must_use]
pub fn panel_origin_dips() -> Option<(f32, f32)> {
    unsafe {
        let mut area = RECT::default();
        let ok = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut area as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        if !ok.is_ok() {
            return None;
        }
        let dpi = windows::Win32::UI::HiDpi::GetDpiForSystem() as f32;
        let scale = if dpi > 0.0 { dpi / 96.0 } else { 1.0 };
        let width = crate::ui::PANEL_W * scale;
        let height = crate::ui::PANEL_H * scale;
        let x = (area.right as f32 - width - 12.0) / scale;
        let y = (area.bottom as f32 - height - 12.0) / scale;
        Some((x, y))
    }
}

/// Resting position of the send shelf: bottom-right corner of the primary
/// work area, in DIPs (the same coordinate space as `WindowOptions` bounds).
#[must_use]
pub fn shelf_origin_dips() -> Option<(f32, f32)> {
    unsafe {
        let mut area = RECT::default();
        let ok = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut area as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        if !ok.is_ok() {
            return None;
        }
        let dpi = windows::Win32::UI::HiDpi::GetDpiForSystem() as f32;
        let scale = if dpi > 0.0 { dpi / 96.0 } else { 1.0 };
        let width = crate::drop_shelf::SHELF_W * scale;
        let height = crate::drop_shelf::SHELF_H * scale;
        let margin = 12.0 * scale;
        let x = area.right as f32 - width - margin;
        let y = area.bottom as f32 - height - margin;
        Some((x / scale, y / scale))
    }
}

/// Positions the panel just above the tray click point, centred on it
/// horizontally, and resets it to the design size (380x560 DIP) at the
/// window DPI — undoing any Aero Snap maximize or manual resize that
/// happened while dragging the titlebar.
///
/// When `cursor` is `None` (no click recorded, e.g. first show), the panel
/// falls back to the bottom-right corner of the primary work area.
pub fn position_panel_near(cursor: Option<(i32, i32)>) {
    let Some(hwnd) = find_panel_hwnd() else {
        return;
    };
    unsafe {
        let mut area = RECT::default();
        let ok = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut area as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        if !ok.is_ok() {
            eprintln!("[pos] SystemParametersInfoW failed");
            return;
        }
        let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) as f32;
        let scale = if dpi > 0.0 { dpi / 96.0 } else { 1.0 };
        let width = (crate::ui::PANEL_W * scale) as i32;
        let height = (crate::ui::PANEL_H * scale) as i32;

        // Anchor: above the click point, centred on it; fall back to the
        // bottom-right corner when there is no click to anchor to.
        let (anchor_x, anchor_y) =
            cursor.unwrap_or((area.right - width / 2 - 12, area.bottom - 12));
        let mut x = anchor_x - width / 2;
        let mut y = anchor_y - height - 12;

        // Clamp inside the work area so the panel never hangs off-screen.
        if x < area.left + 8 {
            x = area.left + 8;
        }
        if x + width > area.right - 8 {
            x = area.right - width - 8;
        }
        if y < area.top + 8 {
            y = area.top + 8;
        }
        if y + height > area.bottom - 8 {
            y = area.bottom - height - 8;
        }
        eprintln!(
            "[pos] near ({}, {}) -> {},{} {}x{}",
            anchor_x, anchor_y, x, y, width, height
        );
        let moved = SetWindowPos(
            hwnd,
            Some(windows::Win32::UI::WindowsAndMessaging::HWND_TOP),
            x,
            y,
            width,
            height,
            windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER,
        );
        eprintln!("[pos] SetWindowPos = {}", moved.is_ok());
    }
}

/// Opens a native Win32 `IFileOpenDialog` on a fresh STA apartment.
///
/// Must be called off the GPUI main thread (it is modal). Returns `None` when
/// the user cancels or if the dialog cannot be created.
fn open_file_dialog(
    title: &str,
    pick_folders: bool,
    multi_select: bool,
    filter: Option<(&str, &str)>,
) -> Option<Vec<PathBuf>> {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog,
        SIGDN_FILESYSPATH,
    };
    use windows::core::PCWSTR;

    unsafe {
        let init_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let should_uninit = init_hr.is_ok();
        let result = (|| -> Option<Vec<PathBuf>> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            let mut opts = dialog.GetOptions().ok()? | FOS_FORCEFILESYSTEM;
            if pick_folders {
                opts |= FOS_PICKFOLDERS;
            }
            if multi_select {
                opts |= FOS_ALLOWMULTISELECT;
            }
            dialog.SetOptions(opts).ok()?;
            let title_w = to_wide(title);
            let _ = dialog.SetTitle(PCWSTR(title_w.as_ptr()));
            let _filter_keep = if let Some((label, spec)) = filter {
                let label_w = to_wide(label);
                let spec_w = to_wide(spec);
                let specs = [COMDLG_FILTERSPEC {
                    pszName: PCWSTR(label_w.as_ptr()),
                    pszSpec: PCWSTR(spec_w.as_ptr()),
                }];
                let _ = dialog.SetFileTypes(&specs);
                Some((label_w, spec_w))
            } else {
                None
            };
            if dialog.Show(None).is_err() {
                return None;
            }
            let items = dialog.GetResults().ok()?;
            let count = items.GetCount().ok()?;
            let mut paths = Vec::with_capacity(count as usize);
            for i in 0..count {
                let Ok(item) = items.GetItemAt(i) else {
                    continue;
                };
                let Ok(pwstr) = item.GetDisplayName(SIGDN_FILESYSPATH) else {
                    continue;
                };
                if !pwstr.is_null() {
                    if let Ok(text) = pwstr.to_string() {
                        paths.push(PathBuf::from(text));
                    }
                    CoTaskMemFree(Some(pwstr.0.cast()));
                }
            }
            (!paths.is_empty()).then_some(paths)
        })();
        if should_uninit {
            CoUninitialize();
        }
        result
    }
}

/// Opens the native folder picker and returns the chosen directory.
///
/// Backed directly by Win32 `IFileOpenDialog` (no `rfd` dependency). The dialog
/// is modal, so call this off the GPUI main thread.
#[must_use]
pub fn pick_folder(title: &str) -> Option<std::path::PathBuf> {
    open_file_dialog(title, true, false, None).and_then(|mut v| v.pop())
}

/// Opens the native multi-file picker and returns the chosen files.
///
/// Empty when the user cancels. Same threading rule as [`pick_folder`]:
/// call it off the GPUI main thread.
#[must_use]
pub fn pick_files(title: &str) -> Option<Vec<std::path::PathBuf>> {
    open_file_dialog(title, false, true, None)
}

/// Opens the native multi-folder picker and returns the chosen directories.
#[must_use]
pub fn pick_folders(title: &str) -> Option<Vec<std::path::PathBuf>> {
    open_file_dialog(title, true, true, None)
}

/// Opens a file picker filtered to `.wav` files for custom notification sounds.
#[must_use]
pub fn pick_sound_file(title: &str) -> Option<std::path::PathBuf> {
    open_file_dialog(title, false, false, Some(("音频文件 (WAV)", "*.wav")))
        .and_then(|mut v| v.pop())
}

/// Opens Windows Explorer with `path` selected, falling back to opening `fallback_dir`
/// if the exact file no longer exists on disk.
pub fn reveal_in_explorer(path: &std::path::Path, fallback_dir: &std::path::Path) {
    reveal_files_in_explorer(&[path.to_path_buf()], fallback_dir);
}

/// Opens Windows Explorer with all existing `paths` selected inside their
/// containing folder, falling back to opening `fallback_dir` if none exist.
pub fn reveal_files_in_explorer(paths: &[PathBuf], fallback_dir: &std::path::Path) {
    let existing: Vec<PathBuf> = paths.iter().filter(|path| path.exists()).cloned().collect();
    let fallback = fallback_dir.to_path_buf();
    if existing.is_empty() {
        let _ = std::fs::create_dir_all(&fallback);
        let _ = std::process::Command::new("explorer")
            .arg(&fallback)
            .spawn();
        return;
    }

    // Run Shell COM selection on a short-lived STA thread so we never touch
    // GPUI's main-thread COM apartment or block the UI loop.
    let _ = std::thread::Builder::new()
        .name("mcl-reveal-explorer".to_owned())
        .spawn(move || {
            if !try_open_folder_and_select_items(&existing) {
                let raw = format!("/select,\"{}\"", existing[0].display());
                let _ = std::process::Command::new("explorer").raw_arg(raw).spawn();
            }
        });
}

fn try_open_folder_and_select_items(paths: &[PathBuf]) -> bool {
    let Some(first) = paths.first() else {
        return false;
    };
    let Some(parent) = first.parent() else {
        return false;
    };
    let same_parent: Vec<&PathBuf> = paths
        .iter()
        .filter(|path| path.parent() == Some(parent))
        .collect();
    if same_parent.is_empty() {
        return false;
    }

    unsafe {
        let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let parent_wide = to_wide(&parent.to_string_lossy());
        let folder_pidl = ILCreateFromPathW(PCWSTR(parent_wide.as_ptr()));
        let mut owned_item_pidls: Vec<*mut ITEMIDLIST> = Vec::with_capacity(same_parent.len());
        let mut child_pidls: Vec<*const ITEMIDLIST> = Vec::with_capacity(same_parent.len());

        let ok = if folder_pidl.is_null() {
            false
        } else {
            for path in same_parent {
                let wide = to_wide(&path.to_string_lossy());
                let full_pidl = ILCreateFromPathW(PCWSTR(wide.as_ptr()));
                if !full_pidl.is_null() {
                    let child = ILFindLastID(full_pidl.cast_const());
                    if !child.is_null() {
                        child_pidls.push(child.cast_const());
                    }
                    owned_item_pidls.push(full_pidl);
                }
            }
            if child_pidls.is_empty() {
                false
            } else {
                SHOpenFolderAndSelectItems(folder_pidl.cast_const(), Some(&child_pidls), 0).is_ok()
            }
        };

        for pidl in owned_item_pidls {
            ILFree(Some(pidl.cast_const()));
        }
        if !folder_pidl.is_null() {
            ILFree(Some(folder_pidl.cast_const()));
        }
        if com_init.is_ok() {
            CoUninitialize();
        }
        ok
    }
}

/// Toggles always-on-top (`HWND_TOPMOST` / `HWND_NOTOPMOST`) on one of this
/// process's top-level windows matched by exact title.
pub fn set_window_topmost_by_title(title: &str, topmost: bool) -> bool {
    let wide = to_wide(title);
    let Ok(hwnd) = (unsafe { FindWindowW(PCWSTR::null(), PCWSTR(wide.as_ptr())) }) else {
        return false;
    };
    if hwnd.0.is_null() {
        return false;
    }
    let mut pid = 0_u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid != std::process::id() {
        return false;
    }
    pin_hwnd(hwnd, topmost)
}

/// Positions the custom notification overlay in the bottom-right corner of the
/// primary work area, pinned topmost without stealing focus from foreground apps.
pub(crate) fn position_custom_notify_window(
    window: &gpui::Window,
    content_width_dips: f32,
    content_height_dips: f32,
) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(raw) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(raw.hwnd.get() as *mut core::ffi::c_void);
    unsafe {
        let mut area = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut area as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) as f32;
        let scale = if dpi > 0.0 { dpi / 96.0 } else { 1.0 };
        let width = (content_width_dips * scale).round() as i32;
        let height = (content_height_dips * scale).round() as i32;
        let mut outer = RECT::default();
        let mut client = RECT::default();
        let _ = GetWindowRect(hwnd, &mut outer);
        let _ = GetClientRect(hwnd, &mut client);
        let frame_w = ((outer.right - outer.left) - (client.right - client.left)).max(0);
        let frame_h = ((outer.bottom - outer.top) - (client.bottom - client.top)).max(0);
        let outer_w = width + frame_w;
        let outer_h = height + frame_h;
        let gap = (12.0 * scale).round() as i32;
        let x = (area.right - outer_w - gap).max(area.left + gap);
        let y = (area.bottom - outer_h - gap).max(area.top + gap);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            outer_w,
            outer_h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

/// Pin the exact mirror window even if two phones share the same name.
pub(crate) fn pin_mirror_window(window: &gpui::Window, topmost: bool) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return false;
    };
    let RawWindowHandle::Win32(raw) = handle.as_raw() else {
        return false;
    };
    pin_hwnd(HWND(raw.hwnd.get() as *mut core::ffi::c_void), topmost)
}

fn pin_hwnd(hwnd: HWND, topmost: bool) -> bool {
    let insert_after = if topmost {
        HWND_TOPMOST
    } else {
        HWND_NOTOPMOST
    };
    unsafe {
        SetWindowPos(
            hwnd,
            Some(insert_after),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
        .is_ok()
    }
}

/// Right-click menu at the cursor.
unsafe fn show_menu(tray_hwnd: HWND) {
    unsafe {
        let menu = CreatePopupMenu().unwrap_or_default();
        if menu.is_invalid() {
            return;
        }
        let shelf_visible = is_shelf_window_visible();
        let _ = AppendMenuW(menu, MENU_ITEM_FLAGS(0), CMD_SHOW, w!("显示面板"));
        let _ = AppendMenuW(
            menu,
            MENU_ITEM_FLAGS(0),
            CMD_SHELF,
            if shelf_visible {
                w!("关闭快传小窗")
            } else {
                w!("打开快传小窗")
            },
        );
        let _ = AppendMenuW(menu, MENU_ITEM_FLAGS(0), CMD_QUIT, w!("退出"));

        let mut point = POINT::default();
        let _ = GetCursorPos(&mut point);
        let _ = SetForegroundWindow(tray_hwnd);
        let flags = TRACK_POPUP_MENU_FLAGS(TPM_RETURNCMD.0 | TPM_BOTTOMALIGN.0 | TPM_RIGHTALIGN.0);
        let chosen = TrackPopupMenuEx(menu, flags.0, point.x, point.y, tray_hwnd, None);
        let _ = DestroyMenu(menu);

        match if chosen.as_bool() { chosen.0 } else { 0 } as usize {
            CMD_SHOW => show_panel(),
            CMD_SHELF => {
                if shelf_visible {
                    request_shelf_close();
                } else {
                    SHELF_SHOW_REQUESTED.store(true, Ordering::SeqCst);
                    notify_ui_wake();
                }
            }
            CMD_QUIT => {
                request_app_quit();
            }
            _ => {}
        }
    }
}

/// The exact same window is used by the tray thread and the GPUI poller.
#[must_use]
pub fn find_panel_hwnd() -> Option<HWND> {
    PANEL_HWND.get().map(|&ptr| HWND(ptr as *mut _))
}

/// Second-instance path: ask the *resident* instance to open its panel.
///
/// The show request is a static in this process, so a second launch must not
/// flip it here — nothing would ever see it. The resident tray host window is
/// found across processes and handed the same message a left click produces,
/// so the panel is positioned for the click and plays its open animation.
pub fn show_resident_panel() {
    unsafe {
        let _ = EnumWindows(Some(enumerate_tray_host), LPARAM(0));
    }
}

/// EnumWindows callback: the tray host of another process.
unsafe extern "system" fn enumerate_tray_host(hwnd: HWND, _lparam: LPARAM) -> BOOL {
    let mut pid = 0_u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == std::process::id() {
        return BOOL(1);
    }
    let mut class = [0_u16; 64];
    let class_len =
        unsafe { windows::Win32::UI::WindowsAndMessaging::GetClassNameW(hwnd, &mut class) };
    if String::from_utf16_lossy(&class[..class_len.max(0) as usize]) != "MclTrayHost" {
        return BOOL(1);
    }
    // WM_TRAY_CALLBACK carrying WM_LBUTTONUP: exactly what a left click does.
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_TRAY_CALLBACK, WPARAM(0), LPARAM(0x0202));
    }
    BOOL(0)
}

/// Writes the embedded icon to the settings directory for LoadImage.
fn write_icon_file() -> Result<PathBuf, String> {
    const ICON: &[u8] = include_bytes!("../assets/icon.ico");
    let base = std::env::var_os("APPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from);
    let dir = base.join("MiConnectLite");
    std::fs::create_dir_all(&dir).map_err(|error| format!("无法创建数据目录：{error}"))?;
    let path = dir.join("icon.ico");
    std::fs::write(&path, ICON).map_err(|error| format!("无法写入图标：{error}"))?;
    Ok(path)
}

/// UTF-16 helper for Win32 string parameters.
fn to_wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::{build_toast_xml, drop_shelf_config, fit_axis, set_drop_shelf_config};

    #[test]
    fn toast_xml_escapes_entities_and_marks_silent_updates() {
        let initial = build_toast_xml("已接收文件", "a & b  <1>.txt（1.0 KB）", false);
        assert!(initial.contains("a &amp; b  &lt;1&gt;.txt"));
        assert!(!initial.contains("<audio"));

        let updated = build_toast_xml("已接收 3 个文件", "a.jpg 等 3 个文件", true);
        assert!(updated.contains("<audio silent=\"true\"/>"));
    }

    #[test]
    fn toolbar_expansion_moves_only_overflow_on_either_monitor() {
        assert_eq!(fit_axis(100, 468, 0, 1920), 100);
        assert_eq!(fit_axis(1500, 468, 0, 1920), 1452);
        assert_eq!(fit_axis(-630, 702, -1920, 0), -702);
        assert_eq!(fit_axis(0, 702, 0, 640), 0);
    }

    #[test]
    fn drag_config_updates_global_state() {
        let sources = vec!["ArkeWindow".to_owned(), "TotalCmd.exe".to_owned()];
        set_drop_shelf_config(true, false, &sources);
        let cfg = drop_shelf_config()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(!cfg.hotzone_enabled);
        assert_eq!(cfg.extra_sources, sources);
    }
}
