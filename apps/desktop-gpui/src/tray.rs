//! Win32 notification-area icon for the GPUI shell.
//!
//! The tray owns a hidden message window on its own thread. Left click
//! raises the GPUI panel window, right click opens a small menu with an
//! exit entry that posts WM_CLOSE so the receiver winds down gracefully.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{RDW_INVALIDATE, RedrawWindow};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFY_ICON_DATA_FLAGS, NOTIFY_ICON_INFOTIP_FLAGS, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CW_USEDEFAULT, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DispatchMessageW, EnumWindows, GetCursorPos, GetMessageW, GetWindowRect,
    GetWindowThreadProcessId, HICON, IMAGE_ICON, IsWindowVisible, LR_LOADFROMFILE, LoadImageW,
    MENU_ITEM_FLAGS, PostMessageW, PostThreadMessageW, RegisterClassW, SPI_GETCLIENTAREAANIMATION,
    SPI_GETWORKAREA, SW_HIDE, SW_SHOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetForegroundWindow,
    SetWindowPos, ShowWindow, SystemParametersInfoW, TPM_BOTTOMALIGN, TPM_RETURNCMD,
    TPM_RIGHTALIGN, TRACK_POPUP_MENU_FLAGS, TrackPopupMenuEx, TranslateMessage, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_APP, WM_CLOSE, WM_LBUTTONUP, WM_QUIT, WM_RBUTTONUP, WNDCLASSW,
};
use windows::core::{BOOL, PCWSTR, w};

/// Set when the tray menu asks the app to exit; the close interceptor then
/// lets the window go instead of hiding it.
pub static QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Process id of the shell, captured at startup so the tray callback can
/// restrict its window search to this process.
static MAIN_PID: OnceLock<u32> = OnceLock::new();

/// Window handle of the panel, stored as an isize because HWND is !Send.
static PANEL_HWND: AtomicIsize = AtomicIsize::new(0);

/// Window title of the GPUI panel window.
const PANEL_TITLE: &str = "MiConnect Lite";
/// Base message id for tray callback events.
const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
/// Menu command: show the panel.
const CMD_SHOW: usize = 1;
/// Menu command: quit the app.
const CMD_QUIT: usize = 2;

/// Whether the tray menu asked for an exit.
#[must_use]
pub fn quit_requested() -> bool {
    QUIT_REQUESTED.load(Ordering::SeqCst)
}

/// Starts the tray icon thread.
pub fn start() -> Result<(), String> {
    bind_process_id();
    let icon_path = write_icon_file()?;
    std::thread::Builder::new()
        .name("mcl-tray".to_owned())
        .spawn(move || tray_thread(icon_path))
        .map_err(|error| format!("无法启动托盘线程：{error}"))?;
    start_repaint_pump();
    Ok(())
}

/// Keeps GPUI's animation frames moving while the panel is visible.
///
/// gpui-fast-windows 0.1.23's demand-driven VSync worker can miss its wakeup
/// for a window that was created hidden and is later shown with Win32
/// `ShowWindow`: the pending frame request is never consumed, so subsequent
/// `request_animation_frame` calls do not wake the worker and the fade-in
/// freezes on its first, almost transparent frame. While the panel is visible,
/// invalidate it at ~60 Hz with the same flag the VSync worker uses; while it
/// is hidden, sleep so the tray-resident shell stays quiet.
fn start_repaint_pump() {
    let Some(hwnd) = find_panel_hwnd() else {
        eprintln!("<- 面板窗口不存在，未启动重绘泵");
        return;
    };
    let raw = hwnd.0 as isize;
    if let Err(error) = std::thread::Builder::new()
        .name("mcl-repaint".to_owned())
        .spawn(move || unsafe {
            let hwnd = HWND(raw as *mut core::ffi::c_void);
            loop {
                if IsWindowVisible(hwnd).as_bool() {
                    let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE);
                    std::thread::sleep(std::time::Duration::from_millis(16));
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        })
    {
        eprintln!("<- 无法启动面板重绘线程：{error}");
    }
}

/// Records this process id so `find_panel_hwnd` only matches our own window.
///
/// Called by `start`, and by the screenshot mode, which runs without a tray.
pub fn bind_process_id() {
    let _ = MAIN_PID.set(std::process::id());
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
        for (slot, unit) in tips.iter_mut().zip("MiConnect Lite".encode_utf16()) {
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

        let mut msg = Default::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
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
}

/// Consumes a pending show request (polled from the gpui main loop).
pub fn take_show_request() -> bool {
    SHOW_REQUESTED.swap(false, std::sync::atomic::Ordering::SeqCst)
}

static SHOW_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Requests the gpui main loop to dismiss the panel with its close
/// animation. The tray thread cannot hide the window directly: the fade has
/// to be rendered first, and only then is the Win32 window hidden.
pub(crate) fn request_hide() {
    HIDE_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Consumes a pending hide request (polled from the gpui main loop).
pub fn take_hide_request() -> bool {
    HIDE_REQUESTED.swap(false, std::sync::atomic::Ordering::SeqCst)
}

static HIDE_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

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
static TRAY_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// Shows a Windows 11 toast notification for an arriving file.
///
/// Uses the WinRT toast API rather than the legacy `NIF_INFO` balloon: the
/// balloon is silently swallowed into the notification centre on Windows 11,
/// while a WinRT toast pops immediately. Requires an `AppUserModelID` on the
/// process (set in `main`), otherwise Windows drops the toast.
pub fn notify(title: &str, body: &str) {
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
    use windows::core::HSTRING;

    let xml = format!(
        "<toast><visual><binding template=\"ToastGeneric\">\
         <text>{}</text><text>{}</text></binding></visual></toast>",
        escape_xml(title),
        escape_xml(body)
    );
    let xml = xml.replace("\\\n", "").replace("  ", "");

    let result = (|| -> windows::core::Result<()> {
        let doc = XmlDocument::new()?;
        doc.LoadXml(&HSTRING::from(xml.as_str()))?;
        let toast = ToastNotification::CreateToastNotification(&doc)?;
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(
            crate::APP_USER_MODEL_ID,
        ))?;
        notifier.Show(&toast)?;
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
fn toggle_panel() {
    let mut point = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut point);
    }
    CLICK_X.store(point.x, Ordering::SeqCst);
    CLICK_Y.store(point.y, Ordering::SeqCst);
    let Some(hwnd) = find_panel_hwnd() else {
        eprintln!("[tray] toggle: find_panel_hwnd = None");
        return;
    };
    unsafe {
        if IsWindowVisible(hwnd).as_bool() {
            // Not hidden here: the view fades out first, then hides itself.
            request_hide();
            eprintln!("[tray] toggle: hide requested");
        } else {
            eprintln!("[tray] toggle: requesting show");
            show_panel();
        }
    }
}

/// Hides the panel window (used by the close interceptor).
pub fn hide_panel() {
    if let Some(hwnd) = find_panel_hwnd() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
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

/// Opens the native folder picker and returns the chosen directory.
///
/// Backed by `rfd` (native IFileDialog on Windows). The dialog is modal, so
/// call this off the gpui main thread; rfd brings up its own STA apartment on
/// the calling thread — do NOT pre-initialise COM as MTA here, or its
/// `CoInitializeEx(APARTMENTTHREADED)` fails with RPC_E_CHANGED_MODE and the
/// picker silently returns None.
#[must_use]
pub fn pick_folder(title: &str) -> Option<std::path::PathBuf> {
    rfd::FileDialog::new().set_title(title).pick_folder()
}

/// Opens the native multi-file picker and returns the chosen files.
///
/// Empty when the user cancels. Same threading rule as [`pick_folder`]:
/// call it off the gpui main thread.
#[must_use]
pub fn pick_files(title: &str) -> Option<Vec<std::path::PathBuf>> {
    rfd::FileDialog::new().set_title(title).pick_files()
}

/// Right-click menu at the cursor.
unsafe fn show_menu(tray_hwnd: HWND) {
    unsafe {
        let menu = CreatePopupMenu().unwrap_or_default();
        if menu.is_invalid() {
            return;
        }
        let _ = AppendMenuW(menu, MENU_ITEM_FLAGS(0), CMD_SHOW, w!("显示面板"));
        let _ = AppendMenuW(menu, MENU_ITEM_FLAGS(0), CMD_QUIT, w!("退出"));

        let mut point = POINT::default();
        let _ = GetCursorPos(&mut point);
        let _ = SetForegroundWindow(tray_hwnd);
        let flags = TRACK_POPUP_MENU_FLAGS(TPM_RETURNCMD.0 | TPM_BOTTOMALIGN.0 | TPM_RIGHTALIGN.0);
        let chosen = TrackPopupMenuEx(menu, flags.0, point.x, point.y, tray_hwnd, None);
        let _ = DestroyMenu(menu);

        match if chosen.as_bool() { chosen.0 } else { 0 } as usize {
            CMD_SHOW => show_panel(),
            CMD_QUIT => {
                QUIT_REQUESTED.store(true, Ordering::SeqCst);
                if let Some(hwnd) = find_panel_hwnd() {
                    let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                let tid = find_panel_thread();
                if let Some(tid) = tid {
                    let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
                }
            }
            _ => {}
        }
    }
}

/// The GPUI panel window handle, if it exists right now.
///
/// Re-enumerates on every call so a recreated window is always found.
#[must_use]
pub fn find_panel_hwnd() -> Option<HWND> {
    PANEL_HWND.store(0, Ordering::SeqCst);
    unsafe {
        let _ = EnumWindows(Some(enumerate_panel), LPARAM(0));
    }
    let ptr = PANEL_HWND.load(Ordering::SeqCst);
    if ptr == 0 {
        None
    } else {
        Some(HWND(ptr as *mut core::ffi::c_void))
    }
}

/// The thread id that owns the panel window (the GPUI main thread).
fn find_panel_thread() -> Option<u32> {
    find_panel_hwnd().map(|hwnd| unsafe { GetWindowThreadProcessId(hwnd, None) })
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

/// Second-instance path: search all processes for the panel and raise it.
pub fn show_panel_via_existing() {
    SHOW_ANY.store(true, Ordering::SeqCst);
    unsafe {
        let _ = EnumWindows(Some(enumerate_panel), LPARAM(0));
    }
    SHOW_ANY.store(false, Ordering::SeqCst);
}

static SHOW_ANY: AtomicBool = AtomicBool::new(false);

/// EnumWindows callback: match panel class + title (+ this process unless
/// scanning for a second-instance raise).
unsafe extern "system" fn enumerate_panel(hwnd: HWND, _lparam: LPARAM) -> BOOL {
    let mut pid = 0_u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if !SHOW_ANY.load(Ordering::SeqCst) {
        let Some(target) = MAIN_PID.get() else {
            return BOOL(1);
        };
        if pid != *target {
            return BOOL(1);
        }
    }
    // Do not match the Win32 window class: gpui-pre registered "Zed::Window"
    // while gpui-fast 0.1.23 registers "GpuiFast::Window". That internal name
    // is not stable across GPUI distributions. The title is ours and the PID
    // check above keeps the match unique to this app.
    let mut title = [0_u16; 128];
    let title_len =
        unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(hwnd, &mut title) };
    let title = String::from_utf16_lossy(&title[..title_len.max(0) as usize]);
    if title != PANEL_TITLE {
        return BOOL(1);
    }
    let mut rect = RECT::default();
    unsafe {
        let _ = GetWindowRect(hwnd, &mut rect);
    }
    if (rect.right - rect.left) < 100 {
        return BOOL(1);
    }
    if SHOW_ANY.load(Ordering::SeqCst) {
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
    } else {
        PANEL_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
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
