//! The embedded frontend: a shipped project running on a bare board.
//!
//! # Responsibilities
//!
//! - Run a statically linked project on an embedded target: the shared
//!   start-up, the declaration check, the project setup and the frame loop.
//! - Built with `rendering`, draw the project on the display it registered,
//!   through `pill_player`'s windowless panel runtime; headless otherwise.
//! - Define [`Sdk`], the pieces each SDK's binary supplies: the worker pool, the
//!   frame pacing and the heap probe. The entry point stays in the binary,
//!   because each SDK's runtime binds to it.
//! - Report the free heap's low-water mark every few seconds.
//!
//! # Design
//!
//! One binary per SDK - `src/bin/espidf_target.rs` for the ESP-IDF runtime - each gated
//! on its SDK feature with `required-features`, so the SDK a build runs is a
//! property of the binary rather than a feature on a desktop frontend.
//!
//! The crate is its own workspace, excluded from the host workspace, because its
//! only code needs an embedded SDK's crate and a host build cannot resolve one.
//! It builds no development posture at all: a board has no hot reload, so
//! "shipping only" is the dependency graph rather than a check.
//!
//! Everything shared with the desktop frontend comes from `pill_player`: the
//! report handler, the telemetry stack, the declaration baseline and the one
//! report a failure becomes. What differs per SDK is the four pieces of
//! [`Sdk`] and the entry point next to it.

// External crates
use std::time::Duration;

use pill_core::telemetry::telemetry_target;
use pill_player::FrameDriver;

// =============================================================================
// Constants
// =============================================================================

/// Frames between heap high-water reports: about five seconds at the 60-frame
/// budget the `espidf` binary paces to.
const HEAP_REPORT_FRAMES: u32 = 300;

// =============================================================================
// The SDK contract
// =============================================================================

/// The pieces of one embedded SDK that the shared run needs.
///
/// An implementation is a unit type beside the SDK's `main` - the entry point
/// itself cannot live here, because the SDK's runtime binds to it.
pub trait Sdk {
    /// Prepares the runtime before anything touches it.
    ///
    /// Rayon's default pool takes its worker count from a CPU count the target
    /// reports as zero and its stack size from a desktop default, so an
    /// embedded frontend builds its own pool first.
    fn prepare_runtime();

    /// Waits out the rest of this frame's budget.
    ///
    /// `frame_elapsed` is how long the frame took, so an SDK sleeps only what
    /// is left of the budget: a board whose frame overran it by ten times must
    /// not add another budget's sleep on top. The wait also yields the main
    /// task, which is what lets the idle task run and the watchdog be fed; an
    /// SDK therefore keeps a floor under the sleep however late the frame is.
    fn pace_frame(frame_elapsed: Duration);

    /// The free heap's low-water mark in bytes, or `None` when the SDK cannot
    /// measure it.
    fn minimum_free_heap_bytes() -> Option<usize>;

    /// The time one `f32` multiply-add takes on this machine, in nanoseconds,
    /// or `None` when the SDK does not measure it.
    ///
    /// A core without a floating-point unit answers tens of nanoseconds, because
    /// every float operation there is a call into the compiler's soft-float
    /// routines; a desktop answers about one. Reporting it lets a reader turn a
    /// frame breakdown's draw time into a count of float operations, which is
    /// how a pixel loop's cost is judged on a board.
    fn float_multiply_add_nanos() -> Option<u64> {
        None
    }
}

// =============================================================================
// The shared run
// =============================================================================

/// Runs the linked project until the process ends: headless, or, built with
/// `rendering`, drawn on the panel output the project registered.
///
/// The start-up is the one every game frontend runs, from `pill_player`; what
/// this frontend adds is the SDK's worker pool, the declaration check that only
/// a shipped image needs, and the frame loop with the heap report.
///
/// # Errors
///
/// Returns one report when the image registered no components or systems, when
/// the project cannot be set up, or when its renderer cannot attach to the
/// panel it registered. Once the driver exists the loop runs until the process
/// is stopped: a frame that fails is logged, not returned.
pub fn run<S: Sdk>() -> miette::Result<()> {
    // Step 1: install the report handler before anything can fail.
    pill_player::install_report_handler();
    // Step 2: install the telemetry stack (best effort).
    if let Err(error) = pill_player::init_frontend_telemetry() {
        // This message cannot go through the logger: it reports that the logger
        // itself failed to install.
        eprintln!("[embedded] telemetry setup failed: {error}");
    }
    // Step 3: the SDK's worker pool, before anything can touch Rayon.
    S::prepare_runtime();
    // Step 4: report what floating-point arithmetic costs on this machine, so a
    // draw's time can be read as a number of float operations. Best effort: an
    // SDK that does not measure it reports nothing.
    if let Some(nanos_per_multiply_add) = S::float_multiply_add_nanos() {
        pill_core::info!(
            target: telemetry_target::SYSTEM,
            nanos_per_multiply_add,
            "[embedded] float arithmetic"
        );
    }
    // Step 5: refuse an image that registered nothing. `inventory`'s
    // constructors run before `main`, so a shipped image carries them here; an
    // image with none never ran them, and its project would fail at the first
    // system spawn instead.
    pill_player::require_declarations()?;
    // Step 6: set the project up. The bundle knows the project and its
    // extensions, so this binary names neither.
    let runtime = pill_player::setup(pill_shipping_bundle::static_project())
        .map_err(pill_player::run_failure_report)?;
    // Step 7: with rendering built in, draw for the display the project
    // registered; a project that registered none runs headless.
    #[cfg(feature = "rendering")]
    return run_on_panel::<S>(runtime);
    #[cfg(not(feature = "rendering"))]
    run_frames::<S, _>(runtime)
}

/// Attaches the linked renderer to the panel output the project registered and
/// runs the frames through it, or runs headless when there is no output.
///
/// # Errors
///
/// Returns one report when the project registered an output but the renderer
/// cannot be attached to it.
#[cfg(feature = "rendering")]
fn run_on_panel<S: Sdk>(runtime: pill_player::Runtime) -> miette::Result<()> {
    let attachment = pill_player::attach_panel_renderer(runtime).map_err(|error| {
        miette::miette!("the renderer could not attach to the project's panel: {error}")
    })?;
    match attachment {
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

/// Runs `driver` a frame at a time until the process ends, pacing each frame and
/// reporting the free heap's low-water mark every few seconds.
///
/// A frame that fails is logged and the loop goes on: a board has no one to
/// return the error to, and the next frame may well succeed. The pacing sleep
/// is the board's own share of the frame period, so it is added to the frame
/// breakdown when one is recording.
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
        let frame_elapsed = frame_started_at.elapsed();
        let pace_started_at = driver
            .engine_mut()
            .frame_breakdown_enabled()
            .then(pill_core::platform::Instant::now);
        S::pace_frame(frame_elapsed);
        if let Some(pace_started_at) = pace_started_at {
            driver
                .engine_mut()
                .record_frame_section("pacing sleep", pace_started_at.elapsed());
        }
        frames_since_heap_report += 1;
        if frames_since_heap_report >= HEAP_REPORT_FRAMES {
            frames_since_heap_report = 0;
            if let Some(free_bytes) = S::minimum_free_heap_bytes() {
                pill_core::info!(
                    target: telemetry_target::SYSTEM,
                    free_bytes = free_bytes,
                    "embedded heap high-water"
                );
            }
        }
    }
}
