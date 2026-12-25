//! The process-wide Rayon worker pool and its thread names.
//!
//! # Responsibilities
//!
//! - Build the global Rayon pool before anything runs parallel work, naming
//!   every worker `pill worker <index>`.
//! - Warn once when another pool already exists.
//! - Do nothing on the web build, where Rayon has no threads.
//!
//! # Design
//!
//! The pool lives in `pill_core.dll`, the one copy every DLL shares, and its
//! worker threads keep running across a module reload. Every frontend calls
//! [`install`] before it can touch Rayon; the host's start-up report calls it
//! too. A later call returns at once, so only a pool some other code built
//! first produces the warning.

// Standard library
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicBool, Ordering};

// =============================================================================
// Worker Thread Names
// =============================================================================

/// Names the worker at `index` in the process-wide Rayon pool.
pub fn thread_name(index: usize) -> String {
    format!("pill worker {index}")
}

/// Whether [`install`] already built the pool.
#[cfg(not(target_arch = "wasm32"))]
static INSTALLED: AtomicBool = AtomicBool::new(false);

/// Builds the process-wide Rayon pool if none exists yet.
///
/// Call it once at the start of every frontend, before any code can run
/// parallel work. The browser build has no Rayon threads, so this does
/// nothing there.
#[cfg(not(target_arch = "wasm32"))]
pub fn install() {
    install_with_builder(crate::rayon::ThreadPoolBuilder::new());
}

/// Builds the process-wide Rayon pool with explicit worker count and stack
/// size, for a target whose SDK does not report CPU count or memory reliably.
///
/// Like [`install`], a later call returns at once.
#[cfg(not(target_arch = "wasm32"))]
pub fn install_with_worker_stack(worker_count: usize, stack_size: usize) {
    install_with_builder(
        crate::rayon::ThreadPoolBuilder::new()
            .num_threads(worker_count)
            .stack_size(stack_size),
    );
}

#[cfg(not(target_arch = "wasm32"))]
fn install_with_builder(builder: crate::rayon::ThreadPoolBuilder) {
    if INSTALLED.swap(true, Ordering::AcqRel) {
        return;
    }
    if let Err(error) = builder.thread_name(thread_name).build_global() {
        crate::warn!(
            target: crate::telemetry::telemetry_target::SYSTEM,
            error = %error,
            "the worker pool was already built; its thread names are unchanged"
        );
    }
}

/// Does nothing in the browser build, where Rayon runs on the page's thread.
#[cfg(target_arch = "wasm32")]
pub fn install() {}
