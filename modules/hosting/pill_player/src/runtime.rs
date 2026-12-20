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
//! the frame. A shipping build runs a [`Runtime`] itself, or the runtime
//! wrapped by the renderer when it draws. Both paths reach the same frame
//! code, so a shipped game runs its systems the same way it did while it was
//! being developed.

// Standard library
use std::any::Any;
use std::collections::HashMap;
use std::time::Duration;

// External crates
use pill_core::capture::{Channel, Metric, Unit};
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

/// The main thread's budget per loop iteration in ms, from `PILL_MAIN_THREAD_BUDGET_MS`. `None`
/// when unset, so ordinary runs log nothing.
fn main_thread_budget_ms() -> Option<f64> {
    static BUDGET: std::sync::OnceLock<Option<f64>> = std::sync::OnceLock::new();
    *BUDGET.get_or_init(|| {
        std::env::var("PILL_MAIN_THREAD_BUDGET_MS")
            .ok()
            .and_then(|value| value.parse().ok())
    })
}

/// Logs `main thread over budget` when a piece of main-thread work, or a loop
/// iteration, took longer than the budget. `phase` names what the work was.
pub fn report_main_thread_time(milliseconds: f64, phase: &str) {
    if main_thread_budget_ms().is_some_and(|budget| milliseconds > budget) {
        info!(
            target: telemetry_target::ENGINE,
            ms = %format_args!("{milliseconds:.1}"),
            phase,
            frame = pill_core::capture::frame_index(),
            "main thread over budget"
        );
    }
}

// =============================================================================
// Constants
// =============================================================================

/// Minimum interval between repeated frame-error reports.
const FRAME_ERROR_REPORT_INTERVAL: Duration = Duration::from_secs(1);

/// How long one frame-statistics window lasts, in seconds.
const FRAME_REPORT_INTERVAL_SECONDS: f64 = 3.0;

static ENGINE_FRAME_TIME: Metric = Metric::histogram("engine.frame_time_ms")
    .unit(Unit::Milliseconds)
    .channel(Channel::FRAME_TIME)
    .description("Frontend frame time up to the end of the systems");
static ENGINE_LOOP_PERIOD: Metric = Metric::histogram("engine.loop_period_ms")
    .unit(Unit::Milliseconds)
    .channel(Channel::FRAME_TIME)
    .description("Time between consecutive frame starts");
static ENGINE_FPS: Metric = Metric::gauge("engine.fps")
    .channel(Channel::FPS)
    .description("Frames per second in the reporting window");
#[cfg(feature = "rendering")]
static ENGINE_PRESENT_TIME: Metric = Metric::histogram("engine.present_time_ms")
    .unit(Unit::Milliseconds)
    .channel(Channel::FRAME_TIME)
    .description("Draw and present time after the engine frame");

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
/// headless driver has no surface to forward to. On the base trait they would
/// need a default that does nothing, and a windowed frontend could then miss
/// every resize without any error.
///
/// This is a separate trait rather than a method on [`FrameDriver`] because the
/// renderer accessor has to be required. A required method cannot be gated on
/// this crate's `rendering` feature, because the crate that implements the
/// trait cannot see that feature.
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

    /// Tell the renderer the refresh period of the display showing surface
    /// `id`; see [`crate::AttachedRenderer::set_surface_frame_period`].
    fn set_surface_frame_period(&mut self, id: SurfaceId, period: std::time::Duration) {
        self.display_mut().set_surface_frame_period(id, period);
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
    /// The renderer a windowed or display shipping build links, paired with the
    /// owner its `rendering` system registers under; `None` when the build
    /// links no renderer.
    #[cfg(any(feature = "rendering", feature = "display"))]
    static_renderer: Option<(crate::StaticRenderer, pill_engine::SystemOwner)>,
    /// The `engine` values a frontend applies itself: the present mode and
    /// display size a renderer attach repeats, and the two process-wide
    /// switches ([`Self::set_engine_settings`]).
    engine_settings: crate::EngineSettings,
    /// Collapses repeated frame errors, separately for each message.
    frame_error_reporter: FrameErrorReporter,
    /// The frames of the reporting window in progress, read from the capture.
    report_window: ReportWindow,
    /// When the previous frame started, so the loop's period can be measured:
    /// the interval from one frame's start to the next. `None` until the first
    /// frame runs, because there is no period before one.
    last_frame_started_at: Option<Instant>,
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
        // Report what machine the game runs on, warm the Rayon thread pool and
        // print the parallel options. What that means on each target lives in
        // one module.
        crate::startup_report::report_host_startup();
        // The player reports its frame rate and, while `engine.frame_breakdown`
        // is on, the console breakdown from the capture's frame records, so
        // the capture frame window is always on.
        pill_core::capture::set_frame_window_enabled(true);
        Self {
            engine: Box::new(Engine::new()),
            _project_guard: None,
            #[cfg(any(feature = "rendering", feature = "display"))]
            static_renderer: None,
            engine_settings: crate::EngineSettings::default(),
            frame_error_reporter: FrameErrorReporter::new(),
            report_window: ReportWindow::new(),
            last_frame_started_at: None,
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

    /// The `engine` values a frontend applies itself, as the project's
    /// settings name them.
    pub fn engine_settings(&self) -> crate::EngineSettings {
        self.engine_settings
    }

    /// Takes the `engine` values the project's settings name, and applies the
    /// two that hold for the whole process at once.
    ///
    /// A frontend calls it before its renderer attaches: the attach reads
    /// whether to time the renderer's passes, and a windowed attach
    /// (`attach_renderer`) hands the present mode and the display size to the
    /// new renderer.
    pub fn set_engine_settings(&mut self, engine_settings: crate::EngineSettings) {
        engine_settings.apply_process_wide();
        self.engine_settings = engine_settings;
    }

    /// The linked renderer and its owner, when a windowed or display shipping
    /// build has one.
    #[cfg(any(feature = "rendering", feature = "display"))]
    pub(crate) fn static_renderer(
        &self,
    ) -> Option<(crate::StaticRenderer, pill_engine::SystemOwner)> {
        self.static_renderer.clone()
    }

    /// Run one scheduler frame and its reporting: systems, deferred commands,
    /// failure reporting, then the frame statistics.
    ///
    /// `frame_start` is when the caller's frame began. The frame-time metric
    /// measures from there, so work a frontend did before the frame is
    /// included; a caller with nothing before the frame passes
    /// `Instant::now()`.
    ///
    /// The statistics are logged from here, roughly every three seconds, so
    /// every frontend reports them the same way. The line is
    /// `Heartbeat | fps=N.N entity_count=M`, which the devops suites wait for
    /// and the benchmarks read. The rate keeps one decimal, because at a low
    /// frame rate a whole number would round away a few percent of the
    /// measurement.
    pub fn run_frame_from(&mut self, frame_start: Instant) {
        // The loop's period: the time from the previous frame's start to this
        // one. This is the frame period `Time` measures, and the rate a
        // frontend displays comes from it. It covers the whole loop - this
        // call, the draw and the present, and the wait for the next redraw -
        // while `engine.frame_time_ms` covers only this call.
        let loop_period_ms = self
            .last_frame_started_at
            .replace(frame_start)
            .map(|previous| frame_start.duration_since(previous).as_secs_f64() * 1000.0);
        if let Some(loop_period_ms) = loop_period_ms {
            report_main_thread_time(loop_period_ms, "frame");
        }

        // Step 1: Execute one scheduler frame and report its failures.
        if let Err(errors) = self.engine.process_frame() {
            // Deferred command failures arrive as a batch, so join them into one
            // message. The reporter then limits it like any other message.
            let deferred_failure_message = errors
                .iter()
                .map(EngineMessage::to_plain_message)
                .collect::<Vec<_>>()
                .join("; ");
            self.report_frame_error(&deferred_failure_message);
        }

        // A system can fail in the middle of a frame too. The text of each
        // failure names the system and its error, so the reporter can use the
        // text as a key. Repeats of one message are collapsed without letting a
        // second failing system silence or flood the first.
        for failure in self.engine.drain_system_failures() {
            self.report_frame_error(&failure.to_plain_message());
        }

        // Step 2: Collect the capture frame or frames the engine just finished
        // and report the reporting window's numbers when it closes.
        let captured_frames = pill_core::capture::take_frame_window_frames();
        let finished_window = match self.report_window.accept_frames(captured_frames) {
            Some(finished_window) => finished_window,
            None => {
                // The numbers still go through the capture metrics, which
                // serve a running profiling trace in every build and a
                // connected Tracy profiler.
                self.record_frame_metrics(
                    frame_start.elapsed().as_secs_f64() * 1000.0,
                    loop_period_ms,
                    self.report_window.last_measured_fps(),
                );
                return;
            }
        };
        let entity_count = if finished_window.entity_count > 0 {
            finished_window.entity_count
        } else {
            self.engine.world().entity_count()
        };

        self.record_frame_metrics(
            frame_start.elapsed().as_secs_f64() * 1000.0,
            loop_period_ms,
            finished_window.frames_per_second,
        );

        // The frame-statistics line the devops suites wait for. Its numbers
        // come from the capture's frame records, and it is logged from here so
        // every build reports it the same way, under the target and level the
        // project's `host.logging` settings control.
        info!(
            target: telemetry_target::ENGINE,
            fps = %format_args!("{:.1}", finished_window.frames_per_second),
            entity_count,
            "Heartbeat",
        );

        // Step 3: Where the frame's time went, when the engine records it. It
        // follows the heartbeat so a reader sees the rate and then the rows
        // that explain it, for the same window.
        self.log_frame_breakdown(&finished_window);
    }

    /// Logs the window's frame breakdown as one block, when the engine records
    /// one.
    ///
    /// The block is built from the same captured frames the window's
    /// heartbeat came from: the engine's steps, every system that ran, and the
    /// sections a frontend added through `record_frame_section`. Its `other`
    /// row is the part of the window's frame period the other rows do not
    /// cover. While the breakdown is off, nothing is logged and no clock is
    /// read.
    fn log_frame_breakdown(&mut self, finished_window: &FinishedWindow) {
        if !self.engine.frame_breakdown_enabled() {
            return;
        }
        let frame_breakdown = self
            .engine
            .frame_breakdown_from_capture(&finished_window.frames);
        if frame_breakdown.is_empty() {
            return;
        }
        info!(
            target: telemetry_target::ENGINE,
            frames = frame_breakdown.frame_count(),
            frame_ms = %format_args!("{:.3}", finished_window.frame_period_nanos as f64 / 1_000_000.0),
            "{}",
            log_block(
                "Frame breakdown",
                frame_breakdown.lines(finished_window.frame_period_nanos),
            ),
        );
    }

    /// The rate the reporting window measures right now.
    ///
    /// A frontend that displays a live rate calls this - the browser's editor
    /// canvas does. The console line is logged by [`Self::run_frame_from`]
    /// itself. While the current window has counted fewer than two frames,
    /// this is the last completed window's rate.
    pub fn frames_per_second(&self) -> f64 {
        self.report_window.frames_per_second()
    }

    /// Report one per-frame engine error; see [`FrameErrorReporter::report`].
    fn report_frame_error(&mut self, message: &str) {
        for line in self.frame_error_reporter.report(message, Instant::now()) {
            line.log();
        }
    }

    /// Report one frame's numbers to the capture module, for a running
    /// profiling trace and for a connected Tracy profiler.
    ///
    /// Each histogram covers one interval, so no series mixes two meanings.
    ///
    /// - `frame_time_ms` is the caller's interval. It runs from the `frame_start`
    ///   the frontend passed in to the end of this frame's systems, so work
    ///   the frontend did before the frame is part of it.
    /// - `loop_period_ms` is the time from the previous frame's start to this
    ///   one. It also covers the draw and the present that come after this
    ///   call, and the wait for the next redraw.
    /// - `fps` is the rate the reporting window measured.
    ///
    /// The engine's own pass records its interval as `ecs.frame_time_ms` from
    /// inside `Engine::process_frame`, and the windowed driver reports the draw
    /// and the present as `engine.present_time_ms`; see
    /// [`Self::record_present_time`].
    ///
    /// The entity count is the engine's to report, for the same reason: it
    /// describes the world that pass produced, and the value is the same.
    ///
    /// `loop_period_ms` is `None` for the first frame, which has no previous
    /// start to measure from.
    fn record_frame_metrics(&mut self, frame_time_ms: f64, loop_period_ms: Option<f64>, fps: f64) {
        ENGINE_FRAME_TIME.record(frame_time_ms);
        if let Some(loop_period_ms) = loop_period_ms {
            ENGINE_LOOP_PERIOD.record(loop_period_ms);
        }
        ENGINE_FPS.set(fps);
    }

    /// Record how long the draw and the present took.
    ///
    /// A driver whose present happens after [`Self::run_frame_from`] returns
    /// calls this with the interval it measured. The draw and the present are
    /// outside the frame that was recorded, so no other metric accounts for
    /// that part of the loop.
    #[cfg(feature = "rendering")]
    pub fn record_present_time(&mut self, present_time: Duration) {
        ENGINE_PRESENT_TIME.record(present_time.as_secs_f64() * 1000.0);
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
// Frame Error Reporter
// =============================================================================

/// Collapses repeated frame errors per message.
///
/// A frame can report several failures: the scheduler pass, plus any number of
/// failing systems. So the state is kept per message rather than per frame.
///
/// Each distinct message reaches the log at most once per
/// [`FRAME_ERROR_REPORT_INTERVAL`], and its line carries the repeats it did not
/// print. One broken system can therefore neither flood the terminal nor
/// silence another.
///
/// Only the messages reported within the last interval are remembered. The next
/// report drops an entry whose repeats have stopped arriving, and prints it
/// first if it counted any repeats, because no other call would report that
/// count.
struct FrameErrorReporter {
    /// One entry per message reported within the last interval.
    entries_by_message: HashMap<String, FrameErrorEntry>,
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
            entries_by_message: HashMap::new(),
        }
    }

    /// Reports one message and returns the lines to log.
    ///
    /// A message that printed less than [`FRAME_ERROR_REPORT_INTERVAL`] ago
    /// only has its repeat counted, which allocates nothing. A message that
    /// comes back after the interval prints once, and its line carries every
    /// repeat counted since its last line. It does not print twice, once for
    /// the old interval and once for the new one.
    fn report(&mut self, message: &str, now: Instant) -> Vec<FrameErrorLine> {
        // Step 1: Messages that went quiet print first, with the repeats they
        // counted.
        let mut lines = self.flush_quiet_messages(message, now);
        // Step 2: This message either joins its existing entry or prints.
        if let Some(entry) = self.entries_by_message.get_mut(message) {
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
        self.entries_by_message.insert(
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

    /// Drops the quiet entries and returns the lines they still owe the log.
    ///
    /// An entry is quiet when its repeats have not arrived for
    /// [`FRAME_ERROR_REPORT_INTERVAL`]. The entry for `current_message` is
    /// never dropped, because that message is being reported now.
    fn flush_quiet_messages(&mut self, current_message: &str, now: Instant) -> Vec<FrameErrorLine> {
        // Step 1: Find the entries that went quiet, and the lines they owe.
        let mut lines = Vec::new();
        let mut quiet_messages = Vec::new();
        for (message, entry) in &self.entries_by_message {
            if message == current_message {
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
            self.entries_by_message.remove(&message);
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
// Report Window
// =============================================================================

/// The reporting window, built from the capture's frame records.
///
/// The capture writes one frame record per engine frame, with the frame's end
/// timestamp and the metrics recorded during it. The window keeps those
/// frames until they cover [`FRAME_REPORT_INTERVAL_SECONDS`], then answers the
/// frame rate, the average frame period and the entity count from them. The
/// console frame breakdown uses the same frames, so the heartbeat and the
/// block describe one window.
struct ReportWindow {
    /// The frames captured in the window so far.
    frames: Vec<pill_core::capture::CapturedFrame>,
    /// The first captured frame's timestamp, in nanoseconds on the capture
    /// clock; `None` until the window has a frame.
    first_frame_t_ns: Option<u64>,
    /// The latest captured frame's timestamp.
    latest_frame_t_ns: Option<u64>,
    /// The rate the last completed window measured.
    last_fps: f64,
    /// The latest `ecs.entities` gauge the capture reported.
    last_entity_count: Option<usize>,
    /// Set by a test so the next captured frame closes the window without
    /// waiting out the reporting interval.
    #[cfg(test)]
    close_on_next_frame: bool,
}

/// The reporting window that just closed.
struct FinishedWindow {
    /// The rate the window measured.
    frames_per_second: f64,
    /// How long one frame took on average over the window, in nanoseconds.
    ///
    /// It is the window's elapsed time divided by its frame count, so a reader
    /// can compare the breakdown's rows against it.
    frame_period_nanos: u64,
    /// The entity count the capture last reported in the window.
    entity_count: usize,
    /// The captured frames the window held.
    frames: Vec<pill_core::capture::CapturedFrame>,
}

impl ReportWindow {
    /// A window with no frames yet.
    fn new() -> Self {
        Self {
            frames: Vec::new(),
            first_frame_t_ns: None,
            latest_frame_t_ns: None,
            last_fps: 0.0,
            last_entity_count: None,
            #[cfg(test)]
            close_on_next_frame: false,
        }
    }

    /// Adds the captured frames of one engine frame; returns the finished
    /// window's numbers once its frames cover the reporting interval.
    fn accept_frames(
        &mut self,
        new_frames: Vec<pill_core::capture::CapturedFrame>,
    ) -> Option<FinishedWindow> {
        for frame in new_frames {
            if self.first_frame_t_ns.is_none() {
                self.first_frame_t_ns = Some(frame.t_ns);
            }
            self.latest_frame_t_ns = Some(frame.t_ns);
            if let Some(entity_count) = captured_entity_count(&frame) {
                self.last_entity_count = Some(entity_count);
            }
            self.frames.push(frame);
        }
        let first_frame_t_ns = self.first_frame_t_ns?;
        let latest_frame_t_ns = self.latest_frame_t_ns?;
        let elapsed_ns = latest_frame_t_ns.saturating_sub(first_frame_t_ns);
        let elapsed_seconds = elapsed_ns as f64 / 1_000_000_000.0;
        #[cfg(test)]
        let (elapsed_ns, elapsed_seconds) = if std::mem::take(&mut self.close_on_next_frame) {
            let seconds = elapsed_seconds.max(FRAME_REPORT_INTERVAL_SECONDS);
            ((seconds * 1_000_000_000.0) as u64, seconds)
        } else {
            (elapsed_ns, elapsed_seconds)
        };
        if elapsed_seconds < FRAME_REPORT_INTERVAL_SECONDS {
            return None;
        }
        let frame_count = self.frames.len().max(1) as u64;
        let frames_per_second = frame_count as f64 / elapsed_seconds.max(f64::EPSILON);
        self.last_fps = frames_per_second;
        let frame_period_nanos = elapsed_ns / frame_count;
        let frames = std::mem::take(&mut self.frames);
        self.first_frame_t_ns = None;
        self.latest_frame_t_ns = None;
        Some(FinishedWindow {
            frames_per_second,
            frame_period_nanos,
            entity_count: self.last_entity_count.unwrap_or(0),
            frames,
        })
    }

    /// The rate the current window measures so far, or the last completed rate
    /// while it has counted fewer than two frames.
    fn frames_per_second(&self) -> f64 {
        let (Some(first_frame_t_ns), Some(latest_frame_t_ns)) =
            (self.first_frame_t_ns, self.latest_frame_t_ns)
        else {
            return self.last_fps;
        };
        let elapsed_ns = latest_frame_t_ns.saturating_sub(first_frame_t_ns);
        if self.frames.len() < 2 || elapsed_ns == 0 {
            return self.last_fps;
        }
        self.frames.len() as f64 / (elapsed_ns as f64 / 1_000_000_000.0)
    }

    /// The rate the last completed window measured.
    fn last_measured_fps(&self) -> f64 {
        self.last_fps
    }
}

/// The entity count a capture frame's `ecs.entities` gauge reported.
///
/// A gauge is written only on the frame its value changes, so a frame that
/// carries none answers `None` and the caller keeps the last one it saw.
fn captured_entity_count(frame: &pill_core::capture::CapturedFrame) -> Option<usize> {
    let mut entity_count = None;
    for value in &frame.values {
        let Some(definition) = pill_core::capture::metric_definition(value.metric_id) else {
            continue;
        };
        if definition.name == "ecs.entities" && value.label.is_none() {
            entity_count = Some(value.value.max(0.0).round() as usize);
        }
    }
    entity_count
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

/// Inserts `T::default()` unless the world already holds one.
///
/// These resources belong to the host, so they are inserted before any artifact
/// registers: a module reload neither resets them nor loses them. The check is
/// what stops a second call from replacing a value that something has already
/// filled in.
fn insert_host_resource<T: pill_engine::Resource + Default>(world: &mut World) {
    if !world.has_resource::<T>() {
        world.insert_resource(T::default());
    }
}

/// Insert the debug-drawing, picking and preview resources into `world`, each
/// only where it is missing.
///
/// Every build has them. `debug_draw_enabled` says whether anything will draw
/// them, and a run with no renderer has to pass `false`: nothing drains the
/// world's debug drawing, so every drawing call would pile up until the run
/// ends. A system can still switch it on at runtime through
/// [`pill_renderer_api::DebugDraw::set_enabled`].
///
/// The preview values are here for the same reason as the picking ones. They
/// belong to the host, so a renderer module that reloads neither registers them
/// again nor loses them. The only thing a renderer does to
/// [`pill_renderer_api::editor::PreviewGeneration`] is add one to it. An editor
/// compares that value to learn which of the pictures it keeps were drawn by
/// older code.
pub fn insert_debug_resources(world: &mut World, debug_draw_enabled: bool) {
    // The one value that is not a default: the flag has to arrive with the
    // resource, because nothing would drain the drawings without a renderer.
    if !world.has_resource::<pill_renderer_api::DebugDraw>() {
        world.insert_resource(pill_renderer_api::DebugDraw::new(debug_draw_enabled));
    }
    // The registry the gizmo pass reads. It is inserted here, before any
    // artifact registers, so it belongs to the host rather than to a module. A
    // reload never drops it, and the entries a module published stay in place
    // until that module publishes again.
    insert_host_resource::<pill_renderer_api::GizmoRegistry>(world);
    insert_host_resource::<pill_renderer_api::editor::SelectionOutlines>(world);
    insert_host_resource::<pill_renderer_api::editor::PickRequests>(world);
    insert_host_resource::<pill_renderer_api::editor::PickResults>(world);
    insert_host_resource::<pill_renderer_api::editor::PreviewRequests>(world);
    insert_host_resource::<pill_renderer_api::editor::PreviewResults>(world);
    insert_host_resource::<pill_renderer_api::editor::PreviewGeneration>(world);
    // What a newly created material or pass should name. The renderer that owns
    // the chain fills it in; an editor writes it into the file it creates.
    insert_host_resource::<pill_renderer_api::editor::DefaultShader>(world);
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
    pack_bytes: impl Into<std::borrow::Cow<'static, [u8]>>,
) -> Result<pill_engine::AssetDatabase, HostError> {
    // Step 1: Parse the pack and report where it came from.
    let pack = pill_engine::asset_store::AssetPack::parse(pack_bytes).map_err(|error| {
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
    let asset_database = pill_engine::AssetDatabase::from_pack(&pack);
    info!(
        target: telemetry_target::ENGINE,
        assets = asset_database.len(),
        "{}",
        source.indexed_message()
    );

    // Step 3: Mount the pack, then close the store to everything else. A
    // shipped build must not fall back to a file on the player's machine when
    // an asset is missing from the bundle.
    pill_engine::asset_store::mount_pack(pack);
    pill_engine::asset_store::restrict_to_packs();
    Ok(asset_database)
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
    let asset_database = match project.asset_pack {
        Some(pack_bytes) => Some(mount_asset_pack(
            project.name,
            PackSource::Embedded,
            pack_bytes,
        )?),
        None => None,
    };
    setup_with_asset_database(project, asset_database)
}

/// Create the engine and initialize a statically linked project whose pack has
/// already been mounted.
///
/// `asset_database` is the one [`mount_asset_pack`] returned, or `None` for a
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
    asset_database: Option<pill_engine::AssetDatabase>,
) -> Result<Runtime, HostError> {
    // Step 1: Create the engine with its debug and picking resources, then
    // apply the log levels the bundle was built with, before anything logs on
    // the project's behalf.
    let engine_settings = crate::settings::baked_engine_settings(project.settings);
    engine_settings.start_thread_pools();
    let mut runtime = Runtime::new();
    // Debug drawing is only on when something can draw it. A build with no
    // renderer linked would record every drawing call and never drain it, so a
    // headless build keeps it switched off whatever the bundle asked for.
    #[cfg(feature = "rendering")]
    let debug_draw_enabled = project.renderer.is_some() && project.debug_draw;
    #[cfg(not(feature = "rendering"))]
    let debug_draw_enabled = false;
    insert_debug_resources(runtime.engine_mut().world_mut(), debug_draw_enabled);
    // The frame breakdown is off unless the bundle was built with it on, and it
    // has to be on before the first frame so the first window is whole.
    runtime
        .engine_mut()
        .set_frame_breakdown(project.frame_breakdown);
    // The `engine` values no module owns: the slice size has to be set
    // before the first frame, and GPU profiling before the renderer attaches.
    runtime.set_engine_settings(engine_settings);

    let module_names: Vec<&str> = project.modules.iter().map(|module| module.name).collect();
    let logging_settings_applied = project
        .logging
        .settings()
        .map_err(|error| format!("invalid logging settings in the bundle: {error}"))
        .and_then(|logging_settings| {
            crate::apply_logging_settings(&logging_settings, &module_names, project.name)
                .map_err(|error| error.to_string())
        });
    if let Err(error) = logging_settings_applied {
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

    if let Some(asset_database) = asset_database {
        runtime
            .engine_mut()
            .world_mut()
            .insert_resource(asset_database);
    }

    // Step 3: Register every module, then the project, in the order and under
    // the owners the reloading host uses.
    runtime._project_guard = project.initialize(runtime.engine_mut())?;
    // The renderer registers when a window attaches it, or a display does, like
    // the loaded module. It takes the engine's reserved renderer owner, the
    // same one the reloading host gives that module.
    #[cfg(any(feature = "rendering", feature = "display"))]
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

    use std::collections::HashMap;

    /// Held by every test that runs a frame.
    ///
    /// The capture recording switch is process-wide, so a test that counts
    /// what one frame records must be the only test running a frame while it
    /// counts.
    static FRAME_LOCK: Mutex<()> = Mutex::new(());

    /// Counts the capture values recorded under each metric name across
    /// captured frames.
    fn sample_counts_by_name(
        frames: &[pill_core::capture::CapturedFrame],
    ) -> HashMap<String, usize> {
        let mut counts = HashMap::new();
        for frame in frames {
            for value in &frame.values {
                let Some(definition) = pill_core::capture::metric_definition(value.metric_id)
                else {
                    continue;
                };
                *counts.entry(definition.name).or_insert(0) += 1;
            }
        }
        counts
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

        let index_length_bytes: usize = files.iter().map(|(path, _)| 4 + path.len() + 16).sum();
        let mut data_offset = (8 + 4 + 4 + index_length_bytes) as u64;
        let mut pack = Vec::new();
        pack.extend_from_slice(ASSET_PACK_MAGIC);
        pack.extend_from_slice(&ASSET_PACK_VERSION.to_le_bytes());
        pack.extend_from_slice(&(files.len() as u32).to_le_bytes());
        for (path, bytes) in files {
            pack.extend_from_slice(&(path.len() as u32).to_le_bytes());
            pack.extend_from_slice(path.as_bytes());
            pack.extend_from_slice(&data_offset.to_le_bytes());
            pack.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
            data_offset += bytes.len() as u64;
        }
        for (_, bytes) in files {
            pack.extend_from_slice(bytes);
        }
        pack
    }

    /// A statically linked project starts and runs frames.
    #[test]
    fn a_static_project_starts_and_runs_frames() {
        let _frame_guard = FRAME_LOCK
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

    /// Makes the next captured frame close the reporting window, so a test
    /// need not wait out [`FRAME_REPORT_INTERVAL_SECONDS`].
    fn close_reporting_window(runtime: &mut Runtime) {
        runtime.report_window.close_on_next_frame = true;
    }

    /// With the breakdown on, a window logs the block after the heartbeat;
    /// with it off, the next window logs the heartbeat alone.
    #[test]
    fn a_window_with_the_breakdown_on_logs_the_block_after_the_heartbeat() {
        let _frame_guard = FRAME_LOCK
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

        // Step 1: One window with the breakdown on, closed early by the test.
        runtime.engine_mut().set_frame_breakdown(true);
        let before_first_window = capture.latest_seq();
        close_reporting_window(&mut runtime);
        runtime.run_frame_from(Instant::now());

        let first_window_lines = capture.since(before_first_window);
        let heartbeat_index = first_window_lines
            .iter()
            .position(|line| line.message.starts_with("Heartbeat"))
            .expect("the window logs its rate");
        let breakdown_index = first_window_lines
            .iter()
            .position(|line| line.message.starts_with("Frame breakdown"))
            .expect("the window logs the block while the breakdown is on");
        assert!(
            heartbeat_index < breakdown_index,
            "the block follows the heartbeat"
        );
        assert!(
            first_window_lines[breakdown_index]
                .message
                .contains("engine frame"),
            "the block lists the engine's own frame: {}",
            first_window_lines[breakdown_index].message
        );

        // Step 2: The next window reports the rate and nothing else.
        runtime.engine_mut().set_frame_breakdown(false);
        let before_second_window = capture.latest_seq();
        close_reporting_window(&mut runtime);
        runtime.run_frame_from(Instant::now());

        let second_window_lines = capture.since(before_second_window);
        assert!(
            second_window_lines
                .iter()
                .any(|line| line.message.starts_with("Heartbeat")),
            "the rate is still reported"
        );
        assert!(
            !second_window_lines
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
        let pack_bytes = pack_of(&[("fetched/pack-probe.txt", b"from the pack")]);
        let asset_database = mount_asset_pack("project", PackSource::Fetched, pack_bytes)
            .expect("the pack is valid");

        let _runtime = setup_with_asset_database(
            crate::static_project::test_project(crate::StaticProjectBackend::Native {
                register: registers_nothing,
                init: record_whether_the_pack_is_mounted,
            }),
            Some(asset_database),
        )
        .expect("it starts");
        assert!(
            MOUNTED_BEFORE_INIT.load(Ordering::SeqCst),
            "the project's init has to see the database the fetch mounted"
        );
        // The store serves the pack's bytes, not a file of the same name.
        let stored_bytes =
            pill_engine::asset_store::read(std::path::Path::new("fetched/pack-probe.txt"))
                .expect("the packed entry reads back");
        assert_eq!(stored_bytes, b"from the pack");
    }

    /// One frame records one sample per metric, each under a name that says
    /// which interval it measured.
    ///
    /// The intervals are not the same number. In order:
    ///
    /// - the engine's own pass, measured inside `Engine::process_frame`;
    /// - the caller's frame, from the start it passed in to the end of the
    ///   systems;
    /// - the loop's period, from the previous frame's start to this one;
    /// - the draw and the present, which a windowed driver reports afterwards.
    ///
    /// One histogram carrying two of them mixes two meanings into one series.
    #[test]
    fn a_frame_records_one_sample_per_metric() {
        let _frame_guard = FRAME_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let mut runtime = Runtime::new();
        // Earlier runtime tests share the process-wide capture buffers and can
        // leave their last frame's player metrics pending. Starting a trace
        // resets the capture session, so this test measures only its own
        // frames.
        runtime
            .engine_mut()
            .world_mut()
            .get_resource_mut::<pill_engine::ProfilingManager>()
            .expect("the engine inserts the profiling manager")
            .start_trace()
            .trace_name("capture session reset")
            .frame_duration(1)
            .start()
            .expect("a trace without a file cannot fail to start");
        runtime
            .engine_mut()
            .world_mut()
            .get_resource_mut::<pill_engine::ProfilingManager>()
            .expect("the engine inserts the profiling manager")
            .end_trace();
        // Each run finishes one captured frame; the player records its own
        // metrics after the engine's pass, so they arrive in the next frame's
        // capture record.
        runtime.run_frame_from(Instant::now());
        let first_frame = sample_counts_by_name(&std::mem::take(&mut runtime.report_window.frames));
        // The second frame is the first with a previous start to measure from.
        runtime.run_frame_from(Instant::now());
        #[cfg(feature = "rendering")]
        runtime.record_present_time(Duration::from_millis(4));
        let second_frame =
            sample_counts_by_name(&std::mem::take(&mut runtime.report_window.frames));
        runtime.run_frame_from(Instant::now());
        let third_frame = sample_counts_by_name(&std::mem::take(&mut runtime.report_window.frames));

        assert_eq!(
            first_frame.get("ecs.frame_time_ms").copied().unwrap_or(0),
            1,
            "the engine's pass is recorded once, under its own name: {first_frame:?}"
        );
        assert_eq!(
            first_frame.get("ecs.entities").copied().unwrap_or(0),
            1,
            "the entity count is reported once per frame: {first_frame:?}"
        );
        assert_eq!(
            first_frame
                .get("engine.frame_time_ms")
                .copied()
                .unwrap_or(0),
            0,
            "the frontend's frame from the previous run is drained with the next frame: {first_frame:?}"
        );
        assert_eq!(
            second_frame
                .get("engine.frame_time_ms")
                .copied()
                .unwrap_or(0),
            1,
            "the frontend's frame is recorded once per frame: {second_frame:?}"
        );
        assert_eq!(
            second_frame.get("ecs.frame_time_ms").copied().unwrap_or(0),
            1,
            "the engine's pass is recorded once, under its own name: {second_frame:?}"
        );
        assert_eq!(
            third_frame
                .get("engine.loop_period_ms")
                .copied()
                .unwrap_or(0),
            1,
            "the loop's period is recorded once the previous start exists: {third_frame:?}"
        );
        #[cfg(feature = "rendering")]
        assert_eq!(
            third_frame
                .get("engine.present_time_ms")
                .copied()
                .unwrap_or(0),
            1,
            "the draw and the present are recorded once per windowed frame: {third_frame:?}"
        );
    }

    /// A profiling trace gathers a frame's numbers - the player's own
    /// `engine.*` timings included - without any feature flag, so a shipped
    /// build profiles in the same way as a development run.
    #[test]
    fn a_profiling_trace_gathers_the_frames_numbers() {
        let _frame_guard = FRAME_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut runtime = Runtime::new();
        runtime
            .engine_mut()
            .world_mut()
            .get_resource_mut::<pill_engine::ProfilingManager>()
            .expect("the engine inserts the profiling manager")
            .start_trace()
            .trace_name("player frame")
            .frame_duration(2)
            .gather([
                pill_engine::ProfilingChannel::FrameTime,
                pill_engine::ProfilingChannel::EntityCount,
            ])
            .start()
            .expect("a trace without a file cannot fail to start");

        runtime.run_frame_from(Instant::now());
        runtime.run_frame_from(Instant::now());

        let storage = runtime
            .engine()
            .world()
            .get_resource::<pill_engine::ProfilingStorage>()
            .expect("the engine inserts the profiling storage");
        let trace = storage.trace("player frame").expect("the trace is stored");
        let sample_names: Vec<&str> = trace
            .frames()
            .iter()
            .flat_map(|frame| frame.samples.iter())
            .map(|sample| sample.name.as_str())
            .collect();
        assert!(
            sample_names.contains(&"engine.frame_time_ms"),
            "the player's frame time reaches the trace: {sample_names:?}"
        );
        assert!(
            sample_names.contains(&"ecs.entities"),
            "the engine's entity count reaches the trace: {sample_names:?}"
        );
    }

    /// A player trace reports each requested channel's state in its stream.
    #[test]
    fn a_player_trace_reports_channel_states() {
        let _frame_guard = FRAME_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let path = std::env::temp_dir().join(format!(
            "pill_player_channel_states_{}.jsonl",
            std::process::id()
        ));
        let mut runtime = Runtime::new();
        runtime
            .engine_mut()
            .world_mut()
            .get_resource_mut::<pill_engine::ProfilingManager>()
            .expect("the engine inserts the profiling manager")
            .start_trace()
            .trace_name("player channels")
            .frame_duration(60_000)
            .gather([
                pill_engine::ProfilingChannel::FrameTime,
                pill_engine::ProfilingChannel::GpuPassTimes,
            ])
            .stream_to_file(&path, 0, 1)
            .start()
            .expect("a trace stream starts");

        runtime.run_frame_from(Instant::now());
        let text = std::fs::read_to_string(&path).expect("the trace stream is readable");
        assert!(
            text.contains("\"kind\":\"channel\",\"name\":\"frame_time\",\"state\":\"gathered\""),
            "{text}"
        );
        assert!(
            text.contains("\"kind\":\"channel\",\"name\":\"gpu_pass_times\",\"state\":\"missing\""),
            "{text}"
        );
        assert!(
            text.contains("no renderer in this build"),
            "the missing reason names the absent source: {text}"
        );
        runtime
            .engine_mut()
            .world_mut()
            .get_resource_mut::<pill_engine::ProfilingManager>()
            .expect("the engine inserts the profiling manager")
            .end_trace();
        let _ = std::fs::remove_file(&path);
    }

    /// Two failing systems alternate their messages. Each prints once per
    /// interval and carries the repeats counted since its last line, so neither
    /// floods the log at frame rate and neither silences the other.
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
        for expected_message in [
            "physics system failed: NaN transform",
            "audio system failed: device lost",
        ] {
            let printed: Vec<u64> = lines
                .iter()
                .filter(|line| line.message == expected_message)
                .map(|line| line.suppressed_repeat_count)
                .collect();
            assert_eq!(
                printed.len(),
                3,
                "{expected_message} printed {} times in 2.5 intervals: {printed:?}",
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
        let later_lines = reporter.report("another system failed", later_at);
        assert_eq!(
            later_lines.len(),
            2,
            "the quiet count and the new message print"
        );
        assert_eq!(later_lines[0].message, "flooding system failed");
        assert_eq!(
            later_lines[0].suppressed_repeat_count, 4,
            "the four repeats it counted"
        );
        assert_eq!(later_lines[1].message, "another system failed");
        assert_eq!(later_lines[1].suppressed_repeat_count, 0);
        // The quiet message is forgotten, so if it comes back it prints once.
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

        fn rumble_on_space(mut input_resource: ResMut<Input>) -> Result<(), SystemError> {
            let Some(mut input) = input_resource.get_mut() else {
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

        let _frame_guard = FRAME_LOCK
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
    /// A renderer module may register no data, because a failed load of it
    /// keeps the world and clears only its systems. That is sound only while
    /// the module owns nothing. So the values a renderer touches are inserted
    /// here, before any artifact registers: the preview requests and answers,
    /// the generation it adds one to, and the shader a created file should
    /// name.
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
    /// Nothing drains the world's [`DebugDraw`] but a renderer's frame system.
    /// A drawing left switched on would collect every gizmo and collider
    /// outline a frame made, and hold them until the run ended. A host
    /// therefore creates it switched off, and turns it on only when a renderer
    /// attaches.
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
            let mut drawn_line_count = 0;
            for archetype in world.archetypes_iter() {
                if !archetype.has_component::<Marker>() {
                    continue;
                }
                for &_entity in &archetype.entities {
                    draw.line([0.0; 3], [1.0, 0.0, 0.0], [1.0; 4]);
                    drawn_line_count += 1;
                }
            }
            drawn_line_count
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

        let _frame_guard = FRAME_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        runtime.engine_mut().set_run_mode(RunMode::Editing);
        for _ in 0..3 {
            FrameDriver::run_frame(&mut runtime).expect("a headless frame cannot fail");
        }
        let collected_frame = runtime
            .engine_mut()
            .world_mut()
            .get_resource_mut::<DebugDraw>()
            .expect("the host inserts the drawing")
            .collect_frame(0.016);
        assert!(
            collected_frame.is_empty(),
            "three frames of gizmos must not wait for a renderer that never comes"
        );
    }
}
