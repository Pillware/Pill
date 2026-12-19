//! The headless run loop: no window and no renderer.
//!
//! # Responsibilities
//!
//! - Run the project one frame after another until an interrupt asks it to
//!   stop.
//! - Report setup failures. A headless frame has no way to fail.
//!
//! # Design
//!
//! The loop works through [`FrameDriver`], so it runs whichever driver
//! [`crate::posture`] compiled for this build. A headless frame cannot fail:
//! both headless drivers use `Infallible` as their error. [`RunError`] converts
//! that error, so the `?` inside the loop type-checks.
//!
//! The loop checks the interrupt flag before each frame. When Ctrl+C set it,
//! the loop stops and the driver drops in the ordinary teardown.
//!
//! This file is compiled only in a headless build: `main.rs` declares it
//! instead of `windowed_standalone` while the `rendering` feature is off.

// External crates
use pill_core::info;
use pill_core::telemetry::telemetry_target;
use pill_player::FrameDriver;

// Current crate
use crate::error::RunError;
use crate::posture;

// =============================================================================
// Free Functions
// =============================================================================

/// Runs the project continuously without creating a native window.
///
/// Setup is the only step that can fail: a headless driver's frame cannot
/// fail, so once the driver exists the loop runs until Ctrl+C asks it to stop.
///
/// # Errors
///
/// Returns [`RunError`] when setting up the driver fails. The caller treats an
/// interrupt that arrived first as a requested shutdown, not a failure.
pub fn run(project: posture::ProjectSource) -> Result<(), RunError> {
    // Step 1: set up the driver this build's posture compiled.
    let mut frame_driver = posture::setup_driver(project).map_err(RunError::from)?;
    // Step 2: run a frame at a time until an interrupt requests the stop.
    loop {
        if pill_core::platform::interrupt_requested() {
            info!(target: telemetry_target::ENGINE, "Interrupt requested; leaving the frame loop");
            break;
        }
        frame_driver.run_frame()?;
    }
    // Step 3: drop the driver and log the shutdown.
    info!(target: telemetry_target::ENGINE, "Shutting down");
    drop(frame_driver);
    info!(target: telemetry_target::ENGINE, "Shutdown complete");
    Ok(())
}
