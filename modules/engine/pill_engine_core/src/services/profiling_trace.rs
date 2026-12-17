//! Profiling traces: what the engine measures each frame, kept and written out.
//!
//! # Responsibilities
//!
//! - Define [`ProfilingManager`], the resource that starts, stops, snapshots
//!   and exports measurement traces, and the [`TraceBuilder`] that configures
//!   one.
//! - Define [`ProfilingStorage`], the resource that keeps every trace gathered
//!   so far, one record per gathered frame.
//! - Gather one frame of the trace that is running per engine frame, from the
//!   values the shared capture module kept, for the [`ProfilingChannel`]s the
//!   trace asked for.
//! - Write a trace to a file: while it runs
//!   ([`TraceBuilder::stream_to_file`]) and once it ended
//!   ([`ProfilingManager::export_trace`]).
//!
//! # Design
//!
//! A trace is a named recording. While one runs, `pill_core::capture` keeps
//! every value recorded through it - in every build, a shipped one included,
//! which carries no `metrics` feature - and once per frame the engine hands
//! the values collected since the previous gather to the running trace. The
//! gather is a step of the engine's own frame rather than a registered system,
//! so it is in no systems list, no reload can remove it, and it runs after
//! the frame's own telemetry was recorded.
//!
//! Each gathered frame becomes one [`ProfilingFrame`]: the engine frame number,
//! the time since the trace started, and one [`ProfilingSample`] per value a
//! selected channel names. The frames stay in [`ProfilingStorage`] after the
//! trace ended, so a trace can be exported later.
//!
//! A channel whose source this build does not have is skipped, never refused:
//! the GPU pass times are recorded only while the renderer's GPU profiling is
//! on, the draw statistics only when a renderer draws, and the render graph
//! document arrives only when a host hands the captured document to the trace
//! ([`ProfilingManager::attach_render_graph`]).
//!
//! # Trace file
//!
//! The streamed file and an exported trace are both JSON Lines with the same
//! three line shapes: a header, one line per frame the file takes, and an end
//! line.
//!
//! ```text
//! {"format":"pill-profiling-trace","version":1,"name":"physics","channels":["frame_time"]}
//! {"frame":61,"elapsed_ms":0.3,"samples":[{"name":"engine.frame_time_ms","value":16.61}]}
//! {"end":true,"frames":300,"duration_ms":5000.2}
//! ```
//!
//! A frame line carries the render graph document of the frame the renderer
//! drew, as the renderer's own JSON object, under `render_graph` when the
//! trace gathers it and a host attached one.

// Standard library
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

// External crates
use pill_core::platform::Instant;
use pill_core::telemetry::telemetry_target;
use pill_core::{info, warn};

// Current crate
use crate::resource::{PlayState, Resource};
use crate::world::World;

// =============================================================================
// Constants
// =============================================================================

/// The format name written into a trace file's header line.
const TRACE_FORMAT_NAME: &str = "pill-profiling-trace";

/// The format version written into a trace file's header line.
const TRACE_FORMAT_VERSION: u32 = 1;

/// The name a trace gets when it is started without one.
const DEFAULT_TRACE_NAME: &str = "trace";

/// The name a snapshot trace gathers under.
const SNAPSHOT_TRACE_NAME: &str = "snapshot";

// =============================================================================
// Channels
// =============================================================================

/// One kind of measurement a profiling trace gathers.
///
/// A channel whose source this build does not have is skipped: the trace
/// gathers what is there and holds no sample for the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ProfilingChannel {
    /// The measured frame rate (`engine.fps`).
    Fps,
    /// The frame timings: the frontend's frame, the loop's period, the draw
    /// and present, and the engine's own pass (`engine.frame_time_ms`,
    /// `engine.loop_period_ms`, `engine.present_time_ms`,
    /// `ecs.frame_time_ms`).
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
    /// `renderer.gpu_pass_ms{pass=…}`). The renderer records these only while
    /// its GPU profiling is on.
    GpuPassTimes,
    /// What the renderer drew: the passes it ran, the passes that drew, the
    /// triangles and the instance bytes (`renderer.passes`,
    /// `renderer.passes_with_draws`, `renderer.triangles`,
    /// `renderer.instance_bytes`). A build with no renderer draws nothing and
    /// records none of them.
    GpuDrawCalls,
    /// The render graph of a frame the renderer drew, as the renderer's JSON
    /// document. A host hands it to the trace when it draws through a renderer
    /// that builds a graph.
    GpuRenderGraph,
}

impl ProfilingChannel {
    /// Every channel, in the order a trace file lists them.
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
    ];

    /// The name a trace file uses for this channel.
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
        }
    }

    /// The bit that marks this channel in a [`ChannelSelection`].
    const fn bit(self) -> u16 {
        1u16 << self as u16
    }
}

/// Which channels one trace gathers: one bit per [`ProfilingChannel`].
///
/// The gather pass copies this, so it reads the selection without cloning a
/// list, and a trace keeps its own copy however the next trace is configured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ChannelSelection(u16);

impl ChannelSelection {
    /// Every channel: what a trace gathers when it names none.
    const ALL: Self = Self((1u16 << ProfilingChannel::ALL.len()) - 1);

    /// The selection holding `channels`.
    fn from_channels(channels: impl IntoIterator<Item = ProfilingChannel>) -> Self {
        channels.into_iter().fold(Self(0), |selection, channel| {
            Self(selection.0 | channel.bit())
        })
    }

    /// Whether `channel` is selected.
    fn contains(self, channel: ProfilingChannel) -> bool {
        self.0 & channel.bit() != 0
    }

    /// The selected channels, in the order [`ProfilingChannel::ALL`] lists
    /// them.
    fn channels(self) -> Vec<ProfilingChannel> {
        ProfilingChannel::ALL
            .iter()
            .copied()
            .filter(|channel| self.contains(*channel))
            .collect()
    }
}

// =============================================================================
// Gathered Data
// =============================================================================

/// One measurement gathered for one frame: the metric's name, its labels
/// included, and the value recorded.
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
    /// The engine frame number the frame was gathered in
    /// ([`Time::frame_count`](crate::Time::frame_count)).
    pub frame_number: u64,
    /// Milliseconds since the trace started.
    pub elapsed_ms: f64,
    /// The measurements gathered this frame, in the order they were recorded.
    pub samples: Vec<ProfilingSample>,
    /// The render graph document of a frame the renderer drew, when the trace
    /// gathers [`ProfilingChannel::GpuRenderGraph`] and a host attached one.
    ///
    /// It is the renderer's own JSON object, kept as text so the engine never
    /// has to know its shape.
    pub render_graph: Option<String>,
}

/// One trace: the channels it gathers and the frames it recorded.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfilingTrace {
    trace_name: String,
    channels: Vec<ProfilingChannel>,
    frames: Vec<ProfilingFrame>,
}

impl ProfilingTrace {
    /// The name the trace was started with.
    pub fn trace_name(&self) -> &str {
        &self.trace_name
    }

    /// The channels the trace gathers.
    pub fn channels(&self) -> &[ProfilingChannel] {
        &self.channels
    }

    /// The frames gathered so far, oldest first.
    pub fn frames(&self) -> &[ProfilingFrame] {
        &self.frames
    }

    /// How long the trace covers, in milliseconds: the elapsed time of its
    /// last frame, or `0.0` when it gathered none.
    pub fn duration_ms(&self) -> f64 {
        self.frames.last().map_or(0.0, |frame| frame.elapsed_ms)
    }
}

/// Every trace the profiling system gathered, finished or still running.
///
/// A trace appears here with its first gathered frame and stays after it ends,
/// so [`ProfilingManager::export_trace`] can write it later. The resource is
/// not serializable: it holds the measurement buffers themselves, and a trace
/// leaves the process only as the file it streamed or was exported to.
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
    ///
    /// Two traces can carry one name; the one started last is the one this
    /// returns.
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
    ///
    /// A trace that is still running loses the frames it gathered before this
    /// call and begins a fresh entry with its next one.
    pub fn clear(&mut self) {
        self.traces.clear();
    }

    /// Adds `frame` to the trace that is gathering.
    ///
    /// `starts_trace` is true for the first frame of a trace: that always
    /// begins a new entry, so a trace whose name was used before never grows
    /// the older trace with the same name.
    fn record_frame(
        &mut self,
        trace_name: &str,
        channels: ChannelSelection,
        frame: ProfilingFrame,
        starts_trace: bool,
    ) {
        if !starts_trace {
            if let Some(trace) = self
                .traces
                .iter_mut()
                .rev()
                .find(|trace| trace.trace_name() == trace_name)
            {
                trace.frames.push(frame);
                return;
            }
        }
        self.traces.push(ProfilingTrace {
            trace_name: trace_name.to_owned(),
            channels: channels.channels(),
            frames: vec![frame],
        });
    }
}

// =============================================================================
// ProfilingManager
// =============================================================================

/// Starts, stops, snapshots and exports profiling traces.
///
/// The engine inserts this resource with the world, so every project has one.
/// A started trace gathers the channels it asked for, one [`ProfilingFrame`]
/// per engine frame, into [`ProfilingStorage`]:
///
/// ```no_run
/// # use pill_engine::*;
/// # fn start_a_trace(world: &mut World) {
/// let Some(manager) = world.get_resource_mut::<ProfilingManager>() else {
///     return;
/// };
/// manager
///     .start_trace()
///     .trace_name("physics")
///     .frame_duration(300)
///     .gather([ProfilingChannel::FrameTime, ProfilingChannel::SystemDurations])
///     .stream_to_file("traces/physics.jsonl", 250, 1)
///     .start()
///     .expect("the trace file is creatable");
/// # }
/// ```
///
/// A trace ends when its frame or millisecond duration is reached or when
/// [`ProfilingManager::end_trace`] is called; a trace that names neither
/// duration runs until then. After it ends it stays in the storage.
#[derive(Debug, Default)]
pub struct ProfilingManager {
    /// The trace that is gathering, when one is running.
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
    ///
    /// A trace that is already running ends first and stays in the storage.
    pub fn start_trace(&mut self) -> TraceBuilder<'_> {
        TraceBuilder {
            manager: self,
            trace_name: None,
            ms_duration: None,
            frame_duration: None,
            stream: None,
            selection: None,
        }
    }

    /// Ends the trace that is running and writes its stream file's end line.
    ///
    /// Does nothing when no trace is running. The trace stays in
    /// [`ProfilingStorage`].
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
    /// It gathers every channel and stays in [`ProfilingStorage`] under the
    /// name `snapshot`.
    ///
    /// # Errors
    ///
    /// Returns [`ProfilingError::FileIo`] when `file_path` cannot be created
    /// or written. No trace starts then, and a trace that was already running
    /// keeps running.
    pub fn snapshot(&mut self, file_path: impl AsRef<Path>) -> Result<(), ProfilingError> {
        self.start_trace()
            .trace_name(SNAPSHOT_TRACE_NAME)
            .frame_duration(1)
            .stream_to_file(file_path.as_ref(), 0, 1)
            .start()
    }

    /// Writes the stored trace named `trace_name` to `file_path`.
    ///
    /// The file holds the lines [`TraceBuilder::stream_to_file`] writes: a
    /// header, the trace's frames, and an end line.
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
        let mut text = header_line(trace.trace_name(), trace.channels());
        text.push('\n');
        for frame in trace.frames() {
            text.push_str(&frame_line(frame));
            text.push('\n');
        }
        text.push_str(&end_line(trace.frames().len() as u64, trace.duration_ms()));
        text.push('\n');
        write_file(path, &text)
    }

    /// Whether the trace that is running gathers the render graph, so a host
    /// knows to ask the renderer for a capture of the frame it draws next.
    pub fn gathers_render_graph(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.channels.contains(ProfilingChannel::GpuRenderGraph))
    }

    /// Hands the render graph document of a frame the renderer drew to the
    /// trace that is running.
    ///
    /// The next frame the trace gathers carries the document. A call made
    /// while no trace gathers the render graph is ignored.
    pub fn attach_render_graph(&mut self, render_graph_json: String) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        if active.channels.contains(ProfilingChannel::GpuRenderGraph) {
            active.pending_render_graph = Some(render_graph_json);
        }
    }

    /// What one gather pass needs from the running trace, copied out so the
    /// manager is not borrowed while the storage is written.
    fn gather_settings(&self) -> Option<GatherSettings> {
        let active = self.active.as_ref()?;
        Some(GatherSettings {
            trace_name: Arc::clone(&active.trace_name),
            channels: active.channels,
            starts_trace: active.frames_gathered == 0,
        })
    }

    /// Stamps and records one gathered frame: its time since the trace
    /// started, the render graph a host handed over, the stream write, and the
    /// trace's end once its duration is up. Answers the frame for the storage.
    fn record_gathered_frame(
        &mut self,
        frame_number: u64,
        samples: Vec<ProfilingSample>,
    ) -> Option<ProfilingFrame> {
        let (frame, reached_duration) = {
            let active = self.active.as_mut()?;
            let elapsed_ms = active.started_at.elapsed().as_secs_f64() * 1000.0;
            active.frames_gathered = active.frames_gathered.saturating_add(1);
            active.last_elapsed_ms = elapsed_ms;
            let frame = ProfilingFrame {
                frame_number,
                elapsed_ms,
                samples,
                render_graph: active.pending_render_graph.take(),
            };
            if let Some(stream) = active.stream.as_mut() {
                stream.write_frame(&frame, active.frames_gathered);
            }
            let reached_duration = active.duration_reached(elapsed_ms);
            (frame, reached_duration)
        };
        if reached_duration {
            self.end_active_trace();
        }
        Some(frame)
    }

    /// Starts a trace with the options a builder collected.
    fn start_configured_trace(
        &mut self,
        trace_name: Arc<str>,
        channels: ChannelSelection,
        ms_duration: Option<f64>,
        frame_duration: Option<u64>,
        stream: Option<StreamOptions>,
    ) -> Result<(), ProfilingError> {
        // Step 1: Open the stream file and write its header first, so a trace
        // whose file cannot be written starts nothing and leaves a trace that
        // is already running alone.
        let stream = match stream {
            Some(options) => Some(TraceStream::create(&options, &trace_name, channels)?),
            None => None,
        };
        // Step 2: End the trace that is running before the new one starts.
        self.end_active_trace();
        // Step 3: Begin gathering for the new trace.
        start_recording_samples();
        let channel_list: Vec<&str> = channels
            .channels()
            .iter()
            .map(|channel| channel.as_str())
            .collect();
        let stream_path = stream
            .as_ref()
            .map_or_else(String::new, |stream| stream.path.display().to_string());
        info!(
            target: telemetry_target::ENGINE,
            trace = %trace_name,
            channels = %channel_list.join(","),
            stream = %stream_path,
            "[engine] profiling trace started"
        );
        self.active = Some(ActiveTrace {
            trace_name,
            channels,
            started_at: Instant::now(),
            ms_duration,
            frame_duration,
            frames_gathered: 0,
            last_elapsed_ms: 0.0,
            stream,
            pending_render_graph: None,
        });
        Ok(())
    }

    /// Ends the running trace, writing its stream file's end line and stopping
    /// the recorder's collection.
    fn end_active_trace(&mut self) {
        let Some(mut active) = self.active.take() else {
            return;
        };
        if let Some(stream) = active.stream.as_mut() {
            stream.finish(active.frames_gathered, active.last_elapsed_ms);
        }
        stop_recording_samples();
        info!(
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
    /// The name the trace is stored and exported under.
    trace_name: Arc<str>,
    /// Which channels the trace gathers.
    channels: ChannelSelection,
    /// When the trace started, on the platform clock.
    started_at: Instant,
    /// End the trace after this many milliseconds, when set.
    ms_duration: Option<f64>,
    /// End the trace after this many gathered frames, when set.
    frame_duration: Option<u64>,
    /// Frames gathered so far.
    frames_gathered: u64,
    /// Milliseconds since the trace started at its last gathered frame; the
    /// duration the trace covers.
    last_elapsed_ms: f64,
    /// The file the frames stream to, when they do.
    stream: Option<TraceStream>,
    /// The render graph document a host handed over since the last gather.
    pending_render_graph: Option<String>,
}

impl ActiveTrace {
    /// Whether the trace gathered what it asked for: its millisecond duration
    /// has passed or its frame count is reached.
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

/// What one gather pass copies out of the running trace.
struct GatherSettings {
    /// The name of the trace the frame belongs to.
    trace_name: Arc<str>,
    /// The channels the trace gathers.
    channels: ChannelSelection,
    /// Whether this frame is the trace's first, which begins a new entry in
    /// the storage.
    starts_trace: bool,
}

// =============================================================================
// TraceBuilder
// =============================================================================

/// Configures a trace before it starts; see
/// [`ProfilingManager::start_trace`].
///
/// Every option has a default: the trace is named `trace`, runs until
/// [`ProfilingManager::end_trace`], writes no file and gathers every channel.
pub struct TraceBuilder<'a> {
    manager: &'a mut ProfilingManager,
    trace_name: Option<String>,
    ms_duration: Option<f64>,
    frame_duration: Option<u64>,
    stream: Option<StreamOptions>,
    selection: Option<ChannelSelection>,
}

/// Where and how a trace streams while it runs.
#[derive(Debug, Clone)]
struct StreamOptions {
    path: PathBuf,
    flush_frequency_ms: u64,
    frame_frequency: u32,
}

impl TraceBuilder<'_> {
    /// Names the trace. [`ProfilingStorage`] and
    /// [`ProfilingManager::export_trace`] find a trace by this name.
    ///
    /// Defaults to `trace`.
    pub fn trace_name(mut self, trace_name: impl Into<String>) -> Self {
        self.trace_name = Some(trace_name.into());
        self
    }

    /// Ends the trace once `duration_ms` milliseconds have passed since it
    /// started.
    ///
    /// The trace ends on the first frame gathered after that, so it covers at
    /// least that long and up to one frame more. Without it the trace runs
    /// until [`ProfilingManager::end_trace`].
    pub fn ms_duration(mut self, duration_ms: f64) -> Self {
        self.ms_duration = Some(duration_ms);
        self
    }

    /// Ends the trace once it has gathered `frames` frames.
    ///
    /// Without it the trace runs until [`ProfilingManager::end_trace`].
    pub fn frame_duration(mut self, frames: u64) -> Self {
        self.frame_duration = Some(frames);
        self
    }

    /// Streams the trace to `file_path` while it runs.
    ///
    /// The file holds the trace file's header at once, then one JSON line per
    /// frame the stream takes: every `frame_frequency`th gathered frame,
    /// counting from the first (`1` writes every frame), and the file is
    /// flushed to disk whenever `flush_frequency_ms` milliseconds have passed
    /// since the previous flush (`0` flushes every write). The end line is
    /// written and flushed when the trace ends.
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

    /// Gathers only `channels`.
    ///
    /// A channel whose source this build does not have is skipped. Without
    /// this call the trace gathers every channel.
    pub fn gather(mut self, channels: impl IntoIterator<Item = ProfilingChannel>) -> Self {
        self.selection = Some(ChannelSelection::from_channels(channels));
        self
    }

    /// Starts the trace; it is kept in [`ProfilingStorage`] from its first
    /// gathered frame.
    ///
    /// # Errors
    ///
    /// Returns [`ProfilingError::FileIo`] when the stream file cannot be
    /// created or its header cannot be written. Nothing starts then, and a
    /// trace that was already running keeps running.
    pub fn start(self) -> Result<(), ProfilingError> {
        let TraceBuilder {
            manager,
            trace_name,
            ms_duration,
            frame_duration,
            stream,
            selection,
        } = self;
        manager.start_configured_trace(
            Arc::from(trace_name.unwrap_or_else(|| DEFAULT_TRACE_NAME.to_owned())),
            selection.unwrap_or(ChannelSelection::ALL),
            ms_duration,
            frame_duration,
            stream,
        )
    }
}

// =============================================================================
// TraceStream
// =============================================================================

/// The file a trace streams its frames to while it runs.
#[derive(Debug)]
struct TraceStream {
    /// The file's path, for the warning a failed write produces.
    path: PathBuf,
    file: BufWriter<File>,
    /// Milliseconds between flushes to disk.
    flush_frequency_ms: u64,
    /// Every Nth gathered frame is written; `1` writes every frame.
    frame_frequency: u64,
    /// Milliseconds since the trace started at the last flush.
    last_flush_elapsed_ms: f64,
    /// Whether a write failed; a failed stream logs once and writes no more.
    failed: bool,
}

impl TraceStream {
    /// Creates (or truncates) the file at `options.path` and writes the
    /// trace file's header line into it.
    ///
    /// # Errors
    ///
    /// Returns [`ProfilingError::FileIo`] when the file cannot be created or
    /// the header cannot be written.
    fn create(
        options: &StreamOptions,
        trace_name: &str,
        channels: ChannelSelection,
    ) -> Result<Self, ProfilingError> {
        let path = options.path.clone();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|source| file_io_error(&path, source))?;
            }
        }
        let mut file = File::create(&path).map_err(|source| file_io_error(&path, source))?;
        let mut header = header_line(trace_name, &channels.channels());
        header.push('\n');
        file.write_all(header.as_bytes())
            .map_err(|source| file_io_error(&path, source))?;
        file.flush()
            .map_err(|source| file_io_error(&path, source))?;
        Ok(Self {
            path,
            file: BufWriter::new(file),
            flush_frequency_ms: options.flush_frequency_ms,
            frame_frequency: u64::from(options.frame_frequency.max(1)),
            last_flush_elapsed_ms: 0.0,
            failed: false,
        })
    }

    /// Writes one gathered frame's line, when its number is one the stream
    /// takes, and flushes the file when a flush is due.
    fn write_frame(&mut self, frame: &ProfilingFrame, frames_gathered: u64) {
        let takes_frame = frames_gathered
            .saturating_sub(1)
            .is_multiple_of(self.frame_frequency);
        if takes_frame {
            let mut line = frame_line(frame);
            line.push('\n');
            self.write_text(&line);
        }
        if frame.elapsed_ms - self.last_flush_elapsed_ms >= self.flush_frequency_ms as f64 {
            self.flush();
            self.last_flush_elapsed_ms = frame.elapsed_ms;
        }
    }

    /// Writes the trace file's end line and flushes the file.
    fn finish(&mut self, frames_gathered: u64, duration_ms: f64) {
        let mut line = end_line(frames_gathered, duration_ms);
        line.push('\n');
        self.write_text(&line);
        self.flush();
    }

    /// Appends `text` to the file, noting a failure once.
    fn write_text(&mut self, text: &str) {
        if self.failed {
            return;
        }
        if let Err(error) = self.file.write_all(text.as_bytes()) {
            self.failed = true;
            warn!(
                target: telemetry_target::ENGINE,
                path = %self.path.display(),
                %error,
                "[engine] profiling trace stream cannot write"
            );
        }
    }

    /// Flushes the lines buffered so far to disk, noting a failure once.
    fn flush(&mut self) {
        if self.failed {
            return;
        }
        if let Err(error) = self.file.flush() {
            self.failed = true;
            warn!(
                target: telemetry_target::ENGINE,
                path = %self.path.display(),
                %error,
                "[engine] profiling trace stream cannot flush"
            );
        }
    }
}

// =============================================================================
// Gathering
// =============================================================================

/// Gathers one frame for the trace that is running, when one is.
///
/// [`Engine::process_frame`](crate::Engine::process_frame) calls this at the
/// end of every frame, after the frame's own telemetry was recorded, so the
/// frame holds every value the recorder took since the previous gather.
pub(crate) fn gather_frame(world: &mut World) {
    // Step 1: Copy out what the running trace gathers and how its frame is
    // named. Nothing is borrowed across the steps below, because the storage
    // and the manager are two resources of one world.
    let Some(settings) = world
        .get_resource::<ProfilingManager>()
        .and_then(ProfilingManager::gather_settings)
    else {
        return;
    };
    // Step 2: Take the values the recorder kept since the last gather and
    // keep the ones a selected channel names.
    let samples = take_selected_samples(settings.channels);
    // Step 3: Stamp the frame and hand it to the stream.
    let frame_number = world
        .get_resource::<crate::time::Time>()
        .map_or(0, |time| time.frame_count());
    let Some(frame) = world
        .get_resource_mut::<ProfilingManager>()
        .and_then(|manager| manager.record_gathered_frame(frame_number, samples))
    else {
        return;
    };
    // Step 4: Keep the frame, so it survives the trace's end.
    if let Some(storage) = world.get_resource_mut::<ProfilingStorage>() {
        storage.record_frame(
            &settings.trace_name,
            settings.channels,
            frame,
            settings.starts_trace,
        );
    }
}

/// The recorded values a selected channel names, in the order recorded.
fn take_selected_samples(channels: ChannelSelection) -> Vec<ProfilingSample> {
    pill_core::capture::take_profiling_samples()
        .into_iter()
        .filter_map(|sample| {
            let channel = channel_of_metric_name(&sample.name)?;
            channels.contains(channel).then_some(ProfilingSample {
                name: sample.name,
                value: sample.value,
            })
        })
        .collect()
}

/// The channel a recorded metric belongs to, or `None` for a metric no
/// channel gathers.
fn channel_of_metric_name(metric_name: &str) -> Option<ProfilingChannel> {
    if metric_name.starts_with("ecs.system_time_ms") {
        return Some(ProfilingChannel::SystemDurations);
    }
    if metric_name.starts_with("renderer.gpu_pass_ms") {
        return Some(ProfilingChannel::GpuPassTimes);
    }
    match metric_name {
        "engine.fps" => Some(ProfilingChannel::Fps),
        "engine.frame_time_ms"
        | "engine.loop_period_ms"
        | "engine.present_time_ms"
        | "ecs.frame_time_ms" => Some(ProfilingChannel::FrameTime),
        "ecs.entities" => Some(ProfilingChannel::EntityCount),
        "ecs.storage.archetypes" => Some(ProfilingChannel::ArchetypeCount),
        "ecs.components" => Some(ProfilingChannel::ComponentCount),
        "ecs.systems" => Some(ProfilingChannel::SystemCount),
        "renderer.gpu_ms" => Some(ProfilingChannel::GpuPassTimes),
        "renderer.passes"
        | "renderer.passes_with_draws"
        | "renderer.triangles"
        | "renderer.instance_bytes" => Some(ProfilingChannel::GpuDrawCalls),
        _ => None,
    }
}

/// Starts the shared capture module keeping values for a running trace,
/// dropping whatever it kept before.
fn start_recording_samples() {
    pill_core::capture::begin_profiling_collection();
}

/// Stops the shared capture module keeping values and drops the ones not
/// drained.
fn stop_recording_samples() {
    pill_core::capture::end_profiling_collection();
}

// =============================================================================
// Trace File
// =============================================================================

/// The trace file's header line: the format, the trace's name and the
/// channels it gathers.
fn header_line(trace_name: &str, channels: &[ProfilingChannel]) -> String {
    let channel_names: Vec<String> = channels
        .iter()
        .map(|channel| json_string(channel.as_str()))
        .collect();
    format!(
        "{{\"format\":\"{TRACE_FORMAT_NAME}\",\"version\":{TRACE_FORMAT_VERSION},\"name\":{},\"channels\":[{}]}}",
        json_string(trace_name),
        channel_names.join(",")
    )
}

/// One gathered frame as a trace file line.
fn frame_line(frame: &ProfilingFrame) -> String {
    let mut line = format!(
        "{{\"frame\":{},\"elapsed_ms\":{},\"samples\":[",
        frame.frame_number,
        json_number(frame.elapsed_ms)
    );
    for (index, sample) in frame.samples.iter().enumerate() {
        if index > 0 {
            line.push(',');
        }
        line.push_str("{\"name\":");
        line.push_str(&json_string(&sample.name));
        line.push_str(",\"value\":");
        line.push_str(&json_number(sample.value));
        line.push('}');
    }
    line.push(']');
    if let Some(render_graph) = &frame.render_graph {
        line.push_str(",\"render_graph\":");
        line.push_str(render_graph);
    }
    line.push('}');
    line
}

/// The trace file's end line: how many frames the trace gathered and how long
/// it ran.
fn end_line(frames_gathered: u64, duration_ms: f64) -> String {
    format!(
        "{{\"end\":true,\"frames\":{frames_gathered},\"duration_ms\":{}}}",
        json_number(duration_ms)
    )
}

/// Creates (or truncates) `path` and writes `text` into it.
///
/// # Errors
///
/// Returns [`ProfilingError::FileIo`] when the parent directory cannot be
/// created, or the file cannot be created or written.
fn write_file(path: &Path, text: &str) -> Result<(), ProfilingError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|source| file_io_error(path, source))?;
        }
    }
    let mut file = File::create(path).map_err(|source| file_io_error(path, source))?;
    file.write_all(text.as_bytes())
        .map_err(|source| file_io_error(path, source))?;
    file.flush().map_err(|source| file_io_error(path, source))?;
    Ok(())
}

/// The error a failed file operation on `path` returns.
fn file_io_error(path: &Path, source: std::io::Error) -> ProfilingError {
    ProfilingError::FileIo {
        path: path.to_path_buf(),
        source,
    }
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

// =============================================================================
// Errors
// =============================================================================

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

    // Current crate
    use super::*;

    /// Held by every test that starts a trace: the recorder's collection and
    /// the buffer it fills are process-wide, so two traces must not gather at
    /// the same time.
    static TRACE_TEST_LOCK: Mutex<()> = Mutex::new(());

    /// Serializes the tests that start a trace.
    fn trace_test_lock() -> MutexGuard<'static, ()> {
        TRACE_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A trace file path in the temporary directory that no other test uses.
    fn temp_trace_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "pill_profiling_trace_{}_{name}.jsonl",
            std::process::id()
        ))
    }

    /// The engine's profiling manager.
    fn manager(engine: &Engine) -> &ProfilingManager {
        engine
            .world()
            .get_resource::<ProfilingManager>()
            .expect("the engine inserts the profiling manager")
    }

    /// The engine's profiling storage.
    fn storage(engine: &Engine) -> &ProfilingStorage {
        engine
            .world()
            .get_resource::<ProfilingStorage>()
            .expect("the engine inserts the profiling storage")
    }

    /// Starts a trace through the builder `configure` finishes.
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

    /// Frames gather into the storage and the trace ends at its frame
    /// duration, lasting past it.
    #[test]
    fn frames_gather_into_the_storage_and_end_at_the_frame_duration() {
        let _guard = trace_test_lock();
        let mut engine = Engine::new();
        start_trace(&mut engine, |builder| {
            builder.trace_name("gathered").frame_duration(2)
        })
        .expect("a trace without a file cannot fail to start");

        engine.process_frame().expect("the frame runs");
        assert!(
            manager(&engine).is_tracing(),
            "one frame is not the trace's duration"
        );
        engine.process_frame().expect("the frame runs");
        assert!(
            !manager(&engine).is_tracing(),
            "the trace ends on the frame that reaches its frame duration"
        );

        let storage = storage(&engine);
        assert_eq!(storage.len(), 1, "the trace is kept after it ended");
        let trace = storage.trace("gathered").expect("the trace is stored");
        assert_eq!(trace.channels(), ProfilingChannel::ALL);
        let frame_numbers: Vec<u64> = trace
            .frames()
            .iter()
            .map(|frame| frame.frame_number)
            .collect();
        assert_eq!(frame_numbers, vec![1, 2]);
    }

    /// A millisecond duration ends the trace at the first gather after it
    /// passed.
    #[test]
    fn a_millisecond_duration_ends_the_trace_at_the_first_gather_after_it_passed() {
        let _guard = trace_test_lock();
        let mut engine = Engine::new();
        start_trace(&mut engine, |builder| {
            builder.trace_name("timed").ms_duration(0.0)
        })
        .expect("a trace without a file cannot fail to start");

        engine.process_frame().expect("the frame runs");

        assert!(!manager(&engine).is_tracing());
        let trace = storage(&engine)
            .trace("timed")
            .expect("the trace is stored");
        assert_eq!(trace.frames().len(), 1);
    }

    /// Starting a trace ends the one that was running, and a reused name
    /// begins a new trace instead of growing the older one.
    #[test]
    fn starting_a_trace_ends_the_one_that_is_running() {
        let _guard = trace_test_lock();
        let mut engine = Engine::new();
        start_trace(&mut engine, |builder| builder.trace_name("first"))
            .expect("a trace without a file cannot fail to start");
        engine.process_frame().expect("the frame runs");

        start_trace(&mut engine, |builder| {
            builder.trace_name("first").frame_duration(1)
        })
        .expect("a trace without a file cannot fail to start");
        assert_eq!(manager(&engine).active_trace_name(), Some("first"));
        engine.process_frame().expect("the frame runs");

        let storage = storage(&engine);
        assert_eq!(storage.len(), 2, "the reused name begins a second trace");
        let trace = storage
            .trace("first")
            .expect("the newest trace is looked up");
        assert_eq!(
            trace.frames().len(),
            1,
            "the new trace never grows the older one"
        );
        assert!(!manager(&engine).is_tracing());
    }

    /// The stream writes every Nth frame, counting from the first, and ends
    /// with the trace file's end line.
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
            engine.process_frame().expect("the frame runs");
        }

        let text = std::fs::read_to_string(&path).expect("the trace file is readable");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4, "{text}");
        assert!(
            lines[0].starts_with(
                "{\"format\":\"pill-profiling-trace\",\"version\":1,\"name\":\"streamed\""
            ),
            "{}",
            lines[0]
        );
        assert!(lines[1].contains("\"frame\":1,"), "{}", lines[1]);
        assert!(lines[2].contains("\"frame\":3,"), "{}", lines[2]);
        assert!(
            lines[3].starts_with("{\"end\":true,\"frames\":4,"),
            "{}",
            lines[3]
        );
        let _ = std::fs::remove_file(&path);
    }

    /// A snapshot gathers one frame into the file and a trace in the storage,
    /// and ends there.
    #[test]
    fn a_snapshot_writes_one_frame_and_ends_the_trace() {
        let _guard = trace_test_lock();
        let path = temp_trace_path("snapshot");
        let mut engine = Engine::new();
        engine
            .world_mut()
            .get_resource_mut::<ProfilingManager>()
            .expect("the engine inserts the profiling manager")
            .snapshot(&path)
            .expect("the snapshot file is creatable");
        engine.process_frame().expect("the frame runs");
        engine.process_frame().expect("the frame runs");

        assert!(!manager(&engine).is_tracing());
        let text = std::fs::read_to_string(&path).expect("the snapshot file is readable");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        assert!(lines[1].contains("\"frame\":1,"), "{}", lines[1]);
        assert!(
            lines[2].starts_with("{\"end\":true,\"frames\":1,"),
            "{}",
            lines[2]
        );
        let trace = storage(&engine)
            .trace("snapshot")
            .expect("the snapshot is kept in the storage");
        assert_eq!(trace.frames().len(), 1);
        let _ = std::fs::remove_file(&path);
    }

    /// An exported trace holds the same lines the stream writes, and an
    /// unknown name is refused by name.
    #[test]
    fn export_trace_writes_the_stored_trace_and_refuses_an_unknown_name() {
        let _guard = trace_test_lock();
        let export_path = temp_trace_path("exported");
        let mut engine = Engine::new();
        start_trace(&mut engine, |builder| {
            builder.trace_name("exported").frame_duration(2)
        })
        .expect("a trace without a file cannot fail to start");
        engine.process_frame().expect("the frame runs");
        engine.process_frame().expect("the frame runs");

        manager(&engine)
            .export_trace(storage(&engine), "exported", &export_path)
            .expect("a stored trace is exportable");
        match manager(&engine).export_trace(storage(&engine), "missing", &export_path) {
            Err(ProfilingError::TraceNotFound { trace_name }) => assert_eq!(trace_name, "missing"),
            other => panic!("an unknown trace is refused by name, got {other:?}"),
        }

        let text = std::fs::read_to_string(&export_path).expect("the export is readable");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4, "{text}");
        assert!(
            lines[0].starts_with(
                "{\"format\":\"pill-profiling-trace\",\"version\":1,\"name\":\"exported\""
            ),
            "{}",
            lines[0]
        );
        assert!(lines[1].contains("\"frame\":1,"), "{}", lines[1]);
        assert!(lines[2].contains("\"frame\":2,"), "{}", lines[2]);
        assert!(
            lines[3].starts_with("{\"end\":true,\"frames\":2,"),
            "{}",
            lines[3]
        );
        for line in &lines {
            let value: serde_json::Value =
                serde_json::from_str(line).expect("every trace line is one JSON object");
            assert!(value.is_object());
        }
        let _ = std::fs::remove_file(&export_path);
    }

    /// A render graph handed to the trace lands on the next frame it gathers
    /// and on no other.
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
        .expect("a trace without a file cannot fail to start");
        assert!(manager(&engine).gathers_render_graph());
        engine
            .world_mut()
            .get_resource_mut::<ProfilingManager>()
            .expect("the engine inserts the profiling manager")
            .attach_render_graph("{\"schema_version\":1}".to_owned());
        engine.process_frame().expect("the frame runs");
        engine.process_frame().expect("the frame runs");

        let trace = storage(&engine)
            .trace("graphed")
            .expect("the trace is stored");
        assert_eq!(
            trace.frames()[0].render_graph.as_deref(),
            Some("{\"schema_version\":1}")
        );
        assert_eq!(
            trace.frames()[1].render_graph,
            None,
            "the document belongs to one frame only"
        );
    }

    /// A trace that does not gather the render graph neither asks a host for
    /// it nor keeps one handed over.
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
        .expect("a trace without a file cannot fail to start");
        assert!(!manager(&engine).gathers_render_graph());
        engine
            .world_mut()
            .get_resource_mut::<ProfilingManager>()
            .expect("the engine inserts the profiling manager")
            .attach_render_graph("{\"schema_version\":1}".to_owned());
        engine.process_frame().expect("the frame runs");

        let trace = storage(&engine)
            .trace("no_graph")
            .expect("the trace is stored");
        assert_eq!(trace.frames()[0].render_graph, None);
    }

    /// Every channel names the metrics it gathers, and a metric no channel
    /// names stays out of a trace.
    #[test]
    fn channels_name_the_metrics_they_gather() {
        assert_eq!(
            channel_of_metric_name("engine.fps"),
            Some(ProfilingChannel::Fps)
        );
        assert_eq!(
            channel_of_metric_name("engine.frame_time_ms"),
            Some(ProfilingChannel::FrameTime)
        );
        assert_eq!(
            channel_of_metric_name("ecs.frame_time_ms"),
            Some(ProfilingChannel::FrameTime)
        );
        assert_eq!(
            channel_of_metric_name("ecs.entities"),
            Some(ProfilingChannel::EntityCount)
        );
        assert_eq!(
            channel_of_metric_name("ecs.storage.archetypes"),
            Some(ProfilingChannel::ArchetypeCount)
        );
        assert_eq!(
            channel_of_metric_name("ecs.components"),
            Some(ProfilingChannel::ComponentCount)
        );
        assert_eq!(
            channel_of_metric_name("ecs.systems"),
            Some(ProfilingChannel::SystemCount)
        );
        assert_eq!(
            channel_of_metric_name("ecs.system_time_ms{system=physics}"),
            Some(ProfilingChannel::SystemDurations)
        );
        assert_eq!(
            channel_of_metric_name("renderer.gpu_ms"),
            Some(ProfilingChannel::GpuPassTimes)
        );
        assert_eq!(
            channel_of_metric_name("renderer.gpu_pass_ms{pass=shadow}"),
            Some(ProfilingChannel::GpuPassTimes)
        );
        assert_eq!(
            channel_of_metric_name("renderer.passes_with_draws"),
            Some(ProfilingChannel::GpuDrawCalls)
        );
        assert_eq!(channel_of_metric_name("open_world.rail.progress"), None);
    }

    /// The gather keeps only what a selected channel names, and the engine's
    /// own numbers reach it in every build - without the `metrics` feature
    /// too, which is the only posture a shipped game has.
    ///
    /// Other tests run frames on their own threads while this trace collects,
    /// so their values can join this frame; the assertions therefore check
    /// which names appear, never how many.
    #[test]
    fn a_channel_selection_gathers_only_the_selected_metrics() {
        let _guard = trace_test_lock();
        let mut engine = Engine::new();

        start_trace(&mut engine, |builder| {
            builder
                .trace_name("entities_only")
                .frame_duration(1)
                .gather([ProfilingChannel::EntityCount])
        })
        .expect("a trace without a file cannot fail to start");
        engine.process_frame().expect("the frame runs");
        let trace = storage(&engine)
            .trace("entities_only")
            .expect("the trace is stored");
        let sample_names: Vec<&str> = trace.frames()[0]
            .samples
            .iter()
            .map(|sample| sample.name.as_str())
            .collect();
        assert!(
            sample_names.contains(&"ecs.entities"),
            "the entity-count channel gathers the engine's own count: {sample_names:?}"
        );
        assert!(
            sample_names.iter().all(|name| *name == "ecs.entities"),
            "no other channel's value joins an entity-count trace: {sample_names:?}"
        );

        start_trace(&mut engine, |builder| {
            builder
                .trace_name("frame_time_only")
                .frame_duration(1)
                .gather([ProfilingChannel::FrameTime])
        })
        .expect("a trace without a file cannot fail to start");
        engine.process_frame().expect("the frame runs");
        let trace = storage(&engine)
            .trace("frame_time_only")
            .expect("the trace is stored");
        let sample_names: Vec<&str> = trace.frames()[0]
            .samples
            .iter()
            .map(|sample| sample.name.as_str())
            .collect();
        assert!(
            sample_names.contains(&"ecs.frame_time_ms"),
            "the frame-time channel gathers the engine's own pass: {sample_names:?}"
        );
        assert!(
            !sample_names.contains(&"ecs.entities"),
            "the entity count stays out of a frame-time trace: {sample_names:?}"
        );
    }
}
