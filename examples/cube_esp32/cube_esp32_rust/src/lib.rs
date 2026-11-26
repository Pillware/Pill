//! The cube example for the ESP32-C6.
//!
//! # Responsibilities
//!
//! - Log `hello` once, when the project starts.
//! - Log the current frame number on every update.
//! - Built with `rendering`, draw a rotating cube and show it on an ST7789
//!   panel ([`rotating_cube`]).
//!
//! # Design
//!
//! Without `rendering` the board has no display output, so the serial console
//! is the only thing a run shows. Every line starts with `[cube_esp32]`, which
//! is how you find the project's own lines between ESP-IDF's boot log and the
//! engine's.
//!
//! The frame number is the engine's own count (`Time::frame_count`), not a
//! counter kept here, so it means the same thing on the board and on the
//! desktop. The device frontend paces updates to 60 a second; a desktop
//! headless host does not, so there the frame lines arrive as fast as the
//! machine runs.
//!
//! Everything about drawing lives in [`rotating_cube`], so the project without
//! the feature is exactly the logging one.

// External crates
use pill_engine::*;

/// The rotating cube and the panel it is shown on.
#[cfg(feature = "rendering")]
pub mod rotating_cube;

/// Logs the start-up greeting and, built with `rendering`, sets up the cube and
/// its panel.
///
/// Returns `0`, or `1` after logging why the cube or its panel could not be set
/// up. The host treats any non-zero status as a failed initialization.
#[pill_project]
pub fn init(engine: &mut Engine) -> u32 {
    tracing::info!("[cube_esp32] hello");
    #[cfg(feature = "rendering")]
    if let Err(error) = rotating_cube::setup(engine) {
        tracing::error!("[cube_esp32] rendering setup failed: {error}");
        return 1;
    }
    #[cfg(not(feature = "rendering"))]
    let _ = engine;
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
