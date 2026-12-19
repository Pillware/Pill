//! The windowed run loop: a `winit` window with the renderer attached, and
//! the frames that window presents.
//!
//! # Responsibilities
//!
//! - Run the project in a `winit` window. Create the window, attach the
//!   renderer, and forward window and device events.
//! - Feed the run's input to the engine. Keyboard and mouse events come from
//!   winit, gamepads are polled before every frame, and rumble is played once
//!   the frame is done.
//! - In a development build, start the optional second renderer surface
//!   (`PILL_SECOND_VIEW=1`, [`SecondView`]).
//! - Leave the loop on Ctrl+C through the same teardown a window close uses.
//! - Tear the run down between two log lines, so a crash during teardown
//!   shows as a missing closing line.
//!
//! # Design
//!
//! The loop is written against [`FrameDriver`], so the same code drives the
//! development host and a shipped game. [`crate::posture`] supplies the
//! project type, the drivers and the setup steps for the posture this binary
//! was built with.
//!
//! A setup or window failure is not returned from inside the loop. Each one
//! is reported where it happens, then the loop is asked to exit, and `run`
//! returns the failure after the loop has stopped. Input reaches the engine
//! through [`FrameDriver::push_input`], translated by `pill_input`, which is
//! the same translation the web frontends use.
//!
//! `main.rs` declares this module only when the `rendering` feature is on, in
//! place of `headless_standalone`. That is why no item here repeats the
//! feature on its own.

// Standard library
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

// External crates
use pill_core::info;
use pill_core::platform::Instant;
use pill_core::telemetry::telemetry_target;
use pill_input::gamepads::Gamepads;
use pill_input::winit_events::{translate_device_event, translate_window_event};
use pill_player::{report_failure, report_main_thread_span, FrameDriver, WindowedFrameDriver};
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

// Current crate
use crate::error::{RunError, WindowedFrontendError};
use crate::posture;

// =============================================================================
// Constants
// =============================================================================

/// Environment variable that opens a second window drawn as surface 1.
#[cfg(feature = "development")]
const SECOND_VIEW_ENABLED_ENVIRONMENT_VARIABLE: &str = "PILL_SECOND_VIEW";

/// Environment variable that closes the second window after that many seconds.
#[cfg(feature = "development")]
const SECOND_VIEW_SECONDS_ENVIRONMENT_VARIABLE: &str = "PILL_SECOND_VIEW_SECONDS";

/// The second view's surface id.
#[cfg(feature = "development")]
const SECOND_VIEW_SURFACE: pill_player::SurfaceId = pill_player::SurfaceId(1);

/// How often the event loop looks for the setup thread's result while the
/// window waits for it.
const SETUP_POLL_INTERVAL: Duration = Duration::from_millis(8);

/// How often a covered window with nothing to load looks for hot reloads.
const COVERED_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// The longest the loop sleeps between two looks at the interrupt flag, which
/// wakes no event loop of its own.
const INTERRUPT_CHECK_INTERVAL: Duration = Duration::from_millis(100);

/// The setup thread's stack: the main thread's size, which setup ran on before.
const SETUP_STACK_BYTES: usize = 8 * 1024 * 1024;

// =============================================================================
// PendingSetup
// =============================================================================

/// Setup running on its own thread while the window stays responsive.
struct PendingSetup {
    outcome: mpsc::Receiver<SetupOutcome>,
}

/// What the setup thread hands to the frame thread: the driver it built, the
/// error setup returned, or the panic it raised.
struct SetupOutcome(
    std::thread::Result<Result<posture::HeadlessDriver, pill_core::error::HostError>>,
);

// SAFETY: the driver moves whole from the setup thread to the frame thread; its engine-API raw
// pointer points into its own boxed engine, and no other thread refers to the backend guard.
unsafe impl Send for SetupOutcome {}

// =============================================================================
// SecondView
// =============================================================================

/// The second renderer surface: the same scene, drawn through a second camera
/// in a separate window.
///
/// Its camera is a `CameraBinding::View`, which is plain data the driver
/// holds rather than an entity in the world. The second view therefore needs
/// nothing added to the project.
#[cfg(feature = "development")]
struct SecondView {
    /// The second window, kept alive while surface 1 draws on it.
    window: Arc<Window>,
    /// When to close the window, if `PILL_SECOND_VIEW_SECONDS` set one.
    close_at: Option<pill_core::platform::Instant>,
}

// =============================================================================
// WindowedApplication
// =============================================================================

/// State `winit` keeps for the lifetime of the standalone application.
///
/// It owns the configured project, the native window and the windowed driver.
/// It also saves the first failure that happens inside the event loop, so
/// [`run`] can return it after the loop exits.
struct WindowedApplication {
    /// The project this run hosts, as the compiled posture resolved it.
    project: posture::ProjectSource,
    /// The project running with the renderer attached: the development host or
    /// the shipped runtime, whichever this build compiled.
    windowed_driver: Option<posture::WindowedDriver>,
    /// The main window, once `resumed` has created it.
    window: Option<Arc<Window>>,
    /// Setup while it runs, before the renderer is attached.
    setup: Option<PendingSetup>,
    /// Whether the first frame was presented and said so in the log.
    first_frame_presented: bool,
    covered: bool,
    next_frame_at: Option<Instant>,
    frame_period: Duration,
    /// The first failure recorded inside the loop; returned after it exits.
    deferred_error: Option<RunError>,
    /// The gamepads, polled before every frame.
    gamepads: Gamepads,
    /// The second window, when `PILL_SECOND_VIEW=1` asked for one.
    #[cfg(feature = "development")]
    second_view: Option<SecondView>,
}

#[cfg(feature = "development")]
impl WindowedApplication {
    /// Open the second window as surface 1 when `PILL_SECOND_VIEW=1`, with a
    /// camera of its own. A failure is reported and the run goes on without
    /// the second view.
    fn open_second_view_if_requested(&mut self, event_loop: &ActiveEventLoop) {
        // Step 1: Leave unless the environment asked for the second view.
        if std::env::var(SECOND_VIEW_ENABLED_ENVIRONMENT_VARIABLE).as_deref() != Ok("1") {
            return;
        }
        let Some(windowed_driver) = self.windowed_driver.as_mut() else {
            return;
        };
        // Step 2: Create the window and attach it as surface 1.
        let window_attributes = Window::default_attributes()
            .with_title(format!("{} - second view", self.project.name))
            .with_inner_size(winit::dpi::LogicalSize::new(640.0, 400.0));
        let window = match event_loop.create_window(window_attributes) {
            Ok(window) => Arc::new(window),
            Err(source) => {
                report_failure("second view window creation", &source);
                return;
            }
        };
        let window_size = window.inner_size();
        if let Err(error) = windowed_driver.attach_surface(
            SECOND_VIEW_SURFACE,
            Arc::clone(&window),
            window_size.width,
            window_size.height,
            pill_player::SurfaceOptions::default(),
        ) {
            report_failure("second view surface", &error);
            return;
        }
        // Step 3: Point the second camera at the scene from a fixed position
        // above and behind the origin, and record when to close the window if
        // a deadline was given.
        windowed_driver.set_surface_camera(
            SECOND_VIEW_SURFACE,
            Some(pill_player::CameraBinding::View {
                camera: pill_player::CameraComponent::default(),
                transform: pill_player::TransformComponent {
                    translation: [0.0, 3.0, 16.0],
                    ..Default::default()
                },
            }),
        );
        let close_at = std::env::var(SECOND_VIEW_SECONDS_ENVIRONMENT_VARIABLE)
            .ok()
            .and_then(|seconds_text| seconds_text.trim().parse::<f64>().ok())
            .map(|seconds| {
                pill_core::platform::Instant::now() + std::time::Duration::from_secs_f64(seconds)
            });
        info!(
            target: telemetry_target::ENGINE,
            "[second view] opened as surface {} ({}x{})",
            SECOND_VIEW_SURFACE.0,
            window_size.width,
            window_size.height
        );
        self.second_view = Some(SecondView { window, close_at });
    }

    /// Route one event of the second window. It handles close and resize only.
    /// Its redraws are drawn together with the main window's frames.
    fn second_view_event(&mut self, event: WindowEvent) {
        let Some(windowed_driver) = self.windowed_driver.as_mut() else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => {
                close_second_view(
                    windowed_driver,
                    &mut self.second_view,
                    "its window was closed",
                );
            }
            WindowEvent::Resized(size) => {
                windowed_driver.resize_surface(SECOND_VIEW_SURFACE, size.width, size.height);
            }
            _ => {}
        }
    }
}

impl WindowedApplication {
    /// Leaves the event loop when Ctrl+C asked the process to stop, and
    /// returns whether it did. The request is logged once.
    fn leave_if_interrupted(&self, event_loop: &ActiveEventLoop) -> bool {
        if !pill_core::platform::interrupt_requested() {
            return false;
        }
        if !event_loop.exiting() {
            info!(target: telemetry_target::ENGINE, "Interrupt requested; leaving the event loop");
            event_loop.exit();
        }
        true
    }

    /// Takes the driver once the setup thread is done and attaches the renderer to the window.
    /// Until then the loop polls, so the window stays responsive while the project builds.
    fn finish_setup_if_ready(&mut self, event_loop: &ActiveEventLoop) {
        // Step 1: Leave until setup has an outcome.
        let Some(setup) = &self.setup else {
            return;
        };
        let outcome = match setup.outcome.try_recv() {
            Ok(SetupOutcome(outcome)) => outcome,
            Err(mpsc::TryRecvError::Empty) => {
                event_loop.set_control_flow(ControlFlow::wait_duration(SETUP_POLL_INTERVAL));
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                unreachable!("the setup thread sends its outcome before it ends, a panic included")
            }
        };
        self.setup = None;
        let headless_driver = match outcome {
            Ok(Ok(headless_driver)) => headless_driver,
            Ok(Err(error)) => {
                report_failure("host setup", &error);
                self.deferred_error = Some(error.into());
                event_loop.exit();
                return;
            }
            // Setup ran on the frame thread before; its panic still ends the run.
            Err(panic) => std::panic::resume_unwind(panic),
        };
        let Some(window) = self.window.clone() else {
            return;
        };

        // Step 2: Attach the renderer to the window at its current size, then
        // run frames as fast as the loop allows.
        let window_size = window.inner_size();
        let attach_started = pill_core::platform::Instant::now();
        let attached = posture::attach_renderer(
            headless_driver,
            Arc::clone(&window),
            window_size.width,
            window_size.height,
        );
        report_main_thread_span(
            attach_started.elapsed().as_secs_f64() * 1000.0,
            "renderer attach",
        );
        match attached {
            Ok(mut windowed_driver) => {
                self.frame_period = display_frame_period(&window);
                WindowedFrameDriver::set_surface_frame_period(
                    &mut windowed_driver,
                    pill_player::SurfaceId::PRIMARY,
                    self.frame_period,
                );
                self.windowed_driver = Some(windowed_driver);
                event_loop.set_control_flow(ControlFlow::Poll);
                window.request_redraw();
                #[cfg(feature = "development")]
                self.open_second_view_if_requested(event_loop);
            }
            Err(error) => {
                report_failure("renderer attachment", &error);
                self.deferred_error = Some(error.into());
                event_loop.exit();
            }
        }
    }

    /// Advance and present one update, then schedule the next redraw.
    fn redraw(&mut self, event_loop: &ActiveEventLoop) {
        // Step 1: Do nothing until the window and the driver have finished
        // setup.
        let (Some(window), Some(windowed_driver)) = (&self.window, &mut self.windowed_driver)
        else {
            return;
        };
        let frame_started_at = Instant::now();
        self.next_frame_at = None;

        // Step 2: Queue the input that arrived since the last frame. Keyboard
        // and mouse already came in as window events, so only the gamepads are
        // polled here. A development build also closes the second window here
        // once its deadline has passed.
        self.gamepads
            .poll(|input| windowed_driver.push_input(input));
        #[cfg(feature = "development")]
        let should_close_second_view = self.second_view.as_ref().is_some_and(|view| {
            view.close_at
                .is_some_and(|close_at| pill_core::platform::Instant::now() >= close_at)
        });
        #[cfg(feature = "development")]
        if should_close_second_view {
            close_second_view(windowed_driver, &mut self.second_view, "its time is up");
        }

        // An open second view is drawn by this window's frames, so it keeps them going.
        #[cfg(feature = "development")]
        let hidden = self.covered && self.second_view.is_none();
        #[cfg(not(feature = "development"))]
        let hidden = self.covered;

        // Step 3: Advance simulation and rendering by one frame, then play the
        // rumble its systems asked for. Loads and reloads go on in a paused frame.
        windowed_driver.engine_mut().set_systems_paused(hidden);
        match windowed_driver.run_frame() {
            Ok(()) => {
                // A renderer still starting skips its frames, so the first Ok
                // is not yet a presented frame.
                if !self.first_frame_presented && windowed_driver.display_mut().has_presented() {
                    self.first_frame_presented = true;
                    info!(target: telemetry_target::ENGINE, "First frame presented");
                }
                self.gamepads
                    .play_rumble(windowed_driver.take_rumble_requests());

                // Step 4: Schedule the next redraw. The window title stays the
                // project name, and the runtime logs the frame statistics
                // itself, under the project's own log settings.
                let presented = windowed_driver.display_mut().take_presented();
                let uploading = windowed_driver.display_mut().renderer().is_loading();
                let world = windowed_driver.engine_mut().world();
                let loading = if world.loads_applying() {
                    Loading::FrameHasWork
                } else if uploading || world.loads_in_flight() {
                    Loading::Waiting
                } else {
                    Loading::Nothing
                };
                match next_frame_delay(hidden, presented, loading, self.frame_period) {
                    Some(delay) => self.next_frame_at = Some(frame_started_at + delay),
                    None => window.request_redraw(),
                }
            }
            Err(source) => {
                // The renderer failed on this frame. Report the failure where
                // it happens and stop the loop.
                report_failure("frame render", &source);
                self.deferred_error = Some(source.into());
                event_loop.exit();
            }
        }
    }
}

impl ApplicationHandler for WindowedApplication {
    /// Create the native window and start setup behind it on resume.
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        // A second resume stops here. The first one already created the window
        // or stored the error that stopped it.
        if self.window.is_some() || self.deferred_error.is_some() {
            return;
        }

        if self.leave_if_interrupted(event_loop) {
            return;
        }

        // Step 1: Create the native window first, shown: the first development launch compiles
        // the game for tens of seconds, and the window answers for all of it.
        let window_attributes = Window::default_attributes()
            .with_title(self.project.name.to_owned())
            .with_inner_size(winit::dpi::LogicalSize::new(800.0, 600.0));
        let window = match event_loop.create_window(window_attributes) {
            Ok(window) => Arc::new(window),
            Err(source) => {
                report_failure("window creation", &source);
                self.deferred_error = Some(WindowedFrontendError::WindowCreation { source }.into());
                event_loop.exit();
                return;
            }
        };
        info!(target: telemetry_target::ENGINE, "Window shown; setup runs behind it");
        self.window = Some(window);

        // Step 2: Set the project up on a thread of its own. The frame thread
        // takes the driver when it is done (`finish_setup_if_ready`).
        let (sender, outcome) = mpsc::channel();
        let project = self.project.clone();
        let spawned = std::thread::Builder::new()
            .name("pill-setup".to_owned())
            .stack_size(SETUP_STACK_BYTES)
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    posture::setup_driver(project)
                }));
                let _ = sender.send(SetupOutcome(outcome));
            });
        match spawned {
            Ok(_) => {
                self.setup = Some(PendingSetup { outcome });
                event_loop.set_control_flow(ControlFlow::wait_duration(SETUP_POLL_INTERVAL));
            }
            Err(source) => {
                report_failure("setup thread", &source);
                self.deferred_error = Some(WindowedFrontendError::SetupThread { source }.into());
                event_loop.exit();
            }
        }
    }

    /// The loop is ending (closed window or app quit) and the process exits next, so running
    /// builds stop now; on macOS a quit exits right after this call.
    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        posture::stop_builds();
    }

    /// Take the setup thread's outcome once it is ready, and start the next frame once it is due.
    /// Ctrl+C also fails a setup that is still running, so the interrupt is read first.
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.leave_if_interrupted(event_loop) {
            return;
        }
        self.finish_setup_if_ready(event_loop);
        let (Some(next_frame_at), Some(window)) = (self.next_frame_at, &self.window) else {
            return;
        };
        let remaining = next_frame_at.duration_since(Instant::now());
        if remaining.is_zero() {
            self.next_frame_at = None;
            window.request_redraw();
        }
        event_loop.set_control_flow(ControlFlow::wait_duration(
            remaining.min(INTERRUPT_CHECK_INTERVAL),
        ));
    }

    /// Route lifecycle, drawing and input events to the windowed driver.
    ///
    /// In a development build, an event of the second window goes to
    /// `second_view_event` instead.
    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        #[cfg(feature = "development")]
        if self
            .second_view
            .as_ref()
            .is_some_and(|view| view.window.id() == window_id)
        {
            self.second_view_event(event);
            return;
        }
        #[cfg(not(feature = "development"))]
        let _ = window_id;
        for input in translate_window_event(&event) {
            if let Some(windowed_driver) = &mut self.windowed_driver {
                windowed_driver.push_input(input);
            }
        }
        match event {
            WindowEvent::CloseRequested => {
                // The loop also ends when a frame fails, so this close gets a
                // log line of its own. That line is what tells a clean shutdown
                // apart from a loop that stopped because a frame could not be
                // drawn.
                info!(target: telemetry_target::ENGINE, "Close requested; leaving the event loop");
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                if let Some(windowed_driver) = &mut self.windowed_driver {
                    WindowedFrameDriver::resize_surface(
                        windowed_driver,
                        pill_player::SurfaceId::PRIMARY,
                        size.width,
                        size.height,
                    );
                }
            }
            // Moving to another display can change the refresh period.
            WindowEvent::Moved(_) | WindowEvent::ScaleFactorChanged { .. } => {
                if let (Some(windowed_driver), Some(window)) =
                    (&mut self.windowed_driver, &self.window)
                {
                    self.frame_period = display_frame_period(window);
                    WindowedFrameDriver::set_surface_frame_period(
                        windowed_driver,
                        pill_player::SurfaceId::PRIMARY,
                        self.frame_period,
                    );
                }
            }
            WindowEvent::Occluded(covered) => {
                self.covered = covered;
                if let (Some(_), Some(window)) = (&self.windowed_driver, &self.window) {
                    window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => self.redraw(event_loop),
            _ => {}
        }
    }

    /// Forward raw mouse motion. winit reports it per device rather than per
    /// window, and only while the window has focus.
    fn device_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _device_id: DeviceId,
        event: DeviceEvent,
    ) {
        if let (Some(input), Some(windowed_driver)) =
            (translate_device_event(&event), &mut self.windowed_driver)
        {
            windowed_driver.push_input(input);
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Detach surface 1 and drop its window. The main window keeps drawing.
#[cfg(feature = "development")]
fn close_second_view(
    windowed_driver: &mut posture::WindowedDriver,
    second_view: &mut Option<SecondView>,
    close_reason: &str,
) {
    if second_view.is_none() {
        return;
    }
    // The surface first, then the window it draws on.
    windowed_driver.detach_surface(SECOND_VIEW_SURFACE);
    windowed_driver.set_surface_camera(SECOND_VIEW_SURFACE, None);
    *second_view = None;
    info!(
        target: telemetry_target::ENGINE,
        "[second view] closed: {close_reason}"
    );
}

/// Drop the frontend's state and log a line before and after it.
///
/// The drop releases the engine and the world the run built on it. In a
/// development build, dropping the world runs drop functions that live in the
/// project's module images, and a crash there ends the process with no
/// message. The two log lines bracket the drop, so a crash inside it shows the
/// first line and never the second.
fn teardown_frontend_state<T>(frontend_state: T) {
    info!(target: telemetry_target::ENGINE, "Shutting down");
    drop(frontend_state);
    info!(target: telemetry_target::ENGINE, "Shutdown complete");
}

/// Run the project in a native window.
///
/// The loop leaves when the window closes or Ctrl+C asks it to stop, and
/// both paths run the same teardown.
///
/// # Errors
///
/// Returns [`RunError`] if the event loop cannot be created or run, or if
/// window creation, setup or the renderer fails inside the event loop.
pub fn run(project: posture::ProjectSource) -> Result<(), RunError> {
    // Step 1: Create the event loop, polling continuously so frames run as
    // fast as possible instead of waiting for user input.
    let event_loop =
        EventLoop::new().map_err(|source| WindowedFrontendError::EventLoopFailure { source })?;
    event_loop.set_control_flow(ControlFlow::Poll);

    // Step 2: Build the application state around the project.
    let mut windowed_application = WindowedApplication {
        project,
        window: None,
        setup: None,
        first_frame_presented: false,
        covered: false,
        next_frame_at: None,
        frame_period: Duration::from_secs_f64(1.0 / 60.0),
        windowed_driver: None,
        deferred_error: None,
        gamepads: Gamepads::new(),
        #[cfg(feature = "development")]
        second_view: None,
    };

    // Step 3: Run the event loop until the window is closed or an interrupt
    // stops it, then tear the application down, keeping the failure it
    // recorded. The failure is
    // deliberately not reported here. Every path that records one reports it
    // where it happens, before this teardown. A crash inside the drop would
    // end the process before a report made here could reach the console.
    let event_loop_result = event_loop.run_app(&mut windowed_application);
    let deferred_error = windowed_application.deferred_error.take();
    teardown_frontend_state(windowed_application);

    // Step 4: Return the first failure, so the event loop's own error cannot
    // hide the deferred one that explains it.
    if let Some(error) = deferred_error {
        return Err(error);
    }
    event_loop_result.map_err(|source| WindowedFrontendError::EventLoopFailure { source })?;
    Ok(())
}

/// What the frame thread has to do for loads and uploads: nothing, wait for job threads or
/// uploads, or move a slice of a ready load into the world.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Loading {
    Nothing,
    Waiting,
    FrameHasWork,
}

/// How long after a frame's start the next one starts, or `None` for at once. A presented frame
/// waited for the display already; any other frame waits here, unless it has loads to move on.
fn next_frame_delay(
    covered: bool,
    presented: bool,
    loading: Loading,
    display_period: Duration,
) -> Option<Duration> {
    match loading {
        Loading::FrameHasWork => None,
        Loading::Nothing if covered => Some(COVERED_POLL_INTERVAL),
        _ if presented && !covered => None,
        _ => Some(display_period),
    }
}

/// How long one refresh of the display showing `window` lasts, or 60 Hz's
/// when the platform does not say.
fn display_frame_period(window: &Window) -> Duration {
    const FALLBACK_MILLIHERTZ: u32 = 60_000;
    let millihertz = window
        .current_monitor()
        .and_then(|monitor| monitor.refresh_rate_millihertz())
        .filter(|millihertz| *millihertz > 0)
        .unwrap_or(FALLBACK_MILLIHERTZ);
    Duration::from_secs_f64(1000.0 / f64::from(millihertz))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PERIOD: Duration = Duration::from_millis(8);

    /// The delay for a frame that presented and one that did not.
    fn delays(covered: bool, loading: Loading) -> [Option<Duration>; 2] {
        [true, false].map(|presented| next_frame_delay(covered, presented, loading, PERIOD))
    }

    #[test]
    fn visible_presented_at_once_nothing_presented_one_display_period() {
        for loading in [Loading::Nothing, Loading::Waiting] {
            assert_eq!(delays(false, loading), [None, Some(PERIOD)]);
        }
    }

    #[test]
    fn covered_nothing_to_load_poll_interval() {
        assert_eq!(
            delays(true, Loading::Nothing),
            [Some(COVERED_POLL_INTERVAL); 2]
        );
    }

    #[test]
    fn covered_jobs_loading_one_display_period() {
        assert_eq!(delays(true, Loading::Waiting), [Some(PERIOD); 2]);
    }

    #[test]
    fn load_to_apply_at_once() {
        for covered in [false, true] {
            assert_eq!(delays(covered, Loading::FrameHasWork), [None; 2]);
        }
    }
}
