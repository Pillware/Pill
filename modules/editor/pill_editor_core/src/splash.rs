//! The start-up and quit splash: the pill spinner, a bar of one section per
//! module, and the line naming the module being worked on.
//!
//! # Responsibilities
//!
//! - [`SplashProgress`] and its parts: the posture (`Loading` or `Closing`),
//!   one [`SplashModule`] per module the host plans to build or release, which
//!   of them is being worked on right now, and the startup batch's crate
//!   progress while one is compiling.
//! - [`show`]: paint the background, the spinner, the bar and the message into a
//!   `Ui`, and hand back the geometry it used.
//! - [`build_message`]: the words under the bar, as a plain function so a test
//!   reads them without a texture.
//!
//! # Design
//!
//! The splash is plain data plus painters, so the executable decides when to
//! draw it and where the data comes from. It has no notion of a module type, a
//! host or a thread: the host publishes a snapshot of the same shape (name and
//! state per module) and the executable copies it across.
//!
//! The spinner is [`pill_spinner`], the Pill mark animated with the same
//! transforms a browser mock-up drives it with - shapes, not a bitmap, so it
//! stays crisp at any scale and takes the theme's colour.
//!
//! Every colour comes from [`crate::style`], so the panel and the bar follow
//! the theme like the rest of the editor. A filled section is the theme's red
//! (`danger`). A section being worked on is half way from the recessed `well`
//! surface towards that red, and an empty section is the `well` itself.

// External crates
use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, TextStyle, Ui, Vec2};

// Current crate
use crate::style;

/// The mark's animation, and the drawing that puts it in a painter.
pub mod pill_spinner;

// =============================================================================
// Types
// =============================================================================

/// What the splash is doing: loading a project or releasing one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplashPosture {
    /// The editor is starting: the modules are being built and loaded.
    Loading,
    /// The editor is quitting: the modules are being released.
    Closing,
}

/// What is happening to the module the bar is working on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplashStep {
    /// The module's sources are being compiled.
    Building,
    /// Its artifact is being loaded into the process.
    Loading,
}

/// How far one module has got.
///
/// A start fills the sections as the modules load. A quit empties them again
/// as the modules are released.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplashModuleState {
    /// Not started yet, or already released on a quit: its section is empty.
    Pending,
    /// Being built or loaded right now.
    Working,
    /// Loaded, and on a quit not released yet: its section is filled.
    Done,
}

/// One module, as the bar draws it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplashModule {
    /// The module's name, as the host reports it.
    pub name: String,
    /// How far it has got.
    pub state: SplashModuleState,
}

/// How far the startup batch's compilation has got: the crates the host
/// precalculated and the crates cargo has reported so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplashCompileProgress {
    /// How many crates cargo has reported as compiling or fresh.
    pub settled_crate_count: usize,
    /// How many crates the host precalculated for the batch.
    pub total_crate_count: usize,
}

/// Everything the splash draws.
#[derive(Debug, Clone, PartialEq)]
pub struct SplashProgress {
    /// Whether the editor is starting or quitting.
    pub posture: SplashPosture,
    /// One entry per module the host plans to work through, in its order.
    pub modules: Vec<SplashModule>,
    /// The index of the module being worked on, if any.
    pub active_module_index: Option<usize>,
    /// What is being done to it.
    pub step: SplashStep,
    /// How many modules the host is compiling in one startup batch, while
    /// that batch runs: the line names the batch instead of one module.
    pub batch_module_count: Option<usize>,
    /// The startup batch's crate progress, once the host has precalculated a
    /// total: the bar shows it in place of the module sections.
    pub compile_progress: Option<SplashCompileProgress>,
    /// How long the splash has been showing, in seconds: what turns the
    /// spinner.
    pub elapsed_seconds: f32,
}

/// The rectangles one painted splash occupied.
#[derive(Debug, Clone, PartialEq)]
pub struct SplashLayout {
    /// The background the splash filled: the whole window, not a card on it.
    pub panel_rect: Rect,
    /// The box the spinner was drawn in.
    pub spinner_rect: Rect,
    /// The bar, as drawn.
    pub bar_rect: Rect,
    /// The bar's pieces in draw order: one rectangle per module while the
    /// module bar shows, the filled part while the compilation bar shows.
    pub section_rects: Vec<Rect>,
    /// The line of text under the bar.
    pub message: String,
}

// =============================================================================
// Data
// =============================================================================

impl SplashProgress {
    /// The splash before the host has planned anything: no sections, and a
    /// message that says the editor is starting.
    #[must_use]
    pub fn starting() -> Self {
        Self {
            posture: SplashPosture::Loading,
            modules: Vec::new(),
            active_module_index: None,
            step: SplashStep::Loading,
            batch_module_count: None,
            compile_progress: None,
            elapsed_seconds: 0.0,
        }
    }

    /// The module being worked on, if any.
    #[must_use]
    pub fn active_module(&self) -> Option<&SplashModule> {
        self.active_module_index
            .and_then(|index| self.modules.get(index))
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The line under the bar: the module being worked on, the modules a startup
/// batch is compiling, or what the editor is doing when neither is.
#[must_use]
pub fn build_message(progress: &SplashProgress) -> String {
    let posture = progress.posture;
    let Some(module) = progress.active_module() else {
        return match (posture, progress.batch_module_count) {
            (SplashPosture::Loading, Some(module_count)) => match progress.compile_progress {
                Some(compile_progress) if compile_progress.total_crate_count > 0 => format!(
                    "building {module_count} modules - {} / {} crates",
                    compile_progress.settled_crate_count, compile_progress.total_crate_count
                ),
                _ => format!("building {module_count} modules"),
            },
            (SplashPosture::Loading, None) => "starting the editor".to_owned(),
            (SplashPosture::Closing, _) => "closing the editor".to_owned(),
        };
    };
    let verb = match (posture, progress.step) {
        (SplashPosture::Closing, _) => "unloading",
        (SplashPosture::Loading, SplashStep::Building) => "building",
        (SplashPosture::Loading, SplashStep::Loading) => "loading",
    };
    format!("{} {} module", verb, module.name)
}

/// The colour a section of the bar is filled with: the theme red when it is
/// done, a blend half way from the recessed well towards that red while it is
/// being worked on, and the well itself while it is pending.
#[must_use]
pub fn select_section_color(module_state: SplashModuleState) -> Color32 {
    match module_state {
        SplashModuleState::Done => style::danger(),
        SplashModuleState::Working => style::mix_colors(style::well(), style::danger(), 0.5),
        SplashModuleState::Pending => style::well(),
    }
}

/// Paints the splash into `ui`, and answers with the geometry it used.
pub fn show(ui: &mut Ui, progress: &SplashProgress) -> SplashLayout {
    let splash_metrics = crate::style::editor_tokens().splash;
    let panel_rect = ui.available_rect_before_wrap();
    let painter = ui.painter();
    // The splash owns the whole window: there is nothing behind it to show, so
    // its background is the window itself rather than a card floating on one.
    painter.rect_filled(panel_rect, CornerRadius::ZERO, style::panel());
    // The spinner, the bar and the message form one block of a fixed size in
    // the middle of the window, so resizing the window never changes the gaps
    // between them.
    let content_top = panel_rect.center().y - splash_metrics.panel_height * 0.5;
    let spinner_rect = Rect::from_min_size(
        Pos2::new(
            panel_rect.center().x - splash_metrics.spinner_size * 0.5,
            content_top + splash_metrics.spinner_top,
        ),
        Vec2::splat(splash_metrics.spinner_size),
    );
    pill_spinner::draw(
        painter,
        spinner_rect.center(),
        splash_metrics.spinner_size,
        progress.elapsed_seconds,
    );
    let bar_rect = Rect::from_center_size(
        Pos2::new(
            panel_rect.center().x,
            spinner_rect.max.y + splash_metrics.bar_gap + splash_metrics.bar_height * 0.5,
        ),
        Vec2::new(
            splash_metrics.panel_width - splash_metrics.bar_inset,
            splash_metrics.bar_height,
        ),
    );
    let section_rects = draw_bar(painter, bar_rect, progress);
    let message = build_message(progress);
    let message_position = Pos2::new(
        panel_rect.center().x,
        bar_rect.max.y + splash_metrics.message_gap,
    );
    painter.text(
        message_position,
        Align2::CENTER_TOP,
        &message,
        TextStyle::Body.resolve(ui.style()),
        style::text(),
    );
    // The splash owns the whole window while it shows, so it reserves all of
    // the space in `ui`: nothing added after it is placed on top of it.
    ui.allocate_rect(panel_rect, Sense::hover());
    SplashLayout {
        panel_rect,
        spinner_rect,
        bar_rect,
        section_rects,
        message,
    }
}

/// Draws the bar and answers with the rectangles it filled.
///
/// While the startup batch has a precalculated crate total, the bar is one
/// piece filled by the settled fraction; otherwise the bar is one section per
/// module.
fn draw_bar(painter: &egui::Painter, bar_rect: Rect, progress: &SplashProgress) -> Vec<Rect> {
    let splash_metrics = crate::style::editor_tokens().splash;
    let corner_radius = CornerRadius::same((splash_metrics.bar_height / 2.0) as u8);
    if let Some(compile_progress) = progress
        .compile_progress
        .filter(|compile_progress| compile_progress.total_crate_count > 0)
    {
        painter.rect_filled(bar_rect, corner_radius, style::well());
        let settled_fraction = (compile_progress.settled_crate_count as f32
            / compile_progress.total_crate_count as f32)
            .clamp(0.0, 1.0);
        let filled_rect = Rect::from_min_size(
            bar_rect.min,
            Vec2::new(bar_rect.width() * settled_fraction, bar_rect.height()),
        );
        if filled_rect.width() > 0.0 {
            painter.rect_filled(
                filled_rect,
                corner_radius,
                select_section_color(SplashModuleState::Done),
            );
        }
        return vec![filled_rect];
    }
    let module_count = progress.modules.len();
    if module_count == 0 {
        painter.rect_filled(bar_rect, corner_radius, style::well());
        return Vec::new();
    }
    let total_gap = splash_metrics.section_gap * (module_count.saturating_sub(1)) as f32;
    let section_width = (bar_rect.width() - total_gap) / module_count as f32;
    let mut section_rects = Vec::with_capacity(module_count);
    for (index, module) in progress.modules.iter().enumerate() {
        let section_left =
            bar_rect.min.x + index as f32 * (section_width + splash_metrics.section_gap);
        let section_rect = Rect::from_min_size(
            Pos2::new(section_left, bar_rect.min.y),
            Vec2::new(section_width, bar_rect.height()),
        );
        painter.rect_filled(
            section_rect,
            corner_radius,
            select_section_color(module.state),
        );
        section_rects.push(section_rect);
    }
    section_rects
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, Context, RawInput, Rect};

    fn build_module(module_name: &str, module_state: SplashModuleState) -> SplashModule {
        SplashModule {
            name: module_name.to_owned(),
            state: module_state,
        }
    }

    /// Paints one splash and answers with its layout.
    fn paint_splash(progress: &SplashProgress) -> SplashLayout {
        let egui_context = Context::default();
        let mut layout = None;
        let mut frame_output = egui_context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(800.0, 600.0))),
                ..RawInput::default()
            },
            |ui| layout = Some(show(ui, progress)),
        );
        frame_output.textures_delta.clear();
        layout.expect("the splash painted")
    }

    fn build_loading_progress(
        modules: Vec<SplashModule>,
        active_module_index: Option<usize>,
    ) -> SplashProgress {
        SplashProgress {
            posture: SplashPosture::Loading,
            modules,
            active_module_index,
            step: SplashStep::Building,
            batch_module_count: None,
            compile_progress: None,
            elapsed_seconds: 0.0,
        }
    }

    #[test]
    fn the_bar_has_one_section_per_module() {
        let splash_metrics = crate::style::editor_tokens().splash;
        let progress = build_loading_progress(
            vec![
                build_module("pill_rendering", SplashModuleState::Done),
                build_module("pill_renderer", SplashModuleState::Working),
                build_module("scene", SplashModuleState::Pending),
            ],
            Some(1),
        );
        let layout = paint_splash(&progress);
        assert_eq!(layout.section_rects.len(), 3, "one section per module");
        let section_widths: Vec<f32> = layout.section_rects.iter().map(Rect::width).collect();
        assert!(
            (section_widths[0] - section_widths[1]).abs() < 0.01
                && (section_widths[1] - section_widths[2]).abs() < 0.01
        );
        assert!(layout.section_rects[0].min.x < layout.section_rects[1].min.x);
        assert!(layout.section_rects[2].max.x <= layout.bar_rect.max.x + 0.01);
        for section_rect in &layout.section_rects {
            assert!((section_rect.height() - splash_metrics.bar_height).abs() < 0.01);
            assert!(layout.bar_rect.contains_rect(*section_rect));
        }
    }

    #[test]
    fn a_done_section_is_the_themes_red_and_a_pending_one_the_well() {
        assert_eq!(
            select_section_color(SplashModuleState::Done),
            style::danger()
        );
        assert_eq!(
            select_section_color(SplashModuleState::Pending),
            style::well()
        );
        assert_eq!(
            select_section_color(SplashModuleState::Working),
            style::mix_colors(style::well(), style::danger(), 0.5),
            "a section being worked on sits between the well and the done red"
        );
        assert_ne!(
            select_section_color(SplashModuleState::Working),
            style::well()
        );
        assert_ne!(
            select_section_color(SplashModuleState::Working),
            style::danger()
        );
    }

    #[test]
    fn the_message_names_the_module_and_the_verb() {
        let mut progress = build_loading_progress(
            vec![
                build_module("pill_rendering", SplashModuleState::Done),
                build_module("pill_renderer", SplashModuleState::Working),
            ],
            Some(1),
        );
        assert_eq!(build_message(&progress), "building pill_renderer module");
        progress.step = SplashStep::Loading;
        assert_eq!(build_message(&progress), "loading pill_renderer module");
        progress.posture = SplashPosture::Closing;
        assert_eq!(build_message(&progress), "unloading pill_renderer module");
        progress.active_module_index = None;
        assert_eq!(build_message(&progress), "closing the editor");
    }

    #[test]
    fn a_start_with_no_plan_says_the_editor_is_starting() {
        assert_eq!(
            build_message(&SplashProgress::starting()),
            "starting the editor"
        );
        assert!(SplashProgress::starting().modules.is_empty());
    }

    /// While the host compiles the start in one batch, no module is active
    /// and the line names the batch instead of the editor "starting".
    #[test]
    fn a_batch_names_how_many_modules_it_builds() {
        let mut progress = build_loading_progress(
            vec![build_module("scene", SplashModuleState::Pending)],
            None,
        );
        progress.batch_module_count = Some(5);
        assert_eq!(build_message(&progress), "building 5 modules");
        progress.batch_module_count = None;
        assert_eq!(build_message(&progress), "starting the editor");
    }

    /// Once the host has precalculated the batch's crates, the line names both
    /// the crates cargo has reported and the total.
    #[test]
    fn a_batch_with_crate_progress_names_both_counts() {
        let mut progress = build_loading_progress(
            vec![build_module("scene", SplashModuleState::Pending)],
            None,
        );
        progress.batch_module_count = Some(5);
        progress.compile_progress = Some(SplashCompileProgress {
            settled_crate_count: 12,
            total_crate_count: 53,
        });
        assert_eq!(
            build_message(&progress),
            "building 5 modules - 12 / 53 crates"
        );
    }

    /// The compilation bar is one piece filled by the settled fraction of the
    /// total.
    #[test]
    fn the_compile_bar_fills_by_the_settled_fraction() {
        let mut progress = build_loading_progress(
            vec![
                build_module("pill_rendering", SplashModuleState::Pending),
                build_module("scene", SplashModuleState::Pending),
            ],
            None,
        );
        progress.batch_module_count = Some(2);
        progress.compile_progress = Some(SplashCompileProgress {
            settled_crate_count: 20,
            total_crate_count: 80,
        });
        let layout = paint_splash(&progress);
        assert_eq!(
            layout.section_rects.len(),
            1,
            "the compile bar replaces the module sections"
        );
        let filled_rect = layout.section_rects[0];
        assert!((filled_rect.width() - layout.bar_rect.width() * 0.25).abs() < 0.01);
        assert!((filled_rect.min.x - layout.bar_rect.min.x).abs() < 0.01);
        assert!((filled_rect.height() - layout.bar_rect.height()).abs() < 0.01);
    }

    /// A settled count past the precalculated total never fills past the bar.
    #[test]
    fn the_compile_bar_never_fills_past_the_bar() {
        let mut progress = build_loading_progress(
            vec![build_module("scene", SplashModuleState::Pending)],
            None,
        );
        progress.batch_module_count = Some(2);
        progress.compile_progress = Some(SplashCompileProgress {
            settled_crate_count: 90,
            total_crate_count: 80,
        });
        let layout = paint_splash(&progress);
        assert!((layout.section_rects[0].width() - layout.bar_rect.width()).abs() < 0.01);
    }

    /// When the batch ends the host clears the crate counts, and the module
    /// sections bar is what the splash draws again.
    #[test]
    fn the_module_bar_returns_when_the_batch_ends() {
        let mut progress = build_loading_progress(
            vec![
                build_module("pill_rendering", SplashModuleState::Pending),
                build_module("scene", SplashModuleState::Pending),
            ],
            None,
        );
        progress.batch_module_count = Some(2);
        progress.compile_progress = Some(SplashCompileProgress {
            settled_crate_count: 12,
            total_crate_count: 53,
        });
        assert_eq!(paint_splash(&progress).section_rects.len(), 1);
        progress.batch_module_count = None;
        progress.compile_progress = None;
        assert_eq!(paint_splash(&progress).section_rects.len(), 2);
    }

    #[test]
    fn the_spinner_turns_with_time() {
        let first_frame = pill_spinner::PillFrame::from_elapsed_seconds(0.0);
        let later_frame = pill_spinner::PillFrame::from_elapsed_seconds(0.4);
        assert!(
            later_frame.spin_degrees.abs() > first_frame.spin_degrees.abs(),
            "the mark is further round after a moment"
        );
        assert_eq!(
            pill_spinner::PillFrame::from_elapsed_seconds(-1.0),
            first_frame,
            "time never runs backwards"
        );
    }

    #[test]
    fn the_background_is_the_whole_window_and_the_pieces_are_centred() {
        let progress = build_loading_progress(
            vec![build_module("scene", SplashModuleState::Working)],
            Some(0),
        );
        let layout = paint_splash(&progress);
        assert_eq!(
            layout.panel_rect,
            Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(800.0, 600.0)),
            "the splash fills the window it draws in"
        );
        assert!((layout.spinner_rect.center().x - 400.0).abs() < 0.01);
        assert!((layout.bar_rect.center().x - 400.0).abs() < 0.01);
        assert!(
            layout.spinner_rect.max.y < layout.bar_rect.min.y,
            "the spinner sits above the bar"
        );
        assert!(layout.bar_rect.min.y > layout.panel_rect.min.y);
        assert!(layout.bar_rect.max.y < layout.panel_rect.max.y);
        assert_eq!(layout.section_rects.len(), 1);
        assert_eq!(layout.section_rects[0], layout.bar_rect);
    }

    #[test]
    fn the_message_is_painted_under_the_bar_inside_the_window() {
        let progress = build_loading_progress(
            vec![
                build_module("pill_rendering", SplashModuleState::Done),
                build_module("pill_renderer", SplashModuleState::Working),
            ],
            Some(1),
        );
        let egui_context = Context::default();
        let mut frame_output = egui_context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(800.0, 600.0))),
                ..RawInput::default()
            },
            |ui| {
                show(ui, &progress);
            },
        );
        let painted_message = frame_output
            .shapes
            .iter()
            .find_map(|clipped_shape| match &clipped_shape.shape {
                egui::Shape::Text(text) => Some((text.pos, text.galley.size(), text.galley.text())),
                _ => None,
            })
            .expect("the splash paints its message");
        assert_eq!(painted_message.2, "building pill_renderer module");
        assert!(
            painted_message.1.x > 0.0 && painted_message.1.y > 0.0,
            "the line has real size"
        );
        assert!(
            painted_message.0.y > 300.0 && painted_message.0.y < 600.0,
            "the message sits under the middle of the window, not off it: {:?}",
            painted_message.0
        );
        // The line is laid out inside the window, so nothing of it is clipped.
        for clipped_shape in &frame_output.shapes {
            assert!(clipped_shape
                .clip_rect
                .contains_rect(Rect::from_min_size(painted_message.0, painted_message.1)));
        }
        frame_output.textures_delta.clear();
    }
}
