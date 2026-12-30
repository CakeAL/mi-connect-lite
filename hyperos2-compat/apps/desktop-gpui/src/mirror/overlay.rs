//! In-window DirectComposition zero-copy video surface hosted inside
//! `gpui-fast`'s native window composition tree.
//!
//! Instead of floating a separate `WS_POPUP` HWND above the mirror window (which
//! required `SetWindowRgn` hole-punching and intercepted `WM_POINTER*`
//! multi-touch contacts in DWM), the decoder creates a composition swapchain
//! (`IDXGIFactory2::CreateSwapChainForComposition`) and binds it directly onto
//! a `gpui-fast` `WindowCompositionSurface` visual. GPUI's built-in
//! `overlay_surface` composites floating UI (lock card, tooltips, reconnect
//! banner) cleanly above the video with full alpha, rounded corners, and zero
//! input interference.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use gpui::{
    AnyElement, App, Bounds, CompositionSurfaceId, DevicePixels, Element, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, Pixels, Window, WindowCompositionSurface,
};
use windows::Win32::Graphics::DirectComposition::IDCompositionVisual;
use windows::Win32::Graphics::Dxgi::IDXGISwapChain1;
use windows::core::{IUnknown, Interface};
use windows_core_gpui::Interface as _;

/// Free-threaded DXGI swapchain wrapper shared between the decoder thread
/// (which calls `ResizeBuffers` / `Present`) and the UI thread (which passes
/// the COM pointer to `IDCompositionVisual::SetContent` once per generation).
struct SendSwapChain(IDXGISwapChain1);

// SAFETY: `IDXGISwapChain1` is a free-threaded COM object. The UI thread only
// hands the interface pointer to `IDCompositionVisual::SetContent` (which
// AddRefs it for DWM), while rendering/resizing stay serialized on the decoder
// thread.
unsafe impl Send for SendSwapChain {}
unsafe impl Sync for SendSwapChain {}

/// Shared coordination slot between [`super::decoder::Decoder`] and
/// [`MirrorCompositionHost`].
#[derive(Default)]
pub struct CompositionVideoTarget {
    enabled: AtomicBool,
    size: Mutex<(u32, u32)>,
    swapchain: Mutex<Option<(u64, SendSwapChain)>>,
    next_gen: AtomicU64,
}

impl CompositionVideoTarget {
    /// Creates an inactive composition target (falls back to CPU frames until
    /// a real GPUI window enables composition).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks whether a live DirectComposition visual is ready to receive frames.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    /// Whether the view has enabled in-window DirectComposition presentation.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Updates the target swapchain size in physical pixels.
    pub fn set_size(&self, width: u32, height: u32) {
        if let Ok(mut guard) = self.size.lock() {
            *guard = (width, height);
        }
    }

    /// Returns the non-empty physical swapchain size, if ready.
    #[must_use]
    pub fn size(&self) -> Option<(u32, u32)> {
        let (w, h) = *self.size.lock().ok()?;
        (w > 0 && h > 0).then_some((w, h))
    }

    /// Publishes a newly created composition swapchain for the UI thread to bind.
    pub fn publish_swapchain(&self, swapchain: IDXGISwapChain1) -> u64 {
        let generation = self.next_gen.fetch_add(1, Ordering::Relaxed) + 1;
        if let Ok(mut guard) = self.swapchain.lock() {
            *guard = Some((generation, SendSwapChain(swapchain)));
        }
        generation
    }

    /// Clears the published swapchain when the decoder stops or resets.
    pub fn clear_swapchain(&self) {
        if let Ok(mut guard) = self.swapchain.lock() {
            *guard = None;
        }
    }

    /// Clones the latest published swapchain and its generation counter.
    #[must_use]
    pub fn latest_swapchain(&self) -> Option<(u64, IDXGISwapChain1)> {
        self.swapchain
            .lock()
            .ok()?
            .as_ref()
            .map(|(generation, chain)| (*generation, chain.0.clone()))
    }
}

/// UI-thread host for a mirror window's DirectComposition video visual.
pub(super) struct MirrorCompositionHost {
    surface: WindowCompositionSurface,
    overlay_surface: CompositionSurfaceId,
    bound_gen: Rc<Cell<u64>>,
    last_bounds: Rc<Cell<Option<Bounds<DevicePixels>>>>,
    last_visible: Cell<Option<bool>>,
}

impl MirrorCompositionHost {
    /// Enables `gpui-fast` window composition on `window` and creates a native
    /// DirectComposition visual placed between the GPUI base and overlay layers.
    ///
    /// Returns `None` in headless tests or when DirectComposition is unavailable,
    /// leaving the mirror on the CPU `RenderImage` path.
    pub(super) fn try_new(window: &Window) -> Option<Self> {
        let composition = window.enable_window_composition().ok()?;
        let surface = composition.create_native_surface().ok()?;
        let overlay_surface = composition.overlay_surface();
        let platform = surface.platform_surface().ok()?;
        // Probe once that this backend hands out a Windows DirectComposition visual.
        let handle = platform.platform_handle().ok()?;
        let visual = downcast_visual(&handle)?;
        drop(visual);

        let bound_gen = Rc::new(Cell::new(0_u64));
        let last_bounds = Rc::new(Cell::new(None));
        let bound_gen_cb = Rc::clone(&bound_gen);
        let last_bounds_cb = Rc::clone(&last_bounds);
        let _ = platform.set_compositor_recreated_callback(Rc::new(move |_| {
            bound_gen_cb.set(0);
            last_bounds_cb.set(None);
            Ok(())
        }));
        let _ = platform.set_visible(false);

        Some(Self {
            surface,
            overlay_surface,
            bound_gen,
            last_bounds,
            last_visible: Cell::new(Some(false)),
        })
    }

    /// The GPUI composition surface rendered above the native video visual.
    pub(super) fn overlay_surface(&self) -> CompositionSurfaceId {
        self.overlay_surface
    }

    /// Forces the next frame to rebind the swapchain (used after reconnect).
    pub(super) fn reset_binding(&self) {
        self.bound_gen.set(0);
        self.last_bounds.set(None);
        if let Ok(platform) = self.surface.platform_surface() {
            let _ = platform.set_visible(false);
        }
        self.last_visible.set(Some(false));
    }

    /// Synchronizes swapchain binding, visual bounds, and visibility.
    pub(super) fn sync(
        &self,
        target: &CompositionVideoTarget,
        bounds: Bounds<DevicePixels>,
        visible: bool,
    ) {
        let Ok(platform) = self.surface.platform_surface() else {
            return;
        };

        if visible
            && let Some((generation, swapchain)) = target.latest_swapchain()
            && self.bound_gen.get() != generation
            && bind_swapchain(platform, &swapchain)
        {
            self.bound_gen.set(generation);
            // Force `set_bounds` below to run and commit the DComp device.
            self.last_bounds.set(None);
        }

        if self.last_bounds.get() != Some(bounds) && platform.set_bounds(bounds).is_ok() {
            self.last_bounds.set(Some(bounds));
        }

        let show = visible && self.bound_gen.get() != 0;
        if self.last_visible.get() != Some(show) && platform.set_visible(show).is_ok() {
            self.last_visible.set(Some(show));
        }
    }
}

fn downcast_visual(handle: &Box<dyn std::any::Any>) -> Option<IDCompositionVisual> {
    let unknown = handle.downcast_ref::<windows_core_gpui::IUnknown>()?;
    let raw = unknown.as_raw();
    if raw.is_null() {
        return None;
    }
    // SAFETY: `unknown` holds a live COM reference for the duration of this
    // borrow, and `.cast::<IDCompositionVisual>()` invokes QueryInterface + AddRef
    // into our `windows` crate's owned COM smart pointer.
    unsafe {
        let borrowed = IUnknown::from_raw_borrowed(&raw)?;
        borrowed.cast::<IDCompositionVisual>().ok()
    }
}

fn bind_swapchain(
    platform: &dyn gpui::PlatformSurfaceAttachment,
    swapchain: &IDXGISwapChain1,
) -> bool {
    let Ok(handle) = platform.platform_handle() else {
        return false;
    };
    let Some(visual) = downcast_visual(&handle) else {
        return false;
    };
    unsafe { visual.SetContent(swapchain).is_ok() }
}

/// Wraps a floating GPUI element so it paints onto `overlay_surface` above the
/// DirectComposition video visual when composition is active.
pub(super) fn on_overlay_surface(
    surface: Option<CompositionSurfaceId>,
    child: AnyElement,
) -> AnyElement {
    match surface {
        Some(surface) => CompositionOverlayElement { surface, child }.into_any_element(),
        None => child,
    }
}

struct CompositionOverlayElement {
    surface: CompositionSurfaceId,
    child: AnyElement,
}

impl Element for CompositionOverlayElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let _ = window.with_composition_surface(self.surface, |window| {
            self.child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let _ = window.with_composition_surface(self.surface, |window| {
            self.child.paint(window, cx);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composition_target_tracks_enablement_and_size() {
        let target = CompositionVideoTarget::new();
        assert!(!target.is_enabled());
        assert_eq!(target.size(), None);
        target.set_enabled(true);
        assert!(target.is_enabled());
        target.set_size(0, 400);
        assert_eq!(target.size(), None);
        target.set_size(600, 1200);
        assert_eq!(target.size(), Some((600, 1200)));
        assert!(target.latest_swapchain().is_none());
    }
}
