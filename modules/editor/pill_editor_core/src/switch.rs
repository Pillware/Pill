//! The switch: a small track whose knob sits at the left while the setting is
//! off and at the right while it is on.
//!
//! # Responsibilities
//!
//! - [`Switch`]: the widget, which reads and writes one boolean. A click
//!   anywhere on the track flips it.
//! - [`measure_switch_size`]: the size every switch takes, for a caller that
//!   reserves the space before drawing it.
//! - [`add_switch`]: adds a switch and records it for the editor UI debugger.

// External crates
use egui::{Color32, Pos2, Rect, Response, Sense, Ui, Vec2, Widget, WidgetInfo, WidgetType};

// Current crate
use crate::preview::{apply_preview_state, PreviewState};
use crate::style;
use crate::ui_debugger::{record_element, ElementRole, HelperOrigin};

// =============================================================================
// Switch
// =============================================================================

/// An on/off setting drawn as a sliding knob in a rounded track.
///
/// The response reports `changed` on the pass whose click flipped the value.
pub struct Switch<'a> {
    /// The boolean the switch reads and writes.
    is_on: &'a mut bool,
    /// A fixed preview state the widgets gallery draws the switch in instead
    /// of the pointer's state.
    preview_state: Option<PreviewState>,
}

impl<'a> Switch<'a> {
    /// Creates a switch that reads and writes `is_on`.
    pub fn new(is_on: &'a mut bool) -> Self {
        Self {
            is_on,
            preview_state: None,
        }
    }

    /// Draws the switch in the fixed `preview_state` instead of from the
    /// pointer: `Hovered` shows the hover colour of a switch that is on, and
    /// `On` shows the on look whatever the bool holds.
    pub fn with_preview_state(mut self, preview_state: PreviewState) -> Self {
        self.preview_state = Some(preview_state);
        self
    }
}

impl Widget for Switch<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let (track_rect, mut response) =
            ui.allocate_exact_size(measure_switch_size(), Sense::click());
        if response.clicked() {
            *self.is_on = !*self.is_on;
            response.mark_changed();
        }
        if let Some(preview_state) = self.preview_state {
            apply_preview_state(&mut response, preview_state);
        }
        let is_on = *self.is_on || self.preview_state.is_some_and(PreviewState::is_on);
        response
            .widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), is_on, ""));
        let (track_color, knob_color) = select_switch_colors(is_on, response.hovered());
        let knob_rect = locate_knob(track_rect, is_on);
        ui.painter()
            .rect_filled(track_rect, track_rect.height() / 2.0, track_color);
        ui.painter()
            .circle_filled(knob_rect.center(), knob_rect.width() / 2.0, knob_color);
        response
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The size of every switch's track, in points.
pub fn measure_switch_size() -> Vec2 {
    let switch_metrics = style::editor_tokens().switch;
    Vec2::new(switch_metrics.track_width, switch_metrics.track_height)
}

/// The knob's square in `track_rect`: one inset from the left end while off,
/// and one inset from the right end while on.
fn locate_knob(track_rect: Rect, is_on: bool) -> Rect {
    let switch_metrics = style::editor_tokens().switch;
    let knob_size = track_rect.height() - switch_metrics.knob_inset * 2.0;
    let knob_left = if is_on {
        track_rect.right() - switch_metrics.knob_inset - knob_size
    } else {
        track_rect.left() + switch_metrics.knob_inset
    };
    Rect::from_min_size(
        Pos2::new(knob_left, track_rect.top() + switch_metrics.knob_inset),
        Vec2::splat(knob_size),
    )
}

/// The track's and the knob's colour, in that order. Only the track of a
/// switch that is on changes under the pointer.
fn select_switch_colors(is_on: bool, is_hovered: bool) -> (Color32, Color32) {
    match (is_on, is_hovered) {
        (true, true) => (style::switch_on_hover(), style::panel()),
        (true, false) => (style::switch_on(), style::panel()),
        (false, _) => (style::line(), style::line_strong()),
    }
}

/// Adds a switch for `is_on` to `ui` and records it for the editor UI debugger
/// under the state it shows, `on` or `off`.
#[track_caller]
pub fn add_switch(ui: &mut Ui, is_on: &mut bool) -> Response {
    let response = ui.add(Switch::new(is_on));
    record_element(
        ElementRole::Switch,
        Some(if *is_on { "on" } else { "off" }),
        response.rect,
        std::panic::Location::caller(),
        HelperOrigin::new("add_switch", file!(), line!()),
    );
    response
}

/// Adds a switch in the fixed preview `preview_state` and records it for the
/// editor UI debugger under the state it shows, `on` or `off`.
#[track_caller]
pub fn add_switch_in_state(ui: &mut Ui, is_on: &mut bool, preview_state: PreviewState) -> Response {
    let response = ui.add(Switch::new(is_on).with_preview_state(preview_state));
    let is_shown_on = *is_on || preview_state.is_on();
    record_element(
        ElementRole::Switch,
        Some(if is_shown_on { "on" } else { "off" }),
        response.rect,
        std::panic::Location::caller(),
        HelperOrigin::new("add_switch_in_state", file!(), line!()),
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
    use egui::{pos2, Context, Event, Modifiers, PointerButton, RawInput};

    /// Draws a switch for `is_on` in one pass with `events`, and returns its
    /// rectangle and whether it reported a change.
    fn draw_switch_pass(
        egui_context: &Context,
        is_on: &mut bool,
        events: Vec<Event>,
    ) -> (Rect, bool) {
        let mut switch_rect = Rect::NOTHING;
        let mut is_changed = false;
        let mut pass_output = egui_context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 100.0))),
                events,
                ..RawInput::default()
            },
            |ui| {
                let response = add_switch(ui, is_on);
                switch_rect = response.rect;
                is_changed = response.changed();
            },
        );
        pass_output.textures_delta.clear();
        (switch_rect, is_changed)
    }

    /// The knob is 12 points wide and 2 points from the end its state names.
    #[test]
    fn the_knob_sits_at_the_end_of_its_state() {
        let track_rect = Rect::from_min_size(pos2(10.0, 20.0), measure_switch_size());
        assert_eq!(track_rect.size(), Vec2::new(30.0, 16.0));
        let off_knob_rect = locate_knob(track_rect, false);
        let on_knob_rect = locate_knob(track_rect, true);
        assert_eq!(off_knob_rect.size(), Vec2::splat(12.0));
        assert_eq!(off_knob_rect.min, pos2(12.0, 22.0));
        assert_eq!(on_knob_rect.max, pos2(38.0, 34.0));
    }

    #[test]
    fn only_a_switch_that_is_on_changes_under_the_pointer() {
        assert_eq!(
            select_switch_colors(false, true),
            select_switch_colors(false, false)
        );
        assert_eq!(
            select_switch_colors(true, false),
            (style::switch_on(), style::panel())
        );
        assert_eq!(
            select_switch_colors(true, true),
            (style::switch_on_hover(), style::panel())
        );
    }

    /// One click flips the value once, wherever on the track it happens, and
    /// the switch is recorded under the state it then shows.
    #[test]
    fn a_click_anywhere_on_the_track_flips_the_value_once() {
        let egui_context = Context::default();
        let mut is_on = false;
        let (switch_rect, _) = draw_switch_pass(&egui_context, &mut is_on, Vec::new());
        for click_x in [switch_rect.left() + 4.0, switch_rect.right() - 4.0] {
            let was_on = is_on;
            let click_position = pos2(click_x, switch_rect.center().y);
            let mut events = vec![Event::PointerMoved(click_position)];
            events.extend([true, false].map(|pressed| Event::PointerButton {
                pos: click_position,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::default(),
            }));
            let mut debugger = EditorUiDebugger::default();
            debugger.set_enabled(true);
            begin_pass(&debugger);
            let (_, is_changed) = draw_switch_pass(&egui_context, &mut is_on, events);
            end_pass(&mut debugger);
            assert!(is_changed);
            assert_eq!(is_on, !was_on);
            let recorded_switch = &debugger.elements[0];
            assert_eq!(recorded_switch.role, ElementRole::Switch);
            assert_eq!(
                recorded_switch.label.as_deref(),
                Some(if is_on { "on" } else { "off" })
            );
        }
        let (_, is_changed_without_events) =
            draw_switch_pass(&egui_context, &mut is_on, Vec::new());
        assert!(!is_changed_without_events);
    }

    /// Draws one switch in the fixed preview `preview_state` for `is_on` in
    /// one pass and returns the colour its track painted.
    fn draw_switch_track_colour(
        egui_context: &Context,
        is_on: &mut bool,
        preview_state: PreviewState,
    ) -> Color32 {
        let mut switch_rect = Rect::NOTHING;
        let mut frame_output = egui_context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 100.0))),
                ..RawInput::default()
            },
            |ui| {
                switch_rect = ui
                    .add(Switch::new(is_on).with_preview_state(preview_state))
                    .rect;
            },
        );
        frame_output.textures_delta.clear();
        frame_output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(rect_shape) if rect_shape.rect == switch_rect => {
                    Some(rect_shape.fill)
                }
                _ => None,
            })
            .expect("the switch painted its track")
    }

    /// The preview states pick the same colours a live pointer does: an on
    /// switch with the `Hovered` preview paints the hover colour, an off switch
    /// with the `On` preview paints the on colour, and the `Active` preview,
    /// which the switch has no look for, paints the off colour.
    #[test]
    fn the_preview_states_pick_the_live_roles() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let mut is_on = true;
        assert_eq!(
            draw_switch_track_colour(&egui_context, &mut is_on, PreviewState::Idle),
            style::switch_on()
        );
        assert_eq!(
            draw_switch_track_colour(&egui_context, &mut is_on, PreviewState::Hovered),
            style::switch_on_hover()
        );
        let mut is_second_switch_on = false;
        assert_eq!(
            draw_switch_track_colour(&egui_context, &mut is_second_switch_on, PreviewState::On),
            style::switch_on()
        );
        assert_eq!(
            draw_switch_track_colour(
                &egui_context,
                &mut is_second_switch_on,
                PreviewState::Active
            ),
            style::line()
        );
    }
}
