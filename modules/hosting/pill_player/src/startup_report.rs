//! What a host reports and warms before the first frame.
//!
//! # Responsibilities
//!
//! - Report the machine the game runs on.
//! - Install and warm the Rayon pool, so the first parallel batch does not pay
//!   the cost of spawning its threads.
//! - Print the parallel-iteration options in use.
//!
//! # Design
//!
//! This is the only module in this crate with a separate version for each
//! target. A desktop has a machine to report, a pool to install and warm and
//! parallel options to print; the embedded device target builds its own
//! single-worker pool before the engine exists and has no machine to report,
//! so [`report_host_startup`] does nothing there.
//!
//! The order inside the desktop body matters: printing the parallel options
//! reads Rayon's thread count, and reading the count builds the default pool
//! when none exists. The pool is therefore installed and warmed first, so the
//! count printed is the one the engine runs on.

/// Reports the machine, installs and warms the Rayon pool and prints the
/// parallel options.
///
/// Called once, by [`crate::Runtime::new`], before the engine is built.
#[cfg(not(target_os = "espidf"))]
pub fn report_host_startup() {
    machine_specs::report_machine_specs();
    pill_core::worker_pool::install();
    // Empty work, run once on every worker. This is the cheapest call that
    // starts every thread of the pool.
    pill_core::rayon::broadcast(|_worker| {});
    pill_engine::config::print_parallel_config();
}

/// Reports nothing and warms nothing.
///
/// The embedded device target builds its own one-worker pool in its frontend before
/// the engine exists. A warm-up here would start the default pool first, and
/// then the frontend's pool could not be installed. The target also has no
/// desktop machine to report.
#[cfg(target_os = "espidf")]
pub fn report_host_startup() {}

/// The hardware report: CPU, memory, storage and OS.
#[cfg(not(target_os = "espidf"))]
mod machine_specs;
