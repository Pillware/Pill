//! The process id where the target has one.
//!
//! # Responsibilities
//!
//! - Return the running process's id on native targets.
//! - Return `0` on the web and the embedded device, where there is no process
//!   id to report and `std::process::id` is unavailable.

// =============================================================================
// Platform Implementations
// =============================================================================

/// The process id, or `0` where the target has no such id.
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
pub fn process_id() -> u32 {
    std::process::id()
}

/// The process id, or `0` where the target has no such id.
#[cfg(any(target_arch = "wasm32", target_os = "espidf"))]
pub fn process_id() -> u32 {
    0
}
