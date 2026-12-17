//! Profiling scopes, plots and messages behind compile-time feature gating.
//!
//! # Responsibilities
//!
//! - Provide the macros call sites use: `profile_scope!`, `profile_scope_fine!`,
//!   `profile_frame_mark!`, `profile_plot!` and the rest.
//! - Own the one scope front: the static call sites, the interned names and the
//!   guard every scope enters through.
//! - Carry the Tracy backend and its compile-time fallbacks, and compute the
//!   parallel-utilization metrics of a frame.
//! - Hold the process-wide switch that asks a renderer to time its passes on
//!   the graphics device ([`set_gpu_profiling_requested`]).
//! - Compile every entry point away to a no-op when no backend is enabled.
//! - Report the compiled capabilities as one startup line.
//!
//! # Design
//!
//! `profiling` compiles the scope recorder, the scope tree and the spans a
//! capture can record. `profiling-tracy` adds the Tracy backend (scopes, text,
//! plots, messages, frame marks and the Tracy log layer) and implies
//! `profiling`. `profiling-fine` adds the per-entity lane and implies
//! `profiling`; its fine Tracy filter turns on when Tracy is also compiled in.
//!
//! A Tracy scope is recorded only when the telemetry builder installed its
//! Tracy lane (`TelemetryBuilder::with_tracy`) and a profiler is connected;
//! until then every call returns without recording anything. `profile_init!()`
//! creates the shared client handle. With no profiling feature at all, every
//! entry point is a no-op stub the compiler drops.
//!
//! The call-site and name tables live in this crate's `dylib`, the one copy
//! every DLL in the process shares, for the same reason the Rayon pool does.

// Standard library
use std::sync::atomic::{AtomicBool, Ordering};

// =============================================================================
// Modules
// =============================================================================

/// The static call sites profiling scopes come from.
pub mod call_site;
/// The one guard every profiling scope enters through.
mod guard;
/// The scope-profiling level a call site resolves to, and its configuration.
pub mod level;
/// The `profile_*` macros.
mod macros;
/// The scope recorder, compiled with the `profiling` feature.
#[cfg(feature = "profiling")]
pub mod recorder;
/// Interned scope names.
pub mod scope_name;
/// The span bridge to the unified capture sinks, compiled with the
/// `profiling` feature.
#[cfg(feature = "profiling")]
pub mod span_export;
/// The Tracy backend, and its no-op fallback.
mod tracy_backend;

// =============================================================================
// Re-exports
// =============================================================================

pub use call_site::{CallSite, Lane};
#[cfg(not(feature = "profiling-fine"))]
pub use guard::NoScope;
pub use guard::ScopeGuard;
pub use level::{ScopeDecision, ScopeLevel, ScopeProfilingConfiguration};
pub use scope_name::ScopeName;
pub use tracy_backend::*;

// `extras` exists only under `profiling-tracy`. The macros reach the module
// through `$crate::profiling::extras::*`, so the alias is cfg-gated the same
// way.
#[cfg(feature = "profiling-tracy")]
pub use tracy_backend::profiling_extras as extras;

// =============================================================================
// Profiling Targets
// =============================================================================

/// The `tracing` target that filters the coarse profiling lane
/// (`profile::coarse`).
///
/// With the `profiling-tracy` feature, [`TelemetryBuilder::with_tracy`] adds a
/// layer that turns this target on at `TRACE`, whatever the terminal's own
/// verbosity is. A scope checks that filter to learn whether the profiler
/// wants it.
///
/// [`TelemetryBuilder::with_tracy`]: crate::telemetry::TelemetryBuilder::with_tracy
pub const PROFILE_COARSE_TARGET: &str = crate::telemetry::telemetry_target::PROFILE_COARSE;

/// The `tracing` target that filters the fine investigative lane
/// (`profile::fine`).
///
/// It is turned on only when the telemetry builder was asked for fine
/// profiling. Fine scopes change the timing they measure, so they stay off by
/// default.
pub const PROFILE_FINE_TARGET: &str = crate::telemetry::telemetry_target::PROFILE_FINE;

// =============================================================================
// Compiled Capabilities
// =============================================================================

/// Logs the profiling capabilities this build compiled in.
///
/// Every run prints one line naming what is on: the scope recorder
/// (`profiling`), the Tracy backend (`profiling-tracy`) and the fine-grained
/// per-entity lane (`profiling-fine`). A command written for an older feature
/// name reads this line instead of silently not connecting.
pub fn log_compiled_profiling() {
    crate::info!(
        target: "engine",
        "profiling | scopes={} tracy={} fine={}",
        on_off(cfg!(feature = "profiling")),
        on_off(cfg!(feature = "profiling-tracy")),
        on_off(cfg!(feature = "profiling-fine")),
    );
}

/// Turns a compiled feature switch into the word the startup line prints.
fn on_off(enabled: bool) -> &'static str {
    if enabled {
        "on"
    } else {
        "off"
    }
}

// =============================================================================
// Shared Profiling Data
// =============================================================================

// Neither type names anything from Tracy, so both are declared once for every
// build and re-exported from whichever backend is compiled. A field added here
// is compiled by every feature set, including a shipping build's.

/// The scope color that leaves the choice to the Tracy viewer, which by default
/// colors scopes by the thread they ran on.
pub const DEFAULT_SCOPE_COLOR: u32 = 0;

/// The scope color of an ECS system the project registered, `0xRRGGBB`.
///
/// Tracy colors every uncolored scope by its thread, so a project's ECS systems
/// would look like the engine's own work around them. A fixed blue lets a
/// reader find the project's code on the timeline at a glance.
pub const PROJECT_SYSTEM_SCOPE_COLOR: u32 = 0x2F6FDF;

/// The graphics API a GPU timeline's timestamps come from, so Tracy can label
/// the timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuApi {
    /// Vulkan.
    Vulkan,
    /// Direct3D 12.
    Direct3D12,
    /// OpenGL.
    OpenGL,
    /// Anything Tracy has no label for.
    Other,
}

/// The pipeline statistics of one geometry pass.
///
/// A frame's totals go to [`plot_gpu_statistics`].
#[derive(Debug, Clone, Copy, Default)]
pub struct GpuStatistics {
    /// Vertex shader invocations.
    pub vertex_invocations: u64,
    /// Primitives that entered clipping.
    pub clipper_invocations: u64,
    /// Primitives that passed clipping.
    pub clipper_primitives_out: u64,
    /// Fragment shader invocations.
    pub fragment_invocations: u64,
}

// =============================================================================
// The Switch
// =============================================================================

/// Applies a project's scope-profiling table and logs what it applied.
///
/// The level gates every call site that no target matches, and each target
/// gates the module path it names and everything below it. The recorder is set
/// to the same level, so the export reports what the table asked for, and a
/// build with no recorder only logs that nothing will be recorded into it.
///
/// # Examples
///
/// ```
/// use pill_core::profiling::{apply_scope_profiling_configuration, ScopeLevel};
///
/// apply_scope_profiling_configuration(pill_core::profiling::ScopeProfilingConfiguration::new(
///     ScopeLevel::Standard,
///     Vec::new(),
/// ));
/// ```
pub fn apply_scope_profiling_configuration(configuration: ScopeProfilingConfiguration) {
    let level = configuration.level();
    let target_count = configuration.targets().len();
    crate::info!(
        target: "engine",
        "scope profiling | level={} targets={}",
        level.as_str(),
        target_count
    );
    for (target, target_level) in configuration.targets() {
        crate::info!(
            target: "engine",
            "scope profiling | target={} level={}",
            target,
            target_level.as_str()
        );
    }
    #[cfg(feature = "profiling")]
    recorder::set_recording_level(level);
    level::apply(configuration);
}

/// Removes any scope-profiling configuration, leaving each backend to its own
/// gate.
pub fn clear_scope_profiling() {
    level::clear();
    #[cfg(feature = "profiling")]
    recorder::set_recording_level(ScopeLevel::Off);
    crate::info!(target: "engine", "scope profiling | level=off");
}

/// Applies the `engine.scope_profiling` value to the profiling front.
///
/// The value is one level: `off`, `standard` or `detailed`. `off` removes any
/// configuration, which is what a process with no setting runs: the recorder
/// stays off and Tracy keeps its own gate. A level configures every call site
/// with no targets; a host that reads a target table calls
/// [`apply_scope_profiling_configuration`] with one instead.
///
/// Returns `false` when the value names no level, or when this build has no
/// recorder. A non-`off` value with no recorder logs a warning that nothing
/// will record.
pub fn apply_scope_profiling(value: &str) -> bool {
    let Some(level) = ScopeLevel::parse(value) else {
        crate::warn!(
            target: "engine",
            "scope profiling | unknown level={} (use off, standard or detailed)",
            value
        );
        return false;
    };
    if level == ScopeLevel::Off {
        // A process that names `off` runs what a process that names nothing
        // runs: nothing records, and no backend is narrowed. A project that
        // writes `level: off` in the table asks for a configured `off`
        // instead, through [`apply_scope_profiling_configuration`].
        clear_scope_profiling();
        return true;
    }
    apply_scope_profiling_configuration(ScopeProfilingConfiguration::new(level, Vec::new()));
    #[cfg(feature = "profiling")]
    {
        true
    }
    #[cfg(not(feature = "profiling"))]
    {
        crate::warn!(
            target: "engine",
            "scope profiling | level={} requested, but this build has no recorder (profiling feature)",
            level.as_str()
        );
        false
    }
}

/// Whether a renderer built from now on times its passes on the graphics
/// device. Off until a frontend applies the project's `engine.gpu_profiling`.
static GPU_PROFILING_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Asks every renderer built after this call to time its passes on the
/// graphics device, or not, as the project's `engine.gpu_profiling` says.
///
/// A frontend calls it before the renderer attaches, because a renderer asks
/// its device for the timing features when it creates it. The value is
/// process-wide: this crate is the one shared library every module links, so
/// a renderer module reads the value the host set.
pub fn set_gpu_profiling_requested(requested: bool) {
    GPU_PROFILING_REQUESTED.store(requested, Ordering::Relaxed);
}

/// Whether the project asked a renderer to time its passes on the graphics
/// device ([`set_gpu_profiling_requested`]).
pub fn gpu_profiling_requested() -> bool {
    GPU_PROFILING_REQUESTED.load(Ordering::Relaxed)
}

// =============================================================================
// Scope Wanted
// =============================================================================

/// Whether a coarse-lane scope would reach a backend right now.
///
/// A caller that formats or copies a name before entering a scope asks this
/// first, so nothing is paid for while nothing records.
pub fn coarse_scope_wanted() -> bool {
    guard::scope_wanted(Lane::Coarse)
}

/// Whether a fine-lane scope would reach a backend right now.
pub fn fine_scope_wanted() -> bool {
    guard::scope_wanted(Lane::Fine)
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns how much of a frame's thread capacity was busy, as a percentage.
///
/// The total of `system_durations_ns` is divided by the frame's full thread
/// capacity (`frame_wall_time_ns` times `thread_count`). 100% means every
/// thread was busy for the whole frame; anything below that left some
/// capacity idle.
///
/// This is a lower-bound estimate because each system's wall-clock
/// duration already includes internal Rayon parallelism - a system that
/// takes 10 ms on 12 threads may represent up to 120 ms of CPU work.
/// The metric treats each system as using one thread, so actual thread
/// saturation is always at least this number.
///
/// # Examples
///
/// ```
/// use pill_core::profiling::compute_parallel_utilization;
///
/// let system_durations_ns = [10_000_000, 20_000_000];
/// let utilization = compute_parallel_utilization(&system_durations_ns, 20_000_000, 2);
/// assert_eq!(utilization, 75.0);
/// ```
pub fn compute_parallel_utilization(
    system_durations_ns: &[u64],
    frame_wall_time_ns: u64,
    thread_count: usize,
) -> f64 {
    // Step 1: Add up the per-system durations to get the total CPU work done.
    let total_work: u128 = system_durations_ns
        .iter()
        .map(|&duration_nanoseconds| duration_nanoseconds as u128)
        .sum();
    // Step 2: Divide the total work by the frame's full thread capacity.
    let capacity = frame_wall_time_ns as u128 * thread_count as u128;
    if capacity == 0 {
        return 0.0;
    }
    (total_work as f64 / capacity as f64) * 100.0
}

/// Returns how evenly the systems of each parallel batch share their work,
/// as a percentage.
///
/// For one batch the score is its total duration divided by the product of its
/// longest system's duration and the batch size. The frame score averages
/// those batch scores, each weighted by the batch's ideal work (its longest
/// duration times its size). 100% means every system of every batch takes the
/// same time. Below that, the threads of the shorter systems sit idle while
/// the longest one runs, because Rayon steals work inside a system, not
/// between systems.
///
/// # Examples
///
/// ```
/// use pill_core::profiling::compute_batch_packing_efficiency;
///
/// // Two systems batched together: one takes 10 ms, the other 20 ms.
/// let system_durations_ns = [10_000_000, 20_000_000];
/// let execution_graph = [vec![0, 1]];
/// let efficiency = compute_batch_packing_efficiency(&system_durations_ns, &execution_graph);
/// assert_eq!(efficiency, 75.0);
/// ```
pub fn compute_batch_packing_efficiency(
    system_durations_ns: &[u64],
    execution_graph: &[Vec<usize>],
) -> f64 {
    let mut total_ideal: u128 = 0;
    let mut total_actual: u128 = 0;

    // Step 1: Add up the ideal work (longest duration × batch size) and the
    // actual work (sum of durations) of every parallel batch.
    for batch in execution_graph {
        if batch.is_empty() {
            continue;
        }
        let max_duration = batch
            .iter()
            .filter_map(|&system_index| system_durations_ns.get(system_index).copied())
            .max()
            .unwrap_or(0);
        let sum_durations: u64 = batch
            .iter()
            .filter_map(|&system_index| system_durations_ns.get(system_index).copied())
            .sum();

        total_ideal += max_duration as u128 * batch.len() as u128;
        total_actual += sum_durations as u128;
    }

    // Step 2: Turn the two totals into a percentage.
    if total_ideal == 0 {
        return 100.0; // No systems at all: nothing can be uneven.
    }
    (total_actual as f64 / total_ideal as f64) * 100.0
}

/// Computes the frame's parallel-utilization and batch-packing percentages and
/// emits them as native Tracy plots.
///
/// Compiled only under `profiling-tracy`.
///
/// # Examples
///
/// ```
/// use pill_core::profiling::emit_parallel_utilization_plots;
///
/// emit_parallel_utilization_plots(
///     &[10_000_000, 20_000_000],
///     30_000_000,
///     2,
///     &[vec![0], vec![1]],
/// );
/// ```
#[cfg(feature = "profiling-tracy")]
pub fn emit_parallel_utilization_plots(
    system_durations_ns: &[u64],
    frame_wall_time_ns: u64,
    thread_count: usize,
    execution_graph: &[Vec<usize>],
) {
    // Step 1: Compute the frame's overall thread utilization.
    let utilization =
        compute_parallel_utilization(system_durations_ns, frame_wall_time_ns, thread_count);
    // Step 2: Compute how evenly systems within each batch balance out.
    let batch_packing = compute_batch_packing_efficiency(system_durations_ns, execution_graph);
    // Step 3: Emit both metrics as native Tracy plot points.
    crate::profile_plot!(parallel_utilization_pct, utilization);
    crate::profile_plot!(batch_packing_pct, batch_packing);
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod call_site_tests;
#[cfg(test)]
mod scope_name_tests;
