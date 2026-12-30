//! The combo button: an icon button with a chevron button joined to its right
//! edge, for an action that has a menu of choices beside it.
//!
//! # Responsibilities
//!
//! - [`ComboButton`]: the two buttons, drawn edge to edge with no gap. The
//!   main half keeps the theme's corners on its left side, the chevron half
//!   on its right side, and the side they share is square.
//! - [`ComboButtonResponse`]: the response of each half, so a caller runs the
//!   action on the main half and opens its menu on the chevron.
//! - [`add_combo_button`]: adds a combo button from the shell and records both
//!   halves for the editor UI debugger.
//!
//! # Design
//!
//! Both halves are [`IconButton`]s, so the combo button has the hover, press
//! and active looks every other button has. The main half is the button the
//! caller built; the chevron half is a [`Icon::CaretDown`] button that is
//! active while the menu it opens is open.

// External crates
use egui::{Color32, CornerRadius, Rect, Response, Ui, Vec2};

// Current crate
use crate::icons::{Icon, IconButton};
use crate::preview::PreviewState;
use crate::ui_debugger::{record_element, ElementRole, HelperOrigin};

// =============================================================================
// Constants
// =============================================================================

/// The label the UI debugger records the chevron half under.
pub const COMBO_ARROW_LABEL: &str = "combo arrow";

// =============================================================================
// ComboButton
// =============================================================================

/// An icon button with a chevron button joined to its right edge.
pub struct ComboButton<'a> {
    main_button: IconButton<'a>,
    arrow_width: f32,
    is_arrow_active: bool,
    arrow_hover_fill: Option<Color32>,
    arrow_active_fill: Option<Color32>,
    fixed_size: Option<Vec2>,
    outer_corner_radius: Option<CornerRadius>,
    end_shift: f32,
    preview_state: Option<PreviewState>,
}

/// What each half of a [`ComboButton`] answered this pass.
pub struct ComboButtonResponse {
    /// The main half's response: the action the button names.
    pub main_response: Response,
    /// The chevron half's response: the menu beside the action.
    pub arrow_response: Response,
}

impl ComboButtonResponse {
    /// Returns the rectangle both halves cover together.
    pub fn rect(&self) -> Rect {
        self.main_response.rect.union(self.arrow_response.rect)
    }
}

impl<'a> ComboButton<'a> {
    /// Creates a combo button whose main half is `main_button` and whose
    /// chevron half is the theme's `editor.combo.arrow_width` wide.
    pub fn new(main_button: IconButton<'a>) -> Self {
        Self {
            main_button,
            arrow_width: crate::style::editor_tokens().combo.arrow_width,
            is_arrow_active: false,
            arrow_hover_fill: None,
            arrow_active_fill: None,
            fixed_size: None,
            outer_corner_radius: None,
            end_shift: 0.0,
            preview_state: None,
        }
    }

    /// Draws both halves in the fixed preview `preview_state` instead of from
    /// the pointer.
    pub fn with_preview_state(mut self, preview_state: PreviewState) -> Self {
        self.preview_state = Some(preview_state);
        self.main_button = self.main_button.with_preview_state(preview_state);
        self
    }

    /// Makes the chevron half `arrow_width` points wide.
    pub fn arrow_width(mut self, arrow_width: f32) -> Self {
        self.arrow_width = arrow_width;
        self
    }

    /// Marks the chevron half active: the menu it opens is open.
    pub fn arrow_active(mut self, is_arrow_active: bool) -> Self {
        self.is_arrow_active = is_arrow_active;
        self
    }

    /// Fills both halves with `hover_fill` under the pointer
    /// ([`IconButton::hover_fill`]).
    pub fn hover_fill(mut self, hover_fill: Color32) -> Self {
        self.main_button = self.main_button.hover_fill(hover_fill);
        self.arrow_hover_fill = Some(hover_fill);
        self
    }

    /// Fills the chevron half with `arrow_active_fill` while its menu is open
    /// ([`IconButton::active_fill`]).
    pub fn select_arrow_active_fill(mut self, arrow_active_fill: Color32) -> Self {
        self.arrow_active_fill = Some(arrow_active_fill);
        self
    }

    /// Gives the whole button exactly `fixed_size`: the chevron half keeps its
    /// width and the main half takes the rest.
    pub fn fixed_size(mut self, fixed_size: Vec2) -> Self {
        self.fixed_size = Some(fixed_size);
        self
    }

    /// Rounds the button's outer corners by `outer_corner_radius` instead of
    /// the theme's button corners. The side the halves share stays square.
    pub fn outer_corner_radius(mut self, outer_corner_radius: CornerRadius) -> Self {
        self.outer_corner_radius = Some(outer_corner_radius);
        self
    }

    /// Moves each half's icon `end_shift` points away from its rounded end.
    pub fn end_shift(mut self, end_shift: f32) -> Self {
        self.end_shift = end_shift;
        self
    }

    /// Draws both halves edge to edge from the cursor and answers each half's
    /// response.
    pub fn show(self, ui: &mut Ui) -> ComboButtonResponse {
        // Step 1: Split the theme's corners: the main half keeps the left
        // ones, the chevron half the right ones.
        let theme_corners = self
            .outer_corner_radius
            .unwrap_or(ui.style().visuals.widgets.inactive.corner_radius);
        let main_corners = CornerRadius {
            nw: theme_corners.nw,
            sw: theme_corners.sw,
            ne: 0,
            se: 0,
        };
        let arrow_corners = CornerRadius {
            nw: 0,
            sw: 0,
            ne: theme_corners.ne,
            se: theme_corners.se,
        };
        let mut main_button = self
            .main_button
            .corner_radius(main_corners)
            .horizontal_content_shift(self.end_shift);
        if let Some(fixed_size) = self.fixed_size {
            main_button = main_button.fixed_size(Vec2::new(
                (fixed_size.x - self.arrow_width).max(0.0),
                fixed_size.y,
            ));
        }
        // Step 2: Draw the halves with no spacing between them; the chevron
        // takes the main half's height.
        ui.scope(|combo_ui| {
            combo_ui.spacing_mut().item_spacing.x = 0.0;
            combo_ui
                .horizontal(|row_ui| {
                    let main_response = row_ui.add(main_button);
                    let mut arrow_button = IconButton::new(Icon::CaretDown, "")
                        .icon_size(crate::style::icon_metrics().combo_chevron)
                        .active(self.is_arrow_active)
                        .corner_radius(arrow_corners)
                        .horizontal_content_shift(-self.end_shift)
                        .fixed_size(Vec2::new(self.arrow_width, main_response.rect.height()));
                    if let Some(preview_state) = self.preview_state {
                        arrow_button = arrow_button.with_preview_state(preview_state);
                    }
                    if let Some(hover_fill) = self.arrow_hover_fill {
                        arrow_button = arrow_button.hover_fill(hover_fill);
                    }
                    if let Some(active_fill) = self.arrow_active_fill {
                        arrow_button = arrow_button.active_fill(active_fill);
                    }
                    let arrow_response = row_ui.add(arrow_button);
                    ComboButtonResponse {
                        main_response,
                        arrow_response,
                    }
                })
                .inner
        })
        .inner
    }
}

/// Adds `combo_button` to `ui` and records both halves for the editor UI
/// debugger: the main half under its own label, the chevron under
/// [`COMBO_ARROW_LABEL`].
#[track_caller]
pub fn add_combo_button(ui: &mut Ui, combo_button: ComboButton<'_>) -> ComboButtonResponse {
    let main_label = combo_button.main_button.label_text().to_owned();
    let caller_location = std::panic::Location::caller();
    let response = combo_button.show(ui);
    record_element(
        ElementRole::IconButton,
        Some(&main_label),
        response.main_response.rect,
        caller_location,
        HelperOrigin::new("add_combo_button", file!(), line!()),
    );
    record_element(
        ElementRole::IconButton,
        Some(COMBO_ARROW_LABEL),
        response.arrow_response.rect,
        caller_location,
        HelperOrigin::new("add_combo_button", file!(), line!()),
    );
    response
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_debugger::{begin_pass, end_pass, EditorUiDebugger};
    use egui::{pos2, Context, Event, Modifiers, PointerButton, Pos2, RawInput};

    /// The screen every pass of these tests draws on.
    fn screen_rect() -> Rect {
        Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(400.0, 200.0))
    }

    /// The input of one pass: the screen and `events`.
    fn build_raw_input(events: Vec<Event>) -> RawInput {
        RawInput {
            screen_rect: Some(screen_rect()),
            events,
            ..RawInput::default()
        }
    }

    /// The press and release of one primary click at `position`.
    fn build_click_events(position: Pos2) -> Vec<Event> {
        let build_button_event = |pressed| Event::PointerButton {
            pos: position,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::default(),
        };
        vec![
            Event::PointerMoved(position),
            build_button_event(true),
            build_button_event(false),
        ]
    }

    /// Draws a 40 x 24 combo button once with `events` and answers the main
    /// and chevron halves' rectangles and whether each was clicked.
    fn draw_combo_pass(egui_context: &Context, events: Vec<Event>) -> (Rect, Rect, bool, bool) {
        let mut pass_outcome = (Rect::NOTHING, Rect::NOTHING, false, false);
        let mut frame_output = egui_context.run_ui(build_raw_input(events), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let response = ComboButton::new(IconButton::new(Icon::Magnet, ""))
                    .fixed_size(Vec2::new(40.0, 24.0))
                    .show(ui);
                pass_outcome = (
                    response.main_response.rect,
                    response.arrow_response.rect,
                    response.main_response.clicked(),
                    response.arrow_response.clicked(),
                );
            });
        });
        frame_output.textures_delta.clear();
        pass_outcome
    }

    #[test]
    fn the_halves_touch_and_split_the_fixed_size() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let (main_rect, arrow_rect, _, _) = draw_combo_pass(&egui_context, Vec::new());
        assert_eq!(
            main_rect.right(),
            arrow_rect.left(),
            "no gap between the halves"
        );
        assert_eq!(
            arrow_rect.width(),
            crate::style::editor_tokens().combo.arrow_width
        );
        assert_eq!(
            main_rect.width(),
            40.0 - crate::style::editor_tokens().combo.arrow_width
        );
        assert_eq!(main_rect.height(), 24.0);
        assert_eq!(arrow_rect.height(), 24.0);
    }

    #[test]
    fn each_half_answers_its_own_click() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let (main_rect, arrow_rect, _, _) = draw_combo_pass(&egui_context, Vec::new());
        let (_, _, main_took_main_click, arrow_took_main_click) =
            draw_combo_pass(&egui_context, build_click_events(main_rect.center()));
        assert!(
            main_took_main_click && !arrow_took_main_click,
            "a click on the main half"
        );
        let (_, _, main_took_arrow_click, arrow_took_arrow_click) =
            draw_combo_pass(&egui_context, build_click_events(arrow_rect.center()));
        assert!(
            !main_took_arrow_click && arrow_took_arrow_click,
            "a click on the chevron"
        );
    }

    #[test]
    fn both_halves_are_recorded_for_the_debugger() {
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        begin_pass(&debugger);
        let mut frame_output = egui_context.run_ui(build_raw_input(Vec::new()), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                add_combo_button(ui, ComboButton::new(IconButton::new(Icon::Magnet, "snap")));
            });
        });
        frame_output.textures_delta.clear();
        end_pass(&mut debugger);

        let labels: Vec<Option<&str>> = debugger
            .elements
            .iter()
            .map(|recorded_element| recorded_element.label.as_deref())
            .collect();
        assert_eq!(labels, vec![Some("snap"), Some(COMBO_ARROW_LABEL)]);
    }
}
