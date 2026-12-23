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
//! - [`message`]: the words under the bar, as a plain function so a test reads
//!   them without a texture.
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
//! the theme like the rest of the editor. A finished section is the theme's
//! red (`danger`), the colour the bar was asked for; a section being worked on
//! is half way from the recessed `well` surface towards that red, and a
//! section not started is the `well` itself.

// External crates
use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, TextStyle, Ui, Vec2};

// Current crate
use crate::style;

/// The mark's animation, and the drawing that puts it in a painter.
pub mod pill_spinner;

// =============================================================================
// Constants
// =============================================================================

/// The panel's width, in points: the block the spinner, the bar and the
/// message are laid out in. The splash fills the whole window behind it.
pub const PANEL_WIDTH: f32 = 420.0;
/// The block's height, in points: the spinner, the bar and the message with
/// the padding they need.
pub const PANEL_HEIGHT: f32 = 240.0;
/// The gap between the spinner's box and the top of the block, in points.
pub const SPINNER_TOP: f32 = 12.0;
/// The bar's width, in points.
pub const BAR_WIDTH: f32 = PANEL_WIDTH - 64.0;
/// The bar's height, and so the corner radius of its sections, in points.
pub const BAR_HEIGHT: f32 = 10.0;
/// The gap between two sections, in points.
pub const SECTION_GAP: f32 = 4.0;
/// The gap between the spinner and the bar, and between the bar and the
/// message, in points.
pub const BAR_GAP: f32 = 20.0;
pub const MESSAGE_GAP: f32 = 18.0;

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplashModuleState {
    /// Planned, and nothing has happened to it yet.
    Pending,
    /// Being built, loaded or released right now.
    Working,
    /// Built and loaded, or released: its section is filled.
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
    pub settled_crates: usize,
    /// How many crates the host precalculated for the batch.
    pub total_crates: usize,
}

/// Everything the splash draws.
#[derive(Debug, Clone, PartialEq)]
pub struct SplashProgress {
    /// Whether the editor is starting or quitting.
    pub posture: SplashPosture,
    /// One entry per module the host plans to work through, in its order.
    pub modules: Vec<SplashModule>,
    /// The index of the module being worked on, if any.
    pub active: Option<usize>,
    /// What is being done to it.
    pub step: SplashStep,
    /// How many modules the host is compiling in one startup batch, while
    /// that batch runs: the line names the batch instead of one module.
    pub batch_modules: Option<usize>,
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
    pub panel: Rect,
    /// The box the spinner was drawn in.
    pub spinner: Rect,
    /// The bar, as drawn.
    pub bar: Rect,
    /// The bar's pieces in draw order: one rectangle per module while the
    /// module bar shows, the filled part while the compilation bar shows.
    pub sections: Vec<Rect>,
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
            active: None,
            step: SplashStep::Loading,
            batch_modules: None,
            compile_progress: None,
            elapsed_seconds: 0.0,
        }
    }

    /// The module being worked on, if any.
    #[must_use]
    pub fn active_module(&self) -> Option<&SplashModule> {
        self.active.and_then(|index| self.modules.get(index))
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The line under the bar: the module being worked on, the modules a startup
/// batch is compiling, or what the editor is doing when neither is.
#[must_use]
pub fn message(progress: &SplashProgress) -> String {
    let posture = progress.posture;
    let Some(module) = progress.active_module() else {
        return match (posture, progress.batch_modules) {
            (SplashPosture::Loading, Some(module_count)) => match progress.compile_progress {
                Some(compile_progress) if compile_progress.total_crates > 0 => format!(
                    "building {module_count} modules - {} / {} crates",
                    compile_progress.settled_crates, compile_progress.total_crates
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
/// being worked on, and the well itself when nothing has happened to it yet.
#[must_use]
pub fn section_color(state: SplashModuleState) -> Color32 {
    match state {
        SplashModuleState::Done => style::danger(),
        SplashModuleState::Working => style::mix(style::well(), style::danger(), 0.5),
        SplashModuleState::Pending => style::well(),
    }
}

/// Paints the splash into `ui`, and answers with the geometry it used.
pub fn show(ui: &mut Ui, progress: &SplashProgress) -> SplashLayout {
    let area = ui.available_rect_before_wrap();
    let painter = ui.painter();
    // The splash owns the whole window: there is nothing behind it to show, so
    // its background is the window itself rather than a card floating on one.
    painter.rect_filled(area, CornerRadius::ZERO, style::panel());
    // The pieces keep one block in the middle of the window whatever its size,
    // so a window that grows or shrinks does not move the bar under the pointer.
    let content_top = area.center().y - PANEL_HEIGHT * 0.5;
    let spinner = Rect::from_min_size(
        Pos2::new(
            area.center().x - pill_spinner::SIZE_POINTS * 0.5,
            content_top + SPINNER_TOP,
        ),
        Vec2::splat(pill_spinner::SIZE_POINTS),
    );
    pill_spinner::draw(
        painter,
        spinner.center(),
        pill_spinner::SIZE_POINTS,
        progress.elapsed_seconds,
    );
    let bar = Rect::from_center_size(
        Pos2::new(area.center().x, spinner.max.y + BAR_GAP + BAR_HEIGHT * 0.5),
        Vec2::new(BAR_WIDTH, BAR_HEIGHT),
    );
    let sections = draw_bar(painter, bar, progress);
    let message = message(progress);
    let message_position = Pos2::new(area.center().x, bar.max.y + MESSAGE_GAP);
    painter.text(
        message_position,
        Align2::CENTER_TOP,
        &message,
        TextStyle::Body.resolve(ui.style()),
        style::text(),
    );
    // The splash owns the whole window while it shows, so it takes the pointer
    // and keeps the widgets behind it from reacting.
    ui.allocate_rect(area, Sense::hover());
    SplashLayout {
        panel: area,
        spinner,
        bar,
        sections,
        message,
    }
}

/// Draws the bar and answers with the rectangles it filled.
///
/// While the startup batch has a precalculated crate total, the bar is one
/// piece filled by the settled fraction; otherwise the bar is one section per
/// module.
fn draw_bar(painter: &egui::Painter, bar: Rect, progress: &SplashProgress) -> Vec<Rect> {
    let corner = CornerRadius::same((BAR_HEIGHT / 2.0) as u8);
    if let Some(compile_progress) = progress
        .compile_progress
        .filter(|compile_progress| compile_progress.total_crates > 0)
    {
        painter.rect_filled(bar, corner, style::well());
        let settled_fraction = (compile_progress.settled_crates as f32
            / compile_progress.total_crates as f32)
            .clamp(0.0, 1.0);
        let filled = Rect::from_min_size(
            bar.min,
            Vec2::new(bar.width() * settled_fraction, bar.height()),
        );
        if filled.width() > 0.0 {
            painter.rect_filled(filled, corner, section_color(SplashModuleState::Done));
        }
        return vec![filled];
    }
    let count = progress.modules.len();
    if count == 0 {
        painter.rect_filled(bar, corner, style::well());
        return Vec::new();
    }
    let total_gap = SECTION_GAP * (count.saturating_sub(1)) as f32;
    let section_width = (bar.width() - total_gap) / count as f32;
    let mut sections = Vec::with_capacity(count);
    for (index, module) in progress.modules.iter().enumerate() {
        let left = bar.min.x + index as f32 * (section_width + SECTION_GAP);
        let section = Rect::from_min_size(
            Pos2::new(left, bar.min.y),
            Vec2::new(section_width, bar.height()),
        );
        painter.rect_filled(section, corner, section_color(module.state));
        sections.push(section);
    }
    sections
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, Context, RawInput, Rect};

    fn module(name: &str, state: SplashModuleState) -> SplashModule {
        SplashModule {
            name: name.to_owned(),
            state,
        }
    }

    /// Paints one splash and answers with its layout.
    fn painted(progress: &SplashProgress) -> SplashLayout {
        let context = Context::default();
        let mut layout = None;
        let mut output = context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(800.0, 600.0))),
                ..RawInput::default()
            },
            |ui| layout = Some(show(ui, progress)),
        );
        output.textures_delta.clear();
        layout.expect("the splash painted")
    }

    fn loading(modules: Vec<SplashModule>, active: Option<usize>) -> SplashProgress {
        SplashProgress {
            posture: SplashPosture::Loading,
            modules,
            active,
            step: SplashStep::Building,
            batch_modules: None,
            compile_progress: None,
            elapsed_seconds: 0.0,
        }
    }

    #[test]
    fn the_bar_has_one_section_per_module() {
        let progress = loading(
            vec![
                module("pill_rendering", SplashModuleState::Done),
                module("pill_renderer", SplashModuleState::Working),
                module("scene", SplashModuleState::Pending),
            ],
            Some(1),
        );
        let layout = painted(&progress);
        assert_eq!(layout.sections.len(), 3, "one section per module");
        let widths: Vec<f32> = layout.sections.iter().map(Rect::width).collect();
        assert!((widths[0] - widths[1]).abs() < 0.01 && (widths[1] - widths[2]).abs() < 0.01);
        assert!(layout.sections[0].min.x < layout.sections[1].min.x);
        assert!(layout.sections[2].max.x <= layout.bar.max.x + 0.01);
        for section in &layout.sections {
            assert!((section.height() - BAR_HEIGHT).abs() < 0.01);
            assert!(layout.bar.contains_rect(*section));
        }
    }

    #[test]
    fn a_done_section_is_the_themes_red_and_a_pending_one_the_well() {
        assert_eq!(section_color(SplashModuleState::Done), style::danger());
        assert_eq!(section_color(SplashModuleState::Pending), style::well());
        assert_eq!(
            section_color(SplashModuleState::Working),
            style::mix(style::well(), style::danger(), 0.5),
            "a section being worked on sits between the well and the done red"
        );
        assert_ne!(section_color(SplashModuleState::Working), style::well());
        assert_ne!(section_color(SplashModuleState::Working), style::danger());
    }

    #[test]
    fn the_message_names_the_module_and_the_verb() {
        let mut progress = loading(
            vec![
                module("pill_rendering", SplashModuleState::Done),
                module("pill_renderer", SplashModuleState::Working),
            ],
            Some(1),
        );
        assert_eq!(message(&progress), "building pill_renderer module");
        progress.step = SplashStep::Loading;
        assert_eq!(message(&progress), "loading pill_renderer module");
        progress.posture = SplashPosture::Closing;
        assert_eq!(message(&progress), "unloading pill_renderer module");
        progress.active = None;
        assert_eq!(message(&progress), "closing the editor");
    }

    #[test]
    fn a_start_with_no_plan_says_the_editor_is_starting() {
        assert_eq!(message(&SplashProgress::starting()), "starting the editor");
        assert!(SplashProgress::starting().modules.is_empty());
    }

    /// While the host compiles the start in one batch, no module is active
    /// and the line names the batch instead of the editor "starting".
    #[test]
    fn a_batch_names_how_many_modules_it_builds() {
        let mut progress = loading(vec![module("scene", SplashModuleState::Pending)], None);
        progress.batch_modules = Some(5);
        assert_eq!(message(&progress), "building 5 modules");
        progress.batch_modules = None;
        assert_eq!(message(&progress), "starting the editor");
    }

    /// Once the host has precalculated the batch's crates, the line names both
    /// the crates cargo has reported and the total.
    #[test]
    fn a_batch_with_crate_progress_names_both_counts() {
        let mut progress = loading(vec![module("scene", SplashModuleState::Pending)], None);
        progress.batch_modules = Some(5);
        progress.compile_progress = Some(SplashCompileProgress {
            settled_crates: 12,
            total_crates: 53,
        });
        assert_eq!(message(&progress), "building 5 modules - 12 / 53 crates");
    }

    /// The compilation bar is one piece filled by the settled fraction of the
    /// total.
    #[test]
    fn the_compile_bar_fills_by_the_settled_fraction() {
        let mut progress = loading(
            vec![
                module("pill_rendering", SplashModuleState::Pending),
                module("scene", SplashModuleState::Pending),
            ],
            None,
        );
        progress.batch_modules = Some(2);
        progress.compile_progress = Some(SplashCompileProgress {
            settled_crates: 20,
            total_crates: 80,
        });
        let layout = painted(&progress);
        assert_eq!(
            layout.sections.len(),
            1,
            "the compile bar replaces the module sections"
        );
        let filled = layout.sections[0];
        assert!((filled.width() - layout.bar.width() * 0.25).abs() < 0.01);
        assert!((filled.min.x - layout.bar.min.x).abs() < 0.01);
        assert!((filled.height() - layout.bar.height()).abs() < 0.01);
    }

    /// A settled count past the precalculated total never fills past the bar.
    #[test]
    fn the_compile_bar_never_fills_past_the_bar() {
        let mut progress = loading(vec![module("scene", SplashModuleState::Pending)], None);
        progress.batch_modules = Some(2);
        progress.compile_progress = Some(SplashCompileProgress {
            settled_crates: 90,
            total_crates: 80,
        });
        let layout = painted(&progress);
        assert!((layout.sections[0].width() - layout.bar.width()).abs() < 0.01);
    }

    /// When the batch ends the host clears the crate counts, and the module
    /// sections bar is what the splash draws again.
    #[test]
    fn the_module_bar_returns_when_the_batch_ends() {
        let mut progress = loading(
            vec![
                module("pill_rendering", SplashModuleState::Pending),
                module("scene", SplashModuleState::Pending),
            ],
            None,
        );
        progress.batch_modules = Some(2);
        progress.compile_progress = Some(SplashCompileProgress {
            settled_crates: 12,
            total_crates: 53,
        });
        assert_eq!(painted(&progress).sections.len(), 1);
        progress.batch_modules = None;
        progress.compile_progress = None;
        assert_eq!(painted(&progress).sections.len(), 2);
    }

    #[test]
    fn the_spinner_turns_with_time() {
        let first = pill_spinner::PillFrame::at(0.0);
        let later = pill_spinner::PillFrame::at(0.4);
        assert!(
            later.spin_degrees.abs() > first.spin_degrees.abs(),
            "the mark is further round after a moment"
        );
        assert_eq!(
            pill_spinner::PillFrame::at(-1.0),
            first,
            "time never runs backwards"
        );
    }

    #[test]
    fn the_background_is_the_whole_window_and_the_pieces_are_centred() {
        let progress = loading(vec![module("scene", SplashModuleState::Working)], Some(0));
        let layout = painted(&progress);
        assert_eq!(
            layout.panel,
            Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(800.0, 600.0)),
            "the splash fills the window it draws in"
        );
        assert!((layout.spinner.center().x - 400.0).abs() < 0.01);
        assert!((layout.bar.center().x - 400.0).abs() < 0.01);
        assert!(
            layout.spinner.max.y < layout.bar.min.y,
            "the spinner sits above the bar"
        );
        assert!(layout.bar.min.y > layout.panel.min.y);
        assert!(layout.bar.max.y < layout.panel.max.y);
        assert_eq!(layout.sections.len(), 1);
        assert_eq!(layout.sections[0], layout.bar);
    }

    #[test]
    fn the_message_is_painted_under_the_bar_inside_the_window() {
        let progress = loading(
            vec![
                module("pill_rendering", SplashModuleState::Done),
                module("pill_renderer", SplashModuleState::Working),
            ],
            Some(1),
        );
        let context = Context::default();
        let mut output = context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(800.0, 600.0))),
                ..RawInput::default()
            },
            |ui| {
                show(ui, &progress);
            },
        );
        let text = output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some((text.pos, text.galley.size(), text.galley.text())),
                _ => None,
            })
            .expect("the splash paints its message");
        assert_eq!(text.2, "building pill_renderer module");
        assert!(text.1.x > 0.0 && text.1.y > 0.0, "the line has real size");
        assert!(
            text.0.y > 300.0 && text.0.y < 600.0,
            "the message sits under the middle of the window, not off it: {:?}",
            text.0
        );
        // The line is laid out inside the window, so nothing of it is clipped.
        for clipped in &output.shapes {
            assert!(clipped
                .clip_rect
                .contains_rect(Rect::from_min_size(text.0, text.1)));
        }
        output.textures_delta.clear();
    }
}
