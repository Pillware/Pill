//! The cube example for the ESP32-C6.
//!
//! # Responsibilities
//!
//! - Log `hello` once, when the project starts.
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
//! The project logs nothing per frame: a console write waits until its bytes
//! are on the wire, so a line every frame costs the board time it could spend
//! drawing. The runtime's heartbeat says
//! the frame loop is alive, and the engine's frame breakdown says where the
//! time goes, both on a slow beat.
//!
//! Everything about drawing lives in [`rotating_cube`], so the project without
//! the feature is only the greeting.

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

