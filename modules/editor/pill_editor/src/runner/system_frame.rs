//! Taking the system's title bar and borders off the editor window.
//!
//! # Responsibilities
//!
//! - [`remove`]: drop the frame the window wears during the splash, leaving
//!   the window's visible edges where they are.
//! - [`measure_visible_rectangle`]: the rectangle those edges enclose, which
//!   the content fills once the frame is gone.
//! - [`move_visible_rectangle_to`] and [`set_restored_rectangle`]: put a window
//!   back where an earlier run left it.
//!
//! # Design
//!
//! The eye follows the window's edges, so the content takes over the space of
//! the title bar and the edges stay: the shell's own title strip appears where
//! the system's was. The editor lays its first frame out at that size, before
//! the frame is removed.
//!
//! On Windows the outer rectangle is not the visible one: it also holds the
//! invisible borders a pointer resizes from, which the compositor leaves out.
//! Winit drops the frame with one window position change that keeps the outer
//! rectangle. A window procedure in front of winit's writes the visible
//! rectangle into that change, so there is no moment at which the window has
//! any other one. Elsewhere the rectangle is asked for right after the change.
//! A maximized or full-screen window keeps the rectangle the system gives it.

// External crates
use pill_core::{debug, telemetry::telemetry_target};
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::window::Window;

/// Removes the system frame from `window` and keeps its visible edges in place.
pub(super) fn remove(window: &Window) {
    let (visible_position, visible_size) = measure_visible_rectangle(window);
    let fills_screen = window.is_maximized() || window.fullscreen().is_some();
    if fills_screen {
        window.set_decorations(false);
    } else {
        #[cfg(windows)]
        platform::remove_at_rectangle(window, visible_position, visible_size);
        #[cfg(not(windows))]
        window.set_decorations(false);
        // On Windows the window already has this rectangle, unless the system
        // refused the procedure.
        if let Some(visible_position) = visible_position {
            window.set_outer_position(visible_position);
        }
        let _ = window.request_inner_size(visible_size);
    }
    let content_size = window.inner_size();
    // Read before the event: winit logs inside this call, and an event logged
    // while another one is built lets that one pass the level filter.
    let was_moved = window.inner_position().ok() != visible_position;
    debug!(
        target: telemetry_target::EDITOR,
        fills_screen,
        moved = was_moved,
        resized = content_size != visible_size,
        width = content_size.width,
        height = content_size.height,
        "system frame removed"
    );
}

/// Returns the position and size of `window` as the person sees it, with its
/// frame. The position is absent where the system does not tell it.
pub(super) fn measure_visible_rectangle(
    window: &Window,
) -> (Option<PhysicalPosition<i32>>, PhysicalSize<u32>) {
    #[cfg(windows)]
    if let Some((visible_position, visible_size)) = platform::read_compositor_rectangle(window) {
        return (Some(visible_position), visible_size);
    }
    (window.outer_position().ok(), window.outer_size())
}

/// Moves `window` so that its visible rectangle starts at `position`. Windows
/// adds invisible resize borders around a framed window, which its outer
/// position includes.
pub(super) fn move_visible_rectangle_to(window: &Window, position: (i32, i32)) {
    let border_offset = match (window.outer_position(), measure_visible_rectangle(window).0) {
        (Ok(outer_position), Some(visible_position)) => (
            outer_position.x - visible_position.x,
            outer_position.y - visible_position.y,
        ),
        _ => (0, 0),
    };
    window.set_outer_position(PhysicalPosition::new(
        position.0 + border_offset.0,
        position.1 + border_offset.1,
    ));
}

/// Asks the system whether `window` is maximized.
///
/// Winit answers from the last size message, which arrives after the window
/// already has its maximized rectangle.
pub(super) fn read_is_maximized(window: &Window) -> bool {
    #[cfg(windows)]
    if let Some(window_handle) = crate::overlay::to_hwnd(window) {
        return platform::read_is_maximized(window_handle);
    }
    window.is_maximized()
}

/// Sets the rectangle a maximized `window` returns to when it is restored.
///
/// Windows remembers that rectangle from before the system frame was removed,
/// so it still includes the frame's invisible borders. Elsewhere this does
/// nothing.
pub(super) fn set_restored_rectangle(window: &Window, position: (i32, i32), size: (u32, u32)) {
    #[cfg(windows)]
    platform::set_restored_rectangle(window, position, size);
    #[cfg(not(windows))]
    let _ = (window, position, size);
}

/// The compositor query, the restored rectangle and the window procedure behind
/// [`remove`].
#[cfg(windows)]
mod platform {
    // Standard library
    use std::mem::size_of;

    // External crates
    use pill_core::{debug, telemetry::telemetry_target};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowPlacement, IsZoomed, SetWindowPlacement, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE,
        SW_SHOWMAXIMIZED, WINDOWPLACEMENT, WINDOWPOS, WM_WINDOWPOSCHANGING,
    };
    use winit::dpi::{PhysicalPosition, PhysicalSize};
    use winit::window::Window;

    /// Tells this subclass apart from any other on the same window.
    const FRAME_SUBCLASS_ID: usize = 2;

    /// Returns the rectangle the compositor draws `window` in, or `None` when
    /// the window has no `HWND` or the compositor does not answer.
    pub(super) fn read_compositor_rectangle(
        window: &Window,
    ) -> Option<(PhysicalPosition<i32>, PhysicalSize<u32>)> {
        let window_handle = crate::overlay::to_hwnd(window)?;
        let mut drawn_rectangle = RECT::default();
        // SAFETY: the attribute writes one `RECT`, and the pointer and the size
        // are those of a live local.
        unsafe {
            DwmGetWindowAttribute(
                window_handle,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                std::ptr::from_mut(&mut drawn_rectangle).cast(),
                size_of::<RECT>() as u32,
            )
        }
        .ok()?;
        Some((
            PhysicalPosition::new(drawn_rectangle.left, drawn_rectangle.top),
            PhysicalSize::new(
                u32::try_from(drawn_rectangle.right - drawn_rectangle.left).ok()?,
                u32::try_from(drawn_rectangle.bottom - drawn_rectangle.top).ok()?,
            ),
        ))
    }

    /// Asks Windows whether the window is maximized.
    pub(super) fn read_is_maximized(window_handle: HWND) -> bool {
        // SAFETY: the call only reads the state of a live window.
        unsafe { IsZoomed(window_handle) }.as_bool()
    }

    /// Writes the rectangle `window`, which is maximized, returns to.
    pub(super) fn set_restored_rectangle(window: &Window, position: (i32, i32), size: (u32, u32)) {
        let Some(window_handle) = crate::overlay::to_hwnd(window) else {
            return;
        };
        let screen_rectangle = RECT {
            left: position.0,
            top: position.1,
            right: position.0 + size.0 as i32,
            bottom: position.1 + size.1 as i32,
        };
        let mut monitor_information = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let mut placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        // SAFETY: the calls read and write live locals whose size fields are
        // set, and the handle belongs to a live window.
        let is_read = unsafe {
            let monitor = MonitorFromRect(&screen_rectangle, MONITOR_DEFAULTTONEAREST);
            GetMonitorInfoW(monitor, &mut monitor_information).as_bool()
                && GetWindowPlacement(window_handle, &mut placement).is_ok()
        };
        if !is_read {
            return;
        }
        // A placement counts from the corner of the monitor's work area, which
        // excludes the taskbar, and not from the monitor's own corner.
        let taskbar_width = monitor_information.rcWork.left - monitor_information.rcMonitor.left;
        let taskbar_height = monitor_information.rcWork.top - monitor_information.rcMonitor.top;
        placement.showCmd = SW_SHOWMAXIMIZED.0 as u32;
        placement.rcNormalPosition = RECT {
            left: screen_rectangle.left - taskbar_width,
            top: screen_rectangle.top - taskbar_height,
            right: screen_rectangle.right - taskbar_width,
            bottom: screen_rectangle.bottom - taskbar_height,
        };
        // SAFETY: the placement is a live local with its length set.
        if let Err(error) = unsafe { SetWindowPlacement(window_handle, &placement) } {
            debug!(
                target: telemetry_target::EDITOR,
                error = %error,
                "the restored window rectangle was refused"
            );
        }
    }

    /// Drops the frame and gives the window the rectangle at `position` of
    /// `size`, in one position change.
    pub(super) fn remove_at_rectangle(
        window: &Window,
        position: Option<PhysicalPosition<i32>>,
        size: PhysicalSize<u32>,
    ) {
        let drop_frame = || window.set_decorations(false);
        let (Some(window_handle), Some(position)) = (crate::overlay::to_hwnd(window), position)
        else {
            drop_frame();
            return;
        };
        let new_rectangle = RECT {
            left: position.x,
            top: position.y,
            right: position.x + size.width as i32,
            bottom: position.y + size.height as i32,
        };
        change_frame_at(window_handle, &new_rectangle, drop_frame);
    }

    /// Runs `change_frame`, and gives the window `new_rectangle` in the frame
    /// change it makes. Must be called on the window's own thread.
    fn change_frame_at(window_handle: HWND, new_rectangle: &RECT, change_frame: impl FnOnce()) {
        // SAFETY: the callback has the signature a subclass procedure needs,
        // and the rectangle outlives the subclass, which is removed below
        // before this function returns.
        let is_installed = unsafe {
            SetWindowSubclass(
                window_handle,
                Some(place_at_frame_change),
                FRAME_SUBCLASS_ID,
                std::ptr::from_ref(new_rectangle) as usize,
            )
        }
        .as_bool();
        if !is_installed {
            debug!(
                target: telemetry_target::EDITOR,
                "the window moves while the system frame is removed"
            );
        }
        change_frame();
        if is_installed {
            // SAFETY: this removes the subclass installed above, on the same
            // thread.
            unsafe {
                let _ = RemoveWindowSubclass(
                    window_handle,
                    Some(place_at_frame_change),
                    FRAME_SUBCLASS_ID,
                );
            }
        }
    }

    /// Writes the rectangle at `new_rectangle_address` into a frame change, and
    /// passes every message on.
    unsafe extern "system" fn place_at_frame_change(
        window_handle: HWND,
        message: u32,
        word_parameter: WPARAM,
        long_parameter: LPARAM,
        _subclass_id: usize,
        new_rectangle_address: usize,
    ) -> LRESULT {
        // SAFETY: the message's own parameters, passed on unchanged.
        let answer =
            unsafe { DefSubclassProc(window_handle, message, word_parameter, long_parameter) };
        if message == WM_WINDOWPOSCHANGING {
            // SAFETY: this message's parameter points at a `WINDOWPOS` the
            // receiver may write, and `change_frame_at` keeps the rectangle
            // alive until the subclass is removed.
            let (window_position, new_rectangle) = unsafe {
                (
                    &mut *(long_parameter.0 as *mut WINDOWPOS),
                    &*(new_rectangle_address as *const RECT),
                )
            };
            if window_position.flags.contains(SWP_FRAMECHANGED) {
                window_position.flags &= !(SWP_NOMOVE | SWP_NOSIZE);
                window_position.x = new_rectangle.left;
                window_position.y = new_rectangle.top;
                window_position.cx = new_rectangle.right - new_rectangle.left;
                window_position.cy = new_rectangle.bottom - new_rectangle.top;
            }
        }
        answer
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::core::w;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetWindowRect, SetWindowPos, SWP_NOACTIVATE,
            SWP_NOZORDER, WINDOW_EX_STYLE, WS_POPUP,
        };

        /// A frame change that asks for no move takes the given rectangle, and
        /// one made afterwards leaves the window where it is.
        #[test]
        fn a_frame_change_takes_the_given_rectangle() {
            // SAFETY: a plain window of a system class, owned by this thread
            // and destroyed at the end of the test.
            let window_handle = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("STATIC"),
                    w!("system frame test"),
                    WS_POPUP,
                    10,
                    20,
                    300,
                    200,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .expect("the test window is created");
            let refresh_frame = || {
                let flags =
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED;
                // SAFETY: the window belongs to this thread.
                unsafe { SetWindowPos(window_handle, None, 0, 0, 0, 0, flags) }
                    .expect("the frame is refreshed");
            };
            let read_rectangle = || {
                let mut window_rectangle = RECT::default();
                // SAFETY: the window belongs to this thread, and the rectangle
                // is a live local.
                unsafe { GetWindowRect(window_handle, &mut window_rectangle) }
                    .expect("the window has a rectangle");
                window_rectangle
            };
            let visible_rectangle = RECT {
                left: 18,
                top: 51,
                right: 302,
                bottom: 212,
            };

            change_frame_at(window_handle, &visible_rectangle, refresh_frame);
            assert_eq!(read_rectangle(), visible_rectangle);
            refresh_frame();
            assert_eq!(read_rectangle(), visible_rectangle);

            // SAFETY: the window belongs to this thread.
            unsafe { DestroyWindow(window_handle) }.expect("the test window is destroyed");
        }
    }
}
