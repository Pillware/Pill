//! The background job pool's threads: low priority on native, none on the web and the device.
//! # Responsibilities: pick the target's job runner; each exposes `start`, `submit` and `thread_count`.

/// The target's job runner, chosen here once so neither file carries a target check.
#[cfg_attr(
    any(target_arch = "wasm32", target_os = "espidf"),
    path = "threads/inline.rs"
)]
#[cfg_attr(
    not(any(target_arch = "wasm32", target_os = "espidf")),
    path = "threads/pool.rs"
)]
mod runner;

pub(crate) use runner::{start, submit, thread_count, RUNS_INLINE};
