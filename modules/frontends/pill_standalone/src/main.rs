//! Standalone binary: the engine's frontend, headless or windowed, on the
//! desktop.
//!
//! # Responsibilities
//!
//! - Run the shared start-up. Install the report handler and the telemetry
//!   stack, and in a shipping build log the declaration baseline the image
//!   carries.
//! - Select what to run - the development host (`development`) or the linked
//!   project (`shipping`) - and run it through the windowed or headless loop,
//!   whichever this build compiled.
//! - Record Ctrl+C as a stop request so the run loops shut down through their
//!   ordinary teardown.
//! - Turn the run's failure into one styled miette report, at the single
//!   place where a run ends.
//!
//! # Design
//!
//! This binary owns its event loop and, in a windowed build, its window. The
//! loop runs either the development host from `pill_development_host` or
//! `pill_player` running the generated shipping bundle, and both are driven
//! through `pill_player::FrameDriver`. A shipping build does not depend on
//! `pill_development_host` at all, so development code cannot reach a shipped
//! binary. There is no GPU code here. The runtime attaches the renderer, and
//! the renderer lives in its own crate.
//!
//! A bare embedded device runs the project through `pill_embedded`, which is a frontend
//! of its own. This binary is the desktop's.
//!
//! Ctrl+C is recorded by `pill_core::platform`'s interrupt handler, and each
//! loop polls that flag and leaves through the same teardown a closed window
//! uses.

// Current crate
use crate::error::RunError;

// =============================================================================
// Modules
// =============================================================================

/// The standalone frontend's errors.
mod error;
/// The headless run loop.
#[cfg(not(feature = "rendering"))]
mod headless_standalone;
/// What this binary runs: the development host, or a shipped project.
mod posture;
/// The windowed run loop and its `winit` application.
#[cfg(feature = "rendering")]
mod windowed_standalone;

// =============================================================================
// Posture
// =============================================================================

// Exactly one posture must be selected. With neither, there is nothing to
// run. With both, a shipping binary would also link the development host,
// which it never runs. A workspace build selects every member's default
// features, so a `shipping` feature requested on the same command line adds
// the second posture to the default one. The pair is refused at compile time,
// before such a binary can be shipped.
#[cfg(not(any(feature = "development", feature = "shipping")))]
compile_error!(
    "pill_standalone needs a posture: `development` (the default) or `shipping` - build a shipped project as `--no-default-features --features shipping`."
);
#[cfg(all(feature = "development", feature = "shipping"))]
compile_error!(
    "pill_standalone cannot be both `development` and `shipping`: build a shipped project as `--no-default-features --features shipping`."
);

// =============================================================================
// Telemetry
// =============================================================================

/// Installs the shared telemetry stack that the rest of the run logs through.
///
/// Terminal logging is always on. A file lane is added when `ECS_LOG_DIR` is
/// set, naming the directory to write it in, and the `profiling` features send
/// scopes to Tracy. `pill_player` sets up both. Setup is best-effort: a failure
/// only costs telemetry, so its message goes to stderr and the run continues.
fn init_telemetry() {
    if let Err(error) = pill_player::init_frontend_telemetry() {
        // This message cannot go through the logger: it reports that the
        // logger itself failed to install.
        eprintln!("[standalone] telemetry setup failed: {error}");
    }
}

// =============================================================================
// Reporting Boundary
// =============================================================================

/// Installs the report handler, runs the project, and turns a failure into a
/// report.
///
/// The start-up comes from `pill_player`, which every frontend links: the
/// report handler and the telemetry stack. Together they log a failure to the
/// terminal and, when a log file is configured, to that file as well.
///
/// # Errors
///
/// Returns the configuration failure as a report when a development build
/// cannot find or read its project:
///
/// - `PROJECT_PATH` is not set.
/// - The project manifest or its `project_settings.yaml` is missing, or
///   cannot be read or parsed.
/// - A module entry in those settings is refused.
///
/// Otherwise, returns the styled report of the failure that ended the run. The
/// failure is logged first, so it appears among the scopes that were active and
/// next to the run's other log lines.
fn run_standalone() -> miette::Result<()> {
    // Step 1: build the worker pool before any crate can start Rayon.
    pill_core::worker_pool::install();
    // Step 2: install the miette report handler before anything can fail.
    pill_player::install_report_handler();
    // Step 3: install the telemetry stack. A failure only costs telemetry.
    init_telemetry();
    // Step 4: record Ctrl+C as a shutdown request so the loops can leave
    // through their ordinary teardown.
    if !pill_core::platform::install_interrupt_handler() {
        eprintln!("[standalone] Ctrl+C shutdown handling is unavailable");
    }
    // Step 5: in a shipping build, log the declarations the image carries.
    // `inventory`'s constructors run before `main` on a static build, so they
    // are already registered here.
    #[cfg(feature = "shipping")]
    pill_player::report_declarations();
    // Step 6: get the project this build runs. A development build reads
    // `PROJECT_PATH` and the project's `project_settings.yaml`. A shipping
    // build uses the generated bundle instead, which
    // `devops/tools/generate_shipping_bundle.py` writes from the same settings
    // file before the build. So this binary never names a project or module
    // itself.
    #[cfg(feature = "development")]
    let project = pill_development_host::HostConfig::from_environment()?;
    #[cfg(feature = "shipping")]
    let project = pill_shipping_bundle::static_project();
    // Step 7: run the project, then turn a failure into the one report. An
    // interrupt may stop setup with an error; that is the requested shutdown,
    // not a failure to report.
    #[cfg(not(feature = "rendering"))]
    let project_run_outcome: Result<(), RunError> = headless_standalone::run(project);
    #[cfg(feature = "rendering")]
    let project_run_outcome: Result<(), RunError> = windowed_standalone::run(project);
    if pill_core::platform::interrupt_requested() {
        return Ok(());
    }

    project_run_outcome.map_err(pill_player::run_failure_report)
}

// =============================================================================
// Entry Point
// =============================================================================

/// Runs the standalone binary.
///
/// If this returns an `Err`, `Termination` prints the report and the process
/// exits with a failure code.
fn main() -> miette::Result<()> {
    run_standalone()
}
