//! Tracy plot forwarding for the process's metric recorder.
//!
//! # Responsibilities
//!
//! - Install one process-wide [`EngineMetricsRecorder`] when a build carries
//!   the `metrics` feature.
//! - Forward histogram samples and gauge sets to native Tracy plots while a
//!   profiler is connected.
//! - Accept counters without retaining them, because a capture carries no
//!   counters yet and Tracy plots show values, not running totals.
//!
//! # Design
//!
//! Capture records belong to [`crate::capture`], which works in every build
//! and owns the export, live socket and trace sinks. This module keeps only
//! the `metrics` crate recorder that turns engine metric updates into Tracy
//! plots; it stores no file, no queue and no values when no profiler is
//! connected. The `metrics` crate calls this recorder from every crate that
//! imports its macros, so it still lives in the one `pill_core.dll` the
//! process shares.

// Standard library
#[cfg(feature = "tracy")]
use std::collections::HashMap;
use std::sync::Arc;
#[cfg(feature = "tracy")]
use std::sync::Mutex;
#[cfg(feature = "tracy")]
use std::sync::Weak;

// External crates
use metrics::{Counter, Gauge, Histogram, Key, KeyName, Recorder, SharedString, Unit};

// Current crate
use crate::telemetry::telemetry_target;

// =============================================================================
// Recorder
// =============================================================================

/// The state shared by the recorder and its metric handles.
#[cfg(feature = "tracy")]
struct TracyForwardingState {
    plot_names_by_metric_name: Mutex<HashMap<String, tracy_client::PlotName>>,
    tracy_forwarding_enabled: bool,
}

#[cfg(feature = "tracy")]
impl TracyForwardingState {
    /// Pushes one point into a native Tracy plot when a profiler is connected.
    fn emit_tracy_plot(&self, metric_name: &str, sample_value: f64) {
        if !self.tracy_forwarding_enabled || !tracy_client::Client::is_running() {
            return;
        }
        let Some(client) = tracy_client::Client::running() else {
            return;
        };
        let mut plot_names = self
            .plot_names_by_metric_name
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let plot_name = match plot_names.get(metric_name) {
            Some(existing) => *existing,
            None => {
                let created = tracy_client::PlotName::new_leak(sanitize_plot_name(metric_name));
                plot_names.insert(metric_name.to_owned(), created);
                created
            }
        };
        client.plot(plot_name, sample_value);
    }
}

/// The process-wide recorder that forwards engine metric updates to Tracy.
#[derive(Clone)]
pub struct EngineMetricsRecorder {
    #[cfg(feature = "tracy")]
    tracy_forwarding_state: Arc<TracyForwardingState>,
}

impl EngineMetricsRecorder {
    /// Creates a recorder with an empty plot-name cache.
    pub fn new() -> Self {
        let _ = crate::capture::install_from_environment();
        Self {
            #[cfg(feature = "tracy")]
            tracy_forwarding_state: Arc::new(TracyForwardingState {
                plot_names_by_metric_name: Mutex::new(HashMap::new()),
                tracy_forwarding_enabled: true,
            }),
        }
    }

    /// Installs this recorder as the process-wide metrics recorder.
    ///
    /// # Errors
    ///
    /// Returns the recorder back when another recorder was already installed.
    pub fn try_install(self) -> Result<(), EngineMetricsRecorder> {
        metrics::set_global_recorder(self).map_err(|error| error.into_inner())
    }

    fn metric_handle(&self, key: &Key, metric_kind: MetricKind) -> MetricHandle {
        MetricHandle {
            #[cfg(feature = "tracy")]
            tracy_plot: (metric_kind != MetricKind::Counter).then(|| TracyPlot {
                metric_name: key.name().to_owned(),
                tracy_forwarding_state: Arc::downgrade(&self.tracy_forwarding_state),
            }),
        }
    }
}

impl Default for EngineMetricsRecorder {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MetricKind {
    Counter,
    Gauge,
    Histogram,
}

impl Recorder for EngineMetricsRecorder {
    fn describe_counter(&self, _key: KeyName, _unit: Option<Unit>, _description: SharedString) {}
    fn describe_gauge(&self, _key: KeyName, _unit: Option<Unit>, _description: SharedString) {}
    fn describe_histogram(&self, _key: KeyName, _unit: Option<Unit>, _description: SharedString) {}

    fn register_counter(&self, key: &Key, _metadata: &metrics::Metadata<'_>) -> Counter {
        Counter::from_arc(Arc::new(self.metric_handle(key, MetricKind::Counter)))
    }

    fn register_gauge(&self, key: &Key, _metadata: &metrics::Metadata<'_>) -> Gauge {
        Gauge::from_arc(Arc::new(self.metric_handle(key, MetricKind::Gauge)))
    }

    fn register_histogram(&self, key: &Key, _metadata: &metrics::Metadata<'_>) -> Histogram {
        Histogram::from_arc(Arc::new(self.metric_handle(key, MetricKind::Histogram)))
    }
}

/// Where one metric's Tracy points go.
#[cfg(feature = "tracy")]
struct TracyPlot {
    metric_name: String,
    tracy_forwarding_state: Weak<TracyForwardingState>,
}

#[cfg(feature = "tracy")]
impl TracyPlot {
    fn emit(&self, sample_value: f64) {
        if let Some(state) = self.tracy_forwarding_state.upgrade() {
            state.emit_tracy_plot(&self.metric_name, sample_value);
        }
    }
}

/// The handle every registered metric gets.
struct MetricHandle {
    #[cfg(feature = "tracy")]
    tracy_plot: Option<TracyPlot>,
}

impl MetricHandle {
    #[cfg_attr(not(feature = "tracy"), allow(unused_variables))]
    fn plot(&self, sample_value: f64) {
        #[cfg(feature = "tracy")]
        if let Some(plot) = &self.tracy_plot {
            plot.emit(sample_value);
        }
    }
}

impl metrics::CounterFn for MetricHandle {
    fn increment(&self, _value: u64) {}
    fn absolute(&self, _value: u64) {}
}

impl metrics::GaugeFn for MetricHandle {
    fn increment(&self, _value: f64) {}
    fn decrement(&self, _value: f64) {}
    fn set(&self, value: f64) {
        self.plot(value);
    }
}

impl metrics::HistogramFn for MetricHandle {
    fn record(&self, value: f64) {
        self.plot(value);
    }
    fn record_many(&self, value: f64, count: usize) {
        for _ in 0..count {
            self.plot(value);
        }
    }
}

// =============================================================================
// Installation
// =============================================================================

/// Installs the engine metrics recorder process-wide and starts capture
/// sinks named by the environment.
///
/// Returns `true` when the recorder was installed and `false` when another
/// recorder was already installed, which then stays in place.
pub fn install_metrics() -> bool {
    let _ = crate::capture::install_from_environment();
    install_metrics_with(EngineMetricsRecorder::new())
}

/// Installs a specific engine metrics recorder process-wide.
///
/// Returns `true` when the recorder was installed and `false` when another
/// recorder was already installed.
pub fn install_metrics_with(recorder: EngineMetricsRecorder) -> bool {
    recorder.try_install().is_ok()
}

// =============================================================================
// Free Functions
// =============================================================================

/// Turns a metric name into the name of its Tracy plot.
#[cfg(feature = "tracy")]
fn sanitize_plot_name(metric_name: &str) -> String {
    metric_name
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' {
                character
            } else {
                '_'
            }
        })
        .collect()
}

/// Log target for a failed metrics installation path.
pub(crate) const METRICS_LOG_TARGET: &str = telemetry_target::ENGINE;

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Every handle accepts every update without a profiler or export.
    #[test]
    fn handles_accept_every_update_without_an_export() {
        use metrics::Level;
        let recorder = EngineMetricsRecorder::new();
        let metadata = metrics::Metadata::new("test", Level::INFO, None);

        let gauge = recorder.register_gauge(&Key::from_name("test.gauge"), &metadata);
        gauge.set(7.0);
        gauge.increment(1.0);
        gauge.decrement(0.5);

        let histogram = recorder.register_histogram(&Key::from_name("test.histogram"), &metadata);
        histogram.record(1.5);
        histogram.record_many(1.5, 3);

        let counter = recorder.register_counter(&Key::from_name("test.counter"), &metadata);
        counter.increment(3);
        counter.absolute(9);
    }

    /// Sanitizing a metric name turns its punctuation into underscores.
    #[cfg(feature = "tracy")]
    #[test]
    fn plot_names_are_sanitized_into_identifiers() {
        assert_eq!(
            sanitize_plot_name("engine.frame_time_ms"),
            "engine_frame_time_ms"
        );
        assert_eq!(sanitize_plot_name("ecs.entities"), "ecs_entities");
    }
}
