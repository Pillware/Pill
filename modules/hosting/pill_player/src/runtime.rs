//! Engine ownership and the frame every build runs.
//!
//! # Responsibilities
//!
//! - Own the [`Engine`] at a stable address, and whatever must outlive it.
//! - Start a statically linked project ([`setup`]).
//! - Mount a project's asset pack and index it ([`mount_asset_pack`]).
//! - Run one frame: systems, deferred commands, failure reporting, frame
//!   statistics ([`Runtime::run_frame_from`]).
//! - Define [`FrameDriver`], the interface a frontend's loop drives.
//!
//! # Design
//!
//! The development host wraps a [`Runtime`] and does its reload work around
//! the frame; a shipping build runs one itself, or the runtime wrapped by the
//! renderer when it draws. Both reach the same frame code, so a shipped game
//! runs its systems the same way the game did while it was developed.

// Standard library
use std::any::Any;
use std::collections::HashMap;
use std::time::Duration;

// External crates
use pill_core::error::{ConfigError, EngineMessage, HostError};
use pill_core::platform::Instant;
use pill_core::telemetry::{log_block, telemetry_target};
use pill_core::{error, info};
use pill_engine::{Engine, InputEvent, RumbleRequest, World};
use pill_renderer_api::{CameraBinding, SurfaceCameras, SurfaceId};
#[cfg(feature = "rendering")]
use pill_renderer_api::{RenderViewport, RendererError, SurfaceOptions};

// Current crate
use crate::StaticProject;

// =============================================================================
// Constants
// =============================================================================

/// Minimum interval between repeated frame-error reports.
const FRAME_ERROR_REPORT_INTERVAL: Duration = Duration::from_secs(1);

/// How long one frame-statistics window lasts, in seconds.
const FRAME_REPORT_INTERVAL_SECONDS: f64 = 3.0;

// =============================================================================
// FrameDriver
// =============================================================================

/// What a frontend's loop needs from whatever runs the game.
///
/// [`Runtime`] implements it for a shipping build, its windowed counterpart
/// does too, and so does the development host. One frontend loop can therefore
/// drive any of them.
pub trait FrameDriver {
    /// What a frame can fail with; a headless runtime cannot fail at all.
    type Error: std::error::Error + 'static;

    /// Run one frame.
    ///
    /// The driver logs the frame statistics itself, once per reporting window,
    /// so no frontend has to carry them.
    ///
    /// # Errors
    ///
    /// Returns the driver's error when the frame could not be completed. A
    /// windowed driver returns its renderer's error.
    fn run_frame(&mut self) -> Result<(), Self::Error>;

    /// The engine this driver runs.
    ///
    /// Required, because the default methods below are written in terms of it:
    /// a driver that reached its engine another way would have to write them
    /// all again.
    fn engine_mut(&mut self) -> &mut Engine;

    /// Queue an input event for the next frame.
    ///
    /// Implemented through [`Self::engine_mut`], so every driver delivers
    /// input the same way and a frontend cannot forget to forward it.
    fn push_input(&mut self, event: InputEvent) {
        self.engine_mut().push_input_event(event);
    }

    /// Take the rumble requests that last frame's systems queued, so the
    /// frontend that owns the gamepads can play them.
    fn take_rumble_requests(&mut self) -> Vec<RumbleRequest> {
        self.engine_mut().take_rumble_requests()
    }

    /// Bind the camera surface `id` draws through, or remove its binding with
    /// `None`; see [`pill_renderer_api::SurfaceCameras`].
    fn set_surface_camera(&mut self, id: SurfaceId, binding: Option<CameraBinding>) {
        crate::set_surface_camera(self.engine_mut().world_mut(), id, binding);
    }
}

/// What a frontend needs from a driver that draws through a renderer.
///
/// The surface methods live here rather than on [`FrameDriver`] because a
/// headless driver has no surface to forward to, and a default that did
/// nothing on the base trait would let a windowed frontend drop every resize
/// without a word.
///
/// This is a sub-trait rather than a method on [`FrameDriver`] because the
/// renderer accessor has to be required, and a required method cannot be gated
/// on the `rendering` feature of this crate when the implementing crate cannot
/// see that feature.
#[cfg(feature = "rendering")]
pub trait WindowedFrameDriver: FrameDriver {
    /// The renderer this driver draws through.
    fn display_mut(&mut self) -> &mut crate::AttachedRenderer;

    /// Draw into another window as surface `id`; see
    /// [`crate::AttachedRenderer::attach_surface`].
    ///
    /// # Errors
    ///
    /// Returns a [`RendererError`] when the window cannot give its handles, or
    /// when the renderer fails to attach the surface. A renderer that does not
    /// draw extra surfaces is not an error: the surface waits instead.
    fn attach_surface<W: crate::RendererWindow>(
        &mut self,
        id: SurfaceId,
        window: W,
        width: u32,
        height: u32,
        surface_options: SurfaceOptions,
    ) -> Result<(), RendererError> {
        self.display_mut()
            .attach_surface(id, window, width, height, surface_options)
    }

    /// Stop drawing into surface `id`, then release its window.
    fn detach_surface(&mut self, id: SurfaceId) {
        self.display_mut().detach_surface(id);
    }

    /// Forward a physical resize of surface `id` to the renderer.
    fn resize_surface(&mut self, id: SurfaceId, width: u32, height: u32) {
        self.display_mut().resize_surface(id, width, height);
    }

    /// Restrict drawing to a region of surface `id`; `None` draws all of it.
    fn set_surface_viewport(&mut self, id: SurfaceId, viewport: Option<RenderViewport>) {
        self.display_mut().set_surface_viewport(id, viewport);
    }

    /// Mark whether surface `id` may present on the next frame; see
    /// [`crate::AttachedRenderer::set_surface_ready`].
    fn set_surface_ready(&mut self, id: SurfaceId, ready: bool) {
        self.display_mut().set_surface_ready(id, ready);
    }
}

// =============================================================================
// Runtime
// =============================================================================

/// The engine and the frame state every build needs.
pub struct Runtime {
    /// Boxed so its address stays stable when the `Runtime` moves: the
    /// development host hands loaded modules a raw pointer to it.
    engine: Box<Engine>,
    /// What an external project backend returned, kept until the engine is
    /// gone. Declared after `engine`, so the engine - and every system the
    /// backend registered - drops first.
    _project_guard: Option<Box<dyn Any>>,
    /// The renderer a windowed or panel shipping build links, paired with the
    /// owner its `rendering` system registers under; `None` when there is none.
    #[cfg(any(feature = "rendering", feature = "panel"))]
    static_renderer: Option<(crate::StaticRenderer, pill_engine::SystemOwner)>,
    /// Collapses repeated frame errors, separately for each message.
    frame_errors: FrameErrorReporter,
    /// Frames per second, measured over a reporting window.
    statistics: FrameStatistics,
    /// When the previous frame started, so the loop's period can be measured:
    /// the span from one frame's start to the next. `None` until the first
    /// frame runs, because there is no period before one.
    #[cfg(feature = "metrics")]
    last_frame_started_at: Option<Instant>,
    /// The `metrics` handles a frame records through, resolved on the first
    /// frame this runtime runs.
    #[cfg(feature = "metrics")]
    frame_metrics: Option<FrameMetricHandles>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self::new()
    }
}

impl Runtime {
    /// Creates a runtime around an empty engine.
    ///
    /// A host that registers modules and the project itself - the development
    /// host - calls this directly; [`setup`] and [`setup_with_asset_database`]
    /// start from it too.
    pub fn new() -> Self {
        // Report what machine the game is running on, warm the pool and print
        // the parallel options. What that means per target lives in one module.
        crate::startup_report::report_host_startup();
        Self {
            engine: Box::new(Engine::new()),
            _project_guard: None,
            #[cfg(any(feature = "rendering", feature = "panel"))]
            static_renderer: None,
            frame_errors: FrameErrorReporter::new(),
            statistics: FrameStatistics::new(),
            #[cfg(feature = "metrics")]
            last_frame_started_at: None,
            #[cfg(feature = "metrics")]
            frame_metrics: None,
        }
    }

    /// Read-only engine access for rendering and diagnostics.
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Mutable engine access for frontend-owned, frame-boundary work.
    pub fn engine_mut(&mut self) -> &mut Engine {
        &mut self.engine
    }

    /// The linked renderer and its owner, when a windowed or panel shipping
    /// build has one.
    #[cfg(any(feature = "rendering", feature = "panel"))]
    pub(crate) fn static_renderer(
        &self,
    ) -> Option<(crate::StaticRenderer, pill_engine::SystemOwner)> {
        self.static_renderer
    }

    /// The profile the build target gives the linked renderer, when the build
    /// named a target and that target named a profile.
    #[cfg(feature = "panel")]
    pub(crate) fn static_renderer_profile(&self) -> Option<crate::StaticRenderProfile> {
        self.static_renderer
            .and_then(|(renderer, _)| renderer.profile)
    }

    /// Run one scheduler frame and its reporting: systems, deferred commands,
    /// failure reporting, then the frame statistics.
    ///
    /// `frame_start` is when the caller's frame began. The frame-time metric
    /// measures from there, so a frontend that did work before the frame can
    /// report it, and a caller with nothing before the frame passes
    /// `Instant::now()`. The statistics are logged here, roughly every three
    /// seconds, so every frontend reports them the same way; the line is
    /// `Heartbeat | fps=N.N entity_count=M`, which the devops suites wait for
    /// and the benchmarks read. The rate keeps one decimal: at a low frame
    /// rate a whole number would round away a few percent of the measurement.
    #[cfg_attr(not(feature = "metrics"), allow(unused_variables))]
    pub fn run_frame_from(&mut self, frame_start: Instant) {
        // The loop's period, for `metrics`: from the previous frame's start to
        // this one. It is the span `Time` hands the systems and the rate a
        // frontend displays, and it covers the whole loop - this call, the
        // draw and the present, and the wait for the next redraw - where
        // `engine.frame_time_ms` covers only this call.
        #[cfg(feature = "metrics")]
        let loop_period_ms = self
            .last_frame_started_at
            .replace(frame_start)
            .map(|previous| frame_start.duration_since(previous).as_secs_f64() * 1000.0);

        // Step 1: Execute one scheduler frame and report its failures.
        if let Err(errors) = self.engine.process_frame() {
            // Deferred command failures arrive as a batch, so join them into one
            // message. The reporter then limits it like any other message.
            let summary = errors
                .iter()
                .map(EngineMessage::to_plain_message)
                .collect::<Vec<_>>()
                .join("; ");
            self.report_frame_error(&summary);
        }

        // A system can fail in the middle of a frame too. The text of each
        // failure names the system and its error, so the reporter can use it as
        // a key: it collapses repeats of one message without letting a second
        // failing system silence or flood the first.
        for failure in self.engine.drain_system_failures() {
            self.report_frame_error(&failure.to_plain_message());
        }

        // Step 2: Track and report the frame rate over the reporting window.
        let window = match self.statistics.count_frame(Instant::now()) {
            Some(window) => window,
            None => {
                // The same numbers also go through the shared `metrics`
                // recorder, which forwards them to Tracy when a profiler is
                // attached. The recorder keeps no copy, so the printed line
                // stays the only record.
                #[cfg(feature = "metrics")]
                self.record_frame_metrics(
                    frame_start.elapsed().as_secs_f64() * 1000.0,
                    loop_period_ms,
                    self.statistics.last_measured_fps(),
                );
                return;
            }
        };
        let entity_count = self.engine.world().entity_count();

        #[cfg(feature = "metrics")]
        self.record_frame_metrics(
            frame_start.elapsed().as_secs_f64() * 1000.0,
            loop_period_ms,
            window.frames_per_second,
        );

        // The frame-statistics line the devops suites wait for. It is logged
        // from here so every build reports it the same way, under the target
        // and level the project's `logging:` settings control.
        info!(
            target: telemetry_target::ENGINE,
            fps = %format_args!("{:.1}", window.frames_per_second),
            entity_count,
            "Heartbeat",
        );

        // Step 3: Where the frame's time went, when the engine records it. It
        // follows the heartbeat so a reader sees the rate and then the rows
        // that explain it, for the same window.
        self.log_frame_breakdown(window.frame_period_nanos);
    }

    /// Logs the window's frame breakdown as one block, when the engine records
    /// one.
    ///
    /// The block lists the engine's steps and every system that ran, and the
    /// sections a frontend added through `record_frame_section`; its `other`
    /// row is what the window's frame period leaves after them. Nothing is
    /// logged, and no clock is read, while the breakdown is off.
    fn log_frame_breakdown(&mut self, frame_period_nanos: u64) {
        if !self.engine.frame_breakdown_enabled() {
            return;
        }
        let breakdown = self.engine.take_frame_breakdown();
        if breakdown.is_empty() {
            return;
        }
        info!(
            target: telemetry_target::ENGINE,
            frames = breakdown.frame_count(),
            frame_ms = %format_args!("{:.3}", frame_period_nanos as f64 / 1_000_000.0),
            "{}",
            log_block("Frame breakdown", breakdown.lines(frame_period_nanos)),
        );
    }

    /// The rate the reporting window measures right now.
    ///
    /// A frontend that displays a live rate calls this - the browser's editor
    /// canvas does. The console line is logged by [`Self::run_frame_from`]
    /// itself. While the current window has counted no frame yet, this is the
    /// last completed window's rate.
    pub fn frames_per_second(&self) -> f64 {
        self.statistics.frames_per_second(Instant::now())
    }

    /// Report one per-frame engine error; see [`FrameErrorReporter::report`].
    fn report_frame_error(&mut self, message: &str) {
        for line in self.frame_errors.report(message, Instant::now()) {
            line.log();
        }
    }

    /// Record one frame's numerical state into the shared metrics recorder.
    ///
    /// Each histogram covers one span, so no series mixes two meanings. This
    /// call's span is the caller's: it runs from the `frame_start` the frontend
    /// passed in to the end of this frame's systems, so work the frontend did
    /// before the frame is part of it. The loop's period runs from the previous
    /// frame's start to this one, so it also covers the draw and the present
    /// that come after this call and the wait for the next redraw. The engine's
    /// own pass records its span as `ecs.frame_time_ms` from inside
    /// `Engine::process_frame`, and the windowed driver reports the draw and
    /// present as `engine.present_time_ms`; see [`Self::record_present_time`].
    ///
    /// The entity count is the engine's to report, for the same reason: it
    /// describes the world that pass produced, and the value is the same.
    ///
    /// `loop_period_ms` is `None` for the first frame, which has no previous
    /// start to measure from.
    #[cfg(feature = "metrics")]
    fn record_frame_metrics(&mut self, frame_time_ms: f64, loop_period_ms: Option<f64>, fps: f64) {
        let handles = self
            .frame_metrics
            .get_or_insert_with(FrameMetricHandles::resolve);
        handles.frame_time.record(frame_time_ms);
        if let Some(loop_period_ms) = loop_period_ms {
            handles.loop_period.record(loop_period_ms);
        }
        handles.frames_per_second.set(fps);
    }

    /// Record how long the draw and the present took.
    ///
    /// A driver whose present happens after [`Self::run_frame_from`] returns
    /// calls this with the span it measured: the draw and the present are
    /// outside the frame that recorded, so nothing else accounts for the part
    /// of the loop they take.
    #[cfg(all(feature = "metrics", feature = "rendering"))]
    pub fn record_present_time(&mut self, present_time: Duration) {
        let handles = self
            .frame_metrics
            .get_or_insert_with(FrameMetricHandles::resolve);
        handles
            .present_time
            .record(present_time.as_secs_f64() * 1000.0);
    }

    /// Nothing to record without the `metrics` feature; a windowed driver still
    /// times the present, and this keeps that call unconditional.
    #[cfg(all(not(feature = "metrics"), feature = "rendering"))]
    pub fn record_present_time(&mut self, _present_time: Duration) {}
}

// =============================================================================
// Frame Metric Handles
// =============================================================================

/// The `metrics` handles a frame records through, resolved once.
///
/// A `metrics::histogram!(..)` or `metrics::gauge!(..)` call looks its name up
/// in the global registry, which builds and hashes a key every time it runs.
/// That is wasted work per frame for a handle that never changes, so every name
/// is resolved on the first frame the `Runtime` runs - by then a frontend has
/// installed its recorder - and the handles are kept for the rest of its life.
#[cfg(feature = "metrics")]
struct FrameMetricHandles {
    /// The caller's frame time, from the start it passed in to the end of the
    /// systems.
    frame_time: metrics::Histogram,
    /// The loop's period, from the previous frame's start to this one.
    loop_period: metrics::Histogram,
    /// The draw and the present a windowed driver does after the frame.
    #[cfg(feature = "rendering")]
    present_time: metrics::Histogram,
    /// The rate the reporting window measured.
    frames_per_second: metrics::Gauge,
}

#[cfg(feature = "metrics")]
impl FrameMetricHandles {
    /// Resolve every handle against the recorder installed right now.
    fn resolve() -> Self {
        Self {
            frame_time: metrics::histogram!("engine.frame_time_ms"),
            loop_period: metrics::histogram!("engine.loop_period_ms"),
            #[cfg(feature = "rendering")]
            present_time: metrics::histogram!("engine.present_time_ms"),
            frames_per_second: metrics::gauge!("engine.fps"),
        }
    }
}

// =============================================================================
// Frame Error Reporter
// =============================================================================

/// Collapses repeated frame errors per message.
///
/// A frame can report several failures - the scheduler pass and any number of
/// failing systems - so the state is kept per message rather than per frame.
/// Each distinct message reaches the log at most once per
/// [`FRAME_ERROR_REPORT_INTERVAL`], and its line carries the repeats it did not
/// print, so one broken system can neither flood the terminal nor silence
/// another. Only the messages reported within the last interval are remembered:
/// an entry whose repeats stopped arriving is dropped by the next report that
/// arrives, and printed first when it counted any repeats, because nothing else
/// would ever report its count.
struct FrameErrorReporter {
    /// One entry per message reported within the last interval.
    entries: HashMap<String, FrameErrorEntry>,
}

/// What the reporter remembers about one message.
struct FrameErrorEntry {
    /// When this message last reached the reporter.
    last_seen: Instant,
    /// When it last reached the log.
    printed_at: Instant,
    /// Repeats counted but not printed since then.
    suppressed_repeat_count: u64,
}

impl FrameErrorReporter {
    /// A reporter that has not seen a message yet.
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    /// Reports one message and returns the lines to log.
    ///
    /// A message that printed less than [`FRAME_ERROR_REPORT_INTERVAL`] ago
    /// only has its repeat counted, which allocates nothing. A message that
    /// comes back after the interval prints once with every repeat counted
    /// since its last line, instead of printing once for the old interval and
    /// once for the new one.
    fn report(&mut self, message: &str, now: Instant) -> Vec<FrameErrorLine> {
        // Step 1: Messages that went quiet print first, with the repeats they
        // counted.
        let mut lines = self.flush_quiet_messages(message, now);
        // Step 2: This message either joins its existing entry or prints.
        if let Some(entry) = self.entries.get_mut(message) {
            entry.last_seen = now;
            if now.duration_since(entry.printed_at) < FRAME_ERROR_REPORT_INTERVAL {
                entry.suppressed_repeat_count += 1;
                return lines;
            }
            let suppressed_repeat_count = std::mem::replace(&mut entry.suppressed_repeat_count, 0);
            entry.printed_at = now;
            lines.push(FrameErrorLine::new(message, suppressed_repeat_count));
            return lines;
        }
        self.entries.insert(
            message.to_owned(),
            FrameErrorEntry {
                last_seen: now,
                printed_at: now,
                suppressed_repeat_count: 0,
            },
        );
        lines.push(FrameErrorLine::new(message, 0));
        lines
    }

    /// Drops every entry except `except` whose repeats stopped arriving at
    /// least [`FRAME_ERROR_REPORT_INTERVAL`] ago, and returns the lines their
    /// counted repeats still owe the log.
    fn flush_quiet_messages(&mut self, except: &str, now: Instant) -> Vec<FrameErrorLine> {
        // Step 1: Find the entries that went quiet, and the lines they owe.
        let mut lines = Vec::new();
        let mut quiet_messages = Vec::new();
        for (message, entry) in &self.entries {
            if message == except {
                continue;
            }
            if now.duration_since(entry.last_seen) < FRAME_ERROR_REPORT_INTERVAL {
                continue;
            }
            quiet_messages.push(message.clone());
            if entry.suppressed_repeat_count > 0 {
                lines.push(FrameErrorLine::new(message, entry.suppressed_repeat_count));
            }
        }
        // Step 2: Forget them, so a later repeat counts as a first sighting.
        for message in quiet_messages {
            self.entries.remove(&message);
        }
        lines
    }
}

/// One `frame error:` line the reporter decided to log.
struct FrameErrorLine {
    /// The message, as the engine wrote it.
    message: String,
    /// Repeats counted but not printed since it last printed; `0` for a first
    /// sighting.
    suppressed_repeat_count: u64,
}

impl FrameErrorLine {
    /// Builds a line for `message` with the number of repeats it did not print.
    fn new(message: &str, suppressed_repeat_count: u64) -> Self {
        Self {
            message: message.to_owned(),
            suppressed_repeat_count,
        }
    }

    /// Write the line: the text keeps the `frame error: <message>` shape, with
    /// the repeat count as a field only when there is one.
    fn log(&self) {
        if self.suppressed_repeat_count == 0 {
            error!(
                target: telemetry_target::ENGINE,
                "frame error: {}",
                self.message
            );
        } else {
            error!(
                target: telemetry_target::ENGINE,
                suppressed = self.suppressed_repeat_count,
                "frame error: {}",
                self.message
            );
        }
    }
}

// =============================================================================
// Frame Statistics
// =============================================================================

/// The frame rate, measured over the window the frame loop reports at.
///
/// The live rate a frontend displays and the line the loop logs are both
/// computed from these counters, so they measure the same thing.
struct FrameStatistics {
    /// Frames counted since the window opened.
    frame_count: u64,
    /// When the window opened.
    window_started: Instant,
    /// The rate the last completed window measured.
    last_fps: f64,
}

/// The reporting window that just closed.
///
/// The rate and the frame period come from the same counters, so the console
/// line and the frame breakdown describe one window.
struct FinishedWindow {
    /// The rate the window measured.
    frames_per_second: f64,
    /// How long one frame took on average over the window, in nanoseconds.
    ///
    /// The window's elapsed time over its frame count, so it is the frame
    /// period a reader can compare the breakdown's rows against.
    frame_period_nanos: u64,
}

impl FrameStatistics {
    /// Statistics whose first window opens now.
    fn new() -> Self {
        Self {
            frame_count: 0,
            window_started: Instant::now(),
            last_fps: 0.0,
        }
    }

    /// Count one frame; returns the finished window's numbers, and opens the
    /// next window, once [`FRAME_REPORT_INTERVAL_SECONDS`] have passed.
    fn count_frame(&mut self, now: Instant) -> Option<FinishedWindow> {
        self.frame_count += 1;
        let elapsed = now.duration_since(self.window_started);
        let elapsed_seconds = elapsed.as_secs_f64();
        if elapsed_seconds < FRAME_REPORT_INTERVAL_SECONDS {
            return None;
        }
        let frames_per_second = self.frame_count as f64 / elapsed_seconds;
        self.last_fps = frames_per_second;
        let frame_period_nanos =
            u64::try_from(elapsed.as_nanos() / u128::from(self.frame_count)).unwrap_or(u64::MAX);
        self.frame_count = 0;
        self.window_started = now;
        Some(FinishedWindow {
            frames_per_second,
            frame_period_nanos,
        })
    }

    /// The rate the current window measures so far, or the last completed rate
    /// while it has counted no frame yet.
    fn frames_per_second(&self, now: Instant) -> f64 {
        let elapsed_seconds = now.duration_since(self.window_started).as_secs_f64();
        if self.frame_count == 0 || elapsed_seconds <= f64::EPSILON {
            return self.last_fps;
        }
        self.frame_count as f64 / elapsed_seconds
    }

    /// The rate the last completed window measured.
    ///
    /// Only the metrics recorder asks for it: the console line reports the rate
    /// of the window that just finished, which the caller already holds.
    #[cfg(feature = "metrics")]
    fn last_measured_fps(&self) -> f64 {
        self.last_fps
    }
}

impl FrameDriver for Runtime {
    type Error = std::convert::Infallible;

    fn run_frame(&mut self) -> Result<(), Self::Error> {
        Runtime::run_frame_from(self, Instant::now());
        Ok(())
    }

    fn engine_mut(&mut self) -> &mut Engine {
        Runtime::engine_mut(self)
    }
}

// =============================================================================
// PackSource
// =============================================================================

/// Where a project's asset pack came from, which the mount logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackSource {
    /// Baked into the binary by the shipping bundle.
    Embedded,
    /// Downloaded beside the page by a browser frontend.
    Fetched,
}

impl PackSource {
    /// The mount line for this source. Each source has its own literal rather
    /// than one format string, so the line is a fixed log token.
    fn mounted_message(self) -> &'static str {
        match self {
            Self::Embedded => "mounted the embedded asset pack",
            Self::Fetched => "mounted the fetched asset pack",
        }
    }

    /// The database-indexed line for this source, likewise a fixed token.
    fn indexed_message(self) -> &'static str {
        match self {
            Self::Embedded => "[assets] database indexed from the embedded pack",
            Self::Fetched => "[assets] database indexed from the fetched pack",
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Writes `binding` for surface `id` into the world's
/// [`pill_renderer_api::SurfaceCameras`], creating the resource on first use.
///
/// Every driver with a renderer goes through here, so the binding lives where
/// the rendering system reads it.
pub fn set_surface_camera(world: &mut World, id: SurfaceId, binding: Option<CameraBinding>) {
    if world.get_resource::<SurfaceCameras>().is_none() {
        world.insert_resource(SurfaceCameras::default());
    }
    if let Some(cameras) = world.get_resource_mut::<SurfaceCameras>() {
        cameras.set(id, binding);
    }
}

/// Insert the debug-drawing, picking and preview resources into `world`, each
/// only where it is missing.
///
/// Every build has them. `debug_draw_enabled` says whether anything will draw
/// them: a run with no renderer has to pass `false`, because nothing drains the
/// world's debug drawing and every drawing call would pile up until it ends. A
/// system toggles it at runtime through
/// [`pill_renderer_api::DebugDraw::set_enabled`].
///
/// The preview values are here for the same reason as the picking ones: they
/// belong to the host, so a renderer module that reloads neither registers nor
/// loses them. A renderer only counts up
/// [`pill_renderer_api::editor::PreviewGeneration`], which is how an editor
/// learns that the pictures it keeps were drawn by older code.
pub fn insert_debug_resources(world: &mut World, debug_draw_enabled: bool) {
    if !world.has_resource::<pill_renderer_api::DebugDraw>() {
        world.insert_resource(pill_renderer_api::DebugDraw::new(debug_draw_enabled));
    }
    // The registry the gizmo pass walks. It is inserted here, before any
    // artifact registers, so it belongs to the host rather than to a module: a
    // reload never drops it, and the entries a module published keep their
    // place until that module publishes again.
    if !world.has_resource::<pill_renderer_api::GizmoRegistry>() {
        world.insert_resource(pill_renderer_api::GizmoRegistry::default());
    }
    if !world.has_resource::<pill_renderer_api::editor::SelectionOutlines>() {
        world.insert_resource(pill_renderer_api::editor::SelectionOutlines::default());
    }
    if !world.has_resource::<pill_renderer_api::editor::PickRequests>() {
        world.insert_resource(pill_renderer_api::editor::PickRequests::default());
    }
    if !world.has_resource::<pill_renderer_api::editor::PickResults>() {
        world.insert_resource(pill_renderer_api::editor::PickResults::default());
    }
    if !world.has_resource::<pill_renderer_api::editor::PreviewRequests>() {
        world.insert_resource(pill_renderer_api::editor::PreviewRequests::default());
    }
    if !world.has_resource::<pill_renderer_api::editor::PreviewResults>() {
        world.insert_resource(pill_renderer_api::editor::PreviewResults::default());
    }
    if !world.has_resource::<pill_renderer_api::editor::PreviewGeneration>() {
        world.insert_resource(pill_renderer_api::editor::PreviewGeneration::default());
    }
    // What a newly created material or pass should name. The renderer that owns
    // the chain fills it in; an editor writes it into the file it creates.
    if !world.has_resource::<pill_renderer_api::editor::DefaultShader>() {
        world.insert_resource(pill_renderer_api::editor::DefaultShader::default());
    }
}

/// Parses an asset pack and indexes every asset in it.
///
/// Returns the database to insert as a resource. It holds every packed asset
/// by guid and by path, so a reference can find and load one that is not
/// loaded yet. Parsing and mounting happen in one step because mounting
/// consumes the pack.
///
/// # Errors
///
/// Returns [`ConfigError::AssetPackInvalid`] when the bytes are not a pack.
pub fn mount_asset_pack(
    project_name: &str,
    source: PackSource,
    bytes: impl Into<std::borrow::Cow<'static, [u8]>>,
) -> Result<pill_engine::AssetDatabase, HostError> {
    // Step 1: Parse the pack and report where it came from.
    let pack = pill_engine::asset_store::AssetPack::parse(bytes).map_err(|error| {
        ConfigError::AssetPackInvalid {
            project: project_name.to_owned(),
            detail: error.to_string(),
        }
    })?;
    info!(
        target: telemetry_target::ENGINE,
        files = pack.len(),
        "{}",
        source.mounted_message()
    );

    // Step 2: Index every entry, so a reference can find and load an asset
    // that is not loaded yet.
    let database = pill_engine::AssetDatabase::from_pack(&pack);
    info!(
        target: telemetry_target::ENGINE,
        assets = database.len(),
        "{}",
        source.indexed_message()
    );

    // Step 3: Mount the pack, then close the store to everything else. A
    // shipped build must not fall back to a file on the player's machine when
    // an asset is missing from the bundle.
    pill_engine::asset_store::mount_pack(pack);
    pill_engine::asset_store::restrict_to_packs();
    Ok(database)
}

/// Create the engine and initialize a statically linked project, mounting the
/// pack the project embeds.
///
/// Nothing is built, watched or loaded: the project and its extensions were
/// linked into this binary, and the frontend passes their entry points in. A
/// browser frontend cannot embed a pack, so it fetches one and calls
/// [`setup_with_asset_database`] instead.
///
/// # Errors
///
/// Returns a typed [`HostError`] when the embedded pack is not a pack, when an
/// extension's or the project's entry point reports a non-zero initialization
/// status, or an external backend fails to start. There is no previous
/// generation to fall back to on this path, so the first failure is fatal.
pub fn setup(project: StaticProject) -> Result<Runtime, HostError> {
    // Mount the embedded assets first: a module's or the project's init may
    // already load a `res` file, and a shipped game must read the copy it was
    // built with.
    let database = match project.asset_pack {
        Some(bytes) => Some(mount_asset_pack(project.name, PackSource::Embedded, bytes)?),
        None => None,
    };
    setup_with_asset_database(project, database)
}

/// Create the engine and initialize a statically linked project whose pack has
/// already been mounted.
///
/// `database` is the one [`mount_asset_pack`] returned, or `None` for a
/// project without assets. It is inserted before any module or project init
/// runs, which is why a fetched pack has to arrive here rather than be added
/// afterwards.
///
/// # Errors
///
/// Returns a typed [`HostError`] when an extension's or the project's entry
/// point reports a non-zero initialization status, or an external backend
/// fails to start. There is no previous generation to fall back to on this
/// path, so the first failure is fatal.
pub fn setup_with_asset_database(
    project: StaticProject,
    database: Option<pill_engine::AssetDatabase>,
) -> Result<Runtime, HostError> {
    // Step 1: Create the engine with its debug and picking resources, then
    // apply the log levels the bundle was built with, before anything logs on
    // the project's behalf.
    let mut runtime = Runtime::new();
    // Debug drawing is only on when something can draw it: a build with no
    // renderer linked would record every drawing call and never drain it, so a
    // headless build keeps it switched off whatever the bundle asked for.
    #[cfg(feature = "rendering")]
    let drawn = project.renderer.is_some() && project.debug_draw;
    #[cfg(not(feature = "rendering"))]
    let drawn = false;
    insert_debug_resources(runtime.engine_mut().world_mut(), drawn);
    // The frame breakdown is off unless the bundle was built with it on, and it
    // has to be on before the first frame so the first window is whole.
    runtime
        .engine_mut()
        .set_frame_breakdown(project.frame_breakdown);

    let logging = project
        .logging
        .settings()
        .map_err(|details| format!("invalid logging settings in the bundle: {details}"))
        .and_then(|settings| {
            crate::apply_logging_settings(&settings).map_err(|error| error.to_string())
        });
    if let Err(error) = logging {
        pill_core::warn!(
            target: telemetry_target::ENGINE,
            "the project's logging settings were not applied: {error}"
        );
    }

    // Step 2: Announce the host and insert the database the caller already
    // mounted, because mounting has to precede every module's and the
    // project's init.
    info!(
        target: telemetry_target::LINK,
        project = project.name,
        modules = project.modules.len(),
        "ECS host starting (statically linked)"
    );

    if let Some(database) = database {
        runtime.engine_mut().world_mut().insert_resource(database);
    }

    // Step 3: Register every module, then the project, in the order and under
    // the owners the reloading host uses.
    runtime._project_guard = project.initialize(runtime.engine_mut())?;
    // The renderer registers when a window attaches it, or a panel does, like
    // the loaded module. It takes the engine's reserved renderer owner, the
    // same one the reloading host gives that module.
    #[cfg(any(feature = "rendering", feature = "panel"))]
    {
        runtime.static_renderer = project
            .renderer
            .map(|renderer| (renderer, crate::registration::renderer_owner()));
    }
    Ok(runtime)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, OnceLock};

    use super::*;

    #[cfg(feature = "metrics")]
    use std::collections::HashMap;
    #[cfg(feature = "metrics")]
    use std::sync::Arc;

    /// Held by every test that runs a frame.
    ///
    /// The metrics recorder is process-wide, so a test that counts what one
    /// frame records must be the only test running a frame while it counts.
    static FRAME_LOCK: Mutex<()> = Mutex::new(());

    /// How often each metric was updated, keyed by its name.
    #[cfg(feature = "metrics")]
    type MetricSamples = Arc<Mutex<HashMap<String, usize>>>;

    /// A `metrics` recorder that counts updates per name.
    ///
    /// The engine's recorder keeps nothing, so a test that asks how many
    /// samples one frame records - and under which names - has to install a
    /// recorder of its own. `metrics` allows one per process, which is why it
    /// is installed once behind a `OnceLock` and shared by this binary.
    #[cfg(feature = "metrics")]
    struct CountingRecorder {
        samples: MetricSamples,
    }

    /// A handle for one metric name. Every update is counted in the shared
    /// map.
    #[cfg(feature = "metrics")]
    struct CountingHandle {
        name: String,
        samples: MetricSamples,
    }

    #[cfg(feature = "metrics")]
    impl CountingHandle {
        fn count(&self) {
            *self
                .samples
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .entry(self.name.clone())
                .or_insert(0) += 1;
        }
    }

    #[cfg(feature = "metrics")]
    impl metrics::CounterFn for CountingHandle {
        fn increment(&self, _value: u64) {
            self.count();
        }

        fn absolute(&self, _value: u64) {
            self.count();
        }
    }

    #[cfg(feature = "metrics")]
    impl metrics::GaugeFn for CountingHandle {
        fn increment(&self, _value: f64) {
            self.count();
        }

        fn decrement(&self, _value: f64) {
            self.count();
        }

        fn set(&self, _value: f64) {
            self.count();
        }
    }

    #[cfg(feature = "metrics")]
    impl metrics::HistogramFn for CountingHandle {
        fn record(&self, _value: f64) {
            self.count();
        }

        fn record_many(&self, _value: f64, _count: usize) {
            self.count();
        }
    }

    #[cfg(feature = "metrics")]
    impl metrics::Recorder for CountingRecorder {
        fn describe_counter(
            &self,
            _key: metrics::KeyName,
            _unit: Option<metrics::Unit>,
            _description: metrics::SharedString,
        ) {
        }

        fn describe_gauge(
            &self,
            _key: metrics::KeyName,
            _unit: Option<metrics::Unit>,
            _description: metrics::SharedString,
        ) {
        }

        fn describe_histogram(
            &self,
            _key: metrics::KeyName,
            _unit: Option<metrics::Unit>,
            _description: metrics::SharedString,
        ) {
        }

        fn register_counter(
            &self,
            key: &metrics::Key,
            _metadata: &metrics::Metadata<'_>,
        ) -> metrics::Counter {
            metrics::Counter::from_arc(Arc::new(CountingHandle {
                name: key.name().to_owned(),
                samples: self.samples.clone(),
            }))
        }

        fn register_gauge(
            &self,
            key: &metrics::Key,
            _metadata: &metrics::Metadata<'_>,
        ) -> metrics::Gauge {
            metrics::Gauge::from_arc(Arc::new(CountingHandle {
                name: key.name().to_owned(),
                samples: self.samples.clone(),
            }))
        }

        fn register_histogram(
            &self,
            key: &metrics::Key,
            _metadata: &metrics::Metadata<'_>,
        ) -> metrics::Histogram {
            metrics::Histogram::from_arc(Arc::new(CountingHandle {
                name: key.name().to_owned(),
                samples: self.samples.clone(),
            }))
        }
    }

    /// The counting recorder's map, installed on first use.
    #[cfg(feature = "metrics")]
    fn metric_samples() -> MetricSamples {
        static SAMPLES: OnceLock<MetricSamples> = OnceLock::new();
        SAMPLES
            .get_or_init(|| {
                let samples: MetricSamples = Arc::new(Mutex::new(HashMap::new()));
                let installed = metrics::set_global_recorder(CountingRecorder {
                    samples: samples.clone(),
                });
                assert!(
                    installed.is_ok(),
                    "a recorder was installed before this binary's first metrics test"
                );
                samples
            })
            .clone()
    }

    /// A project that registers nothing.
    fn registers_nothing(_engine: &mut Engine) -> u32 {
        0
    }

    /// Whether the project's init saw the asset database as a resource.
    static MOUNTED_BEFORE_INIT: AtomicBool = AtomicBool::new(false);

    /// An init that records whether the asset database was already there.
    fn record_whether_the_pack_is_mounted(engine: &mut Engine) -> u32 {
        MOUNTED_BEFORE_INIT.store(
            engine
                .world()
                .get_resource::<pill_engine::AssetDatabase>()
                .is_some(),
            Ordering::SeqCst,
        );
        0
    }

    /// The bytes of an asset pack holding `files`, in the format
    /// `AssetPack::parse` reads.
    fn pack_of(files: &[(&str, &[u8])]) -> Vec<u8> {
        use pill_engine::asset_store::{ASSET_PACK_MAGIC, ASSET_PACK_VERSION};

        let index_length: usize = files.iter().map(|(path, _)| 4 + path.len() + 16).sum();
        let mut offset = (8 + 4 + 4 + index_length) as u64;
        let mut pack = Vec::new();
        pack.extend_from_slice(ASSET_PACK_MAGIC);
        pack.extend_from_slice(&ASSET_PACK_VERSION.to_le_bytes());
        pack.extend_from_slice(&(files.len() as u32).to_le_bytes());
        for (path, bytes) in files {
            pack.extend_from_slice(&(path.len() as u32).to_le_bytes());
            pack.extend_from_slice(path.as_bytes());
            pack.extend_from_slice(&offset.to_le_bytes());
            pack.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
            offset += bytes.len() as u64;
        }
        for (_, bytes) in files {
            pack.extend_from_slice(bytes);
        }
        pack
    }

    /// A statically linked project starts and runs frames.
    #[test]
    fn a_static_project_starts_and_runs_frames() {
        let _frame = FRAME_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut runtime = setup(crate::static_project::test_project(
            crate::StaticProjectBackend::Native {
                register: registers_nothing,
                init: registers_nothing,
            },
        ))
        .expect("it starts");
        runtime.run_frame_from(Instant::now());
        assert_eq!(runtime.engine().world().entity_count(), 0);
    }

    /// The capture ring the frame-report test reads.
    ///
    /// The telemetry stack installs once per process, so one ring serves the
    /// whole test binary; a test reads only the lines that arrived after it
    /// took a sequence number.
    static CAPTURE: OnceLock<pill_core::telemetry::capture::LogBuffer> = OnceLock::new();

    /// The shared capture ring, installing the stack with it the first time.
    fn capture_ring() -> pill_core::telemetry::capture::LogBuffer {
        CAPTURE
            .get_or_init(|| {
                let buffer = pill_core::telemetry::capture::LogBuffer::with_capacity(1024);
                crate::telemetry::init_telemetry_with_capture(None, Some(buffer.clone()))
                    .expect("the engine's default filter builds");
                buffer
            })
            .clone()
    }

    /// Closes the runtime's reporting window now, so the next frame reports
    /// instead of waiting [`FRAME_REPORT_INTERVAL_SECONDS`].
    fn close_reporting_window(runtime: &mut Runtime) {
        runtime.statistics.window_started = Instant::now() - Duration::from_secs(4);
    }

    /// With the breakdown on, a window logs the block after the heartbeat;
    /// with it off, the next window logs the heartbeat alone.
    #[test]
    fn a_window_with_the_breakdown_on_logs_the_block_after_the_heartbeat() {
        let _frame = FRAME_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let capture = capture_ring();
        let mut runtime = setup(crate::static_project::test_project(
            crate::StaticProjectBackend::Native {
                register: registers_nothing,
                init: registers_nothing,
            },
        ))
        .expect("it starts");

        // Step 1: One window with the breakdown on, closed by hand.
        runtime.engine_mut().set_frame_breakdown(true);
        let before = capture.latest_seq();
        close_reporting_window(&mut runtime);
        runtime.run_frame_from(Instant::now());

        let lines = capture.since(before);
        let heartbeat_index = lines
            .iter()
            .position(|line| line.message.starts_with("Heartbeat"))
            .expect("the window logs its rate");
        let breakdown_index = lines
            .iter()
            .position(|line| line.message.starts_with("Frame breakdown"))
            .expect("the window logs the block while the breakdown is on");
        assert!(
            heartbeat_index < breakdown_index,
            "the block follows the heartbeat"
        );
        assert!(
            lines[breakdown_index].message.contains("engine frame"),
            "the block lists the engine's own frame: {}",
            lines[breakdown_index].message
        );

        // Step 2: The next window reports the rate and nothing else.
        runtime.engine_mut().set_frame_breakdown(false);
        let before = capture.latest_seq();
        close_reporting_window(&mut runtime);
        runtime.run_frame_from(Instant::now());

        let lines = capture.since(before);
        assert!(
            lines
                .iter()
                .any(|line| line.message.starts_with("Heartbeat")),
            "the rate is still reported"
        );
        assert!(
            !lines
                .iter()
                .any(|line| line.message.starts_with("Frame breakdown")),
            "a window with the breakdown off logs no block"
        );
    }

    /// A project whose pack was fetched gets the database inserted before it
    /// initializes, so an init that loads an asset finds it. This is the
    /// browser path.
    #[test]
    fn a_fetched_pack_is_mounted_before_the_project_initializes() {
        let bytes = pack_of(&[("fetched/pack-probe.txt", b"from the pack")]);
        let database =
            mount_asset_pack("project", PackSource::Fetched, bytes).expect("the pack is valid");

        let _runtime = setup_with_asset_database(
            crate::static_project::test_project(crate::StaticProjectBackend::Native {
                register: registers_nothing,
                init: record_whether_the_pack_is_mounted,
            }),
            Some(database),
        )
        .expect("it starts");
        assert!(
            MOUNTED_BEFORE_INIT.load(Ordering::SeqCst),
            "the project's init has to see the database the fetch mounted"
        );
        // The store serves the pack's bytes, not a file of the same name.
        let bytes = pill_engine::asset_store::read(std::path::Path::new("fetched/pack-probe.txt"))
            .expect("the packed entry reads back");
        assert_eq!(bytes, b"from the pack");
    }

    /// One frame records one sample per metric, each under a name that says
    /// which span it measured.
    ///
    /// The spans are not the same number: the engine's own pass, measured
    /// inside `Engine::process_frame`; the caller's frame, from the start it
    /// passed in to the end of the systems; the loop's period, from the
    /// previous frame's start to this one; and the draw and the present, which
    /// a windowed driver reports afterwards. One histogram carrying two of them
    /// mixes two meanings into one series.
    #[cfg(feature = "metrics")]
    #[test]
    fn a_frame_records_one_sample_per_metric() {
        let _frame = FRAME_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let samples = metric_samples();
        samples
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();

        let mut runtime = Runtime::new();
        runtime.run_frame_from(Instant::now());
        // The second frame is the first with a previous start to measure from.
        runtime.run_frame_from(Instant::now());
        #[cfg(feature = "rendering")]
        runtime.record_present_time(Duration::from_millis(4));

        let counts = samples
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        assert_eq!(
            counts.get("engine.frame_time_ms").copied().unwrap_or(0),
            2,
            "the frontend's frame is recorded once per frame: {counts:?}"
        );
        assert_eq!(
            counts.get("ecs.frame_time_ms").copied().unwrap_or(0),
            2,
            "the engine's pass is recorded once, under its own name: {counts:?}"
        );
        assert_eq!(
            counts.get("ecs.entities").copied().unwrap_or(0),
            2,
            "the entity count is reported once per frame: {counts:?}"
        );
        assert_eq!(
            counts.get("engine.loop_period_ms").copied().unwrap_or(0),
            1,
            "the loop's period starts on the second frame, the first with a previous start: {counts:?}"
        );
        #[cfg(feature = "rendering")]
        assert_eq!(
            counts.get("engine.present_time_ms").copied().unwrap_or(0),
            1,
            "the draw and the present are recorded once per windowed frame: {counts:?}"
        );
    }

    /// The metric handles are resolved on the first frame, not when the `Runtime`
    /// is built, so a recorder installed after the `Runtime` exists still
    /// receives the samples.
    #[cfg(feature = "metrics")]
    #[test]
    fn the_frame_metric_handles_are_resolved_on_the_first_frame() {
        let _frame = FRAME_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut runtime = Runtime::new();
        assert!(
            runtime.frame_metrics.is_none(),
            "a runtime must not resolve metric handles before it runs a frame"
        );

        let samples = metric_samples();
        samples
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();

        runtime.run_frame_from(Instant::now());
        assert!(
            runtime.frame_metrics.is_some(),
            "the first frame resolves the handles"
        );

        runtime.run_frame_from(Instant::now());
        let counts = samples
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        assert_eq!(
            counts.get("engine.frame_time_ms").copied().unwrap_or(0),
            2,
            "both frames record through the same handles: {counts:?}"
        );
    }

    /// Two failing systems alternate their messages: each prints once per
    /// interval and carries the repeats counted since its last line, so
    /// neither floods the log at frame rate and neither silences the other.
    #[test]
    fn alternating_frame_errors_print_once_each_per_interval() {
        const FRAME_INTERVAL: Duration = Duration::from_millis(16);
        let started_at = Instant::now();
        let mut reporter = FrameErrorReporter::new();
        let mut lines = Vec::new();
        // Two and a half intervals of alternating messages, one report a frame.
        for frame in 0..160u32 {
            let now = started_at + FRAME_INTERVAL * frame;
            let message = if frame % 2 == 0 {
                "physics system failed: NaN transform"
            } else {
                "audio system failed: device lost"
            };
            lines.extend(reporter.report(message, now));
        }
        for message in [
            "physics system failed: NaN transform",
            "audio system failed: device lost",
        ] {
            let printed: Vec<u64> = lines
                .iter()
                .filter(|line| line.message == message)
                .map(|line| line.suppressed_repeat_count)
                .collect();
            assert_eq!(
                printed.len(),
                3,
                "{message} printed {} times in 2.5 intervals: {printed:?}",
                printed.len()
            );
            assert_eq!(printed[0], 0, "a first sighting prints at once");
            assert!(
                printed[1] >= 25,
                "the repeats between two prints ride along: {printed:?}"
            );
        }
    }

    /// A message that goes quiet still reports the repeats it counted, and a
    /// message that returns after the interval prints once, not twice.
    #[test]
    fn a_silenced_frame_error_reports_its_suppressed_repeats() {
        let started_at = Instant::now();
        let mut reporter = FrameErrorReporter::new();
        let mut lines = reporter.report("flooding system failed", started_at);
        assert_eq!(lines.len(), 1, "a first sighting prints at once");
        assert_eq!(lines[0].suppressed_repeat_count, 0);
        // Four repeats inside the interval: counted, not printed.
        for frame in 1..5u32 {
            lines = reporter.report(
                "flooding system failed",
                started_at + Duration::from_millis(16 * u64::from(frame)),
            );
            assert!(lines.is_empty(), "a repeat inside the interval is silent");
        }
        // Another system's failure arrives after the flooding one has been
        // silent for a whole interval, so its count prints before the new line.
        let later_at = started_at
            + Duration::from_millis(64)
            + FRAME_ERROR_REPORT_INTERVAL
            + Duration::from_millis(50);
        let lines = reporter.report("another system failed", later_at);
        assert_eq!(lines.len(), 2, "the quiet count and the new message print");
        assert_eq!(lines[0].message, "flooding system failed");
        assert_eq!(
            lines[0].suppressed_repeat_count, 4,
            "the four repeats it counted"
        );
        assert_eq!(lines[1].message, "another system failed");
        assert_eq!(lines[1].suppressed_repeat_count, 0);
        // The flushed message is forgotten; if it comes back it prints once.
        let again = reporter.report(
            "flooding system failed",
            later_at + FRAME_ERROR_REPORT_INTERVAL + Duration::from_millis(50),
        );
        assert_eq!(again.len(), 1, "a returning message prints once");
        assert_eq!(again[0].suppressed_repeat_count, 0);
    }

    /// Input pushed through the frame driver reaches the next frame's systems,
    /// and the rumble they request comes back out through the driver.
    #[test]
    fn input_reaches_the_next_frame_and_rumble_comes_back() {
        use pill_engine::{ButtonState, Input, KeyCode, PlayerId, ResMut, SystemError};

        fn rumble_on_space(mut input: ResMut<Input>) -> Result<(), SystemError> {
            let Some(mut input) = input.get_mut() else {
                return Ok(());
            };
            if input.key_pressed(KeyCode::Space) {
                input.request_rumble(PlayerId::Player1, 1.0, 1.0, Duration::from_millis(100));
            }
            Ok(())
        }

        let mut runtime = Runtime::new();
        runtime
            .engine_mut()
            .register_system("rumble_on_space", rumble_on_space);

        let _frame = FRAME_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        FrameDriver::push_input(
            &mut runtime,
            InputEvent::Key {
                key: KeyCode::Space,
                state: ButtonState::Pressed,
            },
        );
        // Nothing is applied before the frame runs.
        assert!(FrameDriver::take_rumble_requests(&mut runtime).is_empty());

        FrameDriver::run_frame(&mut runtime).expect("a headless frame cannot fail");
        let requests = FrameDriver::take_rumble_requests(&mut runtime);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].player, PlayerId::Player1);

        // The press was an edge event, so the next frame sees the key held,
        // not pressed.
        FrameDriver::run_frame(&mut runtime).expect("a headless frame cannot fail");
        assert!(FrameDriver::take_rumble_requests(&mut runtime).is_empty());
        let input = runtime
            .engine()
            .world()
            .get_resource::<Input>()
            .expect("the engine inserts Input");
        assert!(input.key_held(KeyCode::Space));
        assert!(!input.key_pressed(KeyCode::Space));
    }

    /// The preview values belong to the host from the first frame.
    ///
    /// A renderer module may register no data: a failed load of it keeps the
    /// world and clears only its systems, which is sound only while the module
    /// owns nothing. So the values a renderer touches - the preview requests,
    /// answers and the generation it counts up, and the shader a created file
    /// should name - are inserted here, before any artifact registers.
    #[test]
    fn the_preview_values_are_inserted_before_any_artifact_loads() {
        let mut runtime = Runtime::new();
        insert_debug_resources(runtime.engine_mut().world_mut(), false);

        let world = runtime.engine().world();
        assert!(world.has_resource::<pill_renderer_api::editor::PreviewRequests>());
        assert!(world.has_resource::<pill_renderer_api::editor::PreviewResults>());
        assert!(world.has_resource::<pill_renderer_api::editor::PreviewGeneration>());
        assert!(
            world.has_resource::<pill_renderer_api::editor::DefaultShader>(),
            "an editor writes a created material's shader into a host value too"
        );
    }

    /// A host with no renderer records no debug drawing across many frames.
    ///
    /// Nothing drains the world's [`DebugDraw`] but a renderer's frame system,
    /// so a drawing left switched on would collect every gizmo and collider
    /// outline a frame made and hold them until the run ended. A host therefore
    /// creates it switched off and only a renderer's attach turns it on.
    #[test]
    fn a_host_without_a_renderer_collects_no_debug_drawing() {
        use pill_engine::{Component, Entity, RunMode, World};
        use pill_renderer_api::gizmos::{GizmoDeclaration, GizmoDraw, GizmoFrame, GizmoWhen};
        use pill_renderer_api::{DebugDraw, GizmoVisibility};

        /// A component whose gizmo draws one line per entity that carries it.
        #[derive(Debug, Clone, Copy, Default)]
        struct Marker;
        impl Component for Marker {}

        fn draw_marker(world: &World, _frame: &GizmoFrame, draw: &mut GizmoDraw) -> usize {
            let mut drawn = 0;
            for archetype in world.archetypes_iter() {
                if !archetype.has_component::<Marker>() {
                    continue;
                }
                for &_entity in &archetype.entities {
                    draw.line([0.0; 3], [1.0, 0.0, 0.0], [1.0; 4]);
                    drawn += 1;
                }
            }
            drawn
        }

        fn spawn_markers(world: &mut World) -> Vec<Entity> {
            world.register_component::<Marker>();
            (0..3)
                .map(|_| {
                    world
                        .create_entity()
                        .with(Marker)
                        .build()
                        .expect("the entity builds")
                })
                .collect()
        }

        let mut runtime = Runtime::new();
        let world = runtime.engine_mut().world_mut();
        insert_debug_resources(world, false);
        spawn_markers(world);
        world.insert_resource(pill_renderer_api::GizmoSelection::default());
        if let Some(registry) = world.get_resource_mut::<pill_renderer_api::GizmoRegistry>() {
            registry.publish(&[GizmoDeclaration {
                type_name: "tests::Marker",
                owner: "tests",
                when: GizmoWhen::Always,
                draw: draw_marker,
            }]);
        }
        pill_renderer_api::gizmos::install(runtime.engine_mut(), GizmoVisibility::EditorOnly);

        let _frame = FRAME_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        runtime.engine_mut().set_run_mode(RunMode::Editing);
        for _ in 0..3 {
            FrameDriver::run_frame(&mut runtime).expect("a headless frame cannot fail");
        }
        let frame = runtime
            .engine_mut()
            .world_mut()
            .get_resource_mut::<DebugDraw>()
            .expect("the host inserts the drawing")
            .collect_frame(0.016);
        assert!(
            frame.is_empty(),
            "three frames of gizmos must not wait for a renderer that never comes"
        );
    }
}
