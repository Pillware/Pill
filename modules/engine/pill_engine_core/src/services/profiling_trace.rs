//! Profiling traces: what the engine measures each frame, kept and written out.
//!
//! # Responsibilities
//!
//! - Define [`ProfilingManager`], the resource that starts, stops, snapshots
//!   and exports traces, and the [`TraceBuilder`] that configures one.
//! - Define [`ProfilingStorage`], the resource that keeps every trace gathered
//!   so far, with the first stored frames kept up to a configurable cap.
//! - Register the active trace with `pill_core::capture`, so the one capture
//!   producer feeds the trace and the trace file uses pill-capture version 3.
//! - Drain structured trace events once per frame into storage and compute the
//!   trace's elapsed time and duration end.
//!
//! # Design
//!
//! A trace is a channel/pattern selection plus start/stop bounds and a name.
//! The capture producer owns the record pipeline and the writer thread; the
//! engine manager owns the storage resource and the duration rules. A trace
//! appears in [`ProfilingStorage`] with its first gathered frame and stays after
//! it ends. The streamed file and an exported trace use the same v3 records:
//! a header, channel/metric/call-site/thread/scope-node/scope table lines,
//! each frame's `scope_batch` lines, one frame line plus any late-value and
//! render-graph lines, and an end line.

// Standard library
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

// External crates
use pill_core::capture::{
    self, CapturedFrame, ChannelSelection, TraceEvent, TraceStartConfiguration, TraceStreamOptions,
    TRACE_DEFAULT_MAX_STORED_FRAMES,
};
use pill_core::platform::Instant;
use pill_core::telemetry::telemetry_target;
use pill_core::warn;

// Current crate
use crate::resource::{PlayState, Resource};
use crate::world::World;

// =============================================================================
// Channels
// =============================================================================

/// One built-in measurement channel a trace can gather.
///
/// A channel is a name; this enum names the engine's built-in channels, while
/// [`TraceBuilder::gather`] also accepts channel names and metric-name patterns
/// for project channels and undeclared metrics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ProfilingChannel {
    /// The measured frame rate (`engine.fps`).
    Fps,
    /// The frame timings (`engine.frame_time_ms`, `engine.loop_period_ms`,
    /// `engine.present_time_ms`, `ecs.frame_time_ms`).
    FrameTime,
    /// Entities in the world (`ecs.entities`).
    EntityCount,
    /// Archetypes the world stores (`ecs.storage.archetypes`).
    ArchetypeCount,
    /// Registered component types (`ecs.components`).
    ComponentCount,
    /// Registered systems (`ecs.systems`).
    SystemCount,
    /// How long each system took (`ecs.system_time_ms{system=…}`).
    SystemDurations,
    /// GPU time of the frame and of each pass (`renderer.gpu_ms`,
    /// `renderer.gpu_pass_ms{pass=…}`).
    GpuPassTimes,
    /// What the renderer drew.
    GpuDrawCalls,
    /// The render graph of a frame the renderer drew.
    GpuRenderGraph,
    /// The scope tree and every recorded scope.
    Scopes,
}

impl ProfilingChannel {
    /// Every built-in channel, in the order a capture lists them.
    pub const ALL: &'static [ProfilingChannel] = &[
        Self::Fps,
        Self::FrameTime,
        Self::EntityCount,
        Self::ArchetypeCount,
        Self::ComponentCount,
        Self::SystemCount,
        Self::SystemDurations,
        Self::GpuPassTimes,
        Self::GpuDrawCalls,
        Self::GpuRenderGraph,
        Self::Scopes,
    ];

    /// The channel name a capture record uses.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fps => "fps",
            Self::FrameTime => "frame_time",
            Self::EntityCount => "entity_count",
            Self::ArchetypeCount => "archetype_count",
            Self::ComponentCount => "component_count",
            Self::SystemCount => "system_count",
            Self::SystemDurations => "system_durations",
            Self::GpuPassTimes => "gpu_pass_times",
            Self::GpuDrawCalls => "gpu_draw_calls",
            Self::GpuRenderGraph => "gpu_render_graph",
            Self::Scopes => "scopes",
        }
    }
}

/// A trace gather entry: a built-in channel or a channel/pattern name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfilingChannelSelector {
    /// A built-in engine channel.
    Channel(ProfilingChannel),
    /// A channel name or metric-name pattern.
    Name(String),
}

impl From<ProfilingChannel> for ProfilingChannelSelector {
    fn from(channel: ProfilingChannel) -> Self {
        Self::Channel(channel)
    }
}

impl From<&str> for ProfilingChannelSelector {
    fn from(name: &str) -> Self {
        Self::Name(name.to_owned())
    }
}

impl From<String> for ProfilingChannelSelector {
    fn from(name: String) -> Self {
        Self::Name(name)
    }
}

// =============================================================================
// Gathered Data
// =============================================================================

/// One measurement gathered for one frame: the metric's name and value.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfilingSample {
    /// The metric's full name (`ecs.entities`,
    /// `ecs.system_time_ms{system=physics}`).
    pub name: String,
    /// The number the metric recorded.
    pub value: f64,
}

/// What one frame of a trace gathered.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfilingFrame {
    /// The engine frame number the frame was gathered in.
    pub frame_number: u64,
    /// Milliseconds since the trace started.
    pub elapsed_ms: f64,
    /// The measurements gathered this frame.
    pub samples: Vec<ProfilingSample>,
    /// The first render graph document attached to the frame, when any.
    pub render_graph: Option<String>,
}

/// One trace: the channels it gathers and the records/frames it recorded.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfilingTrace {
    trace_name: String,
    channels: Vec<String>,
    frames: Vec<ProfilingFrame>,
    records: Vec<TraceEvent>,
    total_frames: u64,
    last_elapsed_ms: f64,
    max_stored_frames: usize,
    cap_warned: bool,
}

impl ProfilingTrace {
    fn new(trace_name: &str, channels: Vec<String>, max_stored_frames: usize) -> Self {
        Self {
            trace_name: trace_name.to_owned(),
            channels,
            frames: Vec::new(),
            records: Vec::new(),
            total_frames: 0,
            last_elapsed_ms: 0.0,
            max_stored_frames,
            cap_warned: false,
        }
    }

    /// The name the trace was started with.
    pub fn trace_name(&self) -> &str {
        &self.trace_name
    }

    /// The channel names and patterns the trace asked for.
    pub fn channels(&self) -> &[String] {
        &self.channels
    }

    /// The frames stored so far, oldest first (the first frames up to the cap).
    pub fn frames(&self) -> &[ProfilingFrame] {
        &self.frames
    }

    /// How many frames the trace gathered, including frames past the storage cap.
    pub fn gathered_frames(&self) -> u64 {
        self.total_frames
    }

    /// How long the trace covers, in milliseconds.
    pub fn duration_ms(&self) -> f64 {
        self.last_elapsed_ms
    }
}
/// Every trace the profiling system gathered, finished or still running.
#[derive(Debug, Default)]
pub struct ProfilingStorage {
    traces: Vec<ProfilingTrace>,
}

impl Resource for ProfilingStorage {
    /// Infrastructure, not game state: Play leaves the gathered traces alone.
    fn play_state() -> PlayState {
        PlayState::Keep
    }
}

impl ProfilingStorage {
    /// Every trace gathered so far, oldest first.
    pub fn traces(&self) -> &[ProfilingTrace] {
        &self.traces
    }

    /// The newest trace named `trace_name`.
    pub fn trace(&self, trace_name: &str) -> Option<&ProfilingTrace> {
        self.traces
            .iter()
            .rev()
            .find(|trace| trace.trace_name() == trace_name)
    }

    /// How many traces the storage holds.
    pub fn len(&self) -> usize {
        self.traces.len()
    }

    /// Whether the storage holds no trace yet.
    pub fn is_empty(&self) -> bool {
        self.traces.is_empty()
    }

    /// Drops every trace.
    pub fn clear(&mut self) {
        self.traces.clear();
    }

    fn append_event(&mut self, trace_name: &str, event: TraceEvent) {
        if let Some(trace) = self
            .traces
            .iter_mut()
            .rev()
            .find(|trace| trace.trace_name() == trace_name)
        {
            trace.records.push(event);
        }
    }

    fn record_frame(&mut self, frame: StoredFrame) {
        let StoredFrame {
            trace_name,
            channels,
            captured,
            elapsed_ms,
            starts_trace,
            max_stored_frames,
            pending_events,
        } = frame;
        // Step 1: begin a new trace when this is its first frame or no trace exists.
        if starts_trace || self.trace(&trace_name).is_none() {
            self.traces.push(ProfilingTrace::new(
                &trace_name,
                channels,
                max_stored_frames,
            ));
        }
        let Some(trace) = self
            .traces
            .iter_mut()
            .rev()
            .find(|trace| trace.trace_name() == trace_name)
        else {
            return;
        };
        // Step 2: keep the start-of-trace records and count the gathered frame.
        trace.records.extend(pending_events);
        trace.total_frames = trace.total_frames.saturating_add(1);
        trace.last_elapsed_ms = elapsed_ms;
        // Step 3: store the frame only while under the cap, warning once past it.
        if trace.frames.len() < trace.max_stored_frames {
            trace
                .frames
                .push(profiling_frame_from_captured(&captured, elapsed_ms));
            trace.records.push(TraceEvent::Frame(captured));
        } else if !trace.cap_warned {
            trace.cap_warned = true;
            warn!(
                target: telemetry_target::ENGINE,
                trace = trace_name,
                cap = trace.max_stored_frames,
                "profiling trace stored frame cap reached; keeping the first frames"
            );
        }
    }
}

fn profiling_frame_from_captured(captured: &CapturedFrame, elapsed_ms: f64) -> ProfilingFrame {
    let samples = captured
        .values
        .iter()
        .filter_map(|value| {
            let definition = capture::metric_definition(value.metric_id)?;
            let name = match (&value.label, &definition.label) {
                (Some(label_value), Some(label_key)) => {
                    format!("{}{{{}={}}}", definition.name, label_key, label_value)
                }
                _ => definition.name.clone(),
            };
            Some(ProfilingSample {
                name,
                value: value.value,
            })
        })
        .collect();
    let render_graph = captured
        .render_graphs
        .first()
        .map(|graph| graph.graph_json.clone());
    ProfilingFrame {
        frame_number: captured.frame,
        elapsed_ms,
        samples,
        render_graph,
    }
}

// =============================================================================
// ProfilingManager
// =============================================================================

/// Starts, stops, snapshots and exports profiling traces.
#[derive(Debug, Default)]
pub struct ProfilingManager {
    active: Option<ActiveTrace>,
}

impl Resource for ProfilingManager {
    /// Infrastructure, not game state: Play leaves a running trace alone.
    fn play_state() -> PlayState {
        PlayState::Keep
    }
}

impl ProfilingManager {
    /// Starts building a trace; call [`TraceBuilder::start`] to begin it.
    pub fn start_trace(&mut self) -> TraceBuilder<'_> {
        TraceBuilder {
            manager: self,
            trace_name: None,
            ms_duration: None,
            frame_duration: None,
            stream: None,
            channel_selection: None,
            metric_patterns: Vec::new(),
            max_stored_frames: TRACE_DEFAULT_MAX_STORED_FRAMES,
        }
    }

    /// Ends the trace that is running and writes its stream file's end line.
    pub fn end_trace(&mut self) {
        self.end_active_trace();
    }

    /// Whether a trace is gathering.
    pub fn is_tracing(&self) -> bool {
        self.active.is_some()
    }

    /// The name of the trace that is gathering, or `None` when none is.
    pub fn active_trace_name(&self) -> Option<&str> {
        self.active
            .as_ref()
            .map(|active| active.trace_name.as_ref())
    }

    /// Starts a trace that gathers one frame and writes it to `file_path`.
    ///
    /// # Errors
    ///
    /// Returns [`ProfilingError::FileIo`] when `file_path` cannot be created
    /// or written. No trace starts then, and a trace that was already running
    /// keeps running.
    pub fn snapshot(&mut self, file_path: impl AsRef<Path>) -> Result<(), ProfilingError> {
        self.start_trace()
            .trace_name("snapshot")
            .frame_duration(1)
            .stream_to_file(file_path.as_ref(), 0, 1)
            .start()
    }

    /// Writes the stored trace named `trace_name` to `file_path`.
    ///
    /// # Errors
    ///
    /// Returns [`ProfilingError::TraceNotFound`] when no stored trace carries
    /// that name, and [`ProfilingError::FileIo`] when the file cannot be
    /// written.
    pub fn export_trace(
        &self,
        storage: &ProfilingStorage,
        trace_name: &str,
        file_path: impl AsRef<Path>,
    ) -> Result<(), ProfilingError> {
        let trace = storage
            .trace(trace_name)
            .ok_or_else(|| ProfilingError::TraceNotFound {
                trace_name: trace_name.to_owned(),
            })?;
        let path = file_path.as_ref();
        let mut text = format!(
            "{}\n",
            capture::header_line("trace", Some(trace.trace_name()))
        );
        for event in &trace.records {
            for line in capture::serialize_trace_event(event) {
                text.push_str(&line);
                text.push('\n');
            }
        }
        text.push_str(&format!(
            "{{\"kind\":\"end\",\"frames\":{},\"duration_ms\":{}}}\n",
            trace.gathered_frames(),
            json_number(trace.duration_ms())
        ));
        write_file(path, &text)
    }

    /// Whether the running trace gathers the render graph.
    pub fn gathers_render_graph(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.selection.selects_channel("gpu_render_graph"))
    }

    /// Hands the render graph document of a frame the renderer drew to the
    /// trace that is running.
    pub fn attach_render_graph(&mut self, render_graph_json: String) {
        if self.gathers_render_graph() {
            capture::attach_render_graph(0, render_graph_json);
        }
    }

    fn start_configured_trace(
        &mut self,
        configuration: ConfiguredTrace,
    ) -> Result<(), ProfilingError> {
        let ConfiguredTrace {
            trace_name,
            selection,
            channel_names,
            ms_duration,
            frame_duration,
            stream,
            max_stored_frames,
        } = configuration;
        // Step 1: preflight the stream path before ending a running trace.
        if let Some(options) = &stream {
            let path = options.path.clone();
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)
                        .map_err(|source| file_io_error(&path, source))?;
                }
            }
            File::create(&path).map_err(|source| file_io_error(&path, source))?;
        }
        // Step 2: end the trace that is running.
        self.end_active_trace();
        // Step 3: start the capture trace and its stream.
        let configuration = TraceStartConfiguration {
            trace_name: trace_name.to_string(),
            selection: selection.clone(),
        };
        let stream_path = stream.as_ref().map(|options| options.path.clone());
        let stream_options = stream.map(|options| TraceStreamOptions {
            path: options.path,
            flush_frequency_ms: options.flush_frequency_ms,
            frame_frequency: options.frame_frequency.max(1),
        });
        capture::start_trace(&configuration, stream_options).map_err(|source| {
            let path = stream_path.unwrap_or_default();
            ProfilingError::FileIo { path, source }
        })?;
        self.active = Some(ActiveTrace {
            trace_name,
            selection,
            channel_names,
            started_at: Instant::now(),
            ms_duration,
            frame_duration,
            frames_gathered: 0,
            last_elapsed_ms: 0.0,
            max_stored_frames,
            pending_events: Vec::new(),
        });
        Ok(())
    }

    fn end_active_trace(&mut self) {
        let Some(active) = self.active.take() else {
            return;
        };
        capture::end_trace(active.frames_gathered, active.last_elapsed_ms);
        pill_core::info!(
            target: telemetry_target::ENGINE,
            trace = %active.trace_name,
            frames = active.frames_gathered,
            duration_ms = %format_args!("{:.3}", active.last_elapsed_ms),
            "[engine] profiling trace ended"
        );
    }
}

/// The trace the manager is running.
#[derive(Debug)]
struct ActiveTrace {
    trace_name: Arc<str>,
    selection: ChannelSelection,
    channel_names: Vec<String>,
    started_at: Instant,
    ms_duration: Option<f64>,
    frame_duration: Option<u64>,
    frames_gathered: u64,
    last_elapsed_ms: f64,
    max_stored_frames: usize,
    pending_events: Vec<TraceEvent>,
}

impl ActiveTrace {
    fn duration_reached(&self, elapsed_ms: f64) -> bool {
        let time_reached = self
            .ms_duration
            .is_some_and(|duration_ms| elapsed_ms >= duration_ms);
        let frames_reached = self
            .frame_duration
            .is_some_and(|frame_duration| self.frames_gathered >= frame_duration);
        time_reached || frames_reached
    }
}
// =============================================================================
// TraceBuilder
// =============================================================================

/// Configures a trace before it starts; see
/// [`ProfilingManager::start_trace`].
pub struct TraceBuilder<'a> {
    manager: &'a mut ProfilingManager,
    trace_name: Option<String>,
    ms_duration: Option<f64>,
    frame_duration: Option<u64>,
    stream: Option<StreamOptions>,
    channel_selection: Option<Vec<String>>,
    metric_patterns: Vec<String>,
    max_stored_frames: usize,
}

/// Where and how a trace streams while it runs.
#[derive(Debug, Clone)]
struct StreamOptions {
    path: PathBuf,
    flush_frequency_ms: u64,
    frame_frequency: u32,
}

impl TraceBuilder<'_> {
    /// Names the trace.
    pub fn trace_name(mut self, trace_name: impl Into<String>) -> Self {
        self.trace_name = Some(trace_name.into());
        self
    }

    /// Ends the trace once `duration_ms` milliseconds have passed.
    pub fn ms_duration(mut self, duration_ms: f64) -> Self {
        self.ms_duration = Some(duration_ms);
        self
    }

    /// Ends the trace once it has gathered `frames` frames.
    pub fn frame_duration(mut self, frames: u64) -> Self {
        self.frame_duration = Some(frames);
        self
    }

    /// Streams the trace to `file_path` while it runs.
    pub fn stream_to_file(
        mut self,
        file_path: impl Into<PathBuf>,
        flush_frequency_ms: u64,
        frame_frequency: u32,
    ) -> Self {
        self.stream = Some(StreamOptions {
            path: file_path.into(),
            flush_frequency_ms,
            frame_frequency: frame_frequency.max(1),
        });
        self
    }

    /// Gathers only the selected channels and/or channel names.
    ///
    /// Entries may be built-in [`ProfilingChannel`] values or channel/pattern
    /// names. Without this call (and without `gather_metrics`) the trace takes
    /// every channel already switched on and switches no source on.
    pub fn gather(
        mut self,
        channels: impl IntoIterator<Item = impl Into<ProfilingChannelSelector>>,
    ) -> Self {
        let names = channels
            .into_iter()
            .map(|selector| match selector.into() {
                ProfilingChannelSelector::Channel(channel) => channel.as_str().to_owned(),
                ProfilingChannelSelector::Name(name) => name,
            })
            .collect();
        self.channel_selection = Some(names);
        self
    }

    /// Adds a metric-name pattern for undeclared metrics.
    pub fn gather_metrics(mut self, pattern: impl Into<String>) -> Self {
        self.metric_patterns.push(pattern.into());
        self
    }

    /// Sets the maximum frames kept in [`ProfilingStorage`] for this trace.
    ///
    /// Past the cap the trace keeps the first frames and warns once; a file
    /// stream is not capped.
    pub fn max_stored_frames(mut self, max_stored_frames: usize) -> Self {
        self.max_stored_frames = max_stored_frames;
        self
    }

    /// Starts the trace.
    ///
    /// # Errors
    ///
    /// Returns [`ProfilingError::FileIo`] when the stream file cannot be
    /// created or its header cannot be written.
    pub fn start(self) -> Result<(), ProfilingError> {
        let TraceBuilder {
            manager,
            trace_name,
            ms_duration,
            frame_duration,
            stream,
            channel_selection,
            metric_patterns,
            max_stored_frames,
        } = self;
        let explicit = channel_selection.is_some() || !metric_patterns.is_empty();
        let selection = if explicit {
            let mut names = channel_selection.unwrap_or_default();
            names.extend(metric_patterns);
            ChannelSelection::from_names(names)
        } else {
            ChannelSelection::all()
        };
        let channel_names = if selection.is_explicit() {
            selection.selectors().to_vec()
        } else {
            ProfilingChannel::ALL
                .iter()
                .map(|channel| channel.as_str().to_owned())
                .collect()
        };
        manager.start_configured_trace(ConfiguredTrace {
            trace_name: Arc::from(trace_name.unwrap_or_else(|| "trace".to_owned())),
            selection,
            channel_names,
            ms_duration,
            frame_duration,
            stream,
            max_stored_frames,
        })
    }
}

// =============================================================================
// Gathering
// =============================================================================

struct StoredFrame {
    trace_name: String,
    channels: Vec<String>,
    captured: CapturedFrame,
    elapsed_ms: f64,
    starts_trace: bool,
    max_stored_frames: usize,
    pending_events: Vec<TraceEvent>,
}

struct ConfiguredTrace {
    trace_name: Arc<str>,
    selection: ChannelSelection,
    channel_names: Vec<String>,
    ms_duration: Option<f64>,
    frame_duration: Option<u64>,
    stream: Option<StreamOptions>,
    max_stored_frames: usize,
}

enum StorageAction {
    Event {
        trace_name: String,
        event: TraceEvent,
    },
    Frame(StoredFrame),
}

/// Drains the capture trace events into storage once per engine frame.
pub(crate) fn gather_frame(world: &mut World) {
    let mut actions = Vec::new();
    let mut ended = None;

    // Step 1: update the active trace and turn events into storage actions.
    {
        let Some(manager) = world.get_resource_mut::<ProfilingManager>() else {
            return;
        };
        if manager.active.is_none() {
            return;
        }
        let events = capture::take_trace_events();
        let reached_duration = {
            let Some(active) = manager.active.as_mut() else {
                return;
            };
            for event in events {
                match event {
                    TraceEvent::Frame(captured) => {
                        let elapsed_ms = active.started_at.elapsed().as_secs_f64() * 1000.0;
                        active.frames_gathered = active.frames_gathered.saturating_add(1);
                        active.last_elapsed_ms = elapsed_ms;
                        let starts_trace = active.frames_gathered == 1;
                        let pending_events = std::mem::take(&mut active.pending_events);
                        actions.push(StorageAction::Frame(StoredFrame {
                            trace_name: active.trace_name.to_string(),
                            channels: active.channel_names.clone(),
                            captured,
                            elapsed_ms,
                            starts_trace,
                            max_stored_frames: active.max_stored_frames,
                            pending_events,
                        }));
                    }
                    other => {
                        if active.frames_gathered == 0 {
                            active.pending_events.push(other);
                        } else {
                            actions.push(StorageAction::Event {
                                trace_name: active.trace_name.to_string(),
                                event: other,
                            });
                        }
                    }
                }
            }
            active.frames_gathered > 0 && active.duration_reached(active.last_elapsed_ms)
        };
        if reached_duration {
            if let Some(finished) = manager.active.take() {
                ended = Some((
                    finished.trace_name,
                    finished.frames_gathered,
                    finished.last_elapsed_ms,
                ));
            }
        }
    }

    // Step 2: end the capture trace before applying its last frame to storage.
    if let Some((trace_name, frames, duration_ms)) = ended {
        capture::end_trace(frames, duration_ms);
        pill_core::info!(
            target: telemetry_target::ENGINE,
            trace = %trace_name,
            frames,
            duration_ms = %format_args!("{duration_ms:.3}"),
            "[engine] profiling trace ended"
        );
    }

    // Step 3: apply the actions in the order the events arrived.
    if let Some(storage) = world.get_resource_mut::<ProfilingStorage>() {
        for action in actions {
            match action {
                StorageAction::Event { trace_name, event } => {
                    storage.append_event(&trace_name, event);
                }
                StorageAction::Frame(frame) => storage.record_frame(frame),
            }
        }
    }
}

// =============================================================================
// Trace File Helpers, Errors
// =============================================================================

fn write_file(path: &Path, text: &str) -> Result<(), ProfilingError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|source| file_io_error(path, source))?;
        }
    }
    let file = File::create(path).map_err(|source| file_io_error(path, source))?;
    let mut writer = BufWriter::new(file);
    writer
        .write_all(text.as_bytes())
        .map_err(|source| file_io_error(path, source))?;
    writer
        .flush()
        .map_err(|source| file_io_error(path, source))?;
    Ok(())
}

fn file_io_error(path: &Path, source: std::io::Error) -> ProfilingError {
    ProfilingError::FileIo {
        path: path.to_path_buf(),
        source,
    }
}

fn json_number(number: f64) -> String {
    if number.is_finite() {
        format!("{number}")
    } else {
        "null".to_owned()
    }
}

/// Why a trace could not be started or exported.
#[derive(Debug, thiserror::Error)]
pub enum ProfilingError {
    /// The trace file could not be created or written.
    #[error("the trace file {path} could not be written: {source}")]
    FileIo {
        /// The file that could not be written.
        path: PathBuf,
        /// The I/O failure that stopped it.
        #[source]
        source: std::io::Error,
    },
    /// No stored trace carries the name that was asked for.
    #[error("no stored trace is named {trace_name}")]
    TraceNotFound {
        /// The name that matched no trace in [`ProfilingStorage`].
        trace_name: String,
    },
}
// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    // Standard library
    use std::sync::{Mutex, MutexGuard};

    // External crates
    use crate::engine::Engine;
    use pill_core::capture::{Channel, Metric, Unit};

    // Current crate
    use super::*;

    static TRACE_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn trace_test_lock() -> MutexGuard<'static, ()> {
        TRACE_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn temp_trace_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "pill_profiling_trace_{}_{name}.jsonl",
            std::process::id()
        ))
    }

    fn manager(engine: &Engine) -> &ProfilingManager {
        engine
            .world()
            .get_resource::<ProfilingManager>()
            .expect("the engine inserts the profiling manager")
    }

    fn storage(engine: &Engine) -> &ProfilingStorage {
        engine
            .world()
            .get_resource::<ProfilingStorage>()
            .expect("the engine inserts the profiling storage")
    }

    fn start_trace(
        engine: &mut Engine,
        configure: impl FnOnce(TraceBuilder<'_>) -> TraceBuilder<'_>,
    ) -> Result<(), ProfilingError> {
        let manager = engine
            .world_mut()
            .get_resource_mut::<ProfilingManager>()
            .expect("the engine inserts the profiling manager");
        configure(manager.start_trace()).start()
    }

    fn record(engine: &mut Engine) {
        engine.process_frame().expect("the frame runs");
    }

    #[test]
    fn frames_gather_into_the_storage_and_end_at_the_frame_duration() {
        let _guard = trace_test_lock();
        let mut engine = Engine::new();
        start_trace(&mut engine, |builder| {
            builder.trace_name("gathered").frame_duration(2)
        })
        .expect("a trace without a file cannot fail to start");
        record(&mut engine);
        assert!(manager(&engine).is_tracing());
        record(&mut engine);
        assert!(!manager(&engine).is_tracing());

        let trace = storage(&engine).trace("gathered").expect("stored");
        assert_eq!(trace.gathered_frames(), 2);
        let frame_numbers: Vec<u64> = trace
            .frames()
            .iter()
            .map(|frame| frame.frame_number)
            .collect();
        assert_eq!(frame_numbers.len(), 2);
        assert!(frame_numbers[1] > frame_numbers[0]);
    }

    #[test]
    fn a_millisecond_duration_ends_the_trace_at_the_first_gather_after_it_passed() {
        let _guard = trace_test_lock();
        let mut engine = Engine::new();
        start_trace(&mut engine, |builder| {
            builder.trace_name("timed").ms_duration(0.0)
        })
        .expect("a trace without a file cannot fail to start");
        record(&mut engine);
        assert!(!manager(&engine).is_tracing());
        assert_eq!(
            storage(&engine)
                .trace("timed")
                .expect("stored")
                .frames()
                .len(),
            1
        );
    }

    #[test]
    fn starting_a_trace_ends_the_one_that_is_running() {
        let _guard = trace_test_lock();
        let mut engine = Engine::new();
        start_trace(&mut engine, |builder| builder.trace_name("first")).expect("start");
        record(&mut engine);
        start_trace(&mut engine, |builder| {
            builder.trace_name("first").frame_duration(1)
        })
        .expect("start");
        assert_eq!(manager(&engine).active_trace_name(), Some("first"));
        record(&mut engine);

        let storage = storage(&engine);
        assert_eq!(storage.len(), 2);
        assert_eq!(storage.trace("first").expect("newest").gathered_frames(), 1);
        assert!(!manager(&engine).is_tracing());
    }

    #[test]
    fn the_streamed_file_holds_every_nth_frame_and_ends_with_the_end_line() {
        let _guard = trace_test_lock();
        let path = temp_trace_path("stream_every_second_frame");
        let mut engine = Engine::new();
        start_trace(&mut engine, |builder| {
            builder
                .trace_name("streamed")
                .frame_duration(4)
                .stream_to_file(&path, 0, 2)
        })
        .expect("the trace file is creatable");
        for _ in 0..4 {
            record(&mut engine);
        }

        let text = std::fs::read_to_string(&path).expect("the trace file is readable");
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines.iter().any(|line| line
                .starts_with("{\"kind\":\"header\",\"format\":\"pill-capture\",\"version\":3")),
            "{text}"
        );
        let frame_lines = lines
            .iter()
            .filter(|line| line.contains("\"kind\":\"frame\","))
            .count();
        assert_eq!(frame_lines, 2, "every second frame only: {text}");
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("{\"kind\":\"end\",\"frames\":4,")),
            "{text}"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_snapshot_writes_one_frame_and_ends_the_trace() {
        let _guard = trace_test_lock();
        let path = temp_trace_path("snapshot");
        let mut engine = Engine::new();
        engine
            .world_mut()
            .get_resource_mut::<ProfilingManager>()
            .expect("manager")
            .snapshot(&path)
            .expect("snapshot");
        record(&mut engine);
        record(&mut engine);
        assert!(!manager(&engine).is_tracing());
        let text = std::fs::read_to_string(&path).expect("readable");
        assert!(text.contains("\"kind\":\"frame\","), "{text}");
        assert!(text.contains("\"kind\":\"end\",\"frames\":1,"), "{text}");
        assert_eq!(
            storage(&engine)
                .trace("snapshot")
                .expect("stored")
                .frames()
                .len(),
            1
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn export_trace_writes_the_stored_trace_and_refuses_an_unknown_name() {
        let _guard = trace_test_lock();
        let export_path = temp_trace_path("exported");
        let mut engine = Engine::new();
        start_trace(&mut engine, |builder| {
            builder.trace_name("exported").frame_duration(2)
        })
        .expect("start");
        record(&mut engine);
        record(&mut engine);
        manager(&engine)
            .export_trace(storage(&engine), "exported", &export_path)
            .expect("export");
        match manager(&engine).export_trace(storage(&engine), "missing", &export_path) {
            Err(ProfilingError::TraceNotFound { trace_name }) => assert_eq!(trace_name, "missing"),
            other => panic!("unknown trace refused, got {other:?}"),
        }
        let text = std::fs::read_to_string(&export_path).expect("readable");
        assert!(
            text.contains("\"kind\":\"header\",\"format\":\"pill-capture\",\"version\":3"),
            "{text}"
        );
        assert_eq!(
            text.lines()
                .filter(|line| line.contains("\"kind\":\"frame\","))
                .count(),
            2,
            "{text}"
        );
        assert!(text.contains("\"kind\":\"end\",\"frames\":2,"), "{text}");
        for line in text.lines() {
            let value: serde_json::Value = serde_json::from_str(line).expect("JSON line");
            assert!(value.is_object());
        }
        let _ = std::fs::remove_file(&export_path);
    }

    #[test]
    fn the_render_graph_attaches_to_the_next_gathered_frame() {
        let _guard = trace_test_lock();
        let mut engine = Engine::new();
        start_trace(&mut engine, |builder| {
            builder
                .trace_name("graphed")
                .frame_duration(2)
                .gather([ProfilingChannel::GpuRenderGraph])
        })
        .expect("start");
        assert!(manager(&engine).gathers_render_graph());
        engine
            .world_mut()
            .get_resource_mut::<ProfilingManager>()
            .expect("manager")
            .attach_render_graph("{\"schema_version\":1}".to_owned());
        record(&mut engine);
        record(&mut engine);
        let trace = storage(&engine).trace("graphed").expect("stored");
        assert_eq!(
            trace.frames()[0].render_graph.as_deref(),
            Some("{\"schema_version\":1}")
        );
        assert_eq!(trace.frames()[1].render_graph, None);
    }

    #[test]
    fn a_trace_that_does_not_gather_the_render_graph_ignores_it() {
        let _guard = trace_test_lock();
        let mut engine = Engine::new();
        start_trace(&mut engine, |builder| {
            builder
                .trace_name("no_graph")
                .frame_duration(1)
                .gather([ProfilingChannel::EntityCount])
        })
        .expect("start");
        assert!(!manager(&engine).gathers_render_graph());
        engine
            .world_mut()
            .get_resource_mut::<ProfilingManager>()
            .expect("manager")
            .attach_render_graph("{\"schema_version\":1}".to_owned());
        record(&mut engine);
        assert_eq!(
            storage(&engine).trace("no_graph").expect("stored").frames()[0].render_graph,
            None
        );
    }

    #[test]
    fn channel_selection_gathers_only_the_selected_metrics() {
        let _guard = trace_test_lock();
        static ENTITIES: Metric = Metric::gauge("ecs.entities")
            .unit(Unit::Count)
            .channel(Channel::ENTITY_COUNT);
        let mut engine = Engine::new();
        let _ = ENTITIES.id();
        start_trace(&mut engine, |builder| {
            builder
                .trace_name("entities_only")
                .frame_duration(1)
                .gather([ProfilingChannel::EntityCount])
        })
        .expect("start");
        record(&mut engine);
        let trace = storage(&engine).trace("entities_only").expect("stored");
        let sample_names: Vec<&str> = trace.frames()[0]
            .samples
            .iter()
            .map(|sample| sample.name.as_str())
            .collect();
        assert!(
            sample_names.contains(&"ecs.entities"),
            "entity count gathered: {sample_names:?}"
        );
        assert!(
            sample_names.iter().all(|name| *name == "ecs.entities"),
            "no other channel joins an entity-count trace: {sample_names:?}"
        );

        start_trace(&mut engine, |builder| {
            builder
                .trace_name("frame_time_only")
                .frame_duration(1)
                .gather([ProfilingChannel::FrameTime])
        })
        .expect("start");
        record(&mut engine);
        let frame_names: Vec<&str> = storage(&engine)
            .trace("frame_time_only")
            .expect("stored")
            .frames()[0]
            .samples
            .iter()
            .map(|sample| sample.name.as_str())
            .collect();
        assert!(
            frame_names.contains(&"ecs.frame_time_ms"),
            "{frame_names:?}"
        );
        assert!(!frame_names.contains(&"ecs.entities"), "{frame_names:?}");
    }

    #[test]
    fn a_project_channel_and_metric_patterns_reach_the_trace() {
        let _guard = trace_test_lock();
        static PROJECT: Metric = Metric::histogram("test.capture.project_progress")
            .channel(Channel::new("project_channel"));
        let mut engine = Engine::new();
        let _ = PROJECT.id();
        start_trace(&mut engine, |builder| {
            builder
                .trace_name("project")
                .frame_duration(1)
                .gather(["project_channel"])
        })
        .expect("start");
        PROJECT.record(1.5);
        record(&mut engine);
        let trace = storage(&engine).trace("project").expect("stored");
        assert!(trace.frames()[0]
            .samples
            .iter()
            .any(|sample| sample.name == "test.capture.project_progress"));

        start_trace(&mut engine, |builder| {
            builder
                .trace_name("pattern")
                .frame_duration(1)
                .gather_metrics("open_world.*")
        })
        .expect("start");
        pill_core::capture::record_histogram("open_world.rail.progress", 0.5);
        record(&mut engine);
        let pattern = storage(&engine).trace("pattern").expect("stored");
        assert!(pattern.frames()[0]
            .samples
            .iter()
            .any(|sample| sample.name == "open_world.rail.progress"));
    }

    #[test]
    fn the_storage_cap_keeps_the_first_frames_and_counts_all_gathered_frames() {
        let _guard = trace_test_lock();
        let mut engine = Engine::new();
        start_trace(&mut engine, |builder| {
            builder
                .trace_name("capped")
                .frame_duration(4)
                .max_stored_frames(2)
        })
        .expect("start");
        for _ in 0..4 {
            record(&mut engine);
        }
        let trace = storage(&engine).trace("capped").expect("stored");
        assert_eq!(trace.frames().len(), 2);
        assert!(trace.frames()[0].frame_number < trace.frames()[1].frame_number);
        assert_eq!(trace.gathered_frames(), 4);
    }

    #[test]
    fn a_missing_gpu_channel_is_reported_in_trace_channel_records() {
        let _guard = trace_test_lock();
        let path = temp_trace_path("channel_state");
        let mut engine = Engine::new();
        start_trace(&mut engine, |builder| {
            builder
                .trace_name("channel_state")
                .frame_duration(1)
                .gather([ProfilingChannel::GpuPassTimes])
                .stream_to_file(&path, 0, 1)
        })
        .expect("start");
        record(&mut engine);
        let text = std::fs::read_to_string(&path).expect("readable");
        assert!(
            text.contains("\"kind\":\"channel\",\"name\":\"gpu_pass_times\",\"state\":\"missing\""),
            "{text}"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(feature = "profiling")]
    #[test]
    fn requesting_scopes_switches_scope_recording_on_and_restores_it() {
        let _guard = trace_test_lock();
        let previous_level = pill_core::profiling::recorder::recording_level();
        pill_core::profiling::recorder::set_recording_level(
            pill_core::profiling::recorder::RecordingLevel::Off,
        );
        let path = temp_trace_path("scopes_switch");
        let mut engine = Engine::new();
        start_trace(&mut engine, |builder| {
            builder
                .trace_name("scopes_switch")
                .frame_duration(60_000)
                .gather([ProfilingChannel::Scopes])
                .stream_to_file(&path, 0, 1)
        })
        .expect("start");
        assert_eq!(
            pill_core::profiling::recorder::recording_level(),
            pill_core::profiling::recorder::RecordingLevel::Standard,
            "requesting scopes turns scope recording on"
        );
        record(&mut engine);
        let text = std::fs::read_to_string(&path).expect("readable");
        assert!(
            text.contains("\"kind\":\"channel\",\"name\":\"scopes\",\"state\":\"gathered\""),
            "{text}"
        );

        engine
            .world_mut()
            .get_resource_mut::<ProfilingManager>()
            .expect("manager")
            .end_trace();
        assert_eq!(
            pill_core::profiling::recorder::recording_level(),
            pill_core::profiling::recorder::RecordingLevel::Off,
            "ending the trace restores the previous scope level"
        );
        pill_core::profiling::recorder::set_recording_level(previous_level);
        let _ = std::fs::remove_file(&path);
    }
}
