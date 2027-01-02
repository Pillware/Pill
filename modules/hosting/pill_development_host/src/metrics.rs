//! The development host's timing as declared capture metrics.
//!
//! # Responsibilities
//!
//! - Declare the host's startup phase, per-module step, reload and memory
//!   metric surfaces.
//! - Keep one static declaration per metric so every record call resolves the
//!   same metric id wherever it runs.
//!
//! # Design
//!
//! The values are recorded where the host already measures them (see
//! `analytics`), in every build, so a benchmark can read them from a capture
//! export instead of parsing the console. They carry no channel of their own:
//! a default capture includes every metric, and an explicit selection can
//! name them with a metric pattern.

// External crates
use pill_core::capture::{LabelledMetric, Metric, Unit};

// =============================================================================
// Startup Phases
// =============================================================================

/// One startup phase's wall time, labelled by the phase's identifier.
pub(crate) static HOST_STARTUP_PHASE: LabelledMetric = Metric::histogram("host.startup.phase_ms")
    .unit(Unit::Milliseconds)
    .description("Wall time of one development host startup phase")
    .label("phase");

// =============================================================================
// Module Steps
// =============================================================================

/// One module's cargo build wall time, labelled by module name.
pub(crate) static HOST_MODULE_BUILD: LabelledMetric = Metric::histogram("host.module.build_ms")
    .unit(Unit::Milliseconds)
    .description("Wall time of one module's cargo build")
    .label("module");
/// One module's staging step, labelled by module name.
pub(crate) static HOST_MODULE_STAGE: LabelledMetric = Metric::histogram("host.module.stage_ms")
    .unit(Unit::Milliseconds)
    .description("Time spent staging one module's built artifact")
    .label("module");
/// One module's DLL mapping time, labelled by module name.
pub(crate) static HOST_MODULE_LOAD: LabelledMetric = Metric::histogram("host.module.load_ms")
    .unit(Unit::Milliseconds)
    .description("Time spent mapping one module's DLL")
    .label("module");
/// One module's registration and init time, labelled by module name.
pub(crate) static HOST_MODULE_REGISTER: LabelledMetric =
    Metric::histogram("host.module.register_ms")
        .unit(Unit::Milliseconds)
        .description("Time spent registering and initializing one module")
        .label("module");
/// One module's watcher and patch arming time, labelled by module name.
pub(crate) static HOST_MODULE_SETTLE: LabelledMetric = Metric::histogram("host.module.settle_ms")
    .unit(Unit::Milliseconds)
    .description("Time spent arming one module's watchers and patch session")
    .label("module");
/// One module's build-step-to-DLL-loaded timing, labelled by module name.
pub(crate) static HOST_MODULE_PREPARE: LabelledMetric = Metric::histogram("host.module.prepare_ms")
    .unit(Unit::Milliseconds)
    .description("From one module's build step start to its DLL being mapped")
    .label("module");

// =============================================================================
// Reloads
// =============================================================================

/// One reload's build phase, labelled by module or function name.
pub(crate) static HOST_RELOAD_BUILD: LabelledMetric = Metric::histogram("host.reload.build_ms")
    .unit(Unit::Milliseconds)
    .description("Build phase of one reload or patch")
    .label("module");
/// One reload's stage phase.
pub(crate) static HOST_RELOAD_STAGE: LabelledMetric = Metric::histogram("host.reload.stage_ms")
    .unit(Unit::Milliseconds)
    .description("Stage phase of one reload or patch")
    .label("module");
/// One reload's load phase.
pub(crate) static HOST_RELOAD_LOAD: LabelledMetric = Metric::histogram("host.reload.load_ms")
    .unit(Unit::Milliseconds)
    .description("Load phase of one reload or patch")
    .label("module");
/// One reload's init or activation phase.
pub(crate) static HOST_RELOAD_INIT: LabelledMetric = Metric::histogram("host.reload.init_ms")
    .unit(Unit::Milliseconds)
    .description("Init or activation phase of one reload or patch")
    .label("module");
/// One reload's schema migration phase.
pub(crate) static HOST_RELOAD_MIGRATE: LabelledMetric = Metric::histogram("host.reload.migrate_ms")
    .unit(Unit::Milliseconds)
    .description("Schema migration phase of one reload")
    .label("module");
/// One reload's total phase time, labelled by module or function name.
pub(crate) static HOST_RELOAD_TOTAL: LabelledMetric = Metric::histogram("host.reload.total_ms")
    .unit(Unit::Milliseconds)
    .description("Sum of one reload's measured phases")
    .label("module");
/// The whole reload transaction's wall time, the reload and its cascade.
pub(crate) static HOST_RELOAD_CASCADE: Metric = Metric::histogram("host.reload.cascade_ms")
    .unit(Unit::Milliseconds)
    .description("Whole reload transaction duration, including any queued reload");

// =============================================================================
// Memory
// =============================================================================

/// The host process's resident set size in megabytes.
pub(crate) static HOST_MEMORY_RSS_MB: Metric =
    Metric::gauge("host.memory.rss_mb").description("Host process resident set size in megabytes");

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use pill_core::capture::{
        finish_frame, metric_definition, set_frame_window_enabled, take_frame_window_frames,
    };

    /// The analytics recorders write the declared host metrics into a capture
    /// frame.
    #[test]
    fn host_recorders_write_the_declared_metrics() {
        set_frame_window_enabled(true);
        let _ = take_frame_window_frames();

        crate::analytics::begin_startup_phases();
        crate::analytics::record_startup_phase("engine_welcome");
        crate::analytics::record_build_command("host_metrics_probe", 12, 0);
        crate::analytics::begin_module_prepare("host_metrics_probe");
        crate::analytics::record_load("host_metrics_probe", 1.5);
        crate::analytics::record_init("host_metrics_probe", 0.5);
        crate::analytics::finish_module_settle("host_metrics_probe");
        finish_frame();
        let frames = take_frame_window_frames();
        set_frame_window_enabled(false);

        let samples: Vec<(String, Option<String>, f64)> = frames
            .iter()
            .flat_map(|frame| frame.values.iter())
            .filter_map(|value| {
                metric_definition(value.metric_id)
                    .map(|definition| (definition.name, value.label.clone(), value.value))
            })
            .collect();
        assert!(
            samples.iter().any(|(name, label, _)| {
                name == "host.startup.phase_ms" && label.as_deref() == Some("engine_welcome")
            }),
            "the startup phase is recorded: {samples:?}"
        );
        assert!(
            samples.iter().any(|(name, label, value)| {
                name == "host.module.build_ms"
                    && label.as_deref() == Some("host_metrics_probe")
                    && (*value - 12.0).abs() < f64::EPSILON
            }),
            "the module build time is recorded: {samples:?}"
        );
        for metric_name in [
            "host.module.prepare_ms",
            "host.module.load_ms",
            "host.module.register_ms",
            "host.module.settle_ms",
        ] {
            assert!(
                samples.iter().any(|(name, label, _)| {
                    name == metric_name && label.as_deref() == Some("host_metrics_probe")
                }),
                "{metric_name} is recorded: {samples:?}"
            );
        }
    }
}
