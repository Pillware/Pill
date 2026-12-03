//! The embedded frontend: runs a shipped project on a microcontroller board.
//!
//! # Responsibilities
//!
//! - Run a statically linked project on an embedded target: the shared
//!   start-up, the declaration check, the project setup and the frame loop.
//! - When built with the `rendering` feature, draw the project on the display it
//!   registered, through `pill_player`'s panel runtime (rendering without a
//!   window). Without the feature, the project runs headless.
//! - Define [`Sdk`], the four methods each SDK's binary supplies: the worker
//!   pool, the frame pacing, the heap probe and the cost of a float operation.
//!   The entry point stays in the binary, because each SDK's runtime calls the
//!   binary's `main`.
//! - Log the free heap's low-water mark (the smallest free heap seen so far)
//!   every few seconds.
//!
//! # Design
//!
//! There is one binary per SDK, and `src/bin/espidf_target.rs` is the one for
//! ESP-IDF. Each binary needs its own SDK feature (`required-features`), so the
//! SDK a build runs on is decided by which binary is built.
//!
//! ESP-IDF is the only SDK today, and it runs both supported boards (the
//! ESP32-C6 and the ESP32-S3). [`Sdk`] stays as the seam a second SDK would
//! use: it keeps each SDK's runtime in that SDK's binary, so this library names
//! no SDK crate and its feature-free build compiles nothing SDK-specific.
//!
//! The crate is its own workspace, left out of the host workspace. Its only
//! code needs an embedded SDK crate, and a host build cannot resolve one. It has
//! no development build at all: a board has no hot reload, so only shipping code
//! is in its dependencies.
//!
//! Everything shared with the desktop frontend comes from `pill_player`: the
//! error report handler, the telemetry setup, the declaration counts and the
//! report a failed run turns into. Only the four [`Sdk`] methods and the entry
//! point differ per SDK.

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
// The SDK contract
// =============================================================================

/// The parts of one embedded SDK that the shared run needs.
///
/// An implementation is a unit type next to the SDK binary's `main`. The entry
/// point itself cannot live in this library, because the SDK's runtime calls
/// the binary's `main`.
pub trait Sdk {
    /// Sets up the runtime before anything else uses it.
    ///
    /// Rayon's default thread pool would take its worker count from a CPU count
    /// the target reports as zero, and use a desktop-sized thread stack. So an
    /// embedded frontend builds its own pool first.
    fn prepare_runtime();

    /// Sleeps for whatever is left of this frame's time budget.
    ///
    /// `frame_duration` is how long the frame took, so the SDK sleeps only for
    /// the rest of the budget. A frame that already took ten budgets must not
    /// sleep a whole extra budget on top.
    ///
    /// The sleep also gives other tasks the CPU. That is what lets the idle task
    /// run and reset the watchdog, so an SDK always sleeps some minimum time,
    /// however late the frame is.
    fn pace_frame(frame_duration: Duration);

    /// Returns the free heap's low-water mark in bytes, or `None` when the SDK
    /// cannot measure it.
    fn minimum_free_heap_bytes() -> Option<usize>;

    /// Returns how long one `f32` multiply-add takes on this machine, in
    /// nanoseconds, or `None` when the SDK does not measure it.
    ///
    /// A core without a floating-point unit takes hundreds of nanoseconds
    /// (about 680 on the ESP32-C6). Every float operation there is a call into
    /// a software routine the compiler supplies. A desktop takes about one.
    ///
    /// With this number, a draw time from the frame breakdown can be turned
    /// into a rough count of float operations. That count is how the cost of a
    /// pixel loop is judged on a board.
    fn float_multiply_add_nanoseconds() -> Option<u64> {
        None
    }
}

// =============================================================================
// The shared run
// =============================================================================

/// Runs the linked project until the process ends. With the `rendering` feature
/// it draws on the panel output the project registered; without it, it runs
/// headless.
///
/// Most of the start-up is the one every game frontend runs, from
/// `pill_player`. This frontend adds the SDK's worker pool, the declaration
/// check an embedded image needs, and the frame loop with the heap report.
///
/// # Errors
///
/// Returns a report when:
/// - the image registered no components or no systems;
/// - the project cannot be set up;
/// - the renderer cannot attach to the panel the project registered.
///
/// Once the frame loop starts, this function never returns: a failed frame is
/// logged instead.
pub fn run<S: Sdk>() -> miette::Result<()> {
    // Step 1: install the report handler before anything can fail.
    pill_player::install_report_handler();
    // Step 2: set up telemetry. If that fails, print the error and carry on.
    if let Err(error) = pill_player::init_frontend_telemetry() {
        // Printed directly: the logger is what failed to install, so it cannot
        // carry this message.
        eprintln!("[embedded] telemetry setup failed: {error}");
    }
    // Step 3: build the SDK's worker pool before anything uses Rayon.
    S::prepare_runtime();
    // Step 4: log what one float multiply-add costs on this machine, so a draw
    // time can be read as a number of float operations. An SDK that does not
    // measure it logs nothing.
    if let Some(nanos_per_multiply_add) = S::float_multiply_add_nanoseconds() {
        pill_core::info!(
            target: telemetry_target::SYSTEM,
            nanos_per_multiply_add,
            "[embedded] float arithmetic"
        );
    }
    // Step 5: stop when the image registered no components or systems.
    // Registration runs in `inventory`'s start-up constructors, before `main`.
    // If they never ran, the project would fail later, at the first system
    // spawn, with no hint of why.
    pill_player::require_declarations()?;
    // Step 6: set the project up. The shipping bundle names the project and its
    // extensions, so this crate does not.
    let runtime = pill_player::setup(pill_shipping_bundle::static_project())
        .map_err(pill_player::run_failure_report)?;
    // Step 7: with the `rendering` feature, draw on the display the project
    // registered. Without the feature, or without a display, run headless.
    #[cfg(feature = "rendering")]
    return run_on_panel::<S>(runtime);
    #[cfg(not(feature = "rendering"))]
    run_frames::<S, _>(runtime)
}

/// Attaches the linked renderer to the panel output the project registered,
/// then runs the frames through it. Runs headless when the project registered
/// no output.
///
/// # Errors
///
/// Returns a report when the project registered an output but the renderer
/// cannot attach to it.
#[cfg(feature = "rendering")]
fn run_on_panel<S: Sdk>(runtime: pill_player::Runtime) -> miette::Result<()> {
    let panel_attachment = pill_player::attach_panel_renderer(runtime).map_err(|error| {
        miette::miette!("the renderer could not attach to the project's panel: {error}")
    })?;
    match panel_attachment {
        pill_player::PanelAttachment::Attached(driver) => run_frames::<S, _>(driver),
        pill_player::PanelAttachment::NoOutput(runtime) => {
            pill_core::info!(
                target: telemetry_target::SYSTEM,
                "[embedded] the project registered no panel output; running headless"
            );
            run_frames::<S, _>(runtime)
        }
    }
}

/// Runs `driver` one frame at a time until the process ends. After each frame
/// it calls the SDK's pacing sleep, and every few seconds it logs the free
/// heap's low-water mark.
///
/// A failed frame is logged and the loop goes on: on a board there is nobody
/// to return the error to, and the next frame may succeed. When the frame
/// breakdown is recording, the pacing sleep is added to it as its own section,
/// because it is part of the board's frame time.
fn run_frames<S: Sdk, D: FrameDriver>(mut driver: D) -> ! {
    let mut frames_since_heap_report: u32 = 0;
    loop {
        let frame_started_at = pill_core::platform::Instant::now();
        if let Err(error) = driver.run_frame() {
            pill_core::error!(
                target: telemetry_target::SYSTEM,
                "[embedded] frame failed: {error}"
            );
        }
        let frame_duration = frame_started_at.elapsed();
        let pacing_started_at = driver
            .engine_mut()
            .frame_breakdown_enabled()
            .then(pill_core::platform::Instant::now);
        S::pace_frame(frame_duration);
        if let Some(pacing_started_at) = pacing_started_at {
            driver
                .engine_mut()
                .record_frame_section("pacing sleep", pacing_started_at.elapsed());
        }
        frames_since_heap_report += 1;
        if frames_since_heap_report >= FRAMES_BETWEEN_HEAP_REPORTS {
            frames_since_heap_report = 0;
            if let Some(free_bytes) = S::minimum_free_heap_bytes() {
                pill_core::info!(
                    target: telemetry_target::SYSTEM,
                    free_bytes = free_bytes,
                    "embedded free heap low-water mark"
                );
            }
        }
    }
}
