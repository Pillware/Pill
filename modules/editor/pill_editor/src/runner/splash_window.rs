//! The splash the editor draws while the host builds and loads the project.
//!
//! # Responsibilities
//!
//! - [`SplashWindow`]: one egui pass of the splash, presented through the same
//!   overlay the editor's own UI uses.
//! - [`progress`]: the host's published progress, turned into the splash's own
//!   plain data.
//!
//! # Design
//!
//! The host's start blocks in a cargo wait, so this draws from inside it: the
//! host calls a tick once per poll, and [`SplashWindow::draw`] runs one pass
//! and presents it. It owns the overlay and the egui renderer while the start
//! runs - the tick it hands the host must be `'static` - and
//! [`SplashWindow::into_ui_parts`] hands both back for the editor's own frame.
//!
//! It reads the host's snapshot every frame rather than being told when to
//! change: the snapshot is plain data behind a lock, and a frame that is one
//! poll behind is invisible.
//!
//! Nothing else of the editor runs here - no shell frame, no project world -
//! so a splash frame cannot depend on state the host has not built yet.

// The names the runner shares: the overlay, the GPU types and the log macros.
use super::*;

// =============================================================================
// Data
// =============================================================================

/// How long the start-up splash waits before its first frame: none at all.
///
/// The window is already dark while the host runs, so the splash is strictly
/// better than what it covers.
pub(super) const STARTUP_SPLASH_DELAY_SECONDS: f32 = 0.0;

/// How long the closing splash waits before its first frame: none at all.
///
/// It waited 60 ms to keep a trivial quit from flashing a splash, but that gap
/// is a window showing no content, and a window with no content is the white
/// flash it was meant to avoid. The splash is up before the release starts.
pub(super) const CLOSING_SPLASH_DELAY_SECONDS: f32 = 0.0;

// =============================================================================
// Types
// =============================================================================

/// The splash, drawn through the editor's overlay while the host starts.
pub(super) struct SplashWindow {
    context: egui::Context,
    started: pill_core::platform::Instant,
    size: (u32, u32),
    scale_factor: f32,
    overlay: Option<OverlaySurface>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// The editor's own renderer, kept only to hand it back untouched.
    renderer: egui_wgpu::Renderer,
    /// The renderer this splash draws through.
    ///
    /// It is the splash's own because egui numbers every context's font atlas
    /// the same (`TextureId::Managed(0)`): sharing one renderer with the
    /// editor would make the two atlases overwrite each other, and the splash -
    /// whose glyphs are then missing from the atlas that won - would paint its
    /// panel and bar but none of its text.
    splash_renderer: egui_wgpu::Renderer,
    show_after_seconds: f32,
    /// Whether this splash draws a quit rather than a start.
    ///
    /// The host reports `closing` on its first release, which is one frame
    /// after the release begins - and the closing splash's first frame is up
    /// before that, so it says what it is from here rather than from the
    /// snapshot.
    closing: bool,
    reported: bool,
    /// The line the splash last named, so a change is logged once.
    reported_message: Option<String>,
}

impl SplashWindow {
    /// A splash for the window `size` at `scale_factor`, drawing through
    /// `overlay`.
    ///
    /// `show_after_seconds` suppresses the first frames: a quit that releases
    /// its modules in milliseconds is better left looking like a quit than
    /// flashing a splash.
    // Eight parameters, and they are eight distinct things the splash is given
    // rather than fields of an implicit struct: the window's size and scale,
    // the overlay to draw into, the device and queue it draws through, the egui
    // renderer it borrows, and the two facts about the start - how long it waits
    // before it shows, and whether it is a quit. Grouping them would name a type
    // that exists only to satisfy the lint.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        size: (u32, u32),
        scale_factor: f32,
        overlay: Option<OverlaySurface>,
        device: wgpu::Device,
        queue: wgpu::Queue,
        renderer: egui_wgpu::Renderer,
        show_after_seconds: f32,
        closing: bool,
    ) -> Self {
        Self {
            context: egui::Context::default(),
            started: pill_core::platform::Instant::now(),
            size,
            scale_factor,
            overlay,
            device: device.clone(),
            queue,
            renderer,
            splash_renderer: egui_wgpu::Renderer::new(
                &device,
                EDITOR_FORMAT,
                egui_wgpu::RendererOptions::default(),
            ),
            show_after_seconds,
            closing,
            reported: false,
            reported_message: None,
        }
    }

    /// The overlay and the egui renderer, back for the editor's frame.
    pub(super) fn into_ui_parts(self) -> (Option<OverlaySurface>, egui_wgpu::Renderer) {
        (self.overlay, self.renderer)
    }

    pub(super) fn showed(&self) -> bool {
        self.reported
    }

    /// Follows the window when it is resized or maximized while the host starts.
    ///
    /// The splash draws from its own copy of the window's size, so without this
    /// a person who maximizes the window during a long build would watch the
    /// splash keep its old size in the middle of a larger client area.
    pub(super) fn resize(&mut self, size: (u32, u32)) {
        if size == self.size {
            return;
        }
        self.size = size;
        if let Some(overlay) = self.overlay.as_mut() {
            overlay.resize(&self.device, size);
        }
    }

    /// Runs one splash pass and presents it.
    ///
    /// A frame that fails to present is logged and dropped: the splash is a
    /// courtesy, and the start must not stop because it could not draw.
    pub(super) fn draw(&mut self) {
        if self.started.elapsed().as_secs_f32() < self.show_after_seconds {
            return;
        }
        let Some(overlay) = self.overlay.as_mut() else {
            return;
        };
        let progress = splash_progress(self.started.elapsed().as_secs_f32(), self.closing);
        let size_in_points = egui::vec2(
            self.size.0 as f32 / self.scale_factor,
            self.size.1 as f32 / self.scale_factor,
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
        let output = self.context.run_ui(raw_input, |ui| {
            pill_editor_core::splash::show(ui, &progress);
        });
        let frame = pill_editor_core::boundary::frame_from_output(&self.context, output);
        if let Err(error) = overlay.render(
            &self.device,
            &self.queue,
            &mut self.splash_renderer,
            &frame.meshes,
            frame.textures,
            frame.pixels_per_point,
        ) {
            warn!(
                target: telemetry_target::EDITOR,
                error = %error,
                "[editor] splash frame failed"
            );
            return;
        }
        if !self.reported {
            self.reported = true;
            info!(
                target: telemetry_target::EDITOR,
                posture = posture_name(progress.posture),
                modules = progress.modules.len(),
                "[editor] splash shown"
            );
        }
        // The line under the bar, once per change: what the splash tells the
        // person it is doing, and the proof that the module being built or
        // loaded reached it.
        let message = pill_editor_core::splash::message(&progress);
        if self.reported_message.as_deref() != Some(message.as_str()) {
            self.reported_message = Some(message.clone());
            info!(
                target: telemetry_target::EDITOR,
                text = %message,
                "[editor] splash message"
            );
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The splash's posture, as the log spells it.
fn posture_name(posture: pill_editor_core::splash::SplashPosture) -> &'static str {
    match posture {
        pill_editor_core::splash::SplashPosture::Loading => "loading",
        pill_editor_core::splash::SplashPosture::Closing => "closing",
    }
}

/// The splash's data, from the host's published progress, the posture this
/// splash was made for, and the time it has been showing.
fn splash_progress(
    elapsed_seconds: f32,
    closing: bool,
) -> pill_editor_core::splash::SplashProgress {
    use pill_editor_core::splash::{SplashModule, SplashPosture, SplashProgress, SplashStep};

    let snapshot = pill_development_host::startup_progress::snapshot();
    // A quit that has not released its first module yet is still a quit.
    let closing = closing || snapshot.closing;
    let modules = snapshot
        .modules
        .iter()
        .map(|module| SplashModule {
            name: module.name.clone(),
            state: module_state(module.state, closing),
        })
        .collect();
    SplashProgress {
        posture: if closing {
            SplashPosture::Closing
        } else {
            SplashPosture::Loading
        },
        modules,
        active: snapshot.active,
        step: match snapshot.step {
            Some(pill_development_host::startup_progress::StartupStep::Building) | None => {
                SplashStep::Building
            }
            Some(pill_development_host::startup_progress::StartupStep::Loading) => {
                SplashStep::Loading
            }
        },
        elapsed_seconds,
    }
}

/// One bar section's state.
///
/// A start fills a section as its module lands, so the bar runs empty to full.
/// A quit runs the other way: every section is full while its module is still
/// in the process, and empties as that module is released, so the bar drains
/// from full to empty as the editor lets go of what it loaded.
fn module_state(
    state: pill_development_host::startup_progress::StartupModuleState,
    closing: bool,
) -> pill_editor_core::splash::SplashModuleState {
    use pill_development_host::startup_progress::StartupModuleState;
    use pill_editor_core::splash::SplashModuleState;

    match (closing, state) {
        (false, StartupModuleState::Loaded) => SplashModuleState::Done,
        (false, StartupModuleState::Building | StartupModuleState::Loading) => {
            SplashModuleState::Working
        }
        // Still in the process: its section stays full, and the section about to
        // go is the one being released.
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

    /// The bar fills as modules land and drains as they are released, so a quit
    /// reads as the opposite of the start it undoes.
    #[test]
    fn a_start_fills_the_bar_and_a_quit_drains_it() {
        assert_eq!(module_state(Host::Pending, false), Section::Pending);
        assert_eq!(module_state(Host::Building, false), Section::Working);
        assert_eq!(module_state(Host::Loading, false), Section::Working);
        assert_eq!(module_state(Host::Loaded, false), Section::Done);
        assert_eq!(
            module_state(Host::Released, false),
            Section::Pending,
            "a start has nothing released to show"
        );

        assert_eq!(
            module_state(Host::Loaded, true),
            Section::Done,
            "a module still in the process keeps its section full"
        );
        assert_eq!(module_state(Host::Unloading, true), Section::Done);
        assert_eq!(
            module_state(Host::Released, true),
            Section::Pending,
            "a released module empties its section"
        );
    }
}
