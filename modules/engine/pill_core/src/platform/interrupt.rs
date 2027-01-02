//! Interrupt handling on every target.
//!
//! # Responsibilities
//!
//! - Install the native handler that records Ctrl+C as a process shutdown
//!   request.
//! - Expose whether a shutdown was requested, so a frontend can leave its loop
//!   and run its ordinary teardown.
//!
//! # Design
//!
//! The handler only sets one atomic flag. It does not exit the process and
//! calls no other code: on Unix it runs in signal context, where only
//! lock-free atomic stores are safe. A frontend checks
//! [`interrupt_requested`] in its loop and leaves the same way it does when
//! its window closes. A second interrupt is left to the operating system, which
//! ends a process whose teardown does not finish.
//!
//! The web and embedded device targets have no interrupt handler to install,
//! so the functions are stubs there: nothing requests an interrupt and
//! installation reports failure.

// Standard library
use std::sync::atomic::{AtomicBool, Ordering};

// External crates
#[cfg(all(unix, not(target_os = "espidf")))]
use libc::{sigaction, sigemptyset, sighandler_t, SIGINT};
#[cfg(windows)]
use windows_sys::Win32::System::Console::{SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_C_EVENT};

// =============================================================================
// Shared State
// =============================================================================

/// Whether the operating system has asked the process to stop.
static INTERRUPT_REQUESTED: AtomicBool = AtomicBool::new(false);

// =============================================================================
// Public API
// =============================================================================

/// Whether Ctrl+C or another interrupt has asked the process to stop.
pub fn interrupt_requested() -> bool {
    INTERRUPT_REQUESTED.load(Ordering::SeqCst)
}

/// Installs the handler that records an interrupt as a stop request.
///
/// Returns `true` when the handler is installed. Returns `false` when the
/// operating system refuses it, or on a target without interrupt handling;
/// the process then keeps the operating system's default Ctrl+C behaviour.
pub fn install_interrupt_handler() -> bool {
    #[cfg(windows)]
    {
        // SAFETY: `handle_console_event` has the `PHANDLER_ROUTINE` signature
        // `SetConsoleCtrlHandler` expects and only stores to an atomic.
        unsafe { SetConsoleCtrlHandler(Some(handle_console_event), 1) != 0 }
    }
    #[cfg(all(unix, not(target_os = "espidf")))]
    {
        // SAFETY: an all-zero `sigaction` is a valid empty action, and the
        // fields assigned below replace its handler, flags and mask.
        let mut action: sigaction = unsafe { std::mem::zeroed() };
        let handler: extern "C" fn(libc::c_int) = handle_interrupt_signal;
        action.sa_sigaction = handler as sighandler_t;
        // The system takes the signal back after the first one.
        action.sa_flags = libc::SA_RESETHAND;
        // SAFETY: `action` is a valid action for `SIGINT` with an empty mask,
        // the handler only stores to an atomic, and no old action is needed.
        unsafe {
            sigemptyset(&mut action.sa_mask);
            sigaction(SIGINT, &action, std::ptr::null_mut()) == 0
        }
    }
    #[cfg(not(any(windows, all(unix, not(target_os = "espidf")))))]
    {
        false
    }
}

// =============================================================================
// Windows
// =============================================================================

/// Records the first Ctrl+C or Ctrl+Break console event as a stop request.
///
/// Returning `1` tells Windows that the event was handled, so the default
/// handler does not terminate the process. A repeated interrupt and the other
/// console events keep the default behaviour.
#[cfg(windows)]
unsafe extern "system" fn handle_console_event(control_event: u32) -> i32 {
    match control_event {
        CTRL_C_EVENT | CTRL_BREAK_EVENT => i32::from(record_interrupt()),
        _ => 0,
    }
}

// =============================================================================
// Unix
// =============================================================================

/// Records Ctrl+C as a stop request.
#[cfg(all(unix, not(target_os = "espidf")))]
extern "C" fn handle_interrupt_signal(_signal: libc::c_int) {
    record_interrupt();
}

// =============================================================================
// Shared Helpers
// =============================================================================

/// Sets the stop request and returns whether this interrupt was the first.
#[cfg(any(windows, all(unix, not(target_os = "espidf")), test))]
fn record_interrupt() -> bool {
    !INTERRUPT_REQUESTED.swap(true, Ordering::SeqCst)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The recording function sets the flag the loop polls, and only the first
    /// interrupt is kept from the operating system.
    #[test]
    fn only_the_first_interrupt_is_answered() {
        INTERRUPT_REQUESTED.store(false, Ordering::SeqCst);
        assert!(record_interrupt());
        assert!(interrupt_requested());
        assert!(!record_interrupt());
    }
}
