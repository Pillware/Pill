//! Running futures on every target.
//!
//! # Responsibilities
//!
//! - Run a future to completion on the calling thread on native
//!   ([`block_on`]).
//! - Start a future that returns nothing ([`spawn`]). On native this waits
//!   for the future to finish. On the web the future runs on the browser's
//!   event loop instead.
//!
//! # Design
//!
//! On the web, a future that waits for the browser (for a timer, or for a
//! network fetch) finishes only after the browser's event loop gets control
//! back. Blocking on such a future would stop that loop, so the future would
//! never finish. That is why [`block_on`] exists only on native. Code that
//! needs a future's value on the web must `.await` it instead.

// Standard library
use std::future::Future;

/// Runs `future` to completion on the calling thread and returns its output.
///
/// This function exists only on native. On the web, a future has to be awaited
/// or passed to [`spawn`].
///
/// # Panics
///
/// Panics if `future` panics.
#[cfg(not(target_arch = "wasm32"))]
pub fn block_on<F: Future>(future: F) -> F::Output {
    pollster::block_on(future)
}

/// Starts `future` and returns nothing.
///
/// On native the future runs to completion before this returns. On the web it
/// runs on the browser's event loop, after the current task yields.
///
/// # Panics
///
/// On native, panics if `future` panics. On the web, the browser reports the
/// panic as an uncaught error instead.
pub fn spawn<F: Future<Output = ()> + 'static>(future: F) {
    #[cfg(not(target_arch = "wasm32"))]
    pollster::block_on(future);
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(future);
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_on_returns_the_output() {
        assert_eq!(block_on(async { 7 }), 7);
    }

    #[test]
    fn spawn_runs_the_future_on_native() {
        let has_run = std::rc::Rc::new(std::cell::Cell::new(false));
        let has_run_inside_future = has_run.clone();
        spawn(async move { has_run_inside_future.set(true) });
        assert!(has_run.get());
    }
}
