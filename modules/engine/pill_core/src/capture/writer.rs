//! The pill-capture version 3 producer, serializer and sinks.
//!
//! # Responsibilities
//!
//! - Own one writer thread that formats v3 JSON records and writes them to the
//!   export file, the live socket and an active trace file.
//! - Keep one process-wide producer that assembles each frame from the
//!   per-thread recording buffers, the scope summary and pending render graphs.
//! - Open `PILL_PROFILING_OUTPUT_FILE` and `PILL_PROFILING_STREAM_PORT` from
//!   the environment, parse `PILL_PROFILING_CHANNELS`, report channel states
//!   and warn once for a channel whose build feature is missing.
//! - Keep the active trace's selection, route its table/scope/frame records to
//!   the engine trace storage queue, and restore the scope level when a trace
//!   that switched scope recording on ends.
//! - Format scope, metric, table and frame lines on the writer thread, never on
//!   a scope-closing or frame thread.
//!
//! # Design
//!
//! The hot paths only send small structured commands through a bounded queue.
//! The writer thread owns every file handle and serializes every line. A slow
//! socket never blocks a frame: a full queue drops the newest command and
//! moves the dropped count. Trace storage receives structured [`TraceEvent`]s
//! synchronously from the producer so an engine frame can drain them at once;
//! the streamed trace file is written by the writer thread, and `end_trace`
//! waits for the writer's acknowledgement so the file is complete when the
//! trace ends.

// Standard library
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

// Current crate
use super::channel::{Channel, ChannelReport, ChannelSelection, ChannelState};
use super::metric::{metric_definition, metric_definitions, MetricDefinition, MetricType};
use super::recording::{self, FrameValue};
use crate::platform::Instant;
use crate::telemetry::telemetry_target;

// =============================================================================
// Constants and Types
// =============================================================================

/// The environment variable naming the unified capture export file.
pub const PROFILING_OUTPUT_FILE_VARIABLE: &str = "PILL_PROFILING_OUTPUT_FILE";

/// The environment variable naming the comma-separated capture channels.
pub const PROFILING_CHANNELS_VARIABLE: &str = "PILL_PROFILING_CHANNELS";

/// The default maximum number of frames a trace keeps in the engine storage.
pub const TRACE_DEFAULT_MAX_STORED_FRAMES: usize = 100_000;

/// How many commands may wait for the writer thread before new ones are dropped.
const WRITER_QUEUE_CAPACITY: usize = 8192;

/// A call-site record for the scope timeline table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallSiteData {
    /// The interned call-site id.
    pub id: u32,
    /// The scope name at the call site.
    pub name: String,
    /// The function name.
    pub function: String,
    /// The source file.
    pub file: String,
    /// The line number.
    pub line: u32,
    /// The scope lane (`coarse` or `fine`).
    pub lane: String,
}

/// One thread's table record for the scope timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadData {
    /// The thread id used by scope records.
    pub id: u32,
    /// The thread name.
    pub name: String,
    /// Whether this thread runs the frame.
    pub frame_thread: bool,
}

/// One recorded scope, as the producer holds it until its batch is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeData {
    /// The scope id.
    pub scope: u64,
    /// The scope node id.
    pub node: u32,
    /// The parent scope id, or `0`.
    pub parent: u64,
    /// The thread id.
    pub thread: u32,
    /// Begin time in nanoseconds on the capture clock.
    pub begin_ns: u64,
    /// End time in nanoseconds on the capture clock.
    pub end_ns: u64,
    /// The scope's detail text, when one was set.
    pub text: Option<String>,
}

/// One scope batch: every scope one thread finished in one frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeBatch {
    /// The frame number the batch belongs to.
    pub frame: u64,
    /// The thread that recorded the scopes.
    pub thread: u32,
    /// The time every begin and end offset is relative to, in nanoseconds.
    pub t0: u64,
    /// The scope ids (`s`).
    pub ids: Vec<u64>,
    /// The scope node ids (`node`).
    pub nodes: Vec<u32>,
    /// The parent scope ids, or `0` (`p`).
    pub parents: Vec<u64>,
    /// Begin times relative to `t0`, in nanoseconds (`b`).
    pub begins: Vec<u64>,
    /// End times relative to `t0`, in nanoseconds (`e`).
    pub ends: Vec<u64>,
    /// Sparse detail text column: `(scope index, text)` (`text`).
    pub texts: Vec<(u32, String)>,
}

/// One scope node's totals in one frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScopeTotalsRow {
    /// The scope node id.
    pub node: u32,
    /// Inclusive time in milliseconds.
    pub inclusive_ms: f64,
    /// Self time in milliseconds.
    pub self_ms: f64,
    /// Number of calls.
    pub calls: u64,
}

/// One render graph document emitted for a frame and surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderGraphData {
    /// The frame the record belongs to when it differs from the frame it is
    /// attached to; `None` uses the frame the record is flushed with.
    pub frame: Option<u64>,
    /// The renderer surface id.
    pub surface: u32,
    /// The renderer's JSON graph document.
    pub graph_json: String,
}

/// One frame built by the capture producer.
#[derive(Debug, Clone, PartialEq)]
pub struct CapturedFrame {
    /// The frame number.
    pub frame: u64,
    /// The frame's end time on the capture clock.
    pub t_ns: u64,
    /// The frame's metric values.
    pub values: Vec<FrameValue>,
    /// The frame's scope-node totals.
    pub scope_totals: Vec<ScopeTotalsRow>,
    /// Values that arrived for earlier frames.
    pub late_values: BTreeMap<u64, Vec<FrameValue>>,
    /// Render graph documents for this frame.
    pub render_graphs: Vec<RenderGraphData>,
}

/// One structured v3 trace record kept in engine trace storage.
#[derive(Debug, Clone, PartialEq)]
pub enum TraceEvent {
    /// A requested channel's gathered/missing state.
    Channel(ChannelReport),
    /// One metric table entry.
    Metric(MetricDefinition),
    /// One call-site table entry.
    CallSite(CallSiteData),
    /// One thread table entry.
    Thread(ThreadData),
    /// One scope-node table entry.
    ScopeNode {
        /// The node id.
        node: u32,
        /// The parent node id.
        parent: u32,
        /// The call-site id.
        call_site: u32,
        /// The node's name when it differs from its call site's name.
        name: Option<String>,
        /// The node's explicit `0xRRGGBB` color, when one was set.
        color: Option<u32>,
    },
    /// One batch of finished scopes for one thread and frame.
    ScopeBatch(ScopeBatch),
    /// One captured frame with its late values and render graphs.
    Frame(CapturedFrame),
    /// A frame's dropped scope count, beside the running total.
    Dropped {
        /// The frame the drops belong to.
        frame: u64,
        /// Scopes dropped in this frame.
        count: u64,
        /// Total scopes dropped so far.
        total: u64,
    },
}

/// Where a trace streams while it runs.
#[derive(Debug)]
pub struct TraceStreamOptions {
    /// The file to create.
    pub path: PathBuf,
    /// Milliseconds between flushes (`0` flushes every written frame).
    pub flush_frequency_ms: u64,
    /// Write every Nth frame.
    pub frame_frequency: u32,
}

/// Configuration for starting an active capture trace.
#[derive(Debug, Clone)]
pub struct TraceStartConfiguration {
    /// The trace name.
    pub trace_name: String,
    /// Channels and metric-name patterns the trace asks for.
    pub selection: ChannelSelection,
}

// =============================================================================
// Clock and Shared State
// =============================================================================

static CLOCK_ORIGIN: OnceLock<Instant> = OnceLock::new();

/// Nanoseconds since the capture clock started.
pub fn now_ns() -> u64 {
    CLOCK_ORIGIN.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

struct ActiveTraceState {
    selection: ChannelSelection,
    has_stream: bool,
    owner_thread: std::thread::ThreadId,
    #[cfg(feature = "profiling")]
    previous_scope_level: Option<crate::profiling::recorder::RecordingLevel>,
}

static ENV_ACTIVE: OnceLock<Mutex<bool>> = OnceLock::new();
static ENV_SELECTION: OnceLock<Mutex<Option<ChannelSelection>>> = OnceLock::new();
#[cfg(feature = "profiling")]
static ENV_SCOPES_PREVIOUS_LEVEL: OnceLock<Mutex<Option<crate::profiling::level::ScopeLevel>>> =
    OnceLock::new();
static ACTIVE_TRACE: OnceLock<Mutex<Option<ActiveTraceState>>> = OnceLock::new();
static TRACE_EVENTS: OnceLock<Mutex<VecDeque<TraceEvent>>> = OnceLock::new();
static TRACE_METRIC_IDS: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();
static PENDING_RENDER_GRAPHS: OnceLock<Mutex<Vec<RenderGraphData>>> = OnceLock::new();
static CHANNEL_STATES: OnceLock<Mutex<HashMap<String, ChannelState>>> = OnceLock::new();
/// One frame's scope drop count waiting to reach the sinks.
#[derive(Debug, Clone, Copy)]
struct DropRecord {
    frame: u64,
    count: u64,
    total: u64,
}

static SCOPE_DROPS: AtomicU64 = AtomicU64::new(0);
static PENDING_DROPS: OnceLock<Mutex<Vec<DropRecord>>> = OnceLock::new();

fn pending_drops() -> &'static Mutex<Vec<DropRecord>> {
    PENDING_DROPS.get_or_init(|| Mutex::new(Vec::new()))
}
static FRAME_WINDOW_ENABLED: AtomicBool = AtomicBool::new(false);
static FRAME_WINDOW: OnceLock<Mutex<Vec<CapturedFrame>>> = OnceLock::new();
static DIRECT_SINK: OnceLock<Mutex<Option<DirectSink>>> = OnceLock::new();
static DIRECT_SINK_ACTIVE: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "profiling")]
static DIRECT_SCOPES_PREVIOUS_LEVEL: OnceLock<Mutex<Option<crate::profiling::level::ScopeLevel>>> =
    OnceLock::new();

/// An in-process sink that receives the serialized capture lines directly.
///
/// Unlike the environment and trace sinks it needs no writer thread, so a
/// browser frontend can send the lines through its WebSocket while the frame
/// callback is still on the browser's one thread.
struct DirectSink {
    selection: ChannelSelection,
    callback: fn(&str),
    tables: SinkTables,
}

fn direct_sink_slot() -> MutexGuard<'static, Option<DirectSink>> {
    DIRECT_SINK
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn frame_window() -> MutexGuard<'static, Vec<CapturedFrame>> {
    FRAME_WINDOW
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn env_active_flag() -> MutexGuard<'static, bool> {
    ENV_ACTIVE
        .get_or_init(|| Mutex::new(false))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn env_selection_slot() -> MutexGuard<'static, Option<ChannelSelection>> {
    ENV_SELECTION
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn active_trace_slot() -> MutexGuard<'static, Option<ActiveTraceState>> {
    ACTIVE_TRACE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn trace_events_queue() -> MutexGuard<'static, VecDeque<TraceEvent>> {
    TRACE_EVENTS
        .get_or_init(|| Mutex::new(VecDeque::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn trace_metric_ids() -> MutexGuard<'static, HashSet<u32>> {
    TRACE_METRIC_IDS
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn pending_render_graphs() -> MutexGuard<'static, Vec<RenderGraphData>> {
    PENDING_RENDER_GRAPHS
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn channel_states() -> MutexGuard<'static, HashMap<String, ChannelState>> {
    CHANNEL_STATES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Whether any environment capture sink is open.
pub fn environment_active() -> bool {
    *env_active_flag()
}

/// Whether a trace is currently gathering.
pub fn is_trace_active() -> bool {
    active_trace_slot().is_some()
}

/// Whether a direct in-process line sink is installed.
pub fn direct_sink_active() -> bool {
    DIRECT_SINK_ACTIVE.load(Ordering::Relaxed)
}

/// Whether an environment sink, a trace or a direct line sink is open.
pub fn any_sink_active() -> bool {
    environment_active() || is_trace_active() || direct_sink_active()
}

/// Whether the capture frame window is recording.
pub fn frame_window_enabled() -> bool {
    FRAME_WINDOW_ENABLED.load(Ordering::Relaxed)
}

/// Turns the capture frame window on or off.
///
/// While the window is on, capture recording stays active even with no open
/// sink, and every finished frame is kept for [`take_frame_window_frames`].
/// Turning it off discards the window in progress.
pub fn set_frame_window_enabled(enabled: bool) {
    FRAME_WINDOW_ENABLED.store(enabled, Ordering::Relaxed);
    if !enabled {
        frame_window().clear();
    }
    refresh_record_activity();
}

/// Takes the frames recorded since the last call and starts an empty window.
pub fn take_frame_window_frames() -> Vec<CapturedFrame> {
    std::mem::take(&mut *frame_window())
}

/// Whether the active trace, environment output or direct sink selects `channel_name`.
pub fn any_sink_selects_channel(channel_name: &str) -> bool {
    if environment_active()
        && env_selection_slot()
            .as_ref()
            .is_some_and(|selection| selection.selects_channel(channel_name))
    {
        return true;
    }
    if direct_sink_active()
        && direct_sink_slot()
            .as_ref()
            .is_some_and(|sink| sink.selection.selects_channel(channel_name))
    {
        return true;
    }
    active_trace_slot()
        .as_ref()
        .is_some_and(|trace| trace.selection.selects_channel(channel_name))
}

/// Whether any open sink selects either render graph channel.
pub fn any_sink_selects_render_graph() -> bool {
    any_sink_selects_channel(Channel::GPU_RENDER_GRAPH.as_str())
        || any_sink_selects_channel(Channel::GPU_RENDER_GRAPH_DETAIL.as_str())
}

/// Whether a channel was named explicitly by an active sink; only an explicit
/// name switches its source on.
pub fn explicitly_requests_channel(channel_name: &str) -> bool {
    if environment_active()
        && env_selection_slot().as_ref().is_some_and(|selection| {
            selection.is_explicit() && selection.selects_channel(channel_name)
        })
    {
        return true;
    }
    if direct_sink_active()
        && direct_sink_slot().as_ref().is_some_and(|sink| {
            sink.selection.is_explicit() && sink.selection.selects_channel(channel_name)
        })
    {
        return true;
    }
    active_trace_slot().as_ref().is_some_and(|trace| {
        trace.selection.is_explicit() && trace.selection.selects_channel(channel_name)
    })
}

/// Whether any open sink wants the scopes channel.
pub fn wants_scopes() -> bool {
    any_sink_selects_channel(Channel::SCOPES.as_str())
}

fn refresh_record_activity() {
    recording::set_capture_recording_active(any_sink_active() || frame_window_enabled());
}

// =============================================================================
// Channel Reports
// =============================================================================

/// Returns one channel's current gathered or missing state.
pub fn channel_report(channel_name: &str) -> ChannelReport {
    let state = if let Some(state) = channel_states().get(channel_name).cloned() {
        state
    } else if channel_name == Channel::SCOPES.as_str() {
        if cfg!(feature = "profiling") {
            ChannelState::Gathered
        } else {
            ChannelState::Missing {
                reason: "this build has no scope recording".to_owned(),
            }
        }
    } else if channel_name.starts_with("gpu_") {
        ChannelState::Missing {
            reason: "no renderer in this build".to_owned(),
        }
    } else if Channel::is_reserved(channel_name)
        || metric_definitions()
            .iter()
            .any(|definition| definition.channel.as_deref() == Some(channel_name))
    {
        ChannelState::Gathered
    } else {
        ChannelState::Missing {
            reason: "no metric declares this channel".to_owned(),
        }
    };
    ChannelReport {
        name: channel_name.into(),
        state,
    }
}

/// Marks a custom channel gathered when a metric declares it during a capture.
pub(crate) fn note_channel_declared(channel_name: Option<&str>) {
    let Some(channel_name) = channel_name else {
        return;
    };
    if any_sink_selects_channel(channel_name) {
        report_channel_state(channel_name, ChannelState::Gathered);
    }
}

/// Updates a channel's state and emits one channel record to open sinks and
/// the active trace storage.
pub fn report_channel_state(channel_name: &str, state: ChannelState) {
    if channel_states().get(channel_name) == Some(&state) {
        return;
    }
    channel_states().insert(channel_name.to_owned(), state.clone());
    let report = ChannelReport {
        name: channel_name.into(),
        state,
    };
    if active_trace_slot()
        .as_ref()
        .is_some_and(|trace| trace.selection.selects_channel(channel_name))
    {
        trace_events_queue().push_back(TraceEvent::Channel(report.clone()));
    }
    emit_direct_channel_state(&report);
    send_command(WriterCommand::ChannelState(report));
}

fn reports_for_selection(selection: &ChannelSelection) -> Vec<ChannelReport> {
    if !selection.is_explicit() {
        return Channel::ALL
            .iter()
            .map(|channel| channel_report(channel.as_str()))
            .collect();
    }
    let mut seen = HashSet::new();
    let mut reports = Vec::new();
    for selector in selection.selectors() {
        if selector.contains('*') || !seen.insert(selector.clone()) {
            continue;
        }
        reports.push(channel_report(selector));
    }
    reports
}

fn reports_summary(reports: &[ChannelReport]) -> String {
    reports
        .iter()
        .map(|report| match report.state.reason() {
            Some(reason) => format!("{}={}({reason})", report.name, report.state.as_str()),
            None => format!("{}={}", report.name, report.state.as_str()),
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn warn_missing_build_feature_channels(selection: &ChannelSelection) {
    if selection.is_explicit()
        && selection.selects_channel(Channel::SCOPES.as_str())
        && !cfg!(feature = "profiling")
    {
        crate::warn!(
            target: telemetry_target::ENGINE,
            channel = Channel::SCOPES.as_str(),
            feature = "profiling",
            "capture channel unavailable in this build; run continues without it"
        );
    }
}

// =============================================================================
// Direct Line Sink
// =============================================================================

/// Installs an in-process sink that receives serialized v3 capture lines.
///
/// The sink runs synchronously on the thread that finishes a frame or reports
/// a channel state; it needs no writer thread, so a browser frontend can send
/// the lines through its WebSocket. It shares the v3 serializer and selection
/// semantics with the environment and trace sinks. Installing while another
/// direct sink is active leaves that sink in place and returns `true`.
pub fn install_direct_sink(selection: ChannelSelection, callback: fn(&str)) -> bool {
    if direct_sink_active() {
        return true;
    }
    let reports = reports_for_selection(&selection);
    warn_missing_build_feature_channels(&selection);
    #[cfg(feature = "profiling")]
    if selection.is_explicit() && selection.selects_channel(Channel::SCOPES.as_str()) {
        let mut previous = DIRECT_SCOPES_PREVIOUS_LEVEL
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if previous.is_none() {
            *previous = Some(crate::profiling::recorder::recording_level());
            crate::profiling::recorder::set_recording_level(
                crate::profiling::recorder::RecordingLevel::Standard,
            );
        }
    }
    recording::reset_capture_session();
    {
        let mut slot = direct_sink_slot();
        *slot = Some(DirectSink {
            selection,
            callback,
            tables: SinkTables::default(),
        });
    }
    DIRECT_SINK_ACTIVE.store(true, Ordering::Relaxed);
    refresh_record_activity();
    callback(&header_line("stream", None));
    for report in &reports {
        callback(&channel_line(report));
    }
    true
}

fn direct_sink_emit(build: impl FnOnce(&mut DirectSink) -> Option<String>) {
    let (callback, line) = {
        let mut slot = direct_sink_slot();
        let Some(sink) = slot.as_mut() else {
            return;
        };
        let Some(line) = build(sink) else {
            return;
        };
        (sink.callback, line)
    };
    callback(&line);
}

fn emit_direct_frame(frame: &CapturedFrame) {
    let (callback, lines) = {
        let mut slot = direct_sink_slot();
        let Some(sink) = slot.as_mut() else {
            return;
        };
        let lines: Vec<String> = lines_for_frame(frame, &sink.selection, &mut sink.tables)
            .into_iter()
            .map(|line| line.line)
            .collect();
        (sink.callback, lines)
    };
    for line in &lines {
        callback(line);
    }
}

fn emit_direct_channel_state(report: &ChannelReport) {
    direct_sink_emit(|sink| {
        sink.selection
            .selects_channel(report.name.as_str())
            .then(|| channel_line(report))
    });
}

fn emit_direct_call_site(data: &CallSiteData) {
    direct_sink_emit(|sink| {
        if !sink.selection.selects_channel(Channel::SCOPES.as_str())
            || !sink.tables.call_site_ids.insert(data.id)
        {
            return None;
        }
        Some(call_site_line(data))
    });
}

fn emit_direct_thread(data: &ThreadData) {
    direct_sink_emit(|sink| {
        if !sink.selection.selects_channel(Channel::SCOPES.as_str())
            || !sink.tables.thread_ids.insert(data.id)
        {
            return None;
        }
        Some(thread_line(data))
    });
}

fn emit_direct_scope_node(
    node: u32,
    parent: u32,
    call_site: u32,
    name: Option<&str>,
    color: Option<u32>,
) {
    direct_sink_emit(|sink| {
        if !sink.selection.selects_channel(Channel::SCOPES.as_str())
            || !sink.tables.scope_node_ids.insert(node)
        {
            return None;
        }
        Some(scope_node_line(node, parent, call_site, name, color))
    });
}

fn emit_direct_scope_batch(batch: &ScopeBatch) {
    direct_sink_emit(|sink| {
        sink.selection
            .selects_channel(Channel::SCOPES.as_str())
            .then(|| scope_batch_line(batch))
    });
}

fn emit_direct_dropped(drop: &DropRecord) {
    direct_sink_emit(|sink| {
        sink.selection
            .selects_channel(Channel::SCOPES.as_str())
            .then(|| dropped_line(drop))
    });
}

/// Closes the direct line sink after a test that installed it.
#[cfg(test)]
pub(crate) fn reset_direct_sink_for_test() {
    direct_sink_slot().take();
    DIRECT_SINK_ACTIVE.store(false, Ordering::Relaxed);
    #[cfg(feature = "profiling")]
    {
        let mut previous = DIRECT_SCOPES_PREVIOUS_LEVEL
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(level) = previous.take() {
            crate::profiling::recorder::set_recording_level(level);
        }
    }
    refresh_record_activity();
}

// =============================================================================
// Recording Events from the Recorder and Scope Stream
// =============================================================================

/// Sends one call-site table event.
pub fn send_call_site(data: CallSiteData) {
    if !any_sink_active() {
        return;
    }
    if wants_scopes_trace() {
        trace_events_queue().push_back(TraceEvent::CallSite(data.clone()));
    }
    emit_direct_call_site(&data);
    send_command(WriterCommand::CallSite(data));
}

/// Sends one thread table event.
pub fn send_thread(data: ThreadData) {
    if !any_sink_active() {
        return;
    }
    if wants_scopes_trace() {
        trace_events_queue().push_back(TraceEvent::Thread(data.clone()));
    }
    emit_direct_thread(&data);
    send_command(WriterCommand::Thread(data));
}

/// Sends one scope-node table event.
pub fn send_scope_node(
    node: u32,
    parent: u32,
    call_site: u32,
    name: Option<&str>,
    color: Option<u32>,
) {
    if !any_sink_active() {
        return;
    }
    if wants_scopes_trace() {
        trace_events_queue().push_back(TraceEvent::ScopeNode {
            node,
            parent,
            call_site,
            name: name.map(str::to_owned),
            color,
        });
    }
    emit_direct_scope_node(node, parent, call_site, name, color);
    send_command(WriterCommand::ScopeNode {
        node,
        parent,
        call_site,
        name: name.map(str::to_owned),
        color,
    });
}

/// Sends one scope batch and returns how many of its scopes the writer queue
/// could not accept.
pub fn send_scope_batch(batch: ScopeBatch) -> u64 {
    if !any_sink_active() || !wants_scopes() {
        return 0;
    }
    let scope_count = batch.ids.len() as u64;
    emit_direct_scope_batch(&batch);
    if wants_scopes_trace() {
        trace_events_queue().push_back(TraceEvent::ScopeBatch(batch.clone()));
    }
    if (environment_active() || is_trace_active())
        && !send_command(WriterCommand::ScopeBatch(batch))
    {
        return scope_count;
    }
    0
}

/// Adds one frame's drops to the running total and sends every pending drop
/// record the sinks will accept, keeping any record a full queue refused.
fn record_frame_drops(frame: u64, count: u64) {
    if count > 0 {
        let total = SCOPE_DROPS.fetch_add(count, Ordering::Relaxed) + count;
        pending_drops()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(DropRecord {
                frame,
                count,
                total,
            });
    }
    flush_pending_drops();
}

fn flush_pending_drops() {
    let drops: Vec<DropRecord> = {
        let mut pending = pending_drops()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::take(&mut *pending)
    };
    let mut unsent = Vec::new();
    for drop in drops {
        if !send_dropped_record(drop) {
            unsent.push(drop);
        }
    }
    if !unsent.is_empty() {
        let mut pending = pending_drops()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        unsent.append(&mut pending);
        *pending = unsent;
    }
}

fn send_dropped_record(drop: DropRecord) -> bool {
    if (environment_active() || is_trace_active())
        && !send_command(WriterCommand::Dropped {
            frame: drop.frame,
            count: drop.count,
            total: drop.total,
        })
    {
        return false;
    }
    if wants_scopes_trace() {
        trace_events_queue().push_back(TraceEvent::Dropped {
            frame: drop.frame,
            count: drop.count,
            total: drop.total,
        });
    }
    emit_direct_dropped(&drop);
    true
}

fn wants_scopes_trace() -> bool {
    active_trace_slot()
        .as_ref()
        .is_some_and(|trace| trace.selection.selects_channel(Channel::SCOPES.as_str()))
}

/// Stores a render graph document for the current frame.
pub fn attach_render_graph(surface: u32, graph_json: String) {
    attach_render_graph_at(None, surface, graph_json);
}

/// Stores a render graph document for `frame`, or the current frame when
/// `frame` is `None`.
pub fn attach_render_graph_at(frame: Option<u64>, surface: u32, graph_json: String) {
    if !any_sink_selects_render_graph() {
        return;
    }
    pending_render_graphs().push(RenderGraphData {
        frame,
        surface,
        graph_json,
    });
}

// =============================================================================
// Frame Producer
// =============================================================================

/// Finishes the current frame: drains values, scope summary and render graphs
/// into one [`CapturedFrame`], routes it to the sinks and advances the frame.
pub fn finish_frame() {
    let frame_number = super::frame_index();
    let window_active = frame_window_enabled();
    if !any_sink_active() && !window_active {
        super::advance_frame();
        return;
    }
    let trace_is_owned_here = active_trace_owned_by_current_thread();
    if is_trace_active()
        && !environment_active()
        && !direct_sink_active()
        && !window_active
        && !trace_is_owned_here
    {
        #[cfg(feature = "profiling")]
        let _ = crate::profiling::scope_export::take_scope_batches();
        super::advance_frame();
        return;
    }
    let t_ns = now_ns();
    let frame_values = recording::take_frame_values();
    #[allow(unused_mut)]
    let mut scope_totals = Vec::new();
    #[allow(unused_mut)]
    let mut dropped_scopes = 0u64;
    #[cfg(feature = "profiling")]
    if let Some(summary) = crate::profiling::recorder::took_frame() {
        dropped_scopes = summary.dropped_scopes;
        scope_totals.reserve(summary.nodes.len());
        for node in summary.nodes {
            scope_totals.push(ScopeTotalsRow {
                node: node.node,
                inclusive_ms: node.inclusive_ns as f64 / 1_000_000.0,
                self_ms: node.self_ns as f64 / 1_000_000.0,
                calls: node.calls,
            });
        }
    }
    let render_graphs = std::mem::take(&mut *pending_render_graphs());
    let frame = CapturedFrame {
        frame: frame_number,
        t_ns,
        values: frame_values.values,
        scope_totals,
        late_values: frame_values.late_values,
        render_graphs,
    };

    if window_active {
        frame_window().push(frame.clone());
    }
    #[cfg(feature = "profiling")]
    for batch in crate::profiling::scope_export::take_scope_batches() {
        dropped_scopes += send_scope_batch(batch);
    }
    record_frame_drops(frame_number, dropped_scopes);
    if environment_active() || (active_trace_has_stream() && trace_is_owned_here) {
        send_command(WriterCommand::Frame(frame.clone()));
    }
    if trace_is_owned_here {
        if let Some(selection) = active_trace_selection() {
            let filtered = filter_frame_for_selection(&selection, frame.clone());
            emit_trace_metrics_for_frame(&filtered);
            trace_events_queue().push_back(TraceEvent::Frame(filtered));
        }
    }
    emit_direct_frame(&frame);
    super::advance_frame();
}

fn active_trace_selection() -> Option<ChannelSelection> {
    active_trace_slot()
        .as_ref()
        .map(|trace| trace.selection.clone())
}

fn active_trace_has_stream() -> bool {
    active_trace_slot()
        .as_ref()
        .is_some_and(|trace| trace.has_stream)
}

fn active_trace_owned_by_current_thread() -> bool {
    active_trace_slot()
        .as_ref()
        .is_some_and(|trace| trace.owner_thread == std::thread::current().id())
}

fn filter_frame_for_selection(
    selection: &ChannelSelection,
    mut frame: CapturedFrame,
) -> CapturedFrame {
    frame
        .values
        .retain(|value| value_selected(selection, value));
    frame.late_values.retain(|_, values| {
        values.retain(|value| value_selected(selection, value));
        !values.is_empty()
    });
    if !selection.selects_channel(Channel::SCOPES.as_str()) {
        frame.scope_totals.clear();
    }
    if !selection.selects_render_graph() {
        frame.render_graphs.clear();
    }
    frame
}

fn value_selected(selection: &ChannelSelection, value: &FrameValue) -> bool {
    match metric_definition(value.metric_id) {
        Some(definition) => {
            selection.selects_metric(&definition.name, definition.channel.as_deref())
        }
        None => !selection.is_explicit(),
    }
}

fn emit_trace_metrics_for_frame(frame: &CapturedFrame) {
    let mut ids: Vec<u32> = frame.values.iter().map(|value| value.metric_id).collect();
    for values in frame.late_values.values() {
        ids.extend(values.iter().map(|value| value.metric_id));
    }
    ids.sort_unstable();
    ids.dedup();
    let mut emitted = trace_metric_ids();
    for id in ids {
        if !emitted.insert(id) {
            continue;
        }
        if let Some(definition) = metric_definition(id) {
            trace_events_queue().push_back(TraceEvent::Metric(definition));
        }
    }
}

/// Drains the structured trace records produced since the last call.
pub fn take_trace_events() -> Vec<TraceEvent> {
    trace_events_queue().drain(..).collect()
}

// =============================================================================
// Trace Start and End
// =============================================================================

/// Starts an active trace and optionally opens its stream file.
///
/// # Errors
///
/// Returns the I/O error when the stream file cannot be created.
pub fn start_trace(
    configuration: &TraceStartConfiguration,
    stream: Option<TraceStreamOptions>,
) -> std::io::Result<()> {
    // Step 1: Create the stream file before taking the active trace slot.
    let stream_file = match stream {
        Some(options) => {
            if let Some(parent) = options.path.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            let file = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&options.path)?;
            Some((file, options))
        }
        None => None,
    };

    // Step 2: End any trace that was running before replacing it.
    if active_trace_slot().is_some() {
        end_trace(0, 0.0);
    }

    // Step 3: Switch scope recording on for an explicit scopes request and
    // remember the previous scope level for the trace's end.
    #[cfg(feature = "profiling")]
    let previous_scope_level = if configuration.selection.is_explicit()
        && configuration
            .selection
            .selects_channel(Channel::SCOPES.as_str())
    {
        let previous = crate::profiling::recorder::recording_level();
        if previous != crate::profiling::recorder::RecordingLevel::Standard
            && previous != crate::profiling::recorder::RecordingLevel::Detailed
        {
            crate::profiling::recorder::set_recording_level(
                crate::profiling::recorder::RecordingLevel::Standard,
            );
        }
        Some(previous)
    } else {
        None
    };

    // Step 4: Build channel reports and seed storage before the first frame.
    let reports = reports_for_selection(&configuration.selection);
    let summary = reports_summary(&reports);
    recording::reset_capture_session();
    {
        let mut events = trace_events_queue();
        events.clear();
        trace_metric_ids().clear();
        for report in &reports {
            events.push_back(TraceEvent::Channel(report.clone()));
        }
    }
    *active_trace_slot() = Some(ActiveTraceState {
        selection: configuration.selection.clone(),
        has_stream: stream_file.is_some(),
        owner_thread: std::thread::current().id(),
        #[cfg(feature = "profiling")]
        previous_scope_level,
    });
    refresh_record_activity();

    // Step 5: Hand the stream file and channel records to the writer thread.
    ensure_writer();
    let writer_stream = stream_file.map(|(file, options)| TraceFileCommand {
        file,
        path: options.path,
        flush_frequency_ms: options.flush_frequency_ms,
        frame_frequency: options.frame_frequency.max(1),
    });
    send_command(WriterCommand::StartTrace {
        trace_name: configuration.trace_name.clone(),
        selection: configuration.selection.clone(),
        stream: writer_stream,
        reports,
    });
    crate::info!(
        target: telemetry_target::ENGINE,
        trace = %configuration.trace_name,
        channels = %summary,
        "[engine] profiling trace started"
    );
    Ok(())
}

/// Ends the active trace, writes its end line and restores its scope level.
pub fn end_trace(frames_gathered: u64, duration_ms: f64) {
    let Some(mut active) = active_trace_slot().take() else {
        return;
    };
    #[cfg(feature = "profiling")]
    if let Some(previous) = active.previous_scope_level.take() {
        crate::profiling::recorder::set_recording_level(previous);
    }
    let _ = &mut active;
    let (ack_sender, ack_receiver) = sync_channel(1);
    send_command(WriterCommand::EndTrace {
        frames: frames_gathered,
        duration_ms,
        ack: ack_sender,
    });
    let _ = ack_receiver.recv_timeout(Duration::from_secs(2));
    refresh_record_activity();
}

/// Waits until the writer has flushed all commands queued before this call.
pub fn flush_capture() {
    if WRITER.get().is_none() {
        return;
    }
    let (ack_sender, ack_receiver) = sync_channel(1);
    send_command(WriterCommand::Flush(ack_sender));
    let _ = ack_receiver.recv_timeout(Duration::from_secs(2));
}

// =============================================================================
// Environment Installation
// =============================================================================

/// Installs the environment capture sinks named by `PILL_PROFILING_OUTPUT_FILE`,
/// `PILL_PROFILING_STREAM_PORT` and `PILL_PROFILING_CHANNELS`.
///
/// Returns whether any sink is active.
pub fn install_from_environment() -> bool {
    if environment_active() {
        return true;
    }
    let export_path = std::env::var(PROFILING_OUTPUT_FILE_VARIABLE)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let stream_port = std::env::var(crate::capture::PROFILING_STREAM_PORT_VARIABLE)
        .ok()
        .and_then(|value| value.trim().parse::<u16>().ok())
        .filter(|port| *port != 0);
    if export_path.is_none() && stream_port.is_none() {
        return false;
    }
    let selection = std::env::var(PROFILING_CHANNELS_VARIABLE)
        .ok()
        .map(|value| ChannelSelection::from_names(value.split(',')))
        .filter(|selection| !selection.selectors().is_empty())
        .unwrap_or_else(ChannelSelection::all);
    install_environment_capture(export_path, stream_port, selection)
}

/// Opens explicit environment sinks for the given path/port and selection.
pub(crate) fn install_environment_capture(
    export_path: Option<PathBuf>,
    stream_port: Option<u16>,
    selection: ChannelSelection,
) -> bool {
    // Step 1: Install the socket first when a port was named.
    let stream_active = stream_port
        .map(crate::capture::install_stream)
        .unwrap_or(false);

    // Step 2: Create the export file and write its header and channel records.
    let reports = reports_for_selection(&selection);
    let export_file = match export_path.as_deref() {
        Some(path) => match open_export_file(path) {
            Ok(mut file) => {
                let header = header_line("export", None);
                let mut failed = write_sync_line(&mut file, &header).is_err();
                for report in &reports {
                    if write_sync_line(&mut file, &channel_line(report)).is_err() {
                        failed = true;
                        break;
                    }
                }
                let _ = file.flush();
                if failed {
                    crate::warn!(
                        target: telemetry_target::ENGINE,
                        path = %path.display(),
                        "capture export cannot write"
                    );
                    None
                } else {
                    Some((file, path.to_path_buf()))
                }
            }
            Err(error) => {
                crate::warn!(
                    target: telemetry_target::ENGINE,
                    path = %path.display(),
                    %error,
                    "capture export cannot start"
                );
                None
            }
        },
        None => None,
    };
    if export_file.is_none() && !stream_active {
        return false;
    }

    // Step 3: Seed the socket preamble with the stream header and channel records.
    if stream_active {
        crate::capture::preamble(&header_line("stream", None));
        for report in &reports {
            crate::capture::preamble(&channel_line(report));
        }
    }
    warn_missing_build_feature_channels(&selection);

    // Step 4: Switch scope recording on for an explicit scopes request from the
    // environment.
    if selection.is_explicit() && selection.selects_channel(Channel::SCOPES.as_str()) {
        #[cfg(feature = "profiling")]
        {
            let mut previous = ENV_SCOPES_PREVIOUS_LEVEL
                .get_or_init(|| Mutex::new(None))
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if previous.is_none() {
                *previous = Some(crate::profiling::recorder::recording_level());
                crate::profiling::recorder::set_recording_level(
                    crate::profiling::recorder::RecordingLevel::Standard,
                );
            }
        }
    }

    // Step 5: Store the environment selection and start the writer.
    *env_selection_slot() = Some(selection.clone());
    *env_active_flag() = true;
    recording::reset_capture_session();
    refresh_record_activity();
    ensure_writer();
    send_command(WriterCommand::ConfigureEnvironment {
        selection,
        export: export_file,
        stream_active,
    });
    if export_path.is_some() {
        // The clock starts on its first read, so the line below marks its zero
        // in the log and a reader can place log lines among the frames.
        now_ns();
        crate::info!(
            target: telemetry_target::ENGINE,
            path = %export_path.as_deref().unwrap_or(Path::new("")).display(),
            channels = %reports_summary(&reports),
            "capture export started"
        );
    }
    true
}

/// Closes the environment sinks after a test that installed them explicitly.
#[cfg(test)]
pub(crate) fn reset_environment_capture_for_test() {
    flush_capture();
    send_command(WriterCommand::ConfigureEnvironment {
        selection: ChannelSelection::all(),
        export: None,
        stream_active: false,
    });
    *env_active_flag() = false;
    *env_selection_slot() = None;
    #[cfg(feature = "profiling")]
    {
        let mut previous = ENV_SCOPES_PREVIOUS_LEVEL
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(level) = previous.take() {
            crate::profiling::recorder::set_recording_level(level);
        }
    }
    recording::set_capture_recording_active(is_trace_active());
}

fn open_export_file(path: &Path) -> std::io::Result<File> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
}

fn write_sync_line(file: &mut File, line: &str) -> std::io::Result<()> {
    writeln!(file, "{line}")
}

// =============================================================================
// Writer Thread
// =============================================================================

struct WriterHandle {
    sender: SyncSender<WriterCommand>,
}

static WRITER: OnceLock<WriterHandle> = OnceLock::new();

#[cfg(test)]
static WRITER_PAUSED: AtomicBool = AtomicBool::new(false);

enum WriterCommand {
    ConfigureEnvironment {
        selection: ChannelSelection,
        export: Option<(File, PathBuf)>,
        stream_active: bool,
    },
    StartTrace {
        trace_name: String,
        selection: ChannelSelection,
        stream: Option<TraceFileCommand>,
        reports: Vec<ChannelReport>,
    },
    EndTrace {
        frames: u64,
        duration_ms: f64,
        ack: SyncSender<()>,
    },
    ChannelState(ChannelReport),
    CallSite(CallSiteData),
    Thread(ThreadData),
    ScopeNode {
        node: u32,
        parent: u32,
        call_site: u32,
        name: Option<String>,
        color: Option<u32>,
    },
    ScopeBatch(ScopeBatch),
    Frame(CapturedFrame),
    Dropped {
        frame: u64,
        count: u64,
        total: u64,
    },
    Flush(SyncSender<()>),
}

struct TraceFileCommand {
    file: File,
    path: PathBuf,
    flush_frequency_ms: u64,
    frame_frequency: u32,
}

#[derive(Default)]
struct SinkTables {
    metric_ids: HashSet<u32>,
    call_site_ids: HashSet<u32>,
    thread_ids: HashSet<u32>,
    scope_node_ids: HashSet<u32>,
}

struct FileSink {
    file: File,
    path: PathBuf,
    selection: ChannelSelection,
    tables: SinkTables,
    failed: bool,
}

struct TraceFileSink {
    file: File,
    path: PathBuf,
    selection: ChannelSelection,
    tables: SinkTables,
    flush_frequency_ms: u64,
    frame_frequency: u32,
    frames_received: u64,
    first_t_ns: Option<u64>,
    last_flush_t_ns: u64,
    failed: bool,
}

struct WriterState {
    env_selection: Option<ChannelSelection>,
    export: Option<FileSink>,
    stream_active: bool,
    stream_tables: SinkTables,
    trace: Option<TraceFileSink>,
}

fn ensure_writer() {
    WRITER.get_or_init(|| {
        let (sender, receiver) = sync_channel(WRITER_QUEUE_CAPACITY);
        let spawn = std::thread::Builder::new()
            .name("pill-capture-writer".to_owned())
            .spawn(move || run_writer(receiver));
        if let Err(error) = spawn {
            crate::warn!(
                target: telemetry_target::ENGINE,
                %error,
                "capture writer thread cannot start"
            );
        }
        WriterHandle { sender }
    });
}

fn send_command(command: WriterCommand) -> bool {
    let Some(handle) = WRITER.get() else {
        return false;
    };
    match handle.sender.try_send(command) {
        Ok(()) => true,
        Err(std::sync::mpsc::TrySendError::Full(_)) => false,
        Err(std::sync::mpsc::TrySendError::Disconnected(_)) => false,
    }
}

fn run_writer(receiver: Receiver<WriterCommand>) {
    let mut state = WriterState {
        env_selection: None,
        export: None,
        stream_active: false,
        stream_tables: SinkTables::default(),
        trace: None,
    };
    while let Ok(command) = receiver.recv() {
        #[cfg(test)]
        while WRITER_PAUSED.load(Ordering::Relaxed) {
            std::thread::yield_now();
        }
        match command {
            WriterCommand::ConfigureEnvironment {
                selection,
                export,
                stream_active,
            } => {
                state.env_selection = Some(selection);
                state.stream_active = stream_active;
                state.export = export.map(|(file, path)| FileSink {
                    file,
                    path,
                    selection: state
                        .env_selection
                        .clone()
                        .unwrap_or_else(ChannelSelection::all),
                    tables: SinkTables::default(),
                    failed: false,
                });
            }
            WriterCommand::StartTrace {
                trace_name,
                selection,
                stream,
                reports,
            } => {
                if let Some(mut previous) = state.trace.take() {
                    let _ = previous.file.flush();
                }
                if let Some(stream) = stream {
                    let mut trace = TraceFileSink {
                        file: stream.file,
                        path: stream.path,
                        selection: selection.clone(),
                        tables: SinkTables::default(),
                        flush_frequency_ms: stream.flush_frequency_ms,
                        frame_frequency: stream.frame_frequency.max(1),
                        frames_received: 0,
                        first_t_ns: None,
                        last_flush_t_ns: 0,
                        failed: false,
                    };
                    write_trace_line(&mut trace, &header_line("trace", Some(&trace_name)));
                    for report in &reports {
                        write_trace_line(&mut trace, &channel_line(report));
                    }
                    let _ = trace.file.flush();
                    state.trace = Some(trace);
                }
            }
            WriterCommand::EndTrace {
                frames,
                duration_ms,
                ack,
            } => {
                if let Some(mut trace) = state.trace.take() {
                    let line = format!(
                        "{{\"kind\":\"end\",\"frames\":{frames},\"duration_ms\":{}}}",
                        json_number(duration_ms)
                    );
                    write_trace_line(&mut trace, &line);
                    let _ = trace.file.flush();
                }
                let _ = ack.send(());
            }
            WriterCommand::ChannelState(report) => {
                let line = channel_line(&report);
                state.write_channel_state_line(&report, &line);
            }
            WriterCommand::CallSite(data) => {
                let line = call_site_line(&data);
                state.write_scope_table(TableKind::CallSite, data.id, &line);
            }
            WriterCommand::Thread(data) => {
                let line = thread_line(&data);
                state.write_scope_table(TableKind::Thread, data.id, &line);
            }
            WriterCommand::ScopeNode {
                node,
                parent,
                call_site,
                name,
                color,
            } => {
                let line = scope_node_line(node, parent, call_site, name.as_deref(), color);
                state.write_scope_table(TableKind::ScopeNode, node, &line);
            }
            WriterCommand::ScopeBatch(batch) => {
                let line = scope_batch_line(&batch);
                state.write_scope(&line);
            }
            WriterCommand::Frame(frame) => state.write_frame(&frame),
            WriterCommand::Dropped {
                frame,
                count,
                total,
            } => {
                let line = dropped_line(&DropRecord {
                    frame,
                    count,
                    total,
                });
                state.write_scope(&line);
            }
            WriterCommand::Flush(ack) => {
                if let Some(export) = state.export.as_mut() {
                    let _ = export.file.flush();
                }
                if let Some(trace) = state.trace.as_mut() {
                    let _ = trace.file.flush();
                }
                let _ = ack.send(());
            }
        }
    }
}

enum TableKind {
    CallSite,
    Thread,
    ScopeNode,
}

impl WriterState {
    fn write_channel_state_line(&mut self, report: &ChannelReport, line: &str) {
        let channel_name = report.name.as_str();
        if let Some(export) = self.export.as_mut() {
            if export.selection.selects_channel(channel_name) {
                write_file_line(export, line);
            }
        }
        if self.stream_active
            && self
                .env_selection
                .as_ref()
                .is_some_and(|selection| selection.selects_channel(channel_name))
        {
            crate::capture::preamble(line);
            crate::capture::forward(line);
        }
        if let Some(trace) = self.trace.as_mut() {
            if trace.selection.selects_channel(channel_name) {
                write_trace_line(trace, line);
            }
        }
    }

    fn write_scope_table(&mut self, kind: TableKind, id: u32, line: &str) {
        if let Some(export) = self.export.as_mut() {
            if export.selection.selects_channel(Channel::SCOPES.as_str()) {
                let seen = match kind {
                    TableKind::CallSite => &mut export.tables.call_site_ids,
                    TableKind::Thread => &mut export.tables.thread_ids,
                    TableKind::ScopeNode => &mut export.tables.scope_node_ids,
                };
                if seen.insert(id) {
                    write_file_line(export, line);
                }
            }
        }
        if self.stream_active
            && self
                .env_selection
                .as_ref()
                .is_some_and(|selection| selection.selects_channel(Channel::SCOPES.as_str()))
        {
            let seen = match kind {
                TableKind::CallSite => &mut self.stream_tables.call_site_ids,
                TableKind::Thread => &mut self.stream_tables.thread_ids,
                TableKind::ScopeNode => &mut self.stream_tables.scope_node_ids,
            };
            if seen.insert(id) {
                crate::capture::preamble(line);
                crate::capture::forward(line);
            }
        }
        if let Some(trace) = self.trace.as_mut() {
            if trace.selection.selects_channel(Channel::SCOPES.as_str()) {
                let seen = match kind {
                    TableKind::CallSite => &mut trace.tables.call_site_ids,
                    TableKind::Thread => &mut trace.tables.thread_ids,
                    TableKind::ScopeNode => &mut trace.tables.scope_node_ids,
                };
                if seen.insert(id) {
                    write_trace_line(trace, line);
                }
            }
        }
    }

    fn write_scope(&mut self, line: &str) {
        if let Some(export) = self.export.as_mut() {
            if export.selection.selects_channel(Channel::SCOPES.as_str()) {
                write_file_line(export, line);
            }
        }
        if self.stream_active
            && self
                .env_selection
                .as_ref()
                .is_some_and(|selection| selection.selects_channel(Channel::SCOPES.as_str()))
        {
            crate::capture::forward(line);
        }
        if let Some(trace) = self.trace.as_mut() {
            if trace.selection.selects_channel(Channel::SCOPES.as_str()) {
                write_trace_line(trace, line);
            }
        }
    }

    fn write_frame(&mut self, frame: &CapturedFrame) {
        if let Some(export) = self.export.as_mut() {
            let lines = lines_for_frame(frame, &export.selection, &mut export.tables);
            for line in lines {
                write_file_line(export, &line.line);
            }
        }
        if self.stream_active {
            if let Some(selection) = self.env_selection.clone() {
                let lines = lines_for_frame(frame, &selection, &mut self.stream_tables);
                for line in lines {
                    if line.is_table {
                        crate::capture::preamble(&line.line);
                    }
                    crate::capture::forward(&line.line);
                }
            }
        }
        if let Some(trace) = self.trace.as_mut() {
            let lines = lines_for_frame(frame, &trace.selection, &mut trace.tables);
            for line in lines {
                if line.is_table {
                    write_trace_line(trace, &line.line);
                } else if line.is_frame {
                    trace.frames_received += 1;
                    let takes_frame = (trace.frames_received - 1)
                        .is_multiple_of(u64::from(trace.frame_frequency.max(1)));
                    if takes_frame {
                        write_trace_line(trace, &line.line);
                    }
                } else {
                    write_trace_line(trace, &line.line);
                }
            }
            let elapsed_t_ns = trace
                .first_t_ns
                .get_or_insert(frame.t_ns)
                .abs_diff(frame.t_ns);
            let due = trace.flush_frequency_ms == 0
                || elapsed_t_ns.saturating_sub(trace.last_flush_t_ns)
                    >= trace.flush_frequency_ms.saturating_mul(1_000_000);
            if due {
                let _ = trace.file.flush();
                trace.last_flush_t_ns = elapsed_t_ns;
            }
        }
    }
}

struct SinkLine {
    line: String,
    is_table: bool,
    is_frame: bool,
}

fn lines_for_frame(
    frame: &CapturedFrame,
    selection: &ChannelSelection,
    tables: &mut SinkTables,
) -> Vec<SinkLine> {
    let mut lines = Vec::new();

    // Step 1: describe every selected metric this sink has not named yet.
    let mut metric_ids: Vec<u32> = frame.values.iter().map(|value| value.metric_id).collect();
    for values in frame.late_values.values() {
        metric_ids.extend(values.iter().map(|value| value.metric_id));
    }
    metric_ids.sort_unstable();
    metric_ids.dedup();
    for id in metric_ids {
        if !tables.metric_ids.insert(id) {
            continue;
        }
        let Some(definition) = metric_definition(id) else {
            continue;
        };
        if selection.selects_metric(&definition.name, definition.channel.as_deref()) {
            lines.push(SinkLine {
                line: metric_line(&definition),
                is_table: true,
                is_frame: false,
            });
        }
    }

    // Step 2: the frame record itself.
    let values = values_json(&frame.values, Some(selection));
    let scope_totals = if selection.selects_channel(Channel::SCOPES.as_str()) {
        scope_totals_json(&frame.scope_totals)
    } else {
        String::new()
    };
    lines.push(SinkLine {
        line: format!(
            "{{\"kind\":\"frame\",\"n\":{},\"t_ns\":{},\"values\":[{values}],\"scope_totals\":[{scope_totals}]}}",
            frame.frame, frame.t_ns
        ),
        is_table: false,
        is_frame: true,
    });

    // Step 3: late values for earlier frames.
    for (target_frame, late_values) in &frame.late_values {
        let values = values_json(late_values, Some(selection));
        if values.is_empty() {
            continue;
        }
        lines.push(SinkLine {
            line: format!(
                "{{\"kind\":\"late_values\",\"n\":{target_frame},\"values\":[{values}]}}"
            ),
            is_table: false,
            is_frame: false,
        });
    }

    // Step 4: render graph documents.
    if selection.selects_render_graph() {
        for graph in &frame.render_graphs {
            lines.push(SinkLine {
                line: render_graph_line(frame.frame, graph),
                is_table: false,
                is_frame: false,
            });
        }
    }
    lines
}

fn write_file_line(sink: &mut FileSink, line: &str) {
    if sink.failed {
        return;
    }
    if writeln!(sink.file, "{line}").is_err() || sink.file.flush().is_err() {
        sink.failed = true;
        crate::warn!(
            target: telemetry_target::ENGINE,
            path = %sink.path.display(),
            "capture export cannot write"
        );
    }
}

fn write_trace_line(sink: &mut TraceFileSink, line: &str) {
    if sink.failed {
        return;
    }
    if writeln!(sink.file, "{line}").is_err() {
        sink.failed = true;
        crate::warn!(
            target: telemetry_target::ENGINE,
            path = %sink.path.display(),
            "profiling trace stream cannot write"
        );
    }
}

// =============================================================================
// Serialization
// =============================================================================

/// Serializes one structured trace event into the v3 lines it writes to a
/// trace file or export.
pub fn serialize_trace_event(event: &TraceEvent) -> Vec<String> {
    match event {
        TraceEvent::Channel(report) => vec![channel_line(report)],
        TraceEvent::Metric(definition) => vec![metric_line(definition)],
        TraceEvent::CallSite(data) => vec![call_site_line(data)],
        TraceEvent::Thread(data) => vec![thread_line(data)],
        TraceEvent::ScopeNode {
            node,
            parent,
            call_site,
            name,
            color,
        } => vec![scope_node_line(
            *node,
            *parent,
            *call_site,
            name.as_deref(),
            *color,
        )],
        TraceEvent::ScopeBatch(batch) => vec![scope_batch_line(batch)],
        TraceEvent::Frame(frame) => {
            let mut lines = vec![format!(
                "{{\"kind\":\"frame\",\"n\":{},\"t_ns\":{},\"values\":[{}],\"scope_totals\":[{}]}}",
                frame.frame,
                frame.t_ns,
                values_json(&frame.values, None),
                scope_totals_json(&frame.scope_totals)
            )];
            for (target_frame, late_values) in &frame.late_values {
                let values = values_json(late_values, None);
                if !values.is_empty() {
                    lines.push(format!(
                        "{{\"kind\":\"late_values\",\"n\":{target_frame},\"values\":[{values}]}}"
                    ));
                }
            }
            for graph in &frame.render_graphs {
                lines.push(render_graph_line(frame.frame, graph));
            }
            lines
        }
        TraceEvent::Dropped {
            frame,
            count,
            total,
        } => vec![dropped_line(&DropRecord {
            frame: *frame,
            count: *count,
            total: *total,
        })],
    }
}

/// The v3 header line.
pub fn header_line(source: &str, trace_name: Option<&str>) -> String {
    let mut line = format!(
        "{{\"kind\":\"header\",\"format\":\"pill-capture\",\"version\":3,\"pid\":{},\"source\":{}}}",
        crate::platform::process_id(),
        json_string(source)
    );
    if let Some(trace_name) = trace_name {
        line.pop();
        line.push_str(",\"trace\":");
        line.push_str(&json_string(trace_name));
        line.push('}');
    }
    line
}

fn channel_line(report: &ChannelReport) -> String {
    match report.state.reason() {
        Some(reason) => format!(
            "{{\"kind\":\"channel\",\"name\":{},\"state\":\"missing\",\"reason\":{}}}",
            json_string(report.name.as_str()),
            json_string(reason)
        ),
        None => format!(
            "{{\"kind\":\"channel\",\"name\":{},\"state\":{}}}",
            json_string(report.name.as_str()),
            json_string(report.state.as_str())
        ),
    }
}

fn metric_line(definition: &MetricDefinition) -> String {
    let mut line = format!(
        "{{\"kind\":\"metric\",\"id\":{},\"name\":{},\"type\":{},\"unit\":{},\"description\":{}",
        definition.id,
        json_string(&definition.name),
        json_string(definition.metric_type.as_str()),
        json_string(definition.unit.as_str()),
        json_string(&definition.description)
    );
    if let Some(label) = &definition.label {
        line.push_str(",\"label\":");
        line.push_str(&json_string(label));
    }
    if let Some(channel) = &definition.channel {
        line.push_str(",\"channel\":");
        line.push_str(&json_string(channel));
    }
    line.push('}');
    line
}

fn call_site_line(data: &CallSiteData) -> String {
    format!(
        "{{\"kind\":\"call_site\",\"id\":{},\"name\":{},\"function\":{},\"file\":{},\"line\":{},\"lane\":{}}}",
        data.id,
        json_string(&data.name),
        json_string(&data.function),
        json_string(&data.file),
        data.line,
        json_string(&data.lane)
    )
}

fn thread_line(data: &ThreadData) -> String {
    format!(
        "{{\"kind\":\"thread\",\"id\":{},\"name\":{},\"root\":\"{}\"}}",
        data.id,
        json_string(&data.name),
        if data.frame_thread { "frame" } else { "other" }
    )
}

fn scope_node_line(
    node: u32,
    parent: u32,
    call_site: u32,
    name: Option<&str>,
    color: Option<u32>,
) -> String {
    let mut line = format!(
        "{{\"kind\":\"scope_node\",\"node\":{node},\"parent\":{parent},\"call_site\":{call_site}"
    );
    if let Some(name) = name {
        line.push_str(",\"name\":");
        line.push_str(&json_string(name));
    }
    if let Some(color) = color {
        line.push_str(&format!(",\"color\":{color}"));
    }
    line.push('}');
    line
}

fn scope_batch_line(batch: &ScopeBatch) -> String {
    let ids = batch
        .ids
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let nodes = batch
        .nodes
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let parents = batch
        .parents
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let begins = batch
        .begins
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let ends = batch
        .ends
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let mut line = format!(
        "{{\"kind\":\"scope_batch\",\"n\":{},\"th\":{},\"t0\":{},\"s\":[{ids}],\"node\":[{nodes}],\"p\":[{parents}],\"b\":[{begins}],\"e\":[{ends}]",
        batch.frame, batch.thread, batch.t0
    );
    if !batch.texts.is_empty() {
        let texts = batch
            .texts
            .iter()
            .map(|(index, text)| format!("[{index},{}]", json_string(text)))
            .collect::<Vec<_>>()
            .join(",");
        line.push_str(",\"text\":[");
        line.push_str(&texts);
        line.push(']');
    }
    line.push('}');
    line
}

fn dropped_line(drop: &DropRecord) -> String {
    format!(
        "{{\"kind\":\"dropped\",\"n\":{},\"count\":{},\"total\":{}}}",
        drop.frame, drop.count, drop.total
    )
}

fn render_graph_line(frame: u64, graph: &RenderGraphData) -> String {
    let record_frame = graph.frame.unwrap_or(frame);
    format!(
        "{{\"kind\":\"render_graph\",\"n\":{record_frame},\"surface\":{},\"graph\":{}}}",
        graph.surface, graph.graph_json
    )
}

fn values_json(values: &[FrameValue], selection: Option<&ChannelSelection>) -> String {
    let items: Vec<String> = values
        .iter()
        .filter(|value| selection.is_none_or(|selection| value_selected(selection, value)))
        .map(frame_value_json)
        .collect();
    items.join(",")
}

fn frame_value_json(value: &FrameValue) -> String {
    match &value.label {
        Some(label) => format!(
            "[{},{},{}]",
            value.metric_id,
            json_string(label),
            json_number(value.value)
        ),
        None => format!("[{},{}]", value.metric_id, json_number(value.value)),
    }
}

fn scope_totals_json(scope_totals: &[ScopeTotalsRow]) -> String {
    scope_totals
        .iter()
        .map(|scope| {
            format!(
                "[{},{},{},{}]",
                scope.node,
                json_number(scope.inclusive_ms),
                json_number(scope.self_ms),
                scope.calls
            )
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn json_number(number: f64) -> String {
    if number.is_finite() {
        format!("{number}")
    } else {
        "null".to_owned()
    }
}

fn json_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"?\"".to_owned())
}

// Keep the metric type in the module's public surface for callers that build
// frame values directly in tests.
#[allow(dead_code)]
fn _metric_type_name(metric_type: MetricType) -> &'static str {
    metric_type.as_str()
}

#[cfg(test)]
mod writer_tests;
