//! The cube example for the ESP32-C6, before it draws anything.
//!
//! # Responsibilities
//!
//! - Log `hello` once, when the project starts.
//! - Log the current frame number on every update.
//!
//! # Design
//!
//! The board has no display output yet, so the serial console is the only
//! thing a run shows. Every line starts with `[cube_esp32]`, which is how you
//! find the project's own lines between ESP-IDF's boot log and the engine's.
//!
//! The frame number is the engine's own count (`Time::frame_count`), not a
//! counter kept here, so it means the same thing on the board and on the
//! desktop. The device frontend paces updates to 60 a second; a desktop
//! headless host does not, so there the frame lines arrive as fast as the
//! machine runs.

// External crates
use pill_engine::*;

/// Logs the start-up greeting.
///
/// Returns `0`, because nothing here can fail. The host treats any non-zero
/// status as a failed initialization.
#[pill_project]
pub fn init(_engine: &mut Engine) -> u32 {
    tracing::info!("[cube_esp32] hello");
    0
}

/// Logs the number of the frame that is running.
///
/// A world without `Time` has no frame number, so nothing is logged.
#[system(name = "frame_report")]
fn frame_report_system(time: Res<Time>) -> Result<(), SystemError> {
    let Some(time) = time.get() else {
        return Ok(());
    };
    tracing::info!("[cube_esp32] frame={}", time.frame_count());
    Ok(())
}
