//! Native GPU video surface abstraction (`--wid` child window) with automatic fallback
//! to `libmpv`'s software render API (`"sw"`).
//!
//! # Compositing & Airspace Trade-off
//! - **Windows (`vendor/gpui-pre-windows`):** GPUI renders onto a DirectComposition swapchain
//!   bound with `CreateTargetForHwnd(hwnd, false)` (`topmost = false`) and clears opaque
//!   windows to alpha `1.0`. A Win32 `WS_CHILD` window sits *above* that visual, so enabling
//!   `--wid` unconditionally would occlude the Floating HUD, Stats Overlay, REC badge, Command
//!   Palette, Settings pages, rounded corners, and PiP controls (Win32 airspace bug).
//! - **Linux (`vendor/gpui-pre-linux`):** GPUI renders via `WgpuRenderer` onto the window
//!   surface. X11 child windows similarly sit above the swapchain, and Wayland subsurfaces
//!   require compositor-coupled `wl_compositor`/`wl_subcompositor` objects plus alpha cutouts
//!   not exposed through `RawWindowHandle::Wayland`.
//!
//! Consequently, `RenderBackend::NativeGpu` is opt-in via `STREAMTV_NATIVE_GPU=1` until
//! airspace-safe layering is integrated into the GPUI renderer backends, while
//! `STREAMTV_SW_RENDER=1` always forces `RenderBackend::Software`.

use anyhow::{Result, anyhow};
use gpui::Window;

/// Active video rendering backend for `libmpv`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderBackend {
    /// Hardware-accelerated native child surface bound via `libmpv` `wid` (`vo=gpu`).
    NativeGpu,
    /// Software render API (`vo=libmpv`, `"sw"`) composited inside GPUI.
    Software,
}

fn env_truthy(val: &str) -> bool {
    matches!(
        val.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Evaluates whether native GPU surface initialization should be attempted.
///
/// `STREAMTV_SW_RENDER=1` always takes precedence and forces [`RenderBackend::Software`].
pub fn should_request_native_gpu(sw_override: Option<&str>, native_opt_in: Option<&str>) -> bool {
    if sw_override.is_some_and(env_truthy) {
        return false;
    }
    native_opt_in.is_some_and(env_truthy)
}

/// Reads `STREAMTV_SW_RENDER` and `STREAMTV_NATIVE_GPU` to decide whether to probe a
/// native GPU surface.
pub fn native_gpu_requested() -> bool {
    let sw = std::env::var("STREAMTV_SW_RENDER").ok();
    let native = std::env::var("STREAMTV_NATIVE_GPU").ok();
    should_request_native_gpu(sw.as_deref(), native.as_deref())
}

/// Picks the effective [`RenderBackend`], automatically falling back to
/// [`RenderBackend::Software`] when native initialization fails or is not requested.
pub fn select_render_backend(native_requested: bool, init_result: Result<()>) -> RenderBackend {
    if native_requested && init_result.is_ok() {
        RenderBackend::NativeGpu
    } else {
        RenderBackend::Software
    }
}

/// Returns the `libmpv` `hwdec` option string appropriate for `backend` and user setting.
pub fn hwdec_option(backend: RenderBackend, enabled: bool) -> &'static str {
    if !enabled {
        return "no";
    }
    match backend {
        RenderBackend::NativeGpu => {
            #[cfg(windows)]
            {
                "d3d11va"
            }
            #[cfg(not(windows))]
            {
                "auto-safe"
            }
        }
        RenderBackend::Software => "auto-copy",
    }
}

/// Returns the `libmpv` `gpu-context` option for native `--wid` rendering.
pub fn native_gpu_context() -> &'static str {
    #[cfg(windows)]
    {
        "d3d11"
    }
    #[cfg(target_os = "linux")]
    {
        "x11vk"
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        "auto"
    }
}

/// Returns `true` only when a view should hide GPUI's software image canvas and display
/// the shared native child surface owned by `Player`.
pub fn should_show_native_surface(
    backend: RenderBackend,
    bound_wid: Option<i64>,
    view_wid: Option<i64>,
    has_stream: bool,
    has_error: bool,
    visible_in_window: bool,
) -> bool {
    backend == RenderBackend::NativeGpu
        && bound_wid.is_some()
        && bound_wid == view_wid
        && has_stream
        && !has_error
        && visible_in_window
}

/// Returns `true` when falling back from a failed native GPU surface requires tearing
/// down the live `libmpv` instance and restarting the active stream in `"sw"` mode.
pub fn needs_software_restart(
    backend: RenderBackend,
    has_mpv: bool,
    has_stream: bool,
) -> bool {
    backend == RenderBackend::NativeGpu && has_mpv && has_stream
}

/// Cached physical-pixel bounds for a native child video surface.
///
/// Calling [`Self::update`] suppresses redundant OS move/resize calls when the
/// physical rectangle is unchanged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SurfaceGeometry {
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    initialized: bool,
}

impl SurfaceGeometry {
    /// Updates cached physical bounds and returns `true` only when geometry changed.
    pub fn update(&mut self, x: i32, y: i32, w: u32, h: u32) -> bool {
        let next = (x, y, w.max(1), h.max(1));
        if self.initialized && (self.x, self.y, self.w, self.h) == next {
            return false;
        }
        self.x = next.0;
        self.y = next.1;
        self.w = next.2;
        self.h = next.3;
        self.initialized = true;
        true
    }

    /// Converts logical coordinates and DPI scale factor into physical bounds.
    pub fn scaled_bounds(x: f32, y: f32, w: f32, h: f32, scale: f32) -> (i32, i32, u32, u32) {
        let s = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let to_i32 = |v: f32| {
            if v.is_finite() {
                (v * s).round().clamp(i32::MIN as f32, i32::MAX as f32) as i32
            } else {
                0
            }
        };
        let to_u32 = |v: f32| {
            if v.is_finite() {
                (v * s).round().clamp(1.0, i32::MAX as f32) as u32
            } else {
                1
            }
        };
        (to_i32(x), to_i32(y), to_u32(w), to_u32(h))
    }

    /// Returns the current `(x, y, w, h)` physical bounds if initialized.
    #[cfg(test)]
    pub fn bounds(&self) -> Option<(i32, i32, u32, u32)> {
        self.initialized.then_some((self.x, self.y, self.w, self.h))
    }
}

/// Returns an opaque identifier for `window`'s raw OS handle, if supported.
pub fn parent_handle_id(window: &Window) -> Option<i64> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(w) => Some(w.hwnd.get() as i64),
        RawWindowHandle::Xlib(w) => i64::try_from(w.window).ok(),
        RawWindowHandle::Xcb(w) => Some(i64::from(w.window.get())),
        RawWindowHandle::Wayland(w) => Some(w.surface.as_ptr() as usize as i64),
        _ => None,
    }
}

/// Native child video surface owned by a GPUI parent window for `libmpv` `--wid` output.
pub struct NativeVideoSurface {
    geometry: SurfaceGeometry,
    visible: bool,
    parent_id: Option<i64>,
    inner: PlatformSurface,
}

impl NativeVideoSurface {
    /// Creates a hidden borderless child surface attached to `parent`.
    pub fn create_child(parent: &Window) -> Result<Self> {
        let parent_id = parent_handle_id(parent);
        let inner = PlatformSurface::create_child(parent)?;
        Ok(Self {
            geometry: SurfaceGeometry::default(),
            visible: false,
            parent_id,
            inner,
        })
    }

    /// Moves and resizes the child surface using logical coordinates and DPI `scale`.
    pub fn set_bounds(&mut self, x: f32, y: f32, w: f32, h: f32, scale: f32) {
        let (px, py, pw, ph) = SurfaceGeometry::scaled_bounds(x, y, w, h, scale);
        if self.geometry.update(px, py, pw, ph) {
            self.inner.set_bounds(px, py, pw, ph);
        }
    }

    /// Shows or hides the child surface (idempotent).
    pub fn set_visible(&mut self, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        self.inner.set_visible(visible);
    }

    /// Returns the OS window handle formatted for `libmpv`'s `wid` option.
    pub fn wid(&self) -> i64 {
        self.inner.wid()
    }

    /// Returns the parent window handle id currently attached to this surface.
    pub fn parent_id(&self) -> Option<i64> {
        self.parent_id
    }

    /// Reparents the child surface onto a new GPUI parent window.
    pub fn reparent(&mut self, parent: &Window) -> Result<()> {
        self.inner.reparent(parent)?;
        self.parent_id = parent_handle_id(parent);
        self.geometry = SurfaceGeometry::default();
        Ok(())
    }
}

#[cfg(windows)]
struct PlatformSurface {
    raw_hwnd: isize,
    // Win32 child HWNDs must be reparented/destroyed on the creating UI thread.
    _not_send_sync: std::marker::PhantomData<*mut ()>,
}

#[cfg(windows)]
impl PlatformSurface {
    fn parent_hwnd(parent: &Window) -> Result<windows::Win32::Foundation::HWND> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use std::ffi::c_void;
        use windows::Win32::Foundation::HWND;

        let handle = HasWindowHandle::window_handle(parent)
            .map_err(|e| anyhow!("window handle unavailable: {e}"))?;
        let RawWindowHandle::Win32(w) = handle.as_raw() else {
            return Err(anyhow!("parent window is not a Win32 HWND"));
        };
        Ok(HWND(w.hwnd.get() as *mut c_void))
    }

    fn create_child(parent: &Window) -> Result<Self> {
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, WINDOW_EX_STYLE, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
            WS_DISABLED,
        };
        use windows::core::w;

        let parent_hwnd = Self::parent_hwnd(parent)?;
        // SAFETY: `GetModuleHandleW(None)` returns the current executable's module handle.
        let hinstance = unsafe { GetModuleHandleW(None)? };
        // SAFETY: Creates a borderless disabled `STATIC` child window under the live GPUI
        // parent HWND. `WS_DISABLED` leaves input routing on the parent GPUI window.
        let child = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!(""),
                WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN | WS_DISABLED,
                0,
                0,
                1,
                1,
                Some(parent_hwnd),
                None,
                Some(hinstance.into()),
                None,
            )?
        };
        if child.is_invalid() {
            return Err(anyhow!("CreateWindowExW returned an invalid child HWND"));
        }
        Ok(Self {
            raw_hwnd: child.0 as isize,
            _not_send_sync: std::marker::PhantomData,
        })
    }

    fn hwnd(&self) -> windows::Win32::Foundation::HWND {
        windows::Win32::Foundation::HWND(self.raw_hwnd as *mut std::ffi::c_void)
    }

    fn set_bounds(&mut self, x: i32, y: i32, w: u32, h: u32) {
        use windows::Win32::UI::WindowsAndMessaging::{
            SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
        };
        let cw = w.min(i32::MAX as u32) as i32;
        let ch = h.min(i32::MAX as u32) as i32;
        // SAFETY: `self.hwnd()` is owned by this struct and remains valid until `Drop`.
        unsafe {
            let _ = SetWindowPos(self.hwnd(), None, x, y, cw, ch, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    fn set_visible(&mut self, visible: bool) {
        use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNOACTIVATE, ShowWindow};
        let cmd = if visible { SW_SHOWNOACTIVATE } else { SW_HIDE };
        // SAFETY: `self.hwnd()` is owned by this struct and remains valid until `Drop`.
        unsafe {
            let _ = ShowWindow(self.hwnd(), cmd);
        }
    }

    fn wid(&self) -> i64 {
        self.raw_hwnd as i64
    }

    fn reparent(&mut self, parent: &Window) -> Result<()> {
        use windows::Win32::UI::WindowsAndMessaging::SetParent;
        let new_parent = Self::parent_hwnd(parent)?;
        // SAFETY: Both `self.hwnd()` and `new_parent` are live HWNDs on this thread.
        unsafe {
            SetParent(self.hwnd(), Some(new_parent))?;
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for PlatformSurface {
    fn drop(&mut self) {
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
        if self.raw_hwnd != 0 {
            // SAFETY: `self.hwnd()` is uniquely owned by this `PlatformSurface`.
            unsafe {
                let _ = DestroyWindow(self.hwnd());
            }
            self.raw_hwnd = 0;
        }
    }
}

#[cfg(target_os = "linux")]
struct PlatformSurface {
    conn: x11rb::rust_connection::RustConnection,
    window: u32,
}

#[cfg(target_os = "linux")]
impl PlatformSurface {
    fn parent_x11_window(parent: &Window) -> Result<u32> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let handle = HasWindowHandle::window_handle(parent)
            .map_err(|e| anyhow!("window handle unavailable: {e}"))?;
        match handle.as_raw() {
            RawWindowHandle::Xlib(w) => {
                u32::try_from(w.window).map_err(|_| anyhow!("invalid Xlib window id"))
            }
            RawWindowHandle::Xcb(w) => Ok(w.window.get()),
            RawWindowHandle::Wayland(_) => Err(anyhow!(
                "Wayland subsurface requires compositor-coupled GPUI alpha cutout; falling back to sw"
            )),
            _ => Err(anyhow!("unsupported Linux window handle for native video surface")),
        }
    }

    fn create_child(parent: &Window) -> Result<Self> {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{ConnectionExt, CreateWindowAux, EventMask, WindowClass};

        let parent_id = Self::parent_x11_window(parent)?;
        let (conn, screen_num) = x11rb::connect(None)?;
        let screen = conn
            .setup()
            .roots
            .get(screen_num)
            .ok_or_else(|| anyhow!("X11 screen {screen_num} unavailable"))?;
        let window = conn.generate_id()?;
        let aux = CreateWindowAux::new()
            .background_pixel(screen.black_pixel)
            .event_mask(EventMask::NO_EVENT);
        // Both `depth = 0` (`CopyDepthFromParent`) and `visual = 0` (`CopyFromParent`)
        // inherit the parent window's exact depth/visual (e.g. 32-bit ARGB), avoiding `BadMatch`.
        conn.create_window(
            0,
            window,
            parent_id,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &aux,
        )?
        .check()?;
        conn.flush()?;
        Ok(Self { conn, window })
    }

    fn set_bounds(&mut self, x: i32, y: i32, w: u32, h: u32) {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{ConfigureWindowAux, ConnectionExt};
        let aux = ConfigureWindowAux::new()
            .x(x)
            .y(y)
            .width(w)
            .height(h);
        let _ = self.conn.configure_window(self.window, &aux);
        let _ = self.conn.flush();
    }

    fn set_visible(&mut self, visible: bool) {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::ConnectionExt;
        if visible {
            let _ = self.conn.map_window(self.window);
        } else {
            let _ = self.conn.unmap_window(self.window);
        }
        let _ = self.conn.flush();
    }

    fn wid(&self) -> i64 {
        i64::from(self.window)
    }

    fn reparent(&mut self, parent: &Window) -> Result<()> {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::ConnectionExt;
        let new_parent = Self::parent_x11_window(parent)?;
        self.conn
            .reparent_window(self.window, new_parent, 0, 0)?
            .check()?;
        self.conn.flush()?;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
impl Drop for PlatformSurface {
    fn drop(&mut self) {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::ConnectionExt;
        let _ = self.conn.destroy_window(self.window);
        let _ = self.conn.flush();
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
struct PlatformSurface;

#[cfg(not(any(windows, target_os = "linux")))]
impl PlatformSurface {
    fn create_child(_parent: &Window) -> Result<Self> {
        Err(anyhow!("native video surface unsupported on this platform"))
    }

    fn set_bounds(&mut self, _x: i32, _y: i32, _w: u32, _h: u32) {}

    fn set_visible(&mut self, _visible: bool) {}

    fn wid(&self) -> i64 {
        0
    }

    fn reparent(&mut self, _parent: &Window) -> Result<()> {
        Err(anyhow!("native video surface unsupported on this platform"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_surface_fallback_to_sw_on_init_error() {
        let backend = select_render_backend(true, Err(anyhow::anyhow!("no gpu")));
        assert_eq!(backend, RenderBackend::Software);
        assert_eq!(
            select_render_backend(true, Ok(())),
            RenderBackend::NativeGpu
        );
        assert_eq!(
            select_render_backend(false, Ok(())),
            RenderBackend::Software
        );
    }

    #[test]
    fn test_surface_reparent_and_lifecycle() {
        let mut state = SurfaceGeometry::default();
        assert!(state.update(10, 20, 1280, 720));
        assert!(!state.update(10, 20, 1280, 720)); // idempotent: no redundant OS resize
        assert_eq!(state.bounds(), Some((10, 20, 1280, 720)));
        assert!(state.update(0, 0, 640, 360));
        assert_eq!(state.bounds(), Some((0, 0, 640, 360)));
    }

    #[test]
    fn test_sw_render_env_override_and_opt_in() {
        assert!(!should_request_native_gpu(None, None));
        assert!(!should_request_native_gpu(Some("1"), Some("1")));
        assert!(!should_request_native_gpu(Some("true"), Some("1")));
        assert!(!should_request_native_gpu(Some("0"), None));
        assert!(should_request_native_gpu(None, Some("1")));
        assert!(should_request_native_gpu(Some("0"), Some("yes")));
    }

    #[test]
    fn test_scaled_bounds_clamps_invalid_values() {
        assert_eq!(
            SurfaceGeometry::scaled_bounds(10.0, 20.0, 640.0, 360.0, 1.5),
            (15, 30, 960, 540)
        );
        assert_eq!(
            SurfaceGeometry::scaled_bounds(f32::NAN, -4.0, 0.0, f32::INFINITY, 0.0),
            (0, -4, 1, 1)
        );
    }

    #[test]
    fn test_hwdec_option_matches_backend() {
        assert_eq!(hwdec_option(RenderBackend::Software, false), "no");
        assert_eq!(hwdec_option(RenderBackend::NativeGpu, false), "no");
        assert_eq!(hwdec_option(RenderBackend::Software, true), "auto-copy");
        #[cfg(windows)]
        assert_eq!(hwdec_option(RenderBackend::NativeGpu, true), "d3d11va");
        #[cfg(not(windows))]
        assert_eq!(hwdec_option(RenderBackend::NativeGpu, true), "auto-safe");
    }

    #[test]
    fn test_native_surface_ownership_and_restart_guards() {
        // PiP with an unattached/different wid must never set show_native = true.
        assert!(!should_show_native_surface(
            RenderBackend::NativeGpu,
            Some(100),
            Some(200),
            true,
            false,
            true
        ));
        assert!(!should_show_native_surface(
            RenderBackend::NativeGpu,
            Some(100),
            None,
            true,
            false,
            true
        ));
        assert!(should_show_native_surface(
            RenderBackend::NativeGpu,
            Some(100),
            Some(100),
            true,
            false,
            true
        ));
        assert!(!should_show_native_surface(
            RenderBackend::Software,
            Some(100),
            Some(100),
            true,
            false,
            true
        ));
        assert!(needs_software_restart(RenderBackend::NativeGpu, true, true));
        assert!(!needs_software_restart(RenderBackend::NativeGpu, true, false));
        assert!(!needs_software_restart(RenderBackend::Software, true, true));
    }
}
