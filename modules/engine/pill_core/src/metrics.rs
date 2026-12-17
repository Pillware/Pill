//! Repeated numerical measurements through the `metrics` crate.
//!
//! # Responsibilities
//!
//! - Install one process-wide [`metrics::Recorder`] for the engine.
//! - Forward gauges and histograms to Tracy plots when the `tracy` feature is
//!   active, so repeated numbers appear as native Tracy graphs.
//! - Export every value to a JSON-lines file when the process starts with
//!   [`METRICS_EXPORT_ENVIRONMENT_VARIABLE`] set, so a tool outside the
//!   process - a benchmark - can read them.
//! - Forward the same lines to the live capture stream when the process starts
//!   with `PILL_STREAM_PORT` set; see [`crate::capture`].
//! - Name the frame each histogram sample came from, so a per-frame series in
//!   the export lines up with the frame indices the span stream reports.
//!
//! # Design
//!
//! The host's telemetry setup calls [`install_metrics`] once. After that, the
//! `metrics::gauge!`, `metrics::counter!` and `metrics::histogram!` macros
//! record into this recorder from any crate. Without an installed recorder
//! the macros fall back to a no-op one, so installing this recorder is what
//! makes their values go anywhere.
//!
//! A value goes to two optional places. A gauge `set` or a histogram sample
//! reaches a Tracy plot when a profiler is connected. The plot names are
//! cached, so the leaked `PlotName` is created once per metric name. When the
//! export is on, every update is written to a cell for its metric, and a
//! background thread copies those cells into the export file every
//! [`EXPORT_FLUSH_INTERVAL`]:
//!
//! ```text
//! {"format":"pill-metrics","version":1,"pid":4242,"flush_interval_ms":250}
//! {"t":1.250,"metric":"engine.frame_time_ms","kind":"histogram","frame":61,"values":[16.61,16.70]}
//! {"t":1.250,"kind":"frames","first":61,"count":15}
//! {"t":1.250,"metric":"ecs.entities","kind":"gauge","value":200001}
//! {"t":1.250,"metric":"assets.loaded","kind":"counter","total":42}
//! ```
//!
//! The file is only appended to, and each histogram line carries exactly the
//! samples recorded since the previous flush, so a reader that remembers a
//! byte offset reads exactly what was recorded after it. `t` is seconds since
//! the export started. A histogram line's `frame` is the frame its first value
//! was recorded in, so the series names frames instead of relying on the
//! reader counting values, and a `frames` line says which frames ended during
//! the flush. Nothing in the engine reads a value back from here; with the
//! export off, the recorder keeps no values at all. A profiling trace reads
//! the numbers a crate records through [`crate::capture`] instead.
//!
//! The writer thread lives in `pill_core.dll`, which is never unloaded, and
//! runs until the process exits.

// Standard library
#[cfg(feature = "tracy")]
use std::collections::HashMap as PlotNameMap;
use std::collections::{BTreeMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(feature = "tracy")]
use std::sync::Weak;
use std::sync::{Arc, Mutex};
use std::time::Duration;

// External crates
use metrics::{Counter, Gauge, Histogram, Key, KeyName, Recorder, SharedString, Unit};

// Current crate
use crate::platform::Instant;
use crate::telemetry::telemetry_target;

// =============================================================================
// Constants
// =============================================================================

/// The environment variable naming the export file. Unset or empty leaves the
/// export off; the file is created (or truncated) when the recorder installs.
pub const METRICS_EXPORT_ENVIRONMENT_VARIABLE: &str = "PILL_METRICS_EXPORT";

/// How often the writer thread appends the values recorded since its last
/// pass. A reader that is waiting for a value should not expect to see it in
/// the file before this much time has passed.
pub const EXPORT_FLUSH_INTERVAL: Duration = Duration::from_millis(250);

/// The format name written into the export file's first line.
const EXPORT_FORMAT_NAME: &str = "pill-metrics";
/// The format version written into the export file's first line.
const EXPORT_FORMAT_VERSION: u32 = 1;

// =============================================================================
// Types
// =============================================================================

/// The state shared by the recorder and the per-metric handles it creates:
/// the cache of plot names, and the flag that says whether forwarding to
/// Tracy is on.
#[cfg(feature = "tracy")]
struct TracyForwardingState {
    plot_names_by_metric_name: Mutex<PlotNameMap<String, tracy_client::PlotName>>,
    tracy_forwarding_enabled: bool,
}

#[cfg(feature = "tracy")]
impl TracyForwardingState {
    /// Pushes one point into a native Tracy plot when a profiler is connected.
    fn emit_tracy_plot(&self, metric_name: &str, sample_value: f64) {
        // Step 1: Stop unless forwarding is on and a profiler is running.
        // The client is asked a second time below, because a profiler can
        // disconnect between the two calls.
        if !self.tracy_forwarding_enabled || !tracy_client::Client::is_running() {
            return;
        }
        let Some(client) = tracy_client::Client::running() else {
            return;
        };
        // Step 2: Get the plot name from the cache, creating it on first use.
        // `PlotName::new_leak` leaks one string per distinct metric name, so
        // the cache keeps that leak to one per name.
        let mut plot_names_by_metric_name = self
            .plot_names_by_metric_name
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let plot_name = match plot_names_by_metric_name.get(metric_name) {
            Some(existing) => *existing,
            None => {
                let created_plot_name =
                    tracy_client::PlotName::new_leak(sanitize_plot_name(metric_name));
                plot_names_by_metric_name.insert(metric_name.to_owned(), created_plot_name);
                created_plot_name
            }
        };
        // Step 3: Push the sample into the Tracy plot.
        client.plot(plot_name, sample_value);
    }
}

/// The kind of a metric, which decides how its export line is written.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MetricKind {
    Counter,
    Gauge,
    Histogram,
}

/// One metric's values waiting for the next export flush.
#[derive(Debug)]
struct ExportCell {
    metric_kind: MetricKind,
    /// Histogram samples recorded since the last flush, in order.
    pending_samples: Vec<f64>,
    /// The frame the first pending sample was recorded in.
    first_frame: Option<u64>,
    /// The gauge's current value, once anything set it.
    gauge_value: Option<f64>,
    /// The counter's running total.
    counter_total: u64,
    /// Whether the gauge or counter changed since the last flush.
    changed: bool,
}

impl ExportCell {
    /// An empty cell of `metric_kind`.
    fn new(metric_kind: MetricKind) -> Self {
        Self {
            metric_kind,
            pending_samples: Vec::new(),
            first_frame: None,
            gauge_value: None,
            counter_total: 0,
            changed: false,
        }
    }
}

/// The export store: one cell per metric, the file, and the time the export
/// started.
struct MetricsExport {
    cells: Mutex<BTreeMap<String, Arc<Mutex<ExportCell>>>>,
    /// Nodes whose `scope_node` line has already been written.
    described_scope_nodes: Mutex<HashSet<u32>>,
    /// The export file, when the environment named one. Without a path the
    /// export feeds only the live capture stream.
    file: Mutex<Option<File>>,
    /// The file's path, for the warning a failed write produces.
    path: Option<PathBuf>,
    /// The first frame the export has not reported as ended yet.
    reported_frames: Mutex<u64>,
    started_at: Instant,
}

impl MetricsExport {
    /// Creates (or truncates) `path` and writes the format line, or keeps no
    /// file at all when no path is given.
    ///
    /// # Errors
    ///
    /// Returns the I/O error when the file cannot be created or written.
    fn create(path: Option<&Path>) -> std::io::Result<Self> {
        let mut text = format!(
            "{{\"format\":\"{EXPORT_FORMAT_NAME}\",\"version\":{EXPORT_FORMAT_VERSION},\"pid\":{},\"flush_interval_ms\":{}}}",
            std::process::id(),
            EXPORT_FLUSH_INTERVAL.as_millis()
        );
        text.push('\n');
        // A client of the live stream that connects later still learns which
        // records follow.
        crate::capture::preamble(text.trim_end());
        let file = match path {
            Some(path) => {
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent)?;
                    }
                }
                let mut file = OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(true)
                    .open(path)?;
                file.write_all(text.as_bytes())?;
                file.flush()?;
                Some(file)
            }
            None => None,
        };
        Ok(Self {
            cells: Mutex::new(BTreeMap::new()),
            described_scope_nodes: Mutex::new(HashSet::new()),
            file: Mutex::new(file),
            path: path.map(Path::to_path_buf),
            reported_frames: Mutex::new(0),
            started_at: Instant::now(),
        })
    }

    /// The cell for `metric_name`, created on first use.
    fn cell(&self, metric_name: String, metric_kind: MetricKind) -> Arc<Mutex<ExportCell>> {
        let mut cells_by_metric_name = self
            .cells
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cells_by_metric_name
            .entry(metric_name)
            .or_insert_with(|| Arc::new(Mutex::new(ExportCell::new(metric_kind))))
            .clone()
    }

    /// Appends one line for each metric that recorded something since the last
    /// flush, and returns how many lines it wrote.
    ///
    /// # Errors
    ///
    /// Returns the I/O error when the file cannot be written.
    fn flush(&self) -> std::io::Result<usize> {
        // Step 1: Take every cell's pending values under its own lock, so a
        // recording thread waits for one cell at most and never for the file.
        let elapsed_seconds = self.started_at.elapsed().as_secs_f64();
        let mut export_text = String::new();
        let mut line_count = 0;
        let cell_snapshots: Vec<(String, Arc<Mutex<ExportCell>>)> = {
            let cells_by_metric_name = self
                .cells
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            cells_by_metric_name
                .iter()
                .map(|(name, cell)| (name.clone(), cell.clone()))
                .collect()
        };
        for (metric_name, export_cell) in cell_snapshots {
            let mut cell = export_cell
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let quoted_metric_name =
                serde_json::to_string(&metric_name).unwrap_or_else(|_| "\"?\"".to_owned());
            match cell.metric_kind {
                MetricKind::Histogram => {
                    if cell.pending_samples.is_empty() {
                        continue;
                    }
                    let samples = std::mem::take(&mut cell.pending_samples);
                    let first_frame = cell.first_frame.take().unwrap_or(0);
                    let sample_value_texts: Vec<String> =
                        samples.iter().map(|value| json_number(*value)).collect();
                    export_text.push_str(&format!(
                        "{{\"t\":{elapsed_seconds:.3},\"metric\":{quoted_metric_name},\"kind\":\"histogram\",\"frame\":{first_frame},\"values\":[{}]}}\n",
                        sample_value_texts.join(",")
                    ));
                }
                MetricKind::Gauge => {
                    let Some(gauge_value) = cell.gauge_value.filter(|_| cell.changed) else {
                        continue;
                    };
                    cell.changed = false;
                    export_text.push_str(&format!(
                        "{{\"t\":{elapsed_seconds:.3},\"metric\":{quoted_metric_name},\"kind\":\"gauge\",\"value\":{}}}\n",
                        json_number(gauge_value)
                    ));
                }
                MetricKind::Counter => {
                    if !cell.changed {
                        continue;
                    }
                    cell.changed = false;
                    export_text.push_str(&format!(
                        "{{\"t\":{elapsed_seconds:.3},\"metric\":{quoted_metric_name},\"kind\":\"counter\",\"total\":{}}}\n",
                        cell.counter_total
                    ));
                }
            }
            line_count += 1;
        }
        // Step 2: Report the frames that ended during this window, so a reader
        // can place a series in time even when no series recorded a number and
        // can tell a gap from a slow flush.
        let ended_frame = crate::capture::frame_index();
        {
            let mut reported = self
                .reported_frames
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if ended_frame > *reported {
                export_text.push_str(&format!(
                    "{{\"t\":{elapsed_seconds:.3},\"kind\":\"frames\",\"first\":{},\"count\":{}}}\n",
                    *reported,
                    ended_frame - *reported
                ));
                *reported = ended_frame;
                line_count += 1;
            }
        }
        // Step 3: Append the scope recorder's frame summaries, as their own
        // line kinds. They never go through a metric cell, so no Tracy plot is
        // created for a scope node.
        export_text.push_str(&self.scope_lines(elapsed_seconds));
        // Step 4: Hand the whole pass to the live stream, then append it in one
        // write, so a reader never sees half of a pass's lines.
        if !export_text.is_empty() {
            crate::capture::forward(export_text.trim_end());
            let mut file = self
                .file
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(file) = file.as_mut() {
                file.write_all(export_text.as_bytes())?;
                file.flush()?;
            }
        }
        Ok(line_count)
    }

    /// Formats the scope recorder's frames recorded since the last flush.
    fn scope_lines(&self, seconds: f64) -> String {
        let mut frames = Vec::new();
        while let Some(frame) = crate::profiling::recorder::took_frame() {
            frames.push(frame);
        }
        if frames.is_empty() {
            return String::new();
        }
        let mut nodes: BTreeMap<u32, Vec<(f64, f64, u64)>> = BTreeMap::new();
        let mut overhead: Vec<String> = Vec::with_capacity(frames.len());
        for frame in &frames {
            overhead.push(json_number(frame.overhead_ns as f64 / 1_000_000.0));
            for node in &frame.nodes {
                nodes.entry(node.node).or_default().push((
                    node.inclusive_ns as f64 / 1_000_000.0,
                    node.self_ns as f64 / 1_000_000.0,
                    node.calls,
                ));
            }
        }
        let mut text = format!(
            "{{\"t\":{seconds:.3},\"metric\":\"profile.overhead_ms\",\"kind\":\"histogram\",\"values\":[{}]}}\n",
            overhead.join(",")
        );
        let mut described = self
            .described_scope_nodes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (&node_id, samples) in &nodes {
            if described.insert(node_id) {
                if let Some((parent, call_site, name, lane, root)) =
                    crate::profiling::recorder::node_record(node_id)
                {
                    let record = crate::profiling::recorder::call_site_record(call_site);
                    let (function, file, line) = record
                        .map(|record| (record.function, record.file, record.line()))
                        .unwrap_or(("", "", 0));
                    let root = match root {
                        crate::profiling::recorder::RootKind::Frame => "frame",
                        crate::profiling::recorder::RootKind::Other => "other",
                    };
                    let node_line = format!(
                        "{{\"t\":{seconds:.3},\"kind\":\"scope_node\",\"node\":{node_id},\"parent\":{parent},\"name\":{},\"function\":{},\"file\":{},\"line\":{line},\"lane\":\"{}\",\"root\":\"{root}\"}}",
                        json_string(crate::profiling::recorder::name_text(name)),
                        json_string(function),
                        json_string(file),
                        lane.as_str(),
                    );
                    // A client that connects later still learns every node's
                    // name, so a span of a frame it watched always resolves.
                    crate::capture::preamble(&node_line);
                    text.push_str(&node_line);
                    text.push('\n');
                }
            }
            let inclusive: Vec<String> = samples
                .iter()
                .map(|(inclusive, _, _)| json_number(*inclusive))
                .collect();
            let self_time: Vec<String> = samples
                .iter()
                .map(|(_, self_time, _)| json_number(*self_time))
                .collect();
            let calls: Vec<String> = samples
                .iter()
                .map(|(_, _, calls)| calls.to_string())
                .collect();
            text.push_str(&format!(
                "{{\"t\":{seconds:.3},\"kind\":\"scope\",\"node\":{node_id},\"inclusive_ms\":[{}],\"self_ms\":[{}],\"calls\":[{}]}}\n",
                inclusive.join(","),
                self_time.join(","),
                calls.join(",")
            ));
        }
        text
    }
}

/// The process-wide recorder: accepts every `metrics` update, forwards the
/// ones Tracy can plot, and exports every one when the export is on.
///
/// It implements the full [`Recorder`] surface because the `metrics` crate
/// requires one.
#[derive(Clone)]
pub struct EngineMetricsRecorder {
    #[cfg(feature = "tracy")]
    tracy_forwarding_state: Arc<TracyForwardingState>,
    metrics_export: Option<Arc<MetricsExport>>,
}

impl EngineMetricsRecorder {
    /// Creates a recorder with an empty plot-name cache and no export.
    ///
    /// Without the `tracy` feature there is no cache, because nothing is
    /// forwarded.
    pub fn new() -> Self {
        crate::profiling::span_export::install_from_environment();
        crate::capture::install_from_environment();
        Self {
            #[cfg(feature = "tracy")]
            tracy_forwarding_state: Arc::new(TracyForwardingState {
                plot_names_by_metric_name: Mutex::new(PlotNameMap::new()),
                tracy_forwarding_enabled: true,
            }),
            metrics_export: None,
        }
    }

    /// Creates a recorder that also exports every value to `path`, and starts
    /// the thread that writes them.
    ///
    /// # Errors
    ///
    /// Returns the I/O error when the export file cannot be created, or the
    /// writer thread cannot start.
    pub fn with_export(path: &Path) -> std::io::Result<Self> {
        Self::with_sinks(Some(path))
    }

    /// Creates a recorder that exports every value to `path` when one is
    /// given, and to the live capture stream, and starts the thread that
    /// drains both.
    ///
    /// With no path the recorder keeps no file: the export exists only so the
    /// flush loop can feed the stream.
    ///
    /// # Errors
    ///
    /// Returns the I/O error when the export file cannot be created, or the
    /// writer thread cannot start.
    pub fn with_sinks(path: Option<&Path>) -> std::io::Result<Self> {
        crate::profiling::span_export::install_from_environment();
        crate::capture::install_from_environment();
        let metrics_export = Arc::new(MetricsExport::create(path)?);
        let export_for_writer_thread = metrics_export.clone();
        std::thread::Builder::new()
            .name("pill-metrics-export".to_owned())
            .spawn(move || run_export_writer(&export_for_writer_thread))?;
        let mut recorder = Self::new();
        recorder.metrics_export = Some(metrics_export);
        Ok(recorder)
    }

    /// Installs this recorder as the process-wide metrics recorder.
    ///
    /// # Errors
    ///
    /// Returns the recorder back when another recorder was already installed.
    pub fn try_install(self) -> Result<(), EngineMetricsRecorder> {
        metrics::set_global_recorder(self).map_err(|error| error.into_inner())
    }

    /// The handle for one metric: its export cell and its Tracy plot. Each is
    /// present only when its destination is on, and a counter never gets a
    /// plot.
    fn metric_handle(&self, key: &Key, metric_kind: MetricKind) -> MetricHandle {
        let export_cell = self
            .metrics_export
            .as_ref()
            .map(|metrics_export| metrics_export.cell(metric_name_of(key), metric_kind));
        MetricHandle {
            export_cell,
            #[cfg(feature = "tracy")]
            tracy_plot: (metric_kind != MetricKind::Counter).then(|| TracyPlot {
                metric_name: key.name().to_owned(),
                tracy_forwarding_state: Arc::downgrade(&self.tracy_forwarding_state),
            }),
        }
    }

    /// Writes every pending value to the export file now and returns how many
    /// lines it wrote. Without an export this writes nothing and returns
    /// `Ok(0)`. The writer thread calls this on its own; tests call it
    /// directly.
    ///
    /// # Errors
    ///
    /// Returns the I/O error when the export file cannot be written.
    pub fn flush_export(&self) -> std::io::Result<usize> {
        match &self.metrics_export {
            Some(metrics_export) => metrics_export.flush(),
            None => Ok(0),
        }
    }
}

impl Default for EngineMetricsRecorder {
    fn default() -> Self {
        Self::new()
    }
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
    /// Pushes `sample_value` into the metric's plot when a profiler is
    /// connected.
    fn emit(&self, sample_value: f64) {
        if let Some(tracy_forwarding_state) = self.tracy_forwarding_state.upgrade() {
            tracy_forwarding_state.emit_tracy_plot(&self.metric_name, sample_value);
        }
    }
}

/// The handle every metric gets. It writes each update to the export cell and
/// the Tracy plot that are present, and does nothing when it has neither.
///
/// Counters never reach a Tracy plot. Gauge increments and decrements reach
/// the export only, because a plot shows what was set, not a running sum.
struct MetricHandle {
    export_cell: Option<Arc<Mutex<ExportCell>>>,
    #[cfg(feature = "tracy")]
    tracy_plot: Option<TracyPlot>,
}

impl MetricHandle {
    /// Runs `update` on the export cell when there is one.
    fn with_cell(&self, update: impl FnOnce(&mut ExportCell)) {
        if let Some(cell) = &self.export_cell {
            update(&mut cell.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        }
    }

    /// Pushes `sample_value` to the Tracy plot when there is one.
    #[cfg_attr(not(feature = "tracy"), allow(unused_variables))]
    fn plot(&self, sample_value: f64) {
        #[cfg(feature = "tracy")]
        if let Some(tracy_plot) = &self.tracy_plot {
            tracy_plot.emit(sample_value);
        }
    }
}

impl metrics::CounterFn for MetricHandle {
    fn increment(&self, value: u64) {
        self.with_cell(|cell| {
            cell.counter_total = cell.counter_total.saturating_add(value);
            cell.changed = true;
        });
    }
    fn absolute(&self, value: u64) {
        self.with_cell(|cell| {
            cell.counter_total = value;
            cell.changed = true;
        });
    }
}

impl metrics::GaugeFn for MetricHandle {
    fn increment(&self, value: f64) {
        self.with_cell(|cell| {
            cell.gauge_value = Some(cell.gauge_value.unwrap_or(0.0) + value);
            cell.changed = true;
        });
    }
    fn decrement(&self, value: f64) {
        self.with_cell(|cell| {
            cell.gauge_value = Some(cell.gauge_value.unwrap_or(0.0) - value);
            cell.changed = true;
        });
    }
    fn set(&self, value: f64) {
        self.with_cell(|cell| {
            cell.gauge_value = Some(value);
            cell.changed = true;
        });
        self.plot(value);
    }
}

impl metrics::HistogramFn for MetricHandle {
    fn record(&self, value: f64) {
        let frame = crate::capture::frame_index();
        self.with_cell(|cell| {
            cell.first_frame.get_or_insert(frame);
            cell.pending_samples.push(value);
        });
        self.plot(value);
    }
    fn record_many(&self, value: f64, count: usize) {
        let frame = crate::capture::frame_index();
        self.with_cell(|cell| {
            cell.first_frame.get_or_insert(frame);
            cell.pending_samples
                .extend(std::iter::repeat_n(value, count))
        });
        for _ in 0..count {
            self.plot(value);
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Turns a metric name into the name of its Tracy plot.
///
/// Every character that is not an ASCII letter, a digit or an underscore
/// becomes an underscore, so `engine.frame_time_ms` becomes
/// `engine_frame_time_ms`.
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

/// A metric's exported name: its key name, then its labels in braces.
fn metric_name_of(key: &Key) -> String {
    let mut labels: Vec<String> = key
        .labels()
        .map(|label| format!("{}={}", label.key(), label.value()))
        .collect();
    if labels.is_empty() {
        return key.name().to_owned();
    }
    labels.sort();
    format!("{}{{{}}}", key.name(), labels.join(","))
}

/// Formats `number` for JSON. JSON has no NaN or infinity, so those become
/// `null`.
fn json_number(number: f64) -> String {
    if number.is_finite() {
        format!("{number}")
    } else {
        "null".to_owned()
    }
}

/// Quotes one string for a JSON line.
fn json_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"?\"".to_owned())
}

/// The export writer's loop: one flush every [`EXPORT_FLUSH_INTERVAL`] until
/// the process exits. A failed write is reported once and the loop goes on, so
/// a full disk does not take the process down with it.
fn run_export_writer(metrics_export: &MetricsExport) {
    let mut reported_failure = false;
    loop {
        std::thread::sleep(EXPORT_FLUSH_INTERVAL);
        if let Err(error) = metrics_export.flush() {
            if !reported_failure {
                if let Some(path) = &metrics_export.path {
                    tracing::warn!(
                        target: telemetry_target::ENGINE,
                        path = %path.display(),
                        %error,
                        "metrics export cannot write"
                    );
                }
                reported_failure = true;
            }
        }
    }
}

/// The export file the environment names, if any.
fn export_path_from_environment() -> Option<PathBuf> {
    let export_path_setting = std::env::var(METRICS_EXPORT_ENVIRONMENT_VARIABLE).ok()?;
    let trimmed_export_path = export_path_setting.trim();
    (!trimmed_export_path.is_empty()).then(|| PathBuf::from(trimmed_export_path))
}

/// Installs the engine metrics recorder process-wide.
///
/// With [`METRICS_EXPORT_ENVIRONMENT_VARIABLE`] set, the recorder also
/// exports every value to that file. If the file cannot be created, the
/// failure is reported and the recorder installs without the export. Returns
/// `true` when the recorder was installed and `false` when another recorder
/// was already installed, which then stays in place.
pub fn install_metrics() -> bool {
    let path = export_path_from_environment();
    // A capture stream on its own needs the flush loop too, so the export is
    // created whenever either sink is configured.
    let streaming = crate::capture::install_from_environment();
    let recorder = if path.is_some() || streaming {
        match EngineMetricsRecorder::with_sinks(path.as_deref()) {
            Ok(recorder) => {
                if let Some(path) = &path {
                    tracing::info!(
                        target: telemetry_target::ENGINE,
                        path = %path.display(),
                        flush_interval_ms = EXPORT_FLUSH_INTERVAL.as_millis() as u64,
                        "metrics export started"
                    );
                }
                recorder
            }
            Err(error) => {
                tracing::warn!(
                    target: telemetry_target::ENGINE,
                    path = %path.as_deref().unwrap_or(Path::new("")).display(),
                    %error,
                    "metrics export cannot start"
                );
                EngineMetricsRecorder::new()
            }
        }
    } else {
        EngineMetricsRecorder::new()
    };
    install_metrics_with(recorder)
}

/// Installs a specific engine metrics recorder process-wide.
///
/// [`install_metrics`] is this function with a new [`EngineMetricsRecorder`].
/// Returns `true` when the recorder was installed and `false` when another
/// recorder was already installed.
pub fn install_metrics_with(recorder: EngineMetricsRecorder) -> bool {
    recorder.try_install().is_ok()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Every handle accepts every update without an export, and nothing panics.
    ///
    /// Without the export the recorder keeps no copy of the values. A gauge
    /// `set` or a histogram sample reaches a Tracy plot when a profiler is
    /// attached, and goes nowhere otherwise.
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
        assert_eq!(recorder.flush_export().expect("no export to fail"), 0);
    }

    /// The export writes the format line, then each histogram's new samples,
    /// a changed gauge and a changed counter, and nothing for a quiet metric.
    #[test]
    fn export_appends_only_what_changed_since_the_last_flush() {
        use metrics::Level;
        let _lock = crate::profiling::recorder::test_lock();
        let path = std::env::temp_dir().join(format!(
            "pill_metrics_export_test_{}.jsonl",
            std::process::id()
        ));
        let recorder =
            EngineMetricsRecorder::with_export(&path).expect("the export file is creatable");
        let metadata = metrics::Metadata::new("test", Level::INFO, None);

        let histogram = recorder.register_histogram(&Key::from_name("test.frame_ms"), &metadata);
        let gauge = recorder.register_gauge(&Key::from_name("test.entities"), &metadata);
        let counter = recorder.register_counter(&Key::from_name("test.loads"), &metadata);
        histogram.record(16.5);
        histogram.record_many(17.0, 2);
        gauge.set(200.0);
        counter.increment(3);
        assert_eq!(recorder.flush_export().expect("the first flush writes"), 3);
        // A second flush with nothing new writes nothing.
        assert_eq!(recorder.flush_export().expect("the quiet flush writes"), 0);
        histogram.record(f64::NAN);
        assert_eq!(recorder.flush_export().expect("the third flush writes"), 1);

        let text = std::fs::read_to_string(&path).expect("the export file is readable");
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines[0].starts_with("{\"format\":\"pill-metrics\",\"version\":1"),
            "{}",
            lines[0]
        );
        assert!(
            text.contains(
                "\"metric\":\"test.frame_ms\",\"kind\":\"histogram\",\"frame\":0,\"values\":[16.5,17,17]"
            ),
            "{text}"
        );
        assert!(
            text.contains("\"metric\":\"test.entities\",\"kind\":\"gauge\",\"value\":200"),
            "{text}"
        );
        assert!(
            text.contains("\"metric\":\"test.loads\",\"kind\":\"counter\",\"total\":3"),
            "{text}"
        );
        assert!(text.contains("\"values\":[null]"), "{text}");
        assert_eq!(lines.len(), 5, "{text}");
        let _ = std::fs::remove_file(&path);
    }

    /// Labels join the exported name in braces, sorted.
    #[test]
    fn labelled_metrics_carry_their_labels_in_the_name() {
        let key = Key::from_parts(
            "test.pass_ms",
            vec![
                metrics::Label::new("pass", "shadow"),
                metrics::Label::new("api", "vulkan"),
            ],
        );
        assert_eq!(metric_name_of(&key), "test.pass_ms{api=vulkan,pass=shadow}");
    }

    /// A scope frame becomes its own line kinds and never a metric cell, so no
    /// Tracy plot is created for a scope node.
    #[test]
    fn scope_frames_write_their_own_lines_without_metric_cells() {
        use crate::profiling::call_site::{CallSite, Lane};
        use crate::profiling::recorder::{self, RecordingLevel};
        use crate::profiling::scope_name::ScopeName;

        static SCOPE: CallSite = CallSite::new(
            "metrics scope test",
            "tests",
            "metrics.rs",
            1,
            1,
            0,
            Lane::Coarse,
        );
        let _lock = crate::profiling::recorder::test_lock();
        let path = std::env::temp_dir().join(format!(
            "pill_metrics_scope_test_{}.jsonl",
            std::process::id()
        ));
        let recorder =
            EngineMetricsRecorder::with_export(&path).expect("the export file is creatable");
        recorder::set_recording_level(RecordingLevel::Standard);
        recorder::begin_frame();
        let token = recorder::enter(
            &SCOPE,
            ScopeName::intern("metrics scope test scope"),
            Lane::Coarse,
        )
        .expect("the scope records");
        recorder::exit(token);
        recorder::end_frame();
        recorder::set_recording_level(RecordingLevel::Off);

        let _ = recorder.flush_export().expect("the flush writes");
        let text = std::fs::read_to_string(&path).expect("the export is readable");
        assert!(text.contains("\"kind\":\"scope_node\""), "{text}");
        assert!(text.contains("\"kind\":\"scope\""), "{text}");
        assert!(
            text.contains("\"metric\":\"profile.overhead_ms\""),
            "{text}"
        );
        let export = recorder.metrics_export.as_ref().expect("the export exists");
        assert!(
            export.cells.lock().expect("the cells lock").is_empty(),
            "a scope node never becomes a metric cell"
        );
        let _ = std::fs::remove_file(&path);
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
