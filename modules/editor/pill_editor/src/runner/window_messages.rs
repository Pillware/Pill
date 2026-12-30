//! The window's message queue while the host start blocks the event loop.
//!
//! # Responsibilities
//!
//! - [`pump_window_messages`]: dispatch the queued messages of the starting
//!   thread, so a click, a title-bar drag or a frame resize is handled while
//!   the splash draws.
//!
//! # Design
//!
//! The host start runs inside winit's resume callback. The event loop is
//! therefore not running, and nothing retrieves this thread's messages for the
//! whole build. The splash tick is the only thing called on that thread during
//! the wait, so it drains the queue here: `PeekMessageW` takes the messages
//! out, and `DispatchMessageW` hands each to the window procedure winit
//! installed. A title-bar drag or a frame resize runs the system's own
//! move/size loop to completion inside that dispatch. Winit queues the
//! resulting window events, and the event loop handles them once the start has
//! returned. Other platforms queue events server-side and need no pump.

// =============================================================================
// Constants
// =============================================================================

/// The most messages one call dispatches.
///
/// The splash tick calls this every 10 ms while a build runs, so a burst that
/// keeps arriving is still spread across calls instead of holding the build
/// wait in one pump.
#[cfg(windows)]
const MAXIMUM_MESSAGES_PER_PUMP: usize = 64;

// =============================================================================
// Free Functions
// =============================================================================

/// Dispatches the messages the starting thread has queued.
///
/// Does nothing when the queue is empty, which is the common case, and on
/// platforms other than Windows.
pub(super) fn pump_window_messages() {
    #[cfg(windows)]
    platform::pump();
}

// =============================================================================
// Windows
// =============================================================================

/// The `PeekMessageW`/`DispatchMessageW` loop behind
/// [`super::pump_window_messages`].
#[cfg(windows)]
mod platform {
    // External crates
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
    };

    /// Dispatches up to [`super::MAXIMUM_MESSAGES_PER_PUMP`] queued messages.
    pub(super) fn pump() {
        for _ in 0..super::MAXIMUM_MESSAGES_PER_PUMP {
            let mut message = MSG::default();
            // SAFETY: `message` is a live local this thread owns, and a null
            // window filter retrieves the calling thread's own queued messages.
            let has_message = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) };
            if !has_message.as_bool() {
                return;
            }
            // SAFETY: `message` was just filled from this thread's queue, and
            // both calls only act on it.
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A message posted to the thread stays queued until the pump takes it
    /// out.
    #[cfg(windows)]
    #[test]
    fn the_pump_takes_the_threads_queued_messages() {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::WindowsAndMessaging::{
            PeekMessageW, PostThreadMessageW, MSG, PM_NOREMOVE, PM_REMOVE, WM_USER,
        };

        let mut message = MSG::default();
        // SAFETY: `message` is a live local and a null window filter peeks at
        // this thread's queue, which also creates the queue if it has none.
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {}
        // SAFETY: the message is posted to this test's own thread and carries
        // no handles or pointers.
        unsafe {
            PostThreadMessageW(GetCurrentThreadId(), WM_USER, WPARAM(1), LPARAM(2))
                .expect("the thread message is posted");
        }
        // SAFETY: as above; `PM_NOREMOVE` leaves the message in the queue.
        let is_waiting = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE) }.as_bool();
        assert!(is_waiting, "the posted message is waiting");

        pump_window_messages();

        // SAFETY: as above; the pump should have removed the posted message.
        let is_left = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool();
        assert!(!is_left, "the pump left the posted message in the queue");
    }
}
