//! The platform layer: the only code in this crate that differs between
//! native, the web and the embedded device target.
//!
//! # Responsibilities
//!
//! - Provide the monotonic clock ([`Instant`]) and the wall-clock time.
//! - Provide the log writers. Native writes to the terminal and to a file, the
//!   web writes to the browser console, and the embedded device target has only the
//!   serial port (UART).
//! - Provide the functions that start a future. Native blocks on it and the
//!   web spawns it.
//! - Provide the process id where the target has one ([`process_id`]).
//! - Record Ctrl+C as a process stop request ([`interrupt`]).
//! - Provide the terminal styling used on the target. The `&str`
//!   implementation is colored on native and plain on the web. The same layer
//!   holds the ANSI styling that every log line uses ([`ansi`]).
//!
//! # Design
//!
//! This layer uses plain functions and types, not trait objects. The target is
//! fixed when the code is compiled, so nothing has to be chosen at run time.
//! The compiler picks the platform-specific parts.
//!
//! All `cfg(target_arch = "wasm32")` and `cfg(target_os = "espidf")` checks
//! live inside these submodules. Code above this layer therefore reads the
//! same on every target.
//!
//! The workspace `clippy.toml` bans `std::time::Instant` through the
//! `disallowed-types` lint, except inside [`clock`]. `Instant::now()` panics
//! on `wasm32-unknown-unknown`, so code that compiles on native would fail
//! only once the game runs in a browser.

/// ANSI styling of log lines and terminal messages.
pub mod ansi;
/// Monotonic time and wall-clock time.
pub mod clock;
/// Running futures: block on native, spawn on the web.
pub mod futures;
/// Ctrl+C handling: a stop request a frontend loop can poll.
pub mod interrupt;
/// Where log output goes: terminal and file on native, the console on the web.
pub mod log_output;
/// The process id where the target has one.
pub mod process;
/// Terminal styling: colored and bold on native, plain on the web.
pub mod styling;
/// The background job pool's threads: below frame priority on native, none on the web and the
/// embedded device.
pub(crate) mod threads;

/// Builds the ECS pool and the job pool, before anything runs parallel work. A count of 0 takes
/// the default split; only the first call builds, and the web and the embedded device build none.
pub fn start_thread_pools(ecs_threads: usize, job_threads: usize) {
    threads::start(ecs_threads, job_threads);
}

/// The monotonic clock, re-exported so callers write `platform::Instant`.
pub use clock::Instant;
/// The interrupt handler's install step, re-exported on the platform root.
pub use interrupt::install_interrupt_handler;
/// Whether an interrupt asked the process to stop.
pub use interrupt::interrupt_requested;
/// The process id, re-exported so callers write `platform::process_id`.
pub use process::process_id;
