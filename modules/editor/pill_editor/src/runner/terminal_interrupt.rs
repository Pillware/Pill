//! Ctrl+C in the terminal the editor was started from.
//!
//! # Responsibilities
//!
//! - [`watch`]: turn the terminal's interrupt into a request the event loop
//!   answers with the editor's ordinary quit, which saves the layout and
//!   releases the modules.
//! - [`is_requested`]: say whether that request was made.
//!
//! # Design
//!
//! The system ends a process that does not handle Ctrl+C, and runs a handler
//! outside the event loop: Windows on a thread of its own, Linux and macOS
//! inside a signal, where almost nothing may be called. So the handler only
//! records the request, and the event loop reads it each time it wakes, which
//! is at least once per `IDLE_POLL_INTERVAL`. A second interrupt is left to the
//! system: it ends an editor whose quit does not finish.

// Standard library
use std::sync::atomic::{AtomicBool, Ordering};

// External crates
use pill_core::{telemetry::telemetry_target, warn};

/// Set by the first interrupt and never cleared: the editor is leaving.
static INTERRUPT_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Starts answering the terminal's interrupt. Call it once, before the event
/// loop runs.
///
/// A refusal is logged and leaves Ctrl+C to the system.
pub(super) fn watch() {
    if let Err(error) = platform::install_handler() {
        warn!(
            target: telemetry_target::EDITOR,
            error = %error,
            "Ctrl+C will end the editor without saving its layout"
        );
    }
}

/// Whether the person interrupted the editor from its terminal.
pub(super) fn is_requested() -> bool {
    INTERRUPT_REQUESTED.load(Ordering::Acquire)
}

/// The signal handler behind [`watch`].
#[cfg(unix)]
mod platform {
    // Standard library
    use std::io;
    use std::sync::atomic::Ordering;

    // Current crate
    use super::INTERRUPT_REQUESTED;

    /// Installs the handler for the first interrupt.
    ///
    /// # Errors
    ///
    /// Returns the system's error when it refuses the handler.
    pub(super) fn install_handler() -> io::Result<()> {
        // SAFETY: a zeroed `sigaction` is valid, and its handler only stores to
        // an atomic, which a signal handler may do. `SA_RESETHAND` gives the
        // signal back to the system after the first one.
        let sigaction_result = unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = record_interrupt as *const () as libc::sighandler_t;
            action.sa_flags = libc::SA_RESTART | libc::SA_RESETHAND;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(libc::SIGINT, &action, std::ptr::null_mut())
        };
        if sigaction_result != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Records the interrupt.
    extern "C" fn record_interrupt(_signal: libc::c_int) {
        INTERRUPT_REQUESTED.store(true, Ordering::Release);
    }

    #[cfg(test)]
    mod tests {
        use super::super::is_requested;
        use super::*;

        /// The first interrupt is recorded; the next one is the system's again.
        #[test]
        fn only_the_first_interrupt_is_answered() {
            install_handler().expect("the handler installs");
            assert!(!is_requested());

            // SAFETY: the handler installed above answers the signal.
            unsafe { libc::raise(libc::SIGINT) };
            assert!(is_requested());

            // SAFETY: a null action only reads the current one.
            let next_handler = unsafe {
                let mut current_action: libc::sigaction = std::mem::zeroed();
                libc::sigaction(libc::SIGINT, std::ptr::null(), &mut current_action);
                current_action.sa_sigaction
            };
            assert_eq!(next_handler, libc::SIG_DFL);
        }
    }
}

/// The console handler behind [`watch`].
#[cfg(windows)]
mod platform {
    // Standard library
    use std::sync::atomic::Ordering;

    // External crates
    use windows::core::BOOL;
    use windows::Win32::System::Console::{SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_C_EVENT};

    // Current crate
    use super::INTERRUPT_REQUESTED;

    /// Installs the handler.
    ///
    /// # Errors
    ///
    /// Returns the system's error when it refuses the handler.
    pub(super) fn install_handler() -> windows::core::Result<()> {
        // SAFETY: the handler has the signature the system calls, lives as
        // long as the process, and touches only an atomic static.
        unsafe { SetConsoleCtrlHandler(Some(record_interrupt), true) }
    }

    /// Records the first Ctrl+C or Ctrl+Break.
    ///
    /// Answering `false` hands the event to the system, which ends the
    /// process: that is the answer to a repeated interrupt and to the events
    /// of a closing terminal or session.
    unsafe extern "system" fn record_interrupt(control_event: u32) -> BOOL {
        if control_event != CTRL_C_EVENT && control_event != CTRL_BREAK_EVENT {
            return BOOL::from(false);
        }
        let was_already_requested = INTERRUPT_REQUESTED.swap(true, Ordering::AcqRel);
        BOOL::from(!was_already_requested)
    }

    #[cfg(test)]
    mod tests {
        use super::super::is_requested;
        use super::*;
        use windows::Win32::System::Console::CTRL_CLOSE_EVENT;

        /// The first interrupt is answered and recorded; a repeated one, and a
        /// closing terminal, are left to the system.
        #[test]
        fn only_the_first_interrupt_is_answered() {
            // SAFETY: the handler touches only an atomic static.
            let answer_event = |control_event| unsafe { record_interrupt(control_event) }.as_bool();

            assert!(!answer_event(CTRL_CLOSE_EVENT));
            assert!(!is_requested());
            assert!(answer_event(CTRL_C_EVENT));
            assert!(is_requested());
            assert!(!answer_event(CTRL_C_EVENT));
        }
    }
}
