//! The splash the editor draws while the host builds and loads the project.
//!
//! # Responsibilities
//!
//! - [`SplashWindow`]: one egui pass of the splash, presented through the same
//!   overlay the editor's own UI uses.
//! - [`build_splash_progress`]: the host's published progress, turned into the
//!   splash's own plain data.
//!
//! # Design
//!
//! The host's start waits on the module builds, so this draws from inside that
//! wait: the host calls a tick on every build poll, and [`SplashWindow::draw`]
//! runs one pass and presents it. It owns the overlay and the egui renderer
//! while the start runs, because the tick it hands the host must be `'static`,
//! and [`SplashWindow::into_ui_parts`] gives both back for the editor's own
//! frame.
//!
//! It reads the host's snapshot on every frame rather than being told when to
//! change. The snapshot is plain data behind a lock, so a snapshot taken a poll
//! earlier is still safe to draw from.
//!
//! Nothing else of the editor runs here - no shell frame and no project world -
//! so a splash frame cannot depend on state the host has not built yet.

// Current crate
// The names the runner shares: the overlay, the GPU types and the log macros.
use super::*;

// =============================================================================
// Constants
// =============================================================================

/// How long the start-up splash waits before its first frame: none at all.
///
/// Nothing else draws into the window while the host starts, so the splash is
/// the first thing that gives it content. It is up from the first build poll.
pub(super) const STARTUP_SPLASH_DELAY_SECONDS: f32 = 0.0;

/// How long the closing splash waits before its first frame: none at all.
///
/// A wait would show a window with no content for that long, and an empty
/// window is the white flash the splash exists to avoid. So the splash is up
/// before the release starts.
pub(super) const CLOSING_SPLASH_DELAY_SECONDS: f32 = 0.0;

/// How many steps a startup batch's crate count is logged in.
///
/// The words under the bar show how many crates cargo has settled, so they
/// change with every crate of a cold batch. That would log one line per crate,
/// which is noise nobody reads, so the count is bucketed into tenths to keep
/// only a few lines for a long build. The bar itself still fills crate by
/// crate, because it is drawn from the progress snapshot every frame.
const CRATE_PROGRESS_LOG_STEP_COUNT: usize = 10;

// =============================================================================
// Types
// =============================================================================

/// The splash, drawn through the editor's overlay while the host starts.
pub(super) struct SplashWindow {
    egui_context: egui::Context,
    started_at: pill_core::platform::Instant,
    window_size: (u32, u32),
    scale_factor: f32,
    overlay: Option<OverlaySurface>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// The editor's own renderer, kept only to give it back untouched.
    editor_renderer: egui_wgpu::Renderer,
    /// The renderer this splash draws through.
    ///
    /// It is the splash's own because egui numbers every context's font atlas
    /// the same way (`TextureId::Managed(0)`). Sharing one renderer with the
    /// editor would let the two atlases overwrite each other, and only the
    /// glyphs of whichever context uploaded last would be left, so the splash
    /// would draw its panel and bar but none of its text.
    splash_renderer: egui_wgpu::Renderer,
    show_after_seconds: f32,
    /// Whether this splash draws a quit rather than a start.
    ///
    /// The host's progress only says `closing` once a module reports itself
    /// unloading, and this splash draws its first frame before the release
    /// starts. So it takes the fact from here rather than from the snapshot.
    made_for_quit: bool,
    /// Whether a frame has been presented and reported, so the shown line is
    /// logged once.
    first_frame_reported: bool,
    /// The message key the splash last logged, so each key writes one line.
    last_reported_message_key: Option<String>,
}

impl SplashWindow {
    /// A splash for the window `window_size` at `scale_factor`, drawing
    /// through `overlay`.
    ///
    /// `show_after_seconds` suppresses the first frames: a quit that releases
    /// its modules in milliseconds is better left looking like a quit than
    /// flashing a splash.
    // Eight parameters, and they are eight distinct things the splash is given
    // rather than fields of an object the caller fills in: the window's size
    // and scale, the overlay to draw into, the device and queue it draws
    // through, the editor's renderer it holds until the start ends, and the two
    // facts about the start - how long it waits before it shows, and whether it
    // was made for a quit. Grouping them would name a type that exists only to
    // satisfy the lint.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        window_size: (u32, u32),
        scale_factor: f32,
        overlay: Option<OverlaySurface>,
        device: wgpu::Device,
        queue: wgpu::Queue,
        editor_renderer: egui_wgpu::Renderer,
        show_after_seconds: f32,
        made_for_quit: bool,
    ) -> Self {
        Self {
            egui_context: egui::Context::default(),
            started_at: pill_core::platform::Instant::now(),
            window_size,
            scale_factor,
            overlay,
            device: device.clone(),
            queue,
            editor_renderer,
            splash_renderer: egui_wgpu::Renderer::new(
                &device,
                EDITOR_FORMAT,
                egui_wgpu::RendererOptions::default(),
            ),
            show_after_seconds,
            made_for_quit,
            first_frame_reported: false,
            last_reported_message_key: None,
        }
    }

    /// Gives the overlay and the editor's egui renderer back for the editor's
    /// own frame.
    pub(super) fn into_ui_parts(self) -> (Option<OverlaySurface>, egui_wgpu::Renderer) {
        (self.overlay, self.editor_renderer)
    }

    /// Whether the splash presented a frame, so the caller reports the hide
    /// only after a show.
    pub(super) fn has_presented_frame(&self) -> bool {
        self.first_frame_reported
    }

    /// Follows the window when it is resized or maximized while the host starts.
    ///
    /// The splash draws at its own copy of the window's size, so without this a
    /// person who maximizes the window during a long build would watch the
    /// splash keep its old size in the middle of a larger client area.
    pub(super) fn resize(&mut self, window_size: (u32, u32)) {
        if window_size == self.window_size {
            return;
        }
        self.window_size = window_size;
        if let Some(overlay) = self.overlay.as_mut() {
            overlay.resize(&self.device, window_size);
        }
    }

    /// Runs one splash pass and presents it.
    ///
    /// A frame that fails to present is logged and dropped: the splash is a
    /// courtesy, and the start must not stop because it could not draw.
    pub(super) fn draw(&mut self) {
        // Step 1: no frame before the delay is over, and none without an
        // overlay to present it into.
        if self.started_at.elapsed().as_secs_f32() < self.show_after_seconds {
            return;
        }
        let Some(overlay) = self.overlay.as_mut() else {
            return;
        };
        // Step 2: one egui pass over the host's progress.
        let progress =
            build_splash_progress(self.started_at.elapsed().as_secs_f32(), self.made_for_quit);
        let size_in_points = egui::vec2(
            self.window_size.0 as f32 / self.scale_factor,
            self.window_size.1 as f32 / self.scale_factor,
        );
        let mut raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size_in_points)),
            time: Some(f64::from(progress.elapsed_seconds)),
            ..egui::RawInput::default()
        };
        raw_input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(self.scale_factor);
        let egui_output = self.egui_context.run_ui(raw_input, |ui| {
            pill_editor_core::splash::show(ui, &progress);
        });
        let frame = pill_editor_core::boundary::build_shell_frame(&self.egui_context, egui_output);
        // Step 3: present the pass. A failure is logged and the start goes on.
        if let Err(error) = overlay.render(
            &self.device,
            &self.queue,
            &mut self.splash_renderer,
            &frame.meshes,
            frame.textures_delta,
            frame.pixels_per_point,
        ) {
            warn!(
                target: telemetry_target::EDITOR,
                error = %error,
                "splash frame failed"
            );
            return;
        }
        // Step 4: report that the splash is up, once.
        if !self.first_frame_reported {
            self.first_frame_reported = true;
            info!(
                target: telemetry_target::EDITOR,
                posture = format_posture_name(progress.posture),
                modules = progress.modules.len(),
                "splash shown"
            );
        }
        // Step 5: the line under the bar, once per message key. It is what the
        // splash tells the person it is doing, and the proof that the module
        // being built or loaded reached it.
        let splash_message = pill_editor_core::splash::build_message(&progress);
        let message_key = build_splash_message_log_key(&progress, &splash_message);
        if self.last_reported_message_key.as_deref() != Some(message_key.as_str()) {
            self.last_reported_message_key = Some(message_key);
            info!(
                target: telemetry_target::EDITOR,
                text = %splash_message,
                "splash message"
            );
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The splash's posture, spelled the way the log line reports it.
fn format_posture_name(posture: pill_editor_core::splash::SplashPosture) -> &'static str {
    match posture {
        pill_editor_core::splash::SplashPosture::Loading => "loading",
        pill_editor_core::splash::SplashPosture::Closing => "closing",
    }
}

/// The key a splash message is logged under: its text, except that a startup
/// batch's crate count is bucketed into [`CRATE_PROGRESS_LOG_STEP_COUNT`]
/// steps.
///
/// Only the log line is keyed. The words under the bar come from
/// [`pill_editor_core::splash::build_message`] and the bar is drawn from the
/// progress snapshot on every frame, so both still move as each crate settles.
fn build_splash_message_log_key(
    progress: &pill_editor_core::splash::SplashProgress,
    splash_message: &str,
) -> String {
    let is_compiling_batch =
        progress.active_module().is_none() && progress.batch_module_count.is_some();
    let Some(compile_progress) = progress.compile_progress else {
        return splash_message.to_owned();
    };
    if !is_compiling_batch || compile_progress.total_crate_count == 0 {
        return splash_message.to_owned();
    }
    let settled_crate_count = compile_progress
        .settled_crate_count
        .min(compile_progress.total_crate_count);
    let crate_step =
        settled_crate_count * CRATE_PROGRESS_LOG_STEP_COUNT / compile_progress.total_crate_count;
    format!("batch crate step {crate_step} of {CRATE_PROGRESS_LOG_STEP_COUNT}")
}

/// Builds the splash's data from the host's published progress, the posture
/// this splash was made for, and how long it has been showing.
fn build_splash_progress(
    elapsed_seconds: f32,
    made_for_quit: bool,
) -> pill_editor_core::splash::SplashProgress {
    use pill_editor_core::splash::{
        SplashCompileProgress, SplashModule, SplashPosture, SplashProgress, SplashStep,
    };

    // Step 1: the host's snapshot, with this splash's own posture folded in. A
    // quit that has not released its first module yet is still a quit.
    let snapshot = pill_development_host::startup_progress::snapshot();
    let is_closing = made_for_quit || snapshot.closing;
    // Step 2: one bar section per module the host planned, then the posture,
    // the step and the time.
    let modules = snapshot
        .modules
        .iter()
        .map(|module| SplashModule {
            name: module.name.clone(),
            state: build_bar_section_state(module.state, is_closing),
        })
        .collect();
    SplashProgress {
        posture: if is_closing {
            SplashPosture::Closing
        } else {
            SplashPosture::Loading
        },
        modules,
        active_module_index: snapshot.active,
        step: match snapshot.step {
            Some(pill_development_host::startup_progress::StartupStep::Building) | None => {
                SplashStep::Building
            }
            Some(pill_development_host::startup_progress::StartupStep::Loading) => {
                SplashStep::Loading
            }
        },
        batch_module_count: snapshot.batch,
        compile_progress: snapshot.batch_crates.map(|crates| SplashCompileProgress {
            settled_crate_count: crates.settled,
            total_crate_count: crates.total,
        }),
        elapsed_seconds,
    }
}

/// Turns the host's state for one module into the state its bar section shows.
///
/// A start fills a section as its module builds and loads, so the bar runs
/// from empty to full. A quit runs the other way: a section stays full while
/// its module is still in the process, and empties as that module is released,
/// so the bar drains from full to empty as the editor lets go of what it
/// loaded.
fn build_bar_section_state(
    host_state: pill_development_host::startup_progress::StartupModuleState,
    is_closing: bool,
) -> pill_editor_core::splash::SplashModuleState {
    use pill_development_host::startup_progress::StartupModuleState;
    use pill_editor_core::splash::SplashModuleState;

    match (is_closing, host_state) {
        (false, StartupModuleState::Loaded) => SplashModuleState::Done,
        (false, StartupModuleState::Building | StartupModuleState::Loading) => {
            SplashModuleState::Working
        }
        // Loaded or being released: the module is still in the process, so its
        // section stays full.
        (true, StartupModuleState::Loaded | StartupModuleState::Unloading) => {
            SplashModuleState::Done
        }
        // Released: the section empties.
        (true, StartupModuleState::Released) => SplashModuleState::Pending,
        _ => SplashModuleState::Pending,
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_development_host::startup_progress::StartupModuleState as Host;
    use pill_editor_core::splash::SplashModuleState as Section;

    /// The bar fills as modules load and drains as they are released, so a quit
    /// shows the reverse of the start it undoes.
    #[test]
    fn a_start_fills_the_bar_and_a_quit_drains_it() {
        assert_eq!(
            build_bar_section_state(Host::Pending, false),
            Section::Pending
        );
        assert_eq!(
            build_bar_section_state(Host::Building, false),
            Section::Working
        );
        assert_eq!(
            build_bar_section_state(Host::Loading, false),
            Section::Working
        );
        assert_eq!(build_bar_section_state(Host::Loaded, false), Section::Done);
        assert_eq!(
            build_bar_section_state(Host::Released, false),
            Section::Pending,
            "a start has nothing released to show"
        );

        assert_eq!(
            build_bar_section_state(Host::Loaded, true),
            Section::Done,
            "a module still in the process keeps its section full"
        );
        assert_eq!(
            build_bar_section_state(Host::Unloading, true),
            Section::Done
        );
        assert_eq!(
            build_bar_section_state(Host::Released, true),
            Section::Pending,
            "a released module empties its section"
        );
    }

    /// The splash progress while a startup batch compiles `total_crates`
    /// crates, with `settled_crates` of them reported by cargo so far.
    fn new_batch_progress(
        settled_crates: usize,
        total_crates: usize,
    ) -> pill_editor_core::splash::SplashProgress {
        use pill_editor_core::splash::{
            SplashCompileProgress, SplashPosture, SplashProgress, SplashStep,
        };
        SplashProgress {
            posture: SplashPosture::Loading,
            modules: Vec::new(),
            active_module_index: None,
            step: SplashStep::Building,
            batch_module_count: Some(7),
            compile_progress: Some(SplashCompileProgress {
                settled_crate_count: settled_crates,
                total_crate_count: total_crates,
            }),
            elapsed_seconds: 0.0,
        }
    }

    /// The crate count in the message changes with every crate, but its log
    /// line is written once per tenth of the batch.
    #[test]
    fn a_batch_message_is_logged_once_per_tenth_of_its_crates() {
        let splash_message_log_keys: Vec<String> = [0usize, 24, 25, 246, 247]
            .into_iter()
            .map(|settled_crates| {
                let progress = new_batch_progress(settled_crates, 247);
                let splash_message = pill_editor_core::splash::build_message(&progress);
                build_splash_message_log_key(&progress, &splash_message)
            })
            .collect();
        assert_eq!(
            splash_message_log_keys[0], splash_message_log_keys[1],
            "the first tenth is one log line"
        );
        assert_ne!(
            splash_message_log_keys[1], splash_message_log_keys[2],
            "crossing a tenth writes a new line"
        );
        assert_ne!(
            splash_message_log_keys[3], splash_message_log_keys[4],
            "the finished batch writes the last line"
        );
    }

    /// A message that names a module is logged on its own text, whatever crate
    /// progress the batch left behind.
    #[test]
    fn a_module_message_is_logged_on_its_own_text() {
        let mut progress = new_batch_progress(120, 247);
        progress.modules = vec![pill_editor_core::splash::SplashModule {
            name: "project".to_owned(),
            state: pill_editor_core::splash::SplashModuleState::Working,
        }];
        progress.active_module_index = Some(0);
        let splash_message = pill_editor_core::splash::build_message(&progress);
        assert_eq!(
            build_splash_message_log_key(&progress, &splash_message),
            splash_message,
            "a module line keeps its own text as the key"
        );
    }
}
