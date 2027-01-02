//! The window's close request while the host start blocks the event loop.
//!
//! # Responsibilities
//!
//! - [`CloseRequestWatch`]: say whether the person asked the starting window
//!   to close, from any source the system offers: the title bar's button,
//!   Alt+F4, the window menu or the taskbar.
//!
//! # Design
//!
//! Winit reports a close request as an event, but the host start runs inside
//! one of winit's own callbacks, so that event is only delivered once the
//! start has returned. The system asks a window to close by sending
//! `WM_CLOSE` straight to its window procedure, which the splash tick's message
//! pump runs. So on Windows the watch places a procedure of its own in front
//! of winit's for the length of the start and records the message there. On
//! other platforms nothing is recorded, and winit delivers the request after
//! the start.

// Standard library
use std::sync::Arc;

// External crates
use winit::window::Window;

// =============================================================================
// Types
// =============================================================================

/// Watches one window for a close request until it is dropped.
///
/// The request is taken from winit, which never sees it: whoever holds the
/// watch closes the editor.
pub(super) struct CloseRequestWatch {
    /// The procedure in front of winit's, absent when the window has no
    /// `HWND` or the system refused it. Declared before the window, so it is
    /// removed while the window still exists.
    #[cfg(windows)]
    procedure: Option<platform::CloseProcedure>,
    /// Keeps the watched window alive for as long as the watch.
    _window: Arc<Window>,
}

impl CloseRequestWatch {
    /// Starts watching `window`. Must be called on the window's own thread,
    /// which is the thread the event loop runs on.
    pub(super) fn new(window: Arc<Window>) -> Self {
        Self {
            #[cfg(windows)]
            procedure: crate::overlay::to_hwnd(&window).and_then(platform::CloseProcedure::install),
            _window: window,
        }
    }

    /// Whether the window has been asked to close since the watch started.
    pub(super) fn is_close_requested(&self) -> bool {
        #[cfg(windows)]
        {
            self.procedure
                .as_ref()
                .is_some_and(platform::CloseProcedure::is_close_requested)
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
}

// =============================================================================
// Windows
// =============================================================================

/// The window subclass behind [`CloseRequestWatch`].
#[cfg(windows)]
mod platform {
    // Standard library
    use std::cell::Cell;

    // External crates
    use pill_core::{telemetry::telemetry_target, warn};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::WM_CLOSE;

    /// Tells this subclass apart from any other on the same window.
    const CLOSE_SUBCLASS_ID: usize = 1;

    /// A window procedure in front of the window's own, removed on drop.
    pub(super) struct CloseProcedure {
        window_handle: HWND,
        /// Set by the procedure. Boxed, so its address stays the one the
        /// procedure was given when this value moves.
        close_requested: Box<Cell<bool>>,
    }

    impl CloseProcedure {
        /// Installs the procedure on `window_handle`, or logs the refusal and
        /// answers `None`.
        pub(super) fn install(window_handle: HWND) -> Option<Self> {
            let close_requested = Box::new(Cell::new(false));
            // SAFETY: the callback has the signature a subclass procedure
            // needs, and the pointer it is given stays valid until `drop`
            // removes the subclass, because the box is owned by the value this
            // returns.
            let is_installed = unsafe {
                SetWindowSubclass(
                    window_handle,
                    Some(record_close_request),
                    CLOSE_SUBCLASS_ID,
                    std::ptr::from_ref::<Cell<bool>>(&close_requested) as usize,
                )
            };
            if !is_installed.as_bool() {
                warn!(
                    target: telemetry_target::EDITOR,
                    "the starting window cannot be closed until the start ends"
                );
                return None;
            }
            Some(Self {
                window_handle,
                close_requested,
            })
        }

        /// Whether the window was asked to close.
        pub(super) fn is_close_requested(&self) -> bool {
            self.close_requested.get()
        }
    }

    impl Drop for CloseProcedure {
        fn drop(&mut self) {
            // SAFETY: this removes the subclass `install` added, on the thread
            // that added it. A window already gone makes the call fail, and a
            // window that is gone sends no more messages.
            unsafe {
                let _ = RemoveWindowSubclass(
                    self.window_handle,
                    Some(record_close_request),
                    CLOSE_SUBCLASS_ID,
                );
            }
        }
    }

    /// Records a close request and passes every other message on.
    ///
    /// `close_requested_address` is the address of the flag
    /// [`CloseProcedure::install`] passed.
    unsafe extern "system" fn record_close_request(
        window_handle: HWND,
        message: u32,
        word_parameter: WPARAM,
        long_parameter: LPARAM,
        _subclass_id: usize,
        close_requested_address: usize,
    ) -> LRESULT {
        if message == WM_CLOSE {
            // SAFETY: `install` passed the address of a boxed flag that lives
            // until the subclass is removed, and window procedures run on the
            // window's own thread, the only one that touches the flag.
            unsafe { &*(close_requested_address as *const Cell<bool>) }.set(true);
            return LRESULT(0);
        }
        // SAFETY: the message's own parameters, passed on unchanged.
        unsafe { DefSubclassProc(window_handle, message, word_parameter, long_parameter) }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::core::w;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, IsWindow, SendMessageW, WINDOW_EX_STYLE, WM_NULL,
            WS_OVERLAPPED,
        };

        /// A close message is recorded and the window stays, so the caller
        /// decides when it goes; any other message records nothing.
        #[test]
        fn a_close_message_is_recorded_and_the_window_stays() {
            // SAFETY: a plain window of a system class, owned by this thread
            // and destroyed at the end of the test.
            let window_handle = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("STATIC"),
                    w!("close request test"),
                    WS_OVERLAPPED,
                    0,
                    0,
                    10,
                    10,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .expect("the test window is created");
            let procedure = CloseProcedure::install(window_handle).expect("the subclass installs");

            // SAFETY: messages without pointers, sent to this thread's window.
            unsafe { SendMessageW(window_handle, WM_NULL, None, None) };
            assert!(!procedure.is_close_requested());
            // SAFETY: as above.
            unsafe { SendMessageW(window_handle, WM_CLOSE, None, None) };
            assert!(procedure.is_close_requested());
            // SAFETY: only asks whether the handle names a window.
            assert!(unsafe { IsWindow(Some(window_handle)) }.as_bool());

            drop(procedure);
            // SAFETY: the window belongs to this thread.
            unsafe { DestroyWindow(window_handle) }.expect("the test window is destroyed");
        }
    }
}
