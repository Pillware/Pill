//! The embedded device frontend: runs a shipped project on an embedded device.
//!
//! # Responsibilities
//!
//! - Run a statically linked project on an embedded device target: the shared
//!   start-up, the declaration check, the project setup and the frame loop.
//! - When built with the `rendering` feature, draw the project on the display it
//!   registered, through `pill_player`'s display runtime (rendering without a
//!   window). Without the feature, the project runs headless.
//! - Define [`Sdk`], the four methods each SDK's binary supplies: the worker
//!   pool, the frame pacing, the heap probe and the time one float operation
//!   takes. The entry point stays in the binary, because each SDK's runtime
//!   calls the binary's `main`.
//! - Log the free heap's low-water mark (the smallest free heap seen so far)
//!   every few seconds.
//!
//! # Design
//!
//! There is one binary per SDK, and `src/bin/espidf_target.rs` is the one for
//! ESP-IDF. Each binary needs its own SDK feature (`required-features`), so the
//! SDK a build runs on is decided by which binary is built.
//!
//! ESP-IDF is the only SDK, and it runs both supported embedded device configs (the ESP32-C6 and
//! the ESP32-S3). [`Sdk`] stays as the place a second SDK would plug in: it
//! keeps each SDK's runtime in that SDK's binary, so this library names no SDK
//! crate and a build with no SDK feature compiles nothing SDK-specific.
//!
//! The crate is its own workspace, left out of the host workspace. Its only
//! code needs an embedded device SDK crate, and a host build cannot resolve one. There
//! is no development build: an embedded device has no hot reload, so the dependencies hold
//! shipping code only.
//!
//! Everything shared with the desktop frontend comes from `pill_player`: the
//! error report handler, the telemetry setup, the check that the image declared
//! components and systems, and the report a failed run turns into. Only the
//! four [`Sdk`] methods and the entry point differ per SDK.

// Standard library
use std::time::Duration;

// External crates
use pill_core::telemetry::telemetry_target;
use pill_player::FrameDriver;

// =============================================================================
// Constants
// =============================================================================

/// Frames between two heap reports. At the 60 frames a second the `espidf`
/// binary paces to, that is about five seconds.
const FRAMES_BETWEEN_HEAP_REPORTS: u32 = 300;

// =============================================================================
// Sdk
// =============================================================================

/// The parts of one embedded device SDK that the shared run needs.
///
/// An implementation is a unit type next to the SDK binary's `main`. The entry
/// point itself cannot live in this library, because the SDK's runtime calls
/// the binary's `main`.
pub trait Sdk {
    /// Sets up the runtime that Rayon uses before anything else touches it.
    ///
    /// Rayon's default thread pool would take its worker count from a CPU count
    /// the target reports as zero, and use a desktop-sized thread stack. So an
    /// embedded device frontend builds its own pool first.
    fn prepare_runtime();

    /// Sleeps for whatever is left of this frame's time budget.
    ///
    /// `frame_duration` is how long the frame took, so the SDK sleeps only for
    /// what is left of the budget. A frame that already ran ten times over the
    /// budget still must not sleep a whole extra budget on top.
    ///
    /// The sleep also hands the CPU to other tasks. That is what lets the idle
    /// task run and reset the watchdog, so an SDK always sleeps for some minimum
    /// time, however late the frame is.
    fn pace_frame(frame_duration: Duration);

    /// Returns the free heap's low-water mark in bytes, or `None` when the SDK
    /// cannot measure it.
    fn minimum_free_heap_bytes() -> Option<usize>;

    /// Returns how long one `f32` multiply-add takes on this machine, in
    /// nanoseconds, or `None` when the SDK does not measure it.
    ///
    /// A core without a floating-point unit takes hundreds of nanoseconds
    /// (about 680 on the ESP32-C6). Every float operation there is a call into
    /// a software routine the compiler supplies. A desktop takes about one
    /// nanosecond.
    ///
    /// This number turns a draw time from the frame breakdown into a rough
    /// count of float operations. That count is how the cost of a pixel loop is
    /// judged on an embedded device.
    fn float_multiply_add_nanoseconds() -> Option<u64> {
        None
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Runs the linked project until the process ends. With the `rendering` feature
/// it draws on the display output the project registered; without it, it runs
/// headless.
///
/// Most of the start-up comes from `pill_player`, the same as every game
/// frontend. This frontend adds the SDK's worker pool, the declaration check an
/// embedded device image needs, and the frame loop with the heap report.
///
/// # Errors
///
/// Returns a report when:
/// - the image registered no components or no systems;
/// - the project cannot be set up;
/// - the renderer cannot be attached to the display the project registered.
///
/// Once the frame loop starts, the function never returns. A failed frame is
/// logged instead of ending the run.
pub fn run<S: Sdk>() -> miette::Result<()> {
    // Step 1: install the report handler before anything can fail.
    pill_player::install_report_handler();
    // Step 2: set up telemetry. If that fails, print the error and carry on.
    if let Err(error) = pill_player::init_frontend_telemetry() {
        // Printed directly: the logger is what failed to install, so it cannot
        // carry this message.
        eprintln!("[embedded_device] telemetry setup failed: {error}");
    }
    // Step 3: build the SDK's worker pool before anything uses Rayon.
    S::prepare_runtime();
    // Step 4: log how long one float multiply-add takes on this machine, so a
    // draw time can be read as a number of float operations. An SDK that does
    // not measure it logs nothing.
    if let Some(nanos_per_multiply_add) = S::float_multiply_add_nanoseconds() {
        pill_core::info!(
            target: telemetry_target::SYSTEM,
            nanos_per_multiply_add,
            "[embedded_device] float arithmetic"
        );
    }
    // Step 5: stop when the image registered no components or systems.
    // Registration runs in `inventory`'s start-up constructors, which run
    // before `main`. If they never ran, the project would fail later, at the
    // first system spawn, with no hint of why.
    pill_player::require_declarations()?;
    // Step 6: set the project up. The shipping bundle names the project and its
    // extensions, so this crate does not.
    let runtime = pill_player::setup(pill_shipping_bundle::static_project())
        .map_err(pill_player::run_failure_report)?;
    // Step 7: with the `rendering` feature, draw on the display the project
    // registered. Without the feature, or without a display, run headless.
    #[cfg(feature = "rendering")]
    return run_on_display::<S>(runtime);
    #[cfg(not(feature = "rendering"))]
    run_frames::<S, _>(runtime)
}

/// Attaches the linked renderer to the display output the project registered,
/// then runs the frames through it. Runs headless when the project registered
/// no output.
///
/// # Errors
///
/// Returns a report when the project registered an output and the run cannot
/// draw on it: the build links no renderer for the target, the renderer's
/// registration reports a non-zero status, or the renderer's attach fails.
#[cfg(feature = "rendering")]
fn run_on_display<S: Sdk>(runtime: pill_player::Runtime) -> miette::Result<()> {
    let display_attachment = pill_player::attach_display_renderer(runtime).map_err(|error| {
        miette::miette!("the renderer could not attach to the project's display: {error}")
    })?;
    match display_attachment {
        pill_player::DisplayAttachment::Attached(driver) => run_frames::<S, _>(driver),
        pill_player::DisplayAttachment::NoOutput(runtime) => {
            pill_core::info!(
                target: telemetry_target::SYSTEM,
                "[embedded_device] the project registered no display output; running headless"
            );
            run_frames::<S, _>(runtime)
        }
    }
}

/// Runs `frame_driver` one frame at a time until the process ends. After each
/// frame it calls the SDK's pacing sleep, and every few seconds it logs the free
/// heap's low-water mark.
///
/// A failed frame is logged and the loop keeps going. On an embedded device there is
/// nobody to return the error to, and the next frame may succeed. When the
/// frame breakdown is recording, the pacing sleep is recorded as its own
/// section, because it is part of the embedded device's frame time.
fn run_frames<S: Sdk, D: FrameDriver>(mut frame_driver: D) -> ! {
    let mut frame_count_since_heap_report: u32 = 0;
    loop {
        // Step 1: run one frame and measure how long it took.
        let frame_started_at = pill_core::platform::Instant::now();
        if let Err(error) = frame_driver.run_frame() {
            pill_core::error!(
                target: telemetry_target::SYSTEM,
                "[embedded_device] frame failed: {error}"
            );
        }
        let frame_duration = frame_started_at.elapsed();
        // Step 2: sleep for what is left of the frame budget. The clock is read
        // only when the frame breakdown is recording, so that the sleep can be
        // recorded as its own section below.
        let pacing_started_at = frame_driver
            .engine_mut()
            .frame_breakdown_enabled()
            .then(pill_core::platform::Instant::now);
        S::pace_frame(frame_duration);
        if let Some(pacing_started_at) = pacing_started_at {
            frame_driver
                .engine_mut()
                .record_frame_section("pacing sleep", pacing_started_at.elapsed());
        }
        // Step 3: report the free heap once every `FRAMES_BETWEEN_HEAP_REPORTS`
        // frames.
        frame_count_since_heap_report += 1;
        if frame_count_since_heap_report >= FRAMES_BETWEEN_HEAP_REPORTS {
            frame_count_since_heap_report = 0;
            if let Some(minimum_free_heap_bytes) = S::minimum_free_heap_bytes() {
                pill_core::info!(
                    target: telemetry_target::SYSTEM,
                    free_bytes = minimum_free_heap_bytes,
                    "embedded device free heap low-water mark"
                );
            }
        }
    }
}
