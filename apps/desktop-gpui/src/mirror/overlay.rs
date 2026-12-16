//! A click-through, non-activating popup window that sits over the video
//! rectangle of a GPUI mirror window.
//!
//! The decoder's own D3D11 device presents NV12 → BGRA (VideoProcessor) to an
//! IDXGISwapChain created for this HWND; GPUI never sees the video pixels and
//! the CPU does no readback or `UpdateSubresource` upload. The popup is owned
//! by the GPUI window (so it follows show/minimize/destroy) and is created on
//! the GPUI UI thread so `WM_NCHITTEST → HTTRANSPARENT` passes all mouse input
//! straight through to the GPUI window below.

use std::sync::Once;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClientRect, HTTRANSPARENT, MA_NOACTIVATE, RegisterClassW,
    SW_HIDE, SW_SHOWNA, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos, ShowWindow, WM_ERASEBKGND,
    WM_MOUSEACTIVATE, WM_NCHITTEST, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

const CLASS_NAME: PCWSTR = w!("MclMirrorOverlay");

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        // Let the GPUI window underneath receive every mouse event.
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn ensure_class() {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class = WNDCLASSW {
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: instance.into(),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        RegisterClassW(&class);
    });
}

/// Creates a hidden click-through popup owned by `owner_hwnd`. Must be called
/// on the same thread as the owner window (the GPUI UI thread).
pub fn create_overlay_window(owner_hwnd: isize) -> Option<isize> {
    if owner_hwnd == 0 {
        return None;
    }
    ensure_class();
    unsafe {
        let owner = HWND(owner_hwnd as *mut core::ffi::c_void);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            CLASS_NAME,
            w!(""),
            WS_POPUP,
            0,
            0,
            16,
            16,
            Some(owner),
            None,
            None,
            None,
        )
        .ok()?;
        Some(hwnd.0 as isize)
    }
}

/// Moves/resizes the overlay (screen coordinates) without activating it.
pub fn place_overlay_window(hwnd: isize, x: i32, y: i32, width: u32, height: u32) {
    if hwnd == 0 || width == 0 || height == 0 {
        return;
    }
    unsafe {
        let _ = SetWindowPos(
            HWND(hwnd as *mut core::ffi::c_void),
            None,
            x,
            y,
            width as i32,
            height as i32,
            SWP_NOACTIVATE | SWP_NOZORDER,
        );
    }
}

/// Shows/hides the overlay without activating it.
pub fn set_overlay_visible(hwnd: isize, visible: bool) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let _ = ShowWindow(
            HWND(hwnd as *mut core::ffi::c_void),
            if visible { SW_SHOWNA } else { SW_HIDE },
        );
    }
}

/// Offset of a window's client area from the screen origin.
pub fn client_origin_on_screen(hwnd: isize) -> Option<(i32, i32)> {
    if hwnd == 0 {
        return None;
    }
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    unsafe {
        let mut point = POINT { x: 0, y: 0 };
        if ClientToScreen(HWND(hwnd as *mut core::ffi::c_void), &mut point).as_bool() {
            Some((point.x, point.y))
        } else {
            None
        }
    }
}

/// Current client-area size of a window (the overlay swapchain must match it).
pub fn client_size(hwnd: isize) -> Option<(u32, u32)> {
    if hwnd == 0 {
        return None;
    }
    unsafe {
        let mut rect = RECT::default();
        if GetClientRect(HWND(hwnd as *mut core::ffi::c_void), &mut rect).is_ok() {
            let width = (rect.right - rect.left).max(1) as u32;
            let height = (rect.bottom - rect.top).max(1) as u32;
            Some((width, height))
        } else {
            None
        }
    }
}
