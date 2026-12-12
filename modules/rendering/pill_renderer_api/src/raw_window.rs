//! A window's platform handles as plain data, so a renderer built separately
//! from the frontend that owns the window can create a surface on it.
//!
//! # Responsibilities
//!
//! - Define [`RawWindowData`], a `#[repr(C)]` value that holds the handles a
//!   GPU surface is created from.
//! - Define [`RawWindowKind`], the tag that says which platform those handles
//!   belong to.
//! - Build the value from any window that implements `raw-window-handle` 0.6
//!   (winit and tao do), and turn it back into the `raw-window-handle` values
//!   that wgpu takes.
//!
//! # Design
//!
//! The frontend owns the window and runs its event loop. The renderer only
//! needs to create a surface on that window. If the window *type* itself
//! crossed the boundary, the renderer would depend on the frontend's windowing
//! crate. Each DLL would link its own copy of that crate, so a renderer could
//! not accept a window from a frontend that was built with a different one.
//!
//! So the handles travel as plain numbers: a tag plus four integer fields,
//! each of a fixed width. That keeps the layout the same in every artifact
//! that exchanges the value. The value does not keep the window alive:
//! whoever hands it out guarantees that the window outlives every surface
//! created from it.

// External crates
pub use raw_window_handle;
use raw_window_handle::{
    AppKitDisplayHandle, AppKitWindowHandle, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle, WebCanvasWindowHandle,
    WebDisplayHandle, Win32WindowHandle, WindowsDisplayHandle, XcbDisplayHandle, XcbWindowHandle,
    XlibDisplayHandle, XlibWindowHandle,
};

// Current crate
use crate::error::RendererError;

// =============================================================================
// RawWindowKind
// =============================================================================

/// The platform that the handles in a [`RawWindowData`] belong to.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawWindowKind {
    /// Windows: `window` holds the `HWND` and `window_aux` the `HINSTANCE`,
    /// which is 0 when there is none.
    Win32 = 1,
    /// X11 through Xlib: `window` holds the window id and `window_aux` the
    /// visual id, which is 0 when the window has none. `display` holds the
    /// address of the `Display`, or 0, and `screen` is the screen number.
    Xlib = 2,
    /// X11 through XCB: `window` holds the window id and `window_aux` the
    /// visual id, which is 0 when the window has none. `display` holds the
    /// address of the connection, or 0, and `screen` is the screen number.
    Xcb = 3,
    /// Wayland: `window` holds the address of the `wl_surface` and `display`
    /// the address of the `wl_display`.
    Wayland = 4,
    /// macOS: `window` holds the address of the `NSView`.
    AppKit = 5,
    /// The web: `window` holds the address of the `JsValue` of the page's
    /// `HtmlCanvasElement`, as winit hands it out. That value is only valid
    /// inside the wasm module that owns it.
    WebCanvas = 6,
    /// No window at all: the renderer draws into its own pixel buffer, and
    /// the frontend shows each frame through
    /// [`PillRenderer::display_frame`](crate::PillRenderer::display_frame).
    /// Every handle is zero, and the `width` and `height` of an attach are the
    /// display's resolution. A renderer that needs a GPU surface refuses a
    /// display.
    Display = 7,
}

// =============================================================================
// RawWindowData
// =============================================================================

/// A window's platform handles, as plain data.
///
/// The [`RawWindowKind`] in `kind` says which fields carry a value. Every
/// other field is zero in the values this module builds.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawWindowData {
    /// Which platform the handles belong to.
    pub kind: RawWindowKind,
    /// The window, as a handle, an id or a pointer address, depending on
    /// `kind`.
    pub window: u64,
    /// A second window-side value that only some platforms use: the
    /// `HINSTANCE` on Windows, the visual id on X11.
    pub window_aux: u64,
    /// The display connection, on the platforms that have one: the `Display`
    /// or connection address on X11, the `wl_display` address on Wayland, and
    /// 0 everywhere else.
    pub display: u64,
    /// The X11 screen number. Zero on every other platform.
    pub screen: i32,
}

impl RawWindowData {
    /// Returns the window data for a renderer that is attached with no window
    /// and draws into its own pixel buffer ([`RawWindowKind::Display`]).
    pub fn display() -> Self {
        Self {
            kind: RawWindowKind::Display,
            window: 0,
            window_aux: 0,
            display: 0,
            screen: 0,
        }
    }

    /// Reads the platform handles out of `window`.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::SurfaceCreation`] when the window cannot
    /// provide its handles at that moment. It returns the same error when the
    /// platform is one this type does not carry, and when the window and
    /// display handles come from different platforms.
    pub fn from_window(
        window: &(impl HasWindowHandle + HasDisplayHandle + ?Sized),
    ) -> Result<Self, RendererError> {
        let window_handle = window
            .window_handle()
            .map_err(surface_creation_from_handle_error)?
            .as_raw();
        let display_handle = window
            .display_handle()
            .map_err(surface_creation_from_handle_error)?
            .as_raw();
        Self::from_raw(window_handle, display_handle)
    }

    /// Builds the plain data from handles that were already taken out of a
    /// window. The value copies their numbers and does not keep the window
    /// alive.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::SurfaceCreation`] when the platform is not one
    /// this type carries, or when the window and display handles come from
    /// different platforms.
    pub fn from_raw(
        window: RawWindowHandle,
        display: RawDisplayHandle,
    ) -> Result<Self, RendererError> {
        let zeroed_window_data = |kind| Self {
            kind,
            window: 0,
            window_aux: 0,
            display: 0,
            screen: 0,
        };
        let pointer_as_integer = |pointer: Option<std::ptr::NonNull<core::ffi::c_void>>| {
            pointer.map_or(0, |pointer| pointer.as_ptr() as usize as u64)
        };
        match (window, display) {
            (RawWindowHandle::Win32(handle), RawDisplayHandle::Windows(_)) => Ok(Self {
                window: handle.hwnd.get() as u64,
                window_aux: handle.hinstance.map_or(0, |instance| instance.get() as u64),
                ..zeroed_window_data(RawWindowKind::Win32)
            }),
            (RawWindowHandle::Xlib(handle), RawDisplayHandle::Xlib(xlib_display)) => Ok(Self {
                // `XlibWindowHandle`'s fields are `c_ulong`: `u32` on Windows
                // and `u64` on a 64-bit Unix. The cast to `u64` widens on
                // Windows and changes nothing on Unix; `to_raw` casts back.
                window: handle.window as _,
                window_aux: handle.visual_id as _,
                display: pointer_as_integer(xlib_display.display),
                screen: xlib_display.screen,
                ..zeroed_window_data(RawWindowKind::Xlib)
            }),
            (RawWindowHandle::Xcb(handle), RawDisplayHandle::Xcb(xcb_display)) => Ok(Self {
                window: u64::from(handle.window.get()),
                window_aux: handle.visual_id.map_or(0, |visual| u64::from(visual.get())),
                display: pointer_as_integer(xcb_display.connection),
                screen: xcb_display.screen,
                ..zeroed_window_data(RawWindowKind::Xcb)
            }),
            (RawWindowHandle::Wayland(handle), RawDisplayHandle::Wayland(wayland_display)) => {
                Ok(Self {
                    window: pointer_as_integer(Some(handle.surface)),
                    display: pointer_as_integer(Some(wayland_display.display)),
                    ..zeroed_window_data(RawWindowKind::Wayland)
                })
            }
            (RawWindowHandle::AppKit(handle), RawDisplayHandle::AppKit(_)) => Ok(Self {
                window: pointer_as_integer(Some(handle.ns_view)),
                ..zeroed_window_data(RawWindowKind::AppKit)
            }),
            (RawWindowHandle::WebCanvas(handle), RawDisplayHandle::Web(_)) => Ok(Self {
                window: pointer_as_integer(Some(handle.obj)),
                ..zeroed_window_data(RawWindowKind::WebCanvas)
            }),
            (window_handle, display_handle) => Err(RendererError::SurfaceCreation {
                detail: format!(
                    "window handles of this platform are not supported: {window_handle:?} on {display_handle:?}"
                ),
            }),
        }
    }

    /// Returns the `raw-window-handle` values a GPU surface is created from.
    ///
    /// Nothing here keeps the window alive. The values only carry the numbers
    /// stored in `self`, so the window must still be alive when a surface is
    /// created from them.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::SurfaceCreation`] when a handle the platform
    /// needs is missing. That is the Win32 window handle, the XCB window id,
    /// the Wayland surface or display, the AppKit view, or the web canvas. A
    /// display also gets this error, because it has no window to create a
    /// surface on. An Xlib window id is not checked, so a zero id is accepted.
    pub fn to_raw(&self) -> Result<(RawWindowHandle, RawDisplayHandle), RendererError> {
        let missing_handle_error = |handle_name: &str| RendererError::SurfaceCreation {
            detail: format!("the window data carries no {handle_name}"),
        };
        let integer_as_pointer =
            |address: u64| std::ptr::NonNull::new(address as usize as *mut core::ffi::c_void);
        match self.kind {
            RawWindowKind::Win32 => {
                let hwnd = std::num::NonZeroIsize::new(self.window as isize)
                    .ok_or_else(|| missing_handle_error("window handle"))?;
                let mut win32_window_handle = Win32WindowHandle::new(hwnd);
                win32_window_handle.hinstance =
                    std::num::NonZeroIsize::new(self.window_aux as isize);
                Ok((
                    win32_window_handle.into(),
                    WindowsDisplayHandle::new().into(),
                ))
            }
            RawWindowKind::Xlib => {
                let mut xlib_window_handle = XlibWindowHandle::new(self.window as _);
                xlib_window_handle.visual_id = self.window_aux as _;
                Ok((
                    xlib_window_handle.into(),
                    XlibDisplayHandle::new(integer_as_pointer(self.display), self.screen).into(),
                ))
            }
            RawWindowKind::Xcb => {
                let window_id = std::num::NonZeroU32::new(self.window as u32)
                    .ok_or_else(|| missing_handle_error("window id"))?;
                let mut xcb_window_handle = XcbWindowHandle::new(window_id);
                xcb_window_handle.visual_id = std::num::NonZeroU32::new(self.window_aux as u32);
                Ok((
                    xcb_window_handle.into(),
                    XcbDisplayHandle::new(integer_as_pointer(self.display), self.screen).into(),
                ))
            }
            RawWindowKind::Wayland => {
                let surface = integer_as_pointer(self.window)
                    .ok_or_else(|| missing_handle_error("surface"))?;
                let display_handle = integer_as_pointer(self.display)
                    .ok_or_else(|| missing_handle_error("display"))?;
                Ok((
                    WaylandWindowHandle::new(surface).into(),
                    WaylandDisplayHandle::new(display_handle).into(),
                ))
            }
            RawWindowKind::AppKit => {
                let view =
                    integer_as_pointer(self.window).ok_or_else(|| missing_handle_error("view"))?;
                Ok((
                    AppKitWindowHandle::new(view).into(),
                    AppKitDisplayHandle::new().into(),
                ))
            }
            RawWindowKind::WebCanvas => {
                let canvas = integer_as_pointer(self.window)
                    .ok_or_else(|| missing_handle_error("canvas"))?;
                Ok((
                    WebCanvasWindowHandle::new(canvas).into(),
                    WebDisplayHandle::new().into(),
                ))
            }
            RawWindowKind::Display => Err(RendererError::SurfaceCreation {
                detail: "a display has no window to create a GPU surface on".to_owned(),
            }),
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Turns a failure to read a window's handles into a surface creation error.
fn surface_creation_from_handle_error(error: raw_window_handle::HandleError) -> RendererError {
    RendererError::SurfaceCreation {
        detail: format!("the window's handles are unavailable: {error}"),
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Win32 handles come back unchanged after a round trip through the plain
    /// data.
    #[test]
    fn win32_handles_round_trip() {
        let mut window = Win32WindowHandle::new(std::num::NonZeroIsize::new(0x1234).unwrap());
        window.hinstance = std::num::NonZeroIsize::new(0x5678);
        let window_data =
            RawWindowData::from_raw(window.into(), WindowsDisplayHandle::new().into()).unwrap();

        assert_eq!(window_data.kind, RawWindowKind::Win32);
        let (window_back, display_back) = window_data.to_raw().unwrap();
        assert_eq!(window_back, RawWindowHandle::Win32(window));
        assert_eq!(
            display_back,
            RawDisplayHandle::Windows(WindowsDisplayHandle::new())
        );
    }

    /// A web canvas handle comes back unchanged after a round trip.
    #[test]
    fn web_canvas_handles_round_trip() {
        let canvas = std::ptr::NonNull::<core::ffi::c_void>::dangling();
        let window = WebCanvasWindowHandle::new(canvas);
        let window_data =
            RawWindowData::from_raw(window.into(), WebDisplayHandle::new().into()).unwrap();

        assert_eq!(window_data.kind, RawWindowKind::WebCanvas);
        let (window_back, display_back) = window_data.to_raw().unwrap();
        assert_eq!(window_back, RawWindowHandle::WebCanvas(window));
        assert_eq!(display_back, RawDisplayHandle::Web(WebDisplayHandle::new()));
    }

    /// Xcb handles come back unchanged after a round trip, including the
    /// screen.
    #[test]
    fn xcb_handles_round_trip() {
        let mut window = XcbWindowHandle::new(std::num::NonZeroU32::new(42).unwrap());
        window.visual_id = std::num::NonZeroU32::new(7);
        let display = XcbDisplayHandle::new(None, 2);
        let window_data = RawWindowData::from_raw(window.into(), display.into()).unwrap();

        let (window_back, display_back) = window_data.to_raw().unwrap();
        assert_eq!(window_back, RawWindowHandle::Xcb(window));
        assert_eq!(display_back, RawDisplayHandle::Xcb(display));
    }

    /// A zero window handle is refused rather than turned into a surface.
    #[test]
    fn a_zero_window_handle_is_refused() {
        let window_data = RawWindowData {
            kind: RawWindowKind::Win32,
            window: 0,
            window_aux: 0,
            display: 0,
            screen: 0,
        };

        assert!(window_data.to_raw().is_err());
    }

    /// Handles of different platforms are refused rather than mixed.
    #[test]
    fn mismatched_platforms_are_refused() {
        let window = Win32WindowHandle::new(std::num::NonZeroIsize::new(1).unwrap());

        assert!(RawWindowData::from_raw(window.into(), AppKitDisplayHandle::new().into()).is_err());
    }
}
