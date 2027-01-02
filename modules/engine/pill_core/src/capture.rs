//! Unified capture: recording metrics, frames and scopes for the v3 sinks.
//!
//! # Responsibilities
//!
//! - Define declared metrics and channel names with const builders
//!   ([`Metric`], [`LabelledMetric`], [`Channel`]) and intern their ids once.
//! - Keep per-thread recording buffers drained only by the current frame, and
//!   assemble histogram samples and change-only gauges into [`FrameValues`].
//! - Record a histogram sample or a gauge value by name from any DLL
//!   ([`record_histogram`], [`record_histogram_labelled`], [`set_gauge`]).
//! - Keep every recorded value for a running profiling trace, in every build,
//!   until the trace drains it once per frame ([`begin_profiling_collection`],
//!   [`take_profiling_samples`]).
//! - Build pill-capture version 3 frames from the recorded values, scope
//!   summary and render graphs ([`finish_frame`]).
//! - Stream the capture's records - the same JSON lines the export files hold -
//!   to a connected client over a local TCP socket ([`install_from_environment`],
//!   [`forward`]).
//! - Hold the table lines a client needs before the live records ([`preamble`]).
//! - Count the frames the process measured, so every per-frame series in a
//!   capture can name the frame a sample came from ([`frame_index`],
//!   [`advance_frame`]).
//!
//! # Design
//!
//! Two needs share this module because both are "a number the process reports".
//! A recording is a histogram sample or a gauge value, recorded by name through
//! these functions, which live in `pill_core.dll` so a module or a project
//! reaches the one recorder the process shares. A running profiling trace
//! collects every value in every build, and a `profiling-tracy` build also
//! sends it to a Tracy plot while a profiler is connected. A shipped build has
//! no Tracy, so this module is what keeps the engine's own numbers available
//! to a profiling trace in every posture.
//!
//! The stream is opt-in. [`install_from_environment`] reads
//! [`PROFILING_STREAM_PORT_VARIABLE`]; with a port set the process listens on
//! the loopback address, and one client is served at a time - a newer
//! connection replaces an older one, so a page reload never needs the game
//! restarted.
//! Every line the export files receive is written to the socket too, after the
//! table lines a client needs in order to read a scope.
//!
//! A client that stalls must never slow a frame down. The socket is owned by a
//! writer thread and a bounded queue stands in front of it; a full queue drops
//! lines and moves a counter. The file exports stay the durable form - this is
//! the live view.

// Standard library
use std::io::Write;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, OnceLock};

// Current crate
use crate::telemetry::telemetry_target;

// =============================================================================
// Submodules
// =============================================================================

mod channel;
mod metric;
mod query;
mod recording;
mod writer;

pub use channel::{Channel, ChannelName, ChannelReport, ChannelSelection, ChannelState};
pub use metric::{
    metric_definition, metric_definitions, LabelledMetric, Metric, MetricDefinition, MetricType,
    Unit,
};
pub use query::{parse_capture_query, CaptureQuery};
pub use recording::{
    is_capture_recording_active, set_capture_recording_active, take_frame_values, FrameValue,
    FrameValues,
};
pub use writer::{
    any_sink_active, any_sink_selects_channel, any_sink_selects_render_graph, attach_render_graph,
    attach_render_graph_at, channel_report, end_trace, environment_active,
    explicitly_requests_channel, finish_frame, flush_capture, frame_window_enabled, header_line,
    install_direct_sink, install_from_environment as install_capture_from_environment,
    is_trace_active, now_ns, report_channel_state, send_call_site, send_scope_batch,
    send_scope_node, send_thread, serialize_trace_event, set_frame_window_enabled, start_trace,
    take_frame_window_frames, take_trace_events, wants_scopes, CallSiteData, CapturedFrame,
    RenderGraphData, ScopeBatch, ScopeData, ScopeTotalsRow, ThreadData, TraceEvent,
    TraceStartConfiguration, TraceStreamOptions, PROFILING_CHANNELS_VARIABLE,
    PROFILING_OUTPUT_FILE_VARIABLE, TRACE_DEFAULT_MAX_STORED_FRAMES,
};

use metric::MetricType as InternalMetricType;

// =============================================================================
// Constants
// =============================================================================

/// The variable naming the TCP port the capture stream listens on. Unset,
/// empty or `0` leaves the stream off.
pub const PROFILING_STREAM_PORT_VARIABLE: &str = "PILL_PROFILING_STREAM_PORT";

/// How many lines may wait for the writer thread before new ones are dropped.
const QUEUE_LINES: usize = 8192;

/// How many preamble lines are kept for a client that connects later. Call
/// sites are the only table that grows, and a program has hundreds at most.
const PREAMBLE_LINES: usize = 4096;

// =============================================================================
// The Stream
// =============================================================================

/// The process's one capture stream: the client, the tables and the queue.
struct CaptureStream {
    /// The connected client, if any. The accept thread and the writer share it.
    client: Mutex<Option<TcpStream>>,
    /// Lines a client receives before the live records: the stream's format
    /// line, then the call-site and thread tables the export writes once.
    preamble: Mutex<Vec<String>>,
    /// Whether a client is connected, read on the recording path.
    connected: AtomicBool,
    /// Live lines waiting for the writer thread.
    sender: SyncSender<String>,
    /// Lines dropped because the queue was full.
    dropped: AtomicU64,
}

static STREAM: OnceLock<Arc<CaptureStream>> = OnceLock::new();

// =============================================================================
// Installation
// =============================================================================

/// Starts the environment capture sinks named by the capture variables.
///
/// Returns whether any export file or socket is active. Calling it again, or
/// after a sink already started, changes nothing.
pub fn install_from_environment() -> bool {
    writer::install_from_environment()
}

/// Starts the live capture stream on `port` and returns whether it is listening.
pub(crate) fn install_stream(port: u16) -> bool {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = match TcpListener::bind(address) {
        Ok(listener) => listener,
        Err(error) => {
            tracing::warn!(
                target: telemetry_target::ENGINE,
                %address,
                %error,
                "capture stream cannot listen"
            );
            return false;
        }
    };
    let (sender, receiver) = sync_channel::<String>(QUEUE_LINES);
    let stream = Arc::new(CaptureStream {
        client: Mutex::new(None),
        preamble: Mutex::new(Vec::new()),
        connected: AtomicBool::new(false),
        sender,
        dropped: AtomicU64::new(0),
    });
    let writer = Arc::clone(&stream);
    let spawned_writer = std::thread::Builder::new()
        .name("pill-capture-stream".to_owned())
        .spawn(move || run_writer(writer, receiver));
    let accepter = Arc::clone(&stream);
    let spawned_listener = std::thread::Builder::new()
        .name("pill-capture-listen".to_owned())
        .spawn(move || run_listener(accepter, listener));
    if spawned_writer.is_err() || spawned_listener.is_err() {
        return false;
    }
    let _ = STREAM.set(stream);
    tracing::info!(
        target: telemetry_target::ENGINE,
        %address,
        "capture stream listening"
    );
    true
}

/// Whether any capture sink is open, whether or not a client is connected.
pub fn is_active() -> bool {
    writer::any_sink_active() || STREAM.get().is_some()
}

/// Whether a client is connected to the capture stream.
pub fn is_connected() -> bool {
    STREAM
        .get()
        .is_some_and(|stream| stream.connected.load(Ordering::Acquire))
}

/// How many lines the stream dropped because a client could not keep up.
pub fn dropped_lines() -> u64 {
    STREAM
        .get()
        .map_or(0, |stream| stream.dropped.load(Ordering::Relaxed))
}

// =============================================================================
// Frames
// =============================================================================

static FRAME_INDEX: AtomicU64 = AtomicU64::new(0);

/// The index of the frame being measured, counting from zero.
///
/// A metric sample recorded during a frame is stamped with this index, so a
/// per-frame series in a capture says which frame each value belongs to
/// instead of relying on the reader counting values.
pub fn frame_index() -> u64 {
    FRAME_INDEX.load(Ordering::Relaxed)
}

/// Records that a frame ended and answers the index of the frame that ended.
pub fn advance_frame() -> u64 {
    FRAME_INDEX.fetch_add(1, Ordering::Relaxed)
}

// =============================================================================
// Recording
// =============================================================================

/// Records one sample of a histogram, by name.
///
/// The name is the metric's full name; a module or a project prefixes its own
/// namespace (`open_world.rail.progress`). A running profiling trace collects
/// the sample in every build; a `profiling-tracy` build also sends it to a
/// Tracy plot while a profiler is connected, so a project may record
/// unconditionally.
pub fn record_histogram(name: &'static str, value: f64) {
    record_compatibility_value(name, None, InternalMetricType::Histogram, None, value);
    keep_profiling_sample(|| name.to_owned(), value);
    forward_metric_update(InternalMetricType::Histogram, name, None, None, value);
}

/// Records one histogram sample for a run-time metric name and optional channel.
///
/// The managed metric API reaches this entry point; the capture owns the name
/// and channel copies, so a managed string never crosses a reload boundary.
pub fn record_histogram_named(name: &str, channel: Option<&str>, value: f64) {
    if !recording::is_capture_recording_active() {
        return;
    }
    let metric_id = metric::register_metric(
        name,
        None,
        InternalMetricType::Histogram,
        Unit::None,
        channel,
        "",
    );
    writer::note_channel_declared(channel);
    recording::record_metric_value(metric_id, InternalMetricType::Histogram, None, value, None);
}

/// Sets a gauge value for a run-time metric name and optional channel.
pub fn set_gauge_named(name: &str, channel: Option<&str>, value: f64) {
    if !recording::is_capture_recording_active() {
        return;
    }
    let metric_id = metric::register_metric(
        name,
        None,
        InternalMetricType::Gauge,
        Unit::None,
        channel,
        "",
    );
    writer::note_channel_declared(channel);
    recording::record_metric_value(metric_id, InternalMetricType::Gauge, None, value, None);
}

/// Records one sample of a histogram that carries one label, by name.
///
/// The label names the part the sample belongs to, so one series holds
/// several parts: `renderer.gpu_pass_ms` records `pass=opaque` and
/// `pass=shadow` separately. The label's key is a constant; its value may be
/// a name built at run time.
///
/// A profiling trace collects the sample under its full name, labels in
/// braces (`renderer.gpu_pass_ms{pass=opaque}`).
pub fn record_histogram_labelled(
    name: &'static str,
    label_name: &'static str,
    label_value: &str,
    value: f64,
) {
    record_compatibility_value(
        name,
        Some(label_name),
        InternalMetricType::Histogram,
        Some(label_value),
        value,
    );
    keep_profiling_sample(|| format!("{name}{{{label_name}={label_value}}}"), value);
    forward_metric_update(
        InternalMetricType::Histogram,
        name,
        Some(label_name),
        Some(label_value),
        value,
    );
}

/// Sets a gauge by name.
///
/// A gauge keeps the last value set before a flush, so a series you want one
/// value per frame from is a histogram ([`record_histogram`]). A running
/// profiling trace collects the value in every build, like a histogram sample.
pub fn set_gauge(name: &'static str, value: f64) {
    record_compatibility_value(name, None, InternalMetricType::Gauge, None, value);
    keep_profiling_sample(|| name.to_owned(), value);
    forward_metric_update(InternalMetricType::Gauge, name, None, None, value);
}

fn record_compatibility_value(
    name: &'static str,
    label_key: Option<&'static str>,
    metric_type: InternalMetricType,
    label_value: Option<&str>,
    value: f64,
) {
    if !recording::is_capture_recording_active() {
        return;
    }
    let metric_id = metric::register_metric(name, label_key, metric_type, Unit::None, None, "");
    recording::record_metric_value(
        metric_id,
        metric_type,
        label_value.map(str::to_owned),
        value,
        None,
    );
}

/// Forwards one declared metric's value to Tracy's plots when that build has
/// the Tracy backend and a profiler is connected.
pub(crate) fn forward_metric_update(
    metric_type: InternalMetricType,
    name: &'static str,
    label_key: Option<&'static str>,
    label_value: Option<&str>,
    value: f64,
) {
    #[cfg(feature = "profiling-tracy")]
    {
        let _ = metric_type;
        if !crate::profiling::profiler_connected() {
            return;
        }
        let resolved_name = match (label_key, label_value) {
            (Some(label_key), Some(label_value)) => {
                format!("{name}{{{label_key}={label_value}}}")
            }
            _ => name.to_owned(),
        };
        crate::profiling::extras::plot_metric(&resolved_name, value);
    }
    #[cfg(not(feature = "profiling-tracy"))]
    {
        let _ = (metric_type, name, label_key, label_value, value);
    }
}

// =============================================================================
// Profiling Collection
// =============================================================================

/// One value the module kept for a running profiling trace: the name the
/// value was recorded under and the number recorded.
///
/// See [`begin_profiling_collection`] and [`take_profiling_samples`].
#[derive(Debug, Clone, PartialEq)]
pub struct CollectedSample {
    /// The recorded name, its labels in braces
    /// (`ecs.system_time_ms{system=physics}`).
    pub name: String,
    /// The number recorded.
    pub value: f64,
}

/// Whether a profiling trace is collecting the recorded values. Read on every
/// recording, so a run with no trace pays one atomic load.
static PROFILING_COLLECTION_ACTIVE: AtomicBool = AtomicBool::new(false);

/// The values collected since the last drain, in the order recorded.
static PROFILING_SAMPLES: Mutex<Vec<CollectedSample>> = Mutex::new(Vec::new());

/// Starts collecting the recorded values for a running profiling trace.
///
/// While collection is on, every histogram sample and gauge value the module
/// records is kept in the order recorded, and [`take_profiling_samples`]
/// drains them. Anything collected before this call is dropped, so a trace
/// never sees a value recorded before it started.
///
/// Collection is part of every build, including a shipped one with no
/// `profiling` feature: it is how a profiling trace reads the engine's own
/// numbers there.
pub fn begin_profiling_collection() {
    PROFILING_SAMPLES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    PROFILING_COLLECTION_ACTIVE.store(true, Ordering::Relaxed);
}

/// Stops collecting and drops the values that were not drained.
pub fn end_profiling_collection() {
    PROFILING_COLLECTION_ACTIVE.store(false, Ordering::Relaxed);
    PROFILING_SAMPLES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
}

/// Takes every value collected since the last call, in the order recorded.
///
/// The buffer is emptied, so no value is reported twice. Without a running
/// collection this returns nothing.
pub fn take_profiling_samples() -> Vec<CollectedSample> {
    std::mem::take(
        &mut *PROFILING_SAMPLES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    )
}

/// Keeps one value for a running profiling trace, when a trace is collecting.
///
/// The name is built by `sample_name` only while something collects, so a run
/// with no trace builds no name for a value nothing reads.
fn keep_profiling_sample(sample_name: impl FnOnce() -> String, value: f64) {
    if !PROFILING_COLLECTION_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let name = sample_name();
    PROFILING_SAMPLES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(CollectedSample { name, value });
}

// =============================================================================
// Sending
// =============================================================================

/// Adds a line to what a client receives before the live records.
///
/// The format line, the call-site table and the thread table are written once
/// each, so a client that connects in the middle of a run still learns them.
pub fn preamble(line: &str) {
    let Some(stream) = STREAM.get() else {
        return;
    };
    let Ok(mut preamble) = stream.preamble.lock() else {
        return;
    };
    if preamble.len() < PREAMBLE_LINES {
        preamble.push(line.to_owned());
    }
}

/// Sends one capture line to the connected client, if there is one.
///
/// Never blocks: with no client connected the line is dropped, and a full
/// queue drops it too and moves [`dropped_lines`].
pub fn forward(line: &str) {
    let Some(stream) = STREAM.get() else {
        return;
    };
    if !stream.connected.load(Ordering::Acquire) {
        return;
    }
    let mut text = String::with_capacity(line.len() + 1);
    text.push_str(line);
    text.push('\n');
    match stream.sender.try_send(text) {
        Ok(()) | Err(TrySendError::Disconnected(_)) => {}
        Err(TrySendError::Full(_)) => {
            stream.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

// =============================================================================
// Threads
// =============================================================================

/// Accepts one client at a time; a newer connection replaces an older one.
fn run_listener(stream: Arc<CaptureStream>, listener: TcpListener) {
    for incoming in listener.incoming() {
        let Ok(client) = incoming else {
            continue;
        };
        // A frame's records are small; without this a local client would wait
        // for the next packet before seeing them.
        let _ = client.set_nodelay(true);
        let Ok(mut slot) = stream.client.lock() else {
            continue;
        };
        let preamble = stream
            .preamble
            .lock()
            .map(|lines| lines.clone())
            .unwrap_or_default();
        *slot = Some(client);
        if let Some(client) = slot.as_mut() {
            for line in &preamble {
                let _ = writeln!(client, "{line}");
            }
            let _ = client.flush();
        }
        stream.connected.store(true, Ordering::Release);
    }
}

/// Writes queued lines to the client; a failed write disconnects it.
fn run_writer(stream: Arc<CaptureStream>, receiver: Receiver<String>) {
    while let Ok(line) = receiver.recv() {
        let Ok(mut slot) = stream.client.lock() else {
            continue;
        };
        let Some(client) = slot.as_mut() else {
            continue;
        };
        if client.write_all(line.as_bytes()).is_err() {
            *slot = None;
            stream.connected.store(false, Ordering::Release);
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

/// Serializes the tests that share the process-wide capture sinks and
/// collection state, including recorder tests that install a capture sink.
#[cfg(test)]
pub(crate) fn capture_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static CAPTURE_TEST_LOCK: Mutex<()> = Mutex::new(());
    CAPTURE_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(all(test, feature = "profiling"))]
pub(crate) use writer::reset_direct_sink_for_test;

#[cfg(test)]
mod tests {
    // Standard library
    use std::sync::MutexGuard;

    // Current crate
    use super::*;

    /// Serializes the tests that read the process-wide collection, which other
    /// tests recording at the same time would otherwise add to.
    fn collection_test_lock() -> MutexGuard<'static, ()> {
        capture_test_lock()
    }

    /// A running collection keeps every recorded value under its name, labels
    /// included, in the order recorded, and one drain empties it.
    ///
    /// Only this test's own names are compared: another test can record while
    /// this collection is open, and its values are not this test's samples.
    #[test]
    fn profiling_collection_keeps_what_is_recorded_until_drained() {
        let _guard = collection_test_lock();
        let collected = || -> Vec<CollectedSample> {
            take_profiling_samples()
                .into_iter()
                .filter(|sample| sample.name.starts_with("test.collected"))
                .collect()
        };

        begin_profiling_collection();
        set_gauge("test.collected_gauge", 3.5);
        record_histogram("test.collected_ms", 1.25);
        record_histogram("test.collected_ms", 2.0);
        record_histogram_labelled("test.collected_ms", "part", "gap", 4.0);

        assert_eq!(
            collected(),
            vec![
                CollectedSample {
                    name: "test.collected_gauge".to_owned(),
                    value: 3.5,
                },
                CollectedSample {
                    name: "test.collected_ms".to_owned(),
                    value: 1.25,
                },
                CollectedSample {
                    name: "test.collected_ms".to_owned(),
                    value: 2.0,
                },
                CollectedSample {
                    name: "test.collected_ms{part=gap}".to_owned(),
                    value: 4.0,
                },
            ]
        );
        assert!(collected().is_empty(), "a drain leaves nothing behind");

        record_histogram("test.collected_ms", 9.0);
        assert!(
            collected().iter().any(|sample| sample.value == 9.0),
            "a running collection keeps collecting after a drain"
        );

        end_profiling_collection();
        set_gauge("test.collected_gauge", 4.0);
        record_histogram("test.collected_ms", 9.5);
        assert!(
            collected().is_empty(),
            "nothing is kept once the collection ended"
        );

        // A new collection drops whatever was left of the one before it.
        begin_profiling_collection();
        set_gauge("test.collected_gauge", 1.0);
        begin_profiling_collection();
        assert!(
            collected().is_empty(),
            "beginning a collection drops what was collected before it"
        );
        end_profiling_collection();
    }

    /// Serializes the declared-metric and frame-recording tests.
    fn begin_capture_recording_test() -> MutexGuard<'static, ()> {
        let guard = collection_test_lock();
        recording::clear_for_test();
        set_capture_recording_active(true);
        guard
    }

    /// Leaves capture recording off and clears the test's frame state.
    fn end_capture_recording_test() {
        set_capture_recording_active(false);
        recording::clear_for_test();
    }

    /// A declared metric keeps one id across restatements and carries its
    /// metadata into the metric table.
    #[test]
    fn declared_metrics_intern_ids_and_metadata() {
        static DECLARED: Metric = Metric::histogram("engine.capture_declared_ms")
            .unit(Unit::Milliseconds)
            .channel(Channel::FRAME_TIME)
            .description("declared metric test");
        static DECLARED_AGAIN: Metric = Metric::histogram("engine.capture_declared_ms");
        static LABELLED: LabelledMetric = Metric::histogram("renderer.capture_pass_ms")
            .unit(Unit::Milliseconds)
            .channel(Channel::GPU_PASS_TIMES)
            .label("pass");

        let id = DECLARED.id();
        assert_eq!(id, DECLARED_AGAIN.id());
        let definition = DECLARED.definition().expect("the metric is in the table");
        assert_eq!(definition.name, "engine.capture_declared_ms");
        assert_eq!(definition.metric_type, MetricType::Histogram);
        assert_eq!(definition.unit, Unit::Milliseconds);
        assert_eq!(definition.channel.as_deref(), Some("frame_time"));
        assert_eq!(definition.description, "declared metric test");
        assert_eq!(definition.label, None);

        let labelled_id = LABELLED
            .definition()
            .expect("the labelled metric exists")
            .id;
        let labelled = metric_definition(labelled_id).expect("the labelled metric is in the table");
        assert_eq!(labelled.name, "renderer.capture_pass_ms");
        assert_eq!(labelled.label.as_deref(), Some("pass"));
        assert_eq!(labelled.channel.as_deref(), Some("gpu_pass_times"));
        assert!(metric_definitions().iter().any(|metric| metric.id == id));
    }

    /// A project metric cannot take a reserved engine channel name; an engine
    /// metric can.
    #[test]
    fn reserved_channel_names_are_refused_for_project_metrics() {
        let project_metric =
            Metric::histogram("open_world.capture_reserved_test").channel(Channel::FRAME_TIME);
        assert_eq!(
            project_metric
                .definition()
                .expect("the metric exists")
                .channel,
            None
        );
        let engine_metric =
            Metric::histogram("engine.capture_channel_test").channel(Channel::FRAME_TIME);
        assert_eq!(
            engine_metric
                .definition()
                .expect("the metric exists")
                .channel
                .as_deref(),
            Some("frame_time")
        );
    }

    /// Values recorded on another thread join the frame; gauges keep the last
    /// value and are written only when that value changed.
    #[test]
    fn recording_merges_threads_and_writes_only_changed_gauges() {
        static HISTOGRAM: Metric = Metric::histogram("test.capture.thread_ms");
        static GAUGE: Metric = Metric::gauge("test.capture.thread_gauge");
        static LABELLED: LabelledMetric =
            Metric::histogram("test.capture.thread_pass_ms").label("part");
        let _guard = begin_capture_recording_test();

        HISTOGRAM.record(1.25);
        HISTOGRAM.record(2.0);
        GAUGE.set(5.0);
        GAUGE.set(7.0);
        std::thread::spawn(move || {
            LABELLED.record("worker", 4.0);
        })
        .join()
        .expect("the recording thread finishes");

        let frame_values = take_frame_values();
        assert_eq!(frame_values.frame, frame_index());
        let histogram_values: Vec<f64> = frame_values
            .values
            .iter()
            .filter(|value| value.metric_id == HISTOGRAM.id())
            .map(|value| value.value)
            .collect();
        assert_eq!(histogram_values, vec![1.25, 2.0]);
        let labelled_values: Vec<(Option<&str>, f64)> = frame_values
            .values
            .iter()
            .filter(|value| value.metric_id == LABELLED.definition().expect("labelled").id)
            .map(|value| (value.label.as_deref(), value.value))
            .collect();
        assert_eq!(labelled_values, vec![(Some("worker"), 4.0)]);
        let gauge_values: Vec<f64> = frame_values
            .values
            .iter()
            .filter(|value| value.metric_id == GAUGE.id())
            .map(|value| value.value)
            .collect();
        assert_eq!(
            gauge_values,
            vec![7.0],
            "the last value set in a frame wins"
        );

        let quiet = take_frame_values();
        assert!(
            quiet
                .values
                .iter()
                .all(|value| value.metric_id != GAUGE.id()),
            "an unchanged gauge is not written again"
        );

        GAUGE.set(7.0);
        assert!(take_frame_values()
            .values
            .iter()
            .all(|value| value.metric_id != GAUGE.id()));
        GAUGE.set(8.0);
        assert_eq!(
            take_frame_values()
                .values
                .iter()
                .find(|value| value.metric_id == GAUGE.id())
                .map(|value| value.value),
            Some(8.0)
        );
        end_capture_recording_test();
    }

    /// Explicit-frame values wait for a future frame and target an earlier
    /// frame as a late value once that frame has passed.
    #[test]
    fn explicit_frame_values_wait_for_future_frames_and_arrive_late_for_old_ones() {
        static FUTURE: Metric = Metric::histogram("test.capture.future_ms");
        static LATE: Metric = Metric::histogram("test.capture.late_ms");
        let _guard = begin_capture_recording_test();
        #[cfg(feature = "profiling")]
        let _recorder_guard = crate::profiling::recorder::test_lock();
        let saved_frame_index = FRAME_INDEX.load(Ordering::Relaxed);

        let start_frame = frame_index();
        FUTURE.record_for_frame(start_frame + 2, 9.5);
        assert!(
            take_frame_values()
                .values
                .iter()
                .all(|value| value.metric_id != FUTURE.id()),
            "a future frame does not join the current one"
        );
        advance_frame();
        advance_frame();
        let future_values = take_frame_values();
        assert_eq!(future_values.frame, start_frame + 2);
        assert_eq!(
            future_values
                .values
                .iter()
                .find(|value| value.metric_id == FUTURE.id())
                .map(|value| value.value),
            Some(9.5)
        );

        let measured_frame = frame_index();
        advance_frame();
        LATE.record_for_frame(measured_frame, 3.25);
        let late_values = take_frame_values();
        assert_eq!(
            late_values
                .late_values
                .get(&measured_frame)
                .and_then(|values| values.iter().find(|value| value.metric_id == LATE.id()))
                .map(|value| value.value),
            Some(3.25)
        );
        FRAME_INDEX.store(saved_frame_index, Ordering::Relaxed);
        end_capture_recording_test();
    }

    /// Nothing is recorded while no sink is open.
    #[test]
    fn recording_is_inactive_without_a_capture_sink() {
        static METRIC: Metric = Metric::histogram("test.capture.inactive_ms");
        let guard = collection_test_lock();
        set_capture_recording_active(false);
        METRIC.record(1.0);
        assert!(take_frame_values()
            .values
            .iter()
            .all(|value| value.metric_id != METRIC.id()));
        drop(guard);
    }

    /// A capture frame window keeps finished frames without an open sink, and
    /// turning it off discards what it held.
    #[test]
    fn frame_window_keeps_frames_without_a_capture_sink() {
        static WINDOW_METRIC: Metric = Metric::histogram("test.capture.window_ms");
        let guard = collection_test_lock();
        let saved_frame_index = FRAME_INDEX.load(Ordering::Relaxed);
        set_frame_window_enabled(false);
        set_capture_recording_active(false);

        // No sink and no window: a value reaches no frame.
        WINDOW_METRIC.record(1.0);
        finish_frame();
        assert!(take_frame_window_frames().is_empty());

        // With only the window on, the frame is kept and carries the value.
        set_frame_window_enabled(true);
        WINDOW_METRIC.record(2.0);
        finish_frame();
        let frames = take_frame_window_frames();
        assert_eq!(frames.len(), 1);
        assert!(frames[0]
            .values
            .iter()
            .any(|value| value.metric_id == WINDOW_METRIC.id()));

        // Turning the window off drops the frame in progress.
        WINDOW_METRIC.record(3.0);
        set_frame_window_enabled(false);
        assert!(take_frame_window_frames().is_empty());

        set_capture_recording_active(false);
        recording::clear_for_test();
        FRAME_INDEX.store(saved_frame_index, Ordering::Relaxed);
        drop(guard);
    }

    /// Channel names select exact channels or metric-name patterns, and a
    /// channel report states gathered or missing with its reason.
    #[test]
    fn channel_selection_names_patterns_and_state_reports() {
        assert!(Channel::is_reserved("frame_time"));
        assert!(Channel::is_reserved("gpu_render_graph"));
        assert!(Channel::is_reserved("gpu_render_graph_detail"));
        assert!(Channel::is_reserved("gpu_pipeline_statistics"));
        assert!(!Channel::is_reserved("samples"));
        assert!(!Channel::is_reserved("open_world"));
        let default_selection = ChannelSelection::all();
        assert!(!default_selection.is_explicit());
        assert!(default_selection.selects_channel("anything"));

        let selection = ChannelSelection::from_names(["frame_time", "open_world.*"]);
        assert!(selection.is_explicit());
        assert!(selection.selects_channel("frame_time"));
        assert!(!selection.selects_channel("gpu_pass_times"));
        assert!(selection.selects_metric("engine.frame_time_ms", Some("frame_time")));
        assert!(selection.selects_metric("open_world.rail.progress", None));
        assert!(!selection.selects_metric("other.metric", None));

        let samples_selection = ChannelSelection::from_names(["samples"]);
        assert_eq!(samples_selection.selectors(), ["samples"]);
        assert!(!samples_selection.selects_channel(Channel::SCOPES.as_str()));
        assert!(samples_selection.selects_channel("samples"));
        assert_ne!(channel_report("samples"), channel_report("scopes"));
        assert_eq!(channel_report("samples").name.as_str(), "samples");

        assert!(ChannelSelection::from_names(["gpu_render_graph"]).selects_render_graph());
        assert!(ChannelSelection::from_names(["gpu_render_graph_detail"]).selects_render_graph());
        assert!(!ChannelSelection::from_names(["frame_time"]).selects_render_graph());
        assert!(ChannelSelection::all().selects_render_graph());

        let gathered = ChannelState::Gathered;
        assert_eq!(gathered.as_str(), "gathered");
        assert_eq!(gathered.reason(), None);
        let missing = ChannelState::Missing {
            reason: "no renderer in this build".to_owned(),
        };
        assert_eq!(missing.as_str(), "missing");
        assert_eq!(missing.reason(), Some("no renderer in this build"));
        #[cfg(not(feature = "profiling"))]
        assert_eq!(
            channel_report(Channel::SCOPES.as_str()).state.reason(),
            Some("this build has no scope recording")
        );
    }

    /// The environment export writes a v3 header, channel record, metric table
    /// and frame record, filtered by the selected channels.
    #[test]
    fn environment_capture_writes_a_v3_export_for_the_selected_channels() {
        static FRAME_METRIC: Metric = Metric::histogram("engine.capture_export_ms")
            .unit(Unit::Milliseconds)
            .channel(Channel::FRAME_TIME);
        let _guard = collection_test_lock();
        #[cfg(feature = "profiling")]
        let _recorder_guard = crate::profiling::recorder::test_lock();
        let path = std::env::temp_dir().join(format!(
            "pill_capture_export_test_{}.jsonl",
            std::process::id()
        ));
        let selection = ChannelSelection::from_names(["frame_time", "open_world.*"]);
        assert!(writer::install_environment_capture(
            Some(path.clone()),
            None,
            selection
        ));
        let saved_frame_index = FRAME_INDEX.load(Ordering::Relaxed);
        FRAME_METRIC.record(1.25);
        finish_frame();
        flush_capture();

        let text = std::fs::read_to_string(&path).expect("the capture export is readable");
        assert!(
            text.contains("\"kind\":\"header\",\"format\":\"pill-capture\",\"version\":3"),
            "{text}"
        );
        assert!(
            text.contains("\"kind\":\"channel\",\"name\":\"frame_time\",\"state\":\"gathered\""),
            "{text}"
        );
        assert!(
            text.contains("\"kind\":\"metric\",\"id\":")
                && text.contains("\"name\":\"engine.capture_export_ms\"")
                && text.contains("\"channel\":\"frame_time\""),
            "{text}"
        );
        assert!(text.contains("\"kind\":\"frame\","), "{text}");
        assert!(
            text.contains(
                "[{},1.25]"
                    .replace("{}", &FRAME_METRIC.id().to_string())
                    .as_str()
            ),
            "{text}"
        );
        for line in text.lines() {
            let record: serde_json::Value = serde_json::from_str(line).expect("JSON line");
            assert!(record.is_object());
        }
        FRAME_INDEX.store(saved_frame_index, Ordering::Relaxed);
        writer::reset_environment_capture_for_test();
        let _ = std::fs::remove_file(&path);
    }

    /// A selection that names `samples` writes that channel's missing report and
    /// no `scopes` channel record.
    #[test]
    fn unrelated_selection_does_not_select_the_scopes_channel() {
        let _guard = collection_test_lock();
        #[cfg(feature = "profiling")]
        let _recorder_guard = crate::profiling::recorder::test_lock();
        let path = std::env::temp_dir().join(format!(
            "pill_capture_samples_export_test_{}.jsonl",
            std::process::id()
        ));
        assert!(writer::install_environment_capture(
            Some(path.clone()),
            None,
            ChannelSelection::from_names(["samples"])
        ));
        let saved_frame_index = FRAME_INDEX.load(Ordering::Relaxed);
        finish_frame();
        flush_capture();

        let text = std::fs::read_to_string(&path).expect("the capture export is readable");
        assert!(
            text.contains("\"kind\":\"channel\",\"name\":\"samples\",\"state\":\"missing\""),
            "{text}"
        );
        assert!(
            !text.contains("\"kind\":\"channel\",\"name\":\"scopes\""),
            "{text}"
        );
        FRAME_INDEX.store(saved_frame_index, Ordering::Relaxed);
        writer::reset_environment_capture_for_test();
        let _ = std::fs::remove_file(&path);
    }

    /// Either render graph channel keeps `render_graph` records, and an
    /// explicit frame writes that frame number.
    #[test]
    fn render_graph_records_accept_either_channel_and_an_explicit_frame() {
        let _guard = collection_test_lock();
        #[cfg(feature = "profiling")]
        let _recorder_guard = crate::profiling::recorder::test_lock();
        let path = std::env::temp_dir().join(format!(
            "pill_capture_graph_export_test_{}.jsonl",
            std::process::id()
        ));
        assert!(writer::install_environment_capture(
            Some(path.clone()),
            None,
            ChannelSelection::from_names(["gpu_render_graph_detail"])
        ));
        let saved_frame_index = FRAME_INDEX.load(Ordering::Relaxed);
        FRAME_INDEX.store(10, Ordering::Relaxed);
        attach_render_graph(1, "{\"schema_version\":1,\"surfaces\":[]}".to_owned());
        attach_render_graph_at(
            Some(4),
            2,
            "{\"schema_version\":1,\"surfaces\":[]}".to_owned(),
        );
        finish_frame();
        flush_capture();

        let text = std::fs::read_to_string(&path).expect("the capture export is readable");
        assert!(
            text.contains(
                "\"kind\":\"render_graph\",\"n\":10,\"surface\":1,\"graph\":{\"schema_version\":1,\"surfaces\":[]}"
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "\"kind\":\"render_graph\",\"n\":4,\"surface\":2,\"graph\":{\"schema_version\":1,\"surfaces\":[]}"
            ),
            "{text}"
        );
        FRAME_INDEX.store(saved_frame_index, Ordering::Relaxed);
        writer::reset_environment_capture_for_test();
        let _ = std::fs::remove_file(&path);
    }

    /// A selection with neither render graph channel drops graph attachments.
    #[test]
    fn render_graph_records_are_dropped_without_a_graph_channel() {
        let _guard = collection_test_lock();
        #[cfg(feature = "profiling")]
        let _recorder_guard = crate::profiling::recorder::test_lock();
        let path = std::env::temp_dir().join(format!(
            "pill_capture_graph_filtered_test_{}.jsonl",
            std::process::id()
        ));
        assert!(writer::install_environment_capture(
            Some(path.clone()),
            None,
            ChannelSelection::from_names(["frame_time"])
        ));
        let saved_frame_index = FRAME_INDEX.load(Ordering::Relaxed);
        attach_render_graph(1, "{\"schema_version\":1,\"surfaces\":[]}".to_owned());
        finish_frame();
        flush_capture();

        let text = std::fs::read_to_string(&path).expect("the capture export is readable");
        assert!(!text.contains("\"kind\":\"render_graph\""), "{text}");
        FRAME_INDEX.store(saved_frame_index, Ordering::Relaxed);
        writer::reset_environment_capture_for_test();
        let _ = std::fs::remove_file(&path);
    }

    /// A value recorded for an earlier frame is written as a `late_values`
    /// record that merges into that frame.
    #[test]
    fn explicit_frame_values_arrive_as_late_values_in_the_export() {
        static LATE_GPU: LabelledMetric = Metric::histogram("renderer.capture_late_gpu_ms")
            .unit(Unit::Milliseconds)
            .channel(Channel::GPU_PASS_TIMES)
            .label("pass");
        let _guard = collection_test_lock();
        #[cfg(feature = "profiling")]
        let _recorder_guard = crate::profiling::recorder::test_lock();
        let path = std::env::temp_dir().join(format!(
            "pill_capture_late_export_test_{}.jsonl",
            std::process::id()
        ));
        assert!(writer::install_environment_capture(
            Some(path.clone()),
            None,
            ChannelSelection::from_names(["gpu_pass_times"])
        ));
        let saved_frame_index = FRAME_INDEX.load(Ordering::Relaxed);
        FRAME_INDEX.store(5, Ordering::Relaxed);
        LATE_GPU.record_for_frame(3, "opaque", 0.75);
        finish_frame();
        flush_capture();

        let text = std::fs::read_to_string(&path).expect("the capture export is readable");
        let expected = format!(
            "\"kind\":\"late_values\",\"n\":3,\"values\":[[{},\"opaque\",0.75]]",
            LATE_GPU.definition().expect("metric definition").id
        );
        assert!(text.contains(&expected), "{text}");
        FRAME_INDEX.store(saved_frame_index, Ordering::Relaxed);
        writer::reset_environment_capture_for_test();
        let _ = std::fs::remove_file(&path);
    }

    /// The live socket replays the v3 stream header, channel and metric table
    /// to a client that connects after the frame was recorded.
    #[test]
    fn stream_sink_serves_v3_tables_to_a_late_client() {
        static STREAM_METRIC: Metric = Metric::gauge("engine.stream_test_gauge")
            .unit(Unit::Count)
            .channel(Channel::ENTITY_COUNT);
        let _guard = collection_test_lock();
        #[cfg(feature = "profiling")]
        let _recorder_guard = crate::profiling::recorder::test_lock();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("a loopback test port");
        let port = listener.local_addr().expect("local address").port();
        drop(listener);
        assert!(writer::install_environment_capture(
            None,
            Some(port),
            ChannelSelection::from_names(["entity_count"])
        ));
        let saved_frame_index = FRAME_INDEX.load(Ordering::Relaxed);
        STREAM_METRIC.set(42.0);
        finish_frame();
        flush_capture();

        let stream = std::net::TcpStream::connect(("127.0.0.1", port)).expect("the stream listens");
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .expect("read timeout");
        let mut reader = std::io::BufReader::new(stream);
        let deadline = crate::platform::Instant::now() + std::time::Duration::from_secs(2);
        let mut text = String::new();
        while crate::platform::Instant::now() < deadline {
            let mut line = String::new();
            match std::io::BufRead::read_line(&mut reader, &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    text.push_str(&line);
                    if text.contains("\"kind\":\"metric\"") {
                        break;
                    }
                }
            }
        }
        assert!(
            text.contains("\"kind\":\"header\",\"format\":\"pill-capture\",\"version\":3"),
            "{text}"
        );
        assert!(
            text.contains("\"kind\":\"channel\",\"name\":\"entity_count\",\"state\":\"gathered\""),
            "{text}"
        );
        assert!(
            text.contains("\"name\":\"engine.stream_test_gauge\""),
            "{text}"
        );
        FRAME_INDEX.store(saved_frame_index, Ordering::Relaxed);
        writer::reset_environment_capture_for_test();
    }

    /// The direct line sink emits the same preamble and selected records as
    /// the stream sink, without a writer thread.
    #[test]
    fn direct_sink_emits_preamble_and_selected_frame_lines() {
        static DIRECT_FRAME: Metric = Metric::histogram("engine.capture_direct_frame_ms")
            .unit(Unit::Milliseconds)
            .channel(Channel::FRAME_TIME)
            .description("Direct sink frame time");
        static DIRECT_ENTITY: Metric = Metric::gauge("engine.capture_direct_entities")
            .unit(Unit::Count)
            .channel(Channel::ENTITY_COUNT);
        let _recording_guard = begin_capture_recording_test();
        #[cfg(feature = "profiling")]
        let _recorder_guard = crate::profiling::recorder::test_lock();
        writer::reset_direct_sink_for_test();
        DIRECT_SINK_LINES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        let saved_frame_index = FRAME_INDEX.load(Ordering::Relaxed);

        assert!(install_direct_sink(
            ChannelSelection::from_names(["frame_time"]),
            collect_direct_sink_line
        ));
        assert!(
            is_capture_recording_active(),
            "direct sink starts recording"
        );
        DIRECT_FRAME.record(1.5);
        DIRECT_ENTITY.set(12.0);
        finish_frame();

        writer::reset_direct_sink_for_test();
        FRAME_INDEX.store(saved_frame_index, Ordering::Relaxed);
        end_capture_recording_test();
        let lines: Vec<String> = DIRECT_SINK_LINES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let records: Vec<serde_json::Value> = lines
            .iter()
            .map(|line| serde_json::from_str(line).expect("direct sink line is JSON"))
            .collect();

        let header = records
            .iter()
            .find(|record| record["kind"] == "header")
            .expect("direct sink emits a header");
        assert_eq!(header["format"], "pill-capture");
        assert_eq!(header["version"], 3);
        assert_eq!(header["source"], "stream");
        let channel_names: Vec<&str> = records
            .iter()
            .filter(|record| record["kind"] == "channel")
            .filter_map(|record| record["name"].as_str())
            .collect();
        assert!(!channel_names.is_empty());
        assert!(channel_names.iter().all(|name| *name == "frame_time"));
        assert!(
            records.iter().any(|record| {
                record["kind"] == "metric" && record["name"] == "engine.capture_direct_frame_ms"
            }),
            "{lines:#?}"
        );
        assert!(records.iter().all(|record| {
            record["kind"] != "metric" || record["name"] != "engine.capture_direct_entities"
        }));
        let frame = records
            .iter()
            .find(|record| record["kind"] == "frame")
            .expect("direct sink emits a frame");
        let values = frame["values"]
            .as_array()
            .expect("frame values are an array");
        assert_eq!(values.len(), 1);
        assert_eq!(
            values[0][0].as_u64(),
            Some(DIRECT_FRAME.definition().expect("metric definition").id as u64)
        );
    }

    /// A selected channel this build cannot gather is reported missing with its
    /// reason, as the native stream does.
    #[test]
    fn direct_sink_reports_a_missing_selected_channel() {
        let _recording_guard = begin_capture_recording_test();
        writer::reset_direct_sink_for_test();
        DIRECT_SINK_LINES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();

        assert!(install_direct_sink(
            ChannelSelection::from_names(["missing_direct_test_channel"]),
            collect_direct_sink_line
        ));

        writer::reset_direct_sink_for_test();
        end_capture_recording_test();
        let lines: Vec<String> = DIRECT_SINK_LINES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let records: Vec<serde_json::Value> = lines
            .iter()
            .map(|line| serde_json::from_str(line).expect("direct sink line is JSON"))
            .collect();
        let channel = records
            .iter()
            .find(|record| record["kind"] == "channel")
            .expect("direct sink reports the selected channel");
        assert_eq!(channel["name"], "missing_direct_test_channel");
        assert_eq!(channel["state"], "missing");
        assert_eq!(channel["reason"], "no metric declares this channel");
    }

    /// The direct line sink writes a scope batch as the version 3 record.
    #[test]
    fn direct_sink_emits_a_scope_batch() {
        let _recording_guard = begin_capture_recording_test();
        writer::reset_direct_sink_for_test();
        DIRECT_SINK_LINES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();

        assert!(install_direct_sink(
            ChannelSelection::from_names(["scopes"]),
            collect_direct_sink_line
        ));
        send_scope_batch(ScopeBatch {
            frame: 3,
            thread: 0,
            t0: 100,
            ids: vec![1],
            nodes: vec![2],
            parents: vec![0],
            begins: vec![0],
            ends: vec![50],
            texts: Vec::new(),
        });
        writer::reset_direct_sink_for_test();
        end_capture_recording_test();
        let lines: Vec<String> = DIRECT_SINK_LINES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        assert!(
            lines.iter().any(|line| {
                line == "{\"kind\":\"scope_batch\",\"n\":3,\"th\":0,\"t0\":100,\"s\":[1],\"node\":[2],\"p\":[0],\"b\":[0],\"e\":[50]}"
            }),
            "{lines:#?}"
        );
    }

    static DIRECT_SINK_LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

    fn collect_direct_sink_line(line: &str) {
        DIRECT_SINK_LINES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(line.to_owned());
    }
}
