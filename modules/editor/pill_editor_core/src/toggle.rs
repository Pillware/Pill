//! The toggle button: two opposite values of one boolean inside a single
//! rounded track, with the chosen value filled.
//!
//! # Responsibilities
//!
//! - [`ToggleButton`]: the widget, which shows the two labels side by side and
//!   writes the value a clicked segment stands for.
//! - [`toggle_width`]: the width the widget takes with a pair of labels, for a
//!   caller that reserves the space before drawing it.
//! - [`add_toggle_button`]: adds a toggle from the shell and records it for
//!   the editor UI debugger.

// External crates
use egui::{FontId, Pos2, Rect, Response, Sense, StrokeKind, TextStyle, Ui, Vec2, Widget};

// Current crate
use crate::ui_debugger::{record_element, ElementRole, HelperOrigin};

// =============================================================================
// Constants
// =============================================================================

/// How far the chosen segment's face sits inside the track's edge, in points.
const SEGMENT_INSET: f32 = 1.0;

// =============================================================================
// ToggleButton
// =============================================================================

/// A toggle with two opposite values in one rounded track.
///
/// The segment of the current value is filled and its label bright; the other
/// segment has no fill and its label is muted. Clicking a segment picks the
/// value it stands for, so a click on the segment that is not current flips
/// the value and a click on the current segment changes nothing. The response
/// reports `changed` only when the value flipped.
pub struct ToggleButton<'a> {
    /// The two labels in drawing order: `labels[0]` is the segment for
    /// `false`, `labels[1]` the segment for `true`.
    labels: [&'a str; 2],
    /// The boolean the toggle reads and writes.
    selected: &'a mut bool,
}

impl<'a> ToggleButton<'a> {
    /// Creates a toggle showing `off_label` for the `false` value and
    /// `on_label` for the `true` value, in that order; the toggle reads and
    /// writes `selected`.
    pub fn new(off_label: &'a str, on_label: &'a str, selected: &'a mut bool) -> Self {
        Self {
            labels: [off_label, on_label],
            selected,
        }
    }
}

impl Widget for ToggleButton<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        // Step 1: Measure the labels and the style values the track and its
        // segments draw with. Each segment takes the wider label's width, so
        // the two halves are the same size.
        let button_font = toggle_button_font(ui);
        let corner_radius = ui.style().visuals.widgets.inactive.corner_radius;
        let track_fill = ui.style().visuals.extreme_bg_color;
        let chosen_fill = ui.style().visuals.widgets.active.weak_bg_fill;
        let hovered_fill = ui.style().visuals.widgets.hovered.weak_bg_fill;
        let chosen_colour = ui.style().visuals.strong_text_color();
        let text_colour = ui.style().visuals.text_color();
        let muted_colour = ui.style().visuals.weak_text_color();
        let label_galleys = [
            ui.painter().layout_no_wrap(
                self.labels[0].to_owned(),
                button_font.clone(),
                text_colour,
            ),
            ui.painter()
                .layout_no_wrap(self.labels[1].to_owned(), button_font, text_colour),
        ];
        let (track_width, track_height) = measure_track_size(ui, self.labels);
        // Step 2: Claim the track and split it into its two segments.
        let chosen = *self.selected;
        let (track_rect, mut response) =
            ui.allocate_exact_size(Vec2::new(track_width, track_height), Sense::click());
        let segment_rects = [
            Rect::from_min_max(
                track_rect.min,
                Pos2::new(track_rect.center().x, track_rect.max.y),
            ),
            Rect::from_min_max(
                Pos2::new(track_rect.center().x, track_rect.min.y),
                track_rect.max,
            ),
        ];
        // Step 3: Paint the track, the face of the segment the value chose or
        // the pointer rests on, both labels, and the track's border in the
        // widget state the toggle is in.
        let pointed_segment = response
            .hover_pos()
            .or_else(|| response.interact_pointer_pos())
            .map(|pointer| usize::from(pointer.x >= track_rect.center().x));
        ui.painter()
            .rect_filled(track_rect, corner_radius, track_fill);
        for (segment_index, label_galley) in label_galleys.into_iter().enumerate() {
            let segment_rect = segment_rects[segment_index];
            let is_chosen = (segment_index == 1) == chosen;
            let face_rect = segment_rect.shrink(SEGMENT_INSET);
            let label_colour = if is_chosen {
                ui.painter()
                    .rect_filled(face_rect, corner_radius, chosen_fill);
                chosen_colour
            } else if pointed_segment == Some(segment_index) {
                ui.painter()
                    .rect_filled(face_rect, corner_radius, hovered_fill);
                text_colour
            } else {
                muted_colour
            };
            ui.painter().galley_with_override_text_color(
                segment_rect.center() - label_galley.size() * 0.5,
                label_galley,
                label_colour,
            );
        }
        ui.painter().rect_stroke(
            track_rect,
            corner_radius,
            ui.style().interact(&response).bg_stroke,
            StrokeKind::Inside,
        );
        // Step 4: A click picks the value of the segment it landed on. A click
        // on the current segment leaves the value where it is.
        if response.clicked() {
            let picked = response
                .interact_pointer_pos()
                .map_or(!chosen, |pointer| pointer.x >= track_rect.center().x);
            if picked != chosen {
                *self.selected = picked;
                response.mark_changed();
            }
        }
        response
    }
}

/// The button font a toggle's labels are laid out in.
fn toggle_button_font(ui: &Ui) -> FontId {
    ui.style()
        .text_styles
        .get(&TextStyle::Button)
        .cloned()
        .unwrap_or_else(|| FontId::proportional(13.0))
}

/// The width and height of the track a toggle with `labels` takes in `ui`, in
/// points: the wider label plus the button padding on each side, doubled for
/// the two segments, and the taller label plus the same padding.
fn measure_track_size(ui: &Ui, labels: [&str; 2]) -> (f32, f32) {
    let button_font = toggle_button_font(ui);
    let padding = ui.style().spacing.button_padding;
    let text_colour = ui.style().visuals.text_color();
    let label_sizes = labels.map(|label| {
        ui.painter()
            .layout_no_wrap(label.to_owned(), button_font.clone(), text_colour)
            .size()
    });
    let segment_width = label_sizes[0].x.max(label_sizes[1].x) + padding.x * 2.0;
    let track_height = label_sizes[0].y.max(label_sizes[1].y) + padding.y * 2.0;
    (segment_width * 2.0, track_height)
}

/// The width a toggle showing `off_label` and `on_label` takes in `ui`, in
/// points.
///
/// A caller that lays the toggle out in a reserved rectangle - a nested
/// section row's actions area - reserves this width, so the space it leaves
/// matches the widget.
pub fn toggle_width(ui: &Ui, off_label: &str, on_label: &str) -> f32 {
    measure_track_size(ui, [off_label, on_label]).0
}

/// Adds `button` to `ui` and records the toggle it drew for the editor UI
/// debugger.
///
/// See [`crate::icons::add_icon_button`] for why buttons are added through a
/// `#[track_caller]` helper.
#[track_caller]
pub fn add_toggle_button(ui: &mut Ui, button: ToggleButton<'_>) -> Response {
    let chosen_label = button.labels[usize::from(*button.selected)].to_owned();
    let response = ui.add(button);
    record_element(
        ElementRole::ToggleButton,
        Some(&chosen_label),
        response.rect,
        std::panic::Location::caller(),
        HelperOrigin::new("add_toggle_button", file!(), line!()),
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

    /// The screen both passes of a click test draw on.
    fn screen_rect() -> Rect {
        Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(400.0, 200.0))
    }

    /// Clicks the toggle at `position` and answers the value it ended with and
    /// whether it reported a change.
    fn pick_toggle_segment(start: bool, position: impl Fn(Rect) -> Pos2) -> (bool, bool) {
        let egui_context = Context::default();
        let mut selected = start;
        let mut toggle_rect = Rect::NOTHING;
        let mut frame_output = egui_context.run_ui(
            RawInput {
                screen_rect: Some(screen_rect()),
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    toggle_rect = ui.add(ToggleButton::new("off", "on", &mut selected)).rect;
                });
            },
        );
        frame_output.textures_delta.clear();
        let click = position(toggle_rect);
        let mut changed = false;
        let mut click_output = egui_context.run_ui(
            RawInput {
                screen_rect: Some(screen_rect()),
                events: vec![
                    Event::PointerMoved(click),
                    Event::PointerButton {
                        pos: click,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::default(),
                    },
                    Event::PointerButton {
                        pos: click,
                        button: PointerButton::Primary,
                        pressed: false,
                        modifiers: Modifiers::default(),
                    },
                ],
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    changed = ui
                        .add(ToggleButton::new("off", "on", &mut selected))
                        .changed();
                });
            },
        );
        click_output.textures_delta.clear();
        (selected, changed)
    }

    /// A point in the left segment of `toggle_rect`.
    fn locate_left_segment(toggle_rect: Rect) -> Pos2 {
        pos2(
            toggle_rect.left() + toggle_rect.width() * 0.25,
            toggle_rect.center().y,
        )
    }

    /// A point in the right segment of `toggle_rect`.
    fn locate_right_segment(toggle_rect: Rect) -> Pos2 {
        pos2(
            toggle_rect.left() + toggle_rect.width() * 0.75,
            toggle_rect.center().y,
        )
    }

    /// Clicking the segment that is not current picks its value and reports
    /// the change.
    #[test]
    fn clicking_the_other_segment_flips_the_toggle() {
        assert_eq!(
            pick_toggle_segment(true, locate_left_segment),
            (false, true),
            "clicking off while on flips the value"
        );
        assert_eq!(
            pick_toggle_segment(false, locate_right_segment),
            (true, true),
            "clicking on while off flips the value"
        );
    }

    /// Clicking the segment that is already current leaves the value alone and
    /// reports no change.
    #[test]
    fn clicking_the_current_segment_changes_nothing() {
        assert_eq!(
            pick_toggle_segment(true, locate_right_segment),
            (true, false),
            "clicking on while on keeps the value"
        );
        assert_eq!(
            pick_toggle_segment(false, locate_left_segment),
            (false, false),
            "clicking off while off keeps the value"
        );
    }

    /// Adding a toggle through the helper records it with the label of the
    /// value it draws and the helper that added it.
    #[test]
    fn the_toggle_helper_records_the_chosen_label() {
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        let egui_context = Context::default();
        let mut selected = true;
        begin_pass(&debugger);
        let toggle_line = line!() + 2;
        let mut frame_output = egui_context.run_ui(RawInput::default(), |ui| {
            add_toggle_button(ui, ToggleButton::new("off", "on", &mut selected));
        });
        frame_output.textures_delta.clear();
        end_pass(&mut debugger);

        assert_eq!(debugger.elements.len(), 1);
        let recorded = &debugger.elements[0];
        assert_eq!(recorded.role, ElementRole::ToggleButton);
        assert_eq!(recorded.label.as_deref(), Some("on"));
        assert_eq!(recorded.source.line, toggle_line);
        assert_eq!(
            recorded.drawn_by.map(|origin| origin.name),
            Some("add_toggle_button")
        );
        assert!(recorded.rect.width() > 0.0);
    }
}
