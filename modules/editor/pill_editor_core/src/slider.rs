//! The value slider: a rounded track whose filled left part follows the value,
//! with a three-dot grip at the fill's right edge and the value text at the
//! left end.
//!
//! # Responsibilities
//!
//! - [`ValueSlider`]: the widget, which adds the distance the pointer drags to
//!   the value and paints the track, its fill, the grip and the value text.
//! - [`add_value_slider`]: adds a slider from the shell and records it for the
//!   editor UI debugger. A click turns the slider into a number field until
//!   the typing ends.

// Standard library
use std::ops::RangeInclusive;

// External crates
use egui::{Color32, FontId, Pos2, Rect, Response, Sense, StrokeKind, TextStyle, Ui, Vec2, Widget};

// Current crate
use crate::hooks::FieldEditPhase;
use crate::number_field::{add_number_field, is_typing_number};
use crate::preview::{apply_preview_state, PreviewState};
use crate::ui_debugger::{record_element, ElementRole, HelperOrigin};
use crate::value_field::{read_continuous_phase, NumberShape};

// =============================================================================
// Constants
// =============================================================================

/// The digits after the decimal point a slider keeps unless told otherwise.
const DEFAULT_MAX_DECIMALS: usize = 3;

// =============================================================================
// ValueSlider
// =============================================================================

/// Where a running drag began.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SliderDragStart {
    /// The slider's value when the drag began.
    start_value: f64,
    /// The pointer's horizontal position just before the move that began the
    /// drag, in points.
    pointer_x: f32,
}

/// A slider that fills its rounded track up to the value and shows the value
/// as text at the track's left end.
///
/// Dragging anywhere on the track adds the distance the pointer moved since
/// the drag began, as a share of the track, to the value the slider had then.
/// The value is rounded to the slider's digits and kept inside its range. A
/// press or a click alone leaves the value as it was. The response reports
/// `changed` only when the value moved.
pub struct ValueSlider<'a> {
    /// The number the slider reads and writes.
    current_value: &'a mut f64,
    /// The lowest and highest value the slider can pick.
    value_range: RangeInclusive<f64>,
    /// The most digits the picked value keeps after the decimal point.
    max_decimals: usize,
    /// Whether the value text is drawn at the left end of the track.
    should_show_value: bool,
    /// The width the track takes, or `None` for the width left in the row.
    track_width: Option<f32>,
    /// A fixed preview state the widgets gallery draws the slider in instead
    /// of the pointer's state.
    preview_state: Option<PreviewState>,
}

impl<'a> ValueSlider<'a> {
    /// Creates a slider over `value_range` that reads and writes
    /// `current_value`, keeps [`DEFAULT_MAX_DECIMALS`] digits and shows the
    /// value text.
    pub fn new(current_value: &'a mut f64, value_range: RangeInclusive<f64>) -> Self {
        Self {
            current_value,
            value_range,
            max_decimals: DEFAULT_MAX_DECIMALS,
            should_show_value: true,
            track_width: None,
            preview_state: None,
        }
    }

    /// Draws the slider in the fixed `preview_state` instead of from the
    /// pointer: `Hovered` shows the hover look and `Active` the dragged look.
    pub fn with_preview_state(mut self, preview_state: PreviewState) -> Self {
        self.preview_state = Some(preview_state);
        self
    }

    /// Sets how many digits after the decimal point the picked value keeps
    /// and the value text shows; `0` picks whole numbers.
    pub fn with_max_decimals(mut self, max_decimals: usize) -> Self {
        self.max_decimals = max_decimals;
        self
    }

    /// Sets whether the value text is drawn at the track's left end.
    pub fn with_value_text_shown(mut self, should_show_value: bool) -> Self {
        self.should_show_value = should_show_value;
        self
    }

    /// Sets the width the track takes, instead of the width left in the row.
    pub fn with_width(mut self, track_width: f32) -> Self {
        self.track_width = Some(track_width);
        self
    }

    /// Returns how far along the track the value sits, from `0.0` at the left
    /// end to `1.0` at the right. An empty or infinite range gives `0.0`.
    fn track_fraction(&self) -> f32 {
        let lowest_value = *self.value_range.start();
        let highest_value = *self.value_range.end();
        let value_range = highest_value - lowest_value;
        if value_range <= 0.0 || !value_range.is_finite() {
            return 0.0;
        }
        (((*self.current_value - lowest_value) / value_range) as f32).clamp(0.0, 1.0)
    }

    /// Returns the value a drag from `drag_start` reaches with the pointer at
    /// `pointer_x`, on a track `track_width` points wide. The value is rounded
    /// to the slider's digits and kept inside its range.
    fn compute_dragged_value(
        &self,
        drag_start: SliderDragStart,
        pointer_x: f32,
        track_width: f32,
    ) -> f64 {
        let pointer_offset = pointer_x - drag_start.pointer_x;
        // The start value may have more digits than the slider keeps, so a
        // pointer back where it began returns it without rounding.
        if pointer_offset == 0.0 || track_width <= 0.0 {
            return drag_start.start_value;
        }
        let lowest_value = *self.value_range.start();
        let highest_value = *self.value_range.end();
        let unrounded_value = drag_start.start_value
            + f64::from(pointer_offset) / f64::from(track_width) * (highest_value - lowest_value);
        let rounding_scale = 10_f64.powi(self.max_decimals as i32);
        ((unrounded_value * rounding_scale).round() / rounding_scale)
            .max(lowest_value)
            .min(highest_value)
    }

    /// Returns how a number field edits the slider's value: the same range and
    /// digits.
    fn build_number_shape(&self) -> NumberShape {
        let unbounded_shape = if self.max_decimals == 0 {
            NumberShape::WHOLE
        } else {
            NumberShape::FRACTIONAL.with_max_decimals(self.max_decimals)
        };
        unbounded_shape.with_bounds(
            Some(*self.value_range.start()),
            Some(*self.value_range.end()),
        )
    }
}

impl Widget for ValueSlider<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        // Step 1: Read the style values the track, its fill, the grip and the
        // value text draw with.
        let slider_height = ui.spacing().interact_size.y;
        let corner_radius = ui.style().visuals.widgets.inactive.corner_radius;
        let track_fill = ui.style().visuals.extreme_bg_color;
        let slider_look = crate::style::editor_tokens().slider;
        let text_font = ui
            .style()
            .text_styles
            .get(&TextStyle::Button)
            .cloned()
            .unwrap_or_else(|| {
                FontId::proportional(crate::style::editor_metrics().fallback_text_size)
            });
        let text_padding = ui.style().spacing.button_padding.x;
        // Step 2: Claim the track and add the running drag to the value.
        let track_width = self
            .track_width
            .unwrap_or_else(|| ui.available_width())
            .max(0.0);
        let (track_rect, mut response) = ui.allocate_exact_size(
            Vec2::new(track_width, slider_height),
            Sense::click_and_drag(),
        );
        if let Some(pointer) = response
            .interact_pointer_pos()
            .filter(|_| response.dragged())
        {
            let drag_start_id = response.id.with("slider_drag_start");
            if response.drag_started() {
                // The move that begins the drag counts too, or a quick drag
                // would lose its first part.
                let drag_start = SliderDragStart {
                    start_value: *self.current_value,
                    pointer_x: pointer.x - response.drag_delta().x,
                };
                ui.data_mut(|memory_data| memory_data.insert_temp(drag_start_id, drag_start));
            }
            let dragged_value = ui
                .data(|memory_data| memory_data.get_temp::<SliderDragStart>(drag_start_id))
                .map(|drag_start| {
                    self.compute_dragged_value(drag_start, pointer.x, track_rect.width())
                });
            if let Some(dragged_value) =
                dragged_value.filter(|dragged_value| *dragged_value != *self.current_value)
            {
                *self.current_value = dragged_value;
                response.mark_changed();
            }
        }
        if let Some(preview_state) = self.preview_state {
            apply_preview_state(&mut response, preview_state);
        }
        // Step 3: Paint the track, the fill, the border, the grip and the value
        // text, in that order. The colours depend on whether the slider is
        // idle, under the pointer or dragged.
        let fill_right_x = track_rect.left() + track_rect.width() * self.track_fraction();
        let fill_rect =
            Rect::from_min_max(track_rect.min, Pos2::new(fill_right_x, track_rect.max.y));
        let is_dragged = response.is_pointer_button_down_on();
        let is_pointed = response.hovered() || is_dragged;
        let (fill_token, text_token) = if is_pointed {
            (slider_look.fill_hover, slider_look.text_hover)
        } else {
            (slider_look.fill, slider_look.text)
        };
        let grip_token = if is_dragged {
            slider_look.grip_active
        } else if is_pointed {
            slider_look.grip_hover
        } else {
            slider_look.grip
        };
        let fill_colour = crate::style::to_egui_color(fill_token);
        let text_colour = crate::style::to_egui_color(text_token);
        let grip_colour = crate::style::to_egui_color(grip_token);
        ui.painter()
            .rect_filled(track_rect, corner_radius, track_fill);
        if fill_rect.width() > 0.0 {
            ui.painter()
                .rect_filled(fill_rect, corner_radius, fill_colour);
        }
        ui.painter().rect_stroke(
            track_rect,
            corner_radius,
            ui.style().interact(&response).bg_stroke,
            StrokeKind::Inside,
        );
        // The value text stands at the left, where a low value puts the grip
        // too. The grip is left out there, so its dots never touch the digits.
        let mut value_text_right_x = f32::NEG_INFINITY;
        if self.should_show_value {
            let shown_text = format_decimals(*self.current_value, self.max_decimals);
            let galley = ui
                .painter()
                .layout_no_wrap(shown_text, text_font, text_colour);
            let text_position = Pos2::new(
                track_rect.left() + text_padding,
                track_rect.center().y - galley.size().y * 0.5,
            );
            value_text_right_x = text_position.x + galley.size().x;
            ui.painter().galley(text_position, galley, text_colour);
        }
        let grip_left_x = fill_right_x - slider_look.grip_edge_inset - slider_look.grip_dot_radius;
        if grip_left_x > value_text_right_x + slider_look.grip_edge_inset {
            paint_grip(ui, track_rect, fill_right_x, grip_colour);
        }
        response
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Paints the grip: three dots in a column just inside the fill's right edge,
/// kept inside the track.
fn paint_grip(ui: &Ui, track_rect: Rect, fill_right_x: f32, grip_colour: Color32) {
    let slider_look = crate::style::editor_tokens().slider;
    let leftmost_x = track_rect.left() + slider_look.grip_edge_inset;
    let rightmost_x = (track_rect.right() - slider_look.grip_edge_inset).max(leftmost_x);
    let grip_x = (fill_right_x - slider_look.grip_edge_inset).clamp(leftmost_x, rightmost_x);
    for dot_offset in -1..=1 {
        let dot_y = track_rect.center().y + dot_offset as f32 * slider_look.grip_dot_spacing;
        ui.painter().circle_filled(
            Pos2::new(grip_x, dot_y),
            slider_look.grip_dot_radius,
            grip_colour,
        );
    }
}

/// Formats `shown_value` with at most `max_decimals` digits after the decimal
/// point, dropping the trailing zeros so `0.3` reads `0.3` rather than `0.300`.
fn format_decimals(shown_value: f64, max_decimals: usize) -> String {
    // A negative zero would format as "-0", so turn it into a plain zero.
    let value_without_negative_zero = if shown_value == 0.0 { 0.0 } else { shown_value };
    let formatted_value = format!("{:.*}", max_decimals, value_without_negative_zero);
    let trimmed_text = if max_decimals == 0 {
        formatted_value
    } else {
        formatted_value
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    };
    if trimmed_text == "-0" {
        "0".to_string()
    } else {
        trimmed_text
    }
}

/// Adds `slider` to `ui`, records the slider it drew for the editor UI
/// debugger, labelled with the value text it shows, and reports the phase of
/// the edit it made.
///
/// A click gives the slider the keyboard focus, and while it has it a number
/// field stands in the slider's place. The number typed there is written once,
/// when the typing ends, and kept inside the slider's range. A slider that
/// shows no value text, has a fixed width or is drawn in a preview state stays
/// a slider.
///
/// See [`crate::icons::add_icon_button`] for why sliders are added through a
/// `#[track_caller]` helper.
#[track_caller]
pub fn add_value_slider(
    ui: &mut Ui,
    slider: ValueSlider<'_>,
) -> (Response, Option<FieldEditPhase>) {
    let caller = std::panic::Location::caller();
    let can_type_value =
        slider.should_show_value && slider.track_width.is_none() && slider.preview_state.is_none();
    if can_type_value && is_typing_number(ui, ui.next_auto_id(), *slider.current_value) {
        let number_shape = slider.build_number_shape();
        let shown_text = number_shape.format(*slider.current_value);
        let (response, phase) = add_number_field(ui, slider.current_value, &number_shape);
        record_element(
            ElementRole::TextField,
            Some(&shown_text),
            response.rect,
            caller,
            HelperOrigin::new("add_value_slider", file!(), line!()),
        );
        return (response, phase);
    }
    let shown_text = slider
        .should_show_value
        .then(|| format_decimals(*slider.current_value, slider.max_decimals));
    let response = ui.add(slider);
    if can_type_value && response.clicked() {
        response.request_focus();
    }
    record_element(
        ElementRole::Slider,
        shown_text.as_deref(),
        response.rect,
        caller,
        HelperOrigin::new("add_value_slider", file!(), line!()),
    );
    let phase = read_continuous_phase(&response);
    (response, phase)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_debugger::{begin_pass, end_pass, EditorUiDebugger};
    use egui::{pos2, Context, Event, Modifiers, PointerButton, RawInput};

    /// The width the tracks in the tests below take, in points.
    const SLIDER_WIDTH: f32 = 200.0;

    /// The screen every test draws on.
    fn screen_rect() -> Rect {
        Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(400.0, 200.0))
    }

    /// A primary-button press or release at `position`.
    fn build_button_event(position: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos: position,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::default(),
        }
    }

    /// What one drawn frame of a slider answered: its track and whether the
    /// frame reported a change.
    struct SliderFrame {
        track_rect: Rect,
        changed: bool,
    }

    /// Draws one slider over `value_range` for one frame carrying `events`.
    fn draw_slider_pass(
        egui_context: &Context,
        current_value: &mut f64,
        value_range: RangeInclusive<f64>,
        max_decimals: usize,
        events: Vec<Event>,
    ) -> SliderFrame {
        let mut changed = false;
        let mut track_rect = Rect::NOTHING;
        let mut frame_output = egui_context.run_ui(
            RawInput {
                screen_rect: Some(screen_rect()),
                events,
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let response = ui.add(
                        ValueSlider::new(current_value, value_range.clone())
                            .with_max_decimals(max_decimals)
                            .with_width(SLIDER_WIDTH),
                    );
                    track_rect = response.rect;
                    changed = response.changed();
                });
            },
        );
        frame_output.textures_delta.clear();
        SliderFrame {
            track_rect,
            changed,
        }
    }

    /// Draws one frame with no pointer events and answers where the track is.
    fn find_slider_track(
        egui_context: &Context,
        current_value: &mut f64,
        value_range: RangeInclusive<f64>,
        max_decimals: usize,
    ) -> Rect {
        let slider_frame = draw_slider_pass(
            egui_context,
            current_value,
            value_range,
            max_decimals,
            Vec::new(),
        );
        slider_frame.track_rect
    }

    /// Draws one frame carrying `events` and answers whether it reported a
    /// change.
    fn draw_and_detect_change(
        egui_context: &Context,
        current_value: &mut f64,
        value_range: RangeInclusive<f64>,
        max_decimals: usize,
        events: Vec<Event>,
    ) -> bool {
        let slider_frame = draw_slider_pass(
            egui_context,
            current_value,
            value_range,
            max_decimals,
            events,
        );
        slider_frame.changed
    }

    /// Returns the point at `track_fraction` of the width of `track_rect`.
    fn locate_on_track(track_rect: Rect, track_fraction: f32) -> Pos2 {
        pos2(
            track_rect.left() + track_rect.width() * track_fraction,
            track_rect.center().y,
        )
    }

    /// A press and release anywhere on the track leaves the value alone.
    #[test]
    fn clicking_the_track_keeps_the_value() {
        let egui_context = Context::default();
        let mut current_value = 0.25;
        let track_rect = find_slider_track(&egui_context, &mut current_value, 0.0..=1.0, 2);
        let click_position = locate_on_track(track_rect, 0.9);
        for events in [
            vec![
                Event::PointerMoved(click_position),
                build_button_event(click_position, true),
            ],
            vec![build_button_event(click_position, false)],
        ] {
            assert!(!draw_and_detect_change(
                &egui_context,
                &mut current_value,
                0.0..=1.0,
                2,
                events
            ));
        }
        assert_eq!(current_value, 0.25);
    }

    /// A drag adds the distance the pointer moved to the value it started
    /// from, wherever on the track it began, and stops at the range's ends.
    #[test]
    fn dragging_adds_the_pointer_distance_to_the_value() {
        let egui_context = Context::default();
        let mut current_value = 0.5;
        let track_rect = find_slider_track(&egui_context, &mut current_value, 0.0..=1.0, 2);
        let drag_steps = [
            (
                "the press keeps the value",
                vec![
                    Event::PointerMoved(locate_on_track(track_rect, 0.1)),
                    build_button_event(locate_on_track(track_rect, 0.1), true),
                ],
                0.5,
            ),
            (
                "the move that begins the drag counts",
                vec![Event::PointerMoved(locate_on_track(track_rect, 0.2))],
                0.6,
            ),
            (
                "the drag adds three tenths of the range",
                vec![Event::PointerMoved(locate_on_track(track_rect, 0.4))],
                0.8,
            ),
            (
                "the drag stops at the top of the range",
                vec![Event::PointerMoved(locate_on_track(track_rect, 1.5))],
                1.0,
            ),
            (
                "the pointer back where the drag began restores the value",
                vec![Event::PointerMoved(locate_on_track(track_rect, 0.1))],
                0.5,
            ),
            (
                "the release keeps the value",
                vec![build_button_event(locate_on_track(track_rect, 0.1), false)],
                0.5,
            ),
        ];
        for (reason, events, expected_value) in drag_steps {
            let value_before = current_value;
            let changed =
                draw_and_detect_change(&egui_context, &mut current_value, 0.0..=1.0, 2, events);
            assert_eq!(current_value, expected_value, "{reason}");
            assert_eq!(changed, value_before != expected_value, "{reason}");
        }
    }

    /// A click puts a number field in the slider's place. The typed number is
    /// kept inside the range, and the slider returns when the typing ends.
    #[test]
    fn a_clicked_slider_is_typed_into() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let mut current_value = 0.25;
        let mut draw_pass = |events: Vec<Event>| {
            let mut debugger = EditorUiDebugger::default();
            debugger.set_enabled(true);
            begin_pass(&debugger);
            let mut drawn_slider = None;
            let mut frame_output = egui_context.run_ui(
                RawInput {
                    screen_rect: Some(screen_rect()),
                    events,
                    ..RawInput::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        drawn_slider = Some(add_value_slider(
                            ui,
                            ValueSlider::new(&mut current_value, 0.0..=1.0).with_max_decimals(2),
                        ));
                    });
                },
            );
            frame_output.textures_delta.clear();
            end_pass(&mut debugger);
            let (response, phase) = drawn_slider.expect("the pass drew the slider");
            (
                response.rect,
                phase,
                debugger.elements[0].role,
                current_value,
            )
        };
        let (track_rect, ..) = draw_pass(Vec::new());
        let click_position = locate_on_track(track_rect, 0.9);
        draw_pass(vec![
            Event::PointerMoved(click_position),
            build_button_event(click_position, true),
        ]);
        let (_, edit_phase, _, slider_value) =
            draw_pass(vec![build_button_event(click_position, false)]);
        assert_eq!(
            (edit_phase, slider_value),
            (None, 0.25),
            "the click keeps the value"
        );
        let (field_rect, _, role, _) = draw_pass(Vec::new());
        assert_eq!(role, ElementRole::TextField);
        assert_eq!(field_rect.width(), track_rect.width());
        draw_pass(vec![Event::Text("7".to_string())]);
        let (_, edit_phase, _, slider_value) = draw_pass(vec![Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::default(),
        }]);
        assert_eq!(
            (edit_phase, slider_value),
            (Some(FieldEditPhase::Committed), 1.0)
        );
        assert_eq!(draw_pass(Vec::new()).2, ElementRole::Slider);
    }

    /// Adding a slider through the helper records it with the value text it
    /// shows and the helper that added it; a slider without the text has no
    /// label.
    #[test]
    fn the_slider_helper_records_the_value_text() {
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        let egui_context = Context::default();
        let mut labelled_value = 0.3;
        let mut unlabelled_value = 0.75;
        begin_pass(&debugger);
        let slider_line = line!() + 2;
        let mut frame_output = egui_context.run_ui(RawInput::default(), |ui| {
            add_value_slider(ui, ValueSlider::new(&mut labelled_value, 0.0..=1.0));
            add_value_slider(
                ui,
                ValueSlider::new(&mut unlabelled_value, 0.0..=1.0).with_value_text_shown(false),
            );
        });
        frame_output.textures_delta.clear();
        end_pass(&mut debugger);

        assert_eq!(debugger.elements.len(), 2);
        let recorded_slider = &debugger.elements[0];
        assert_eq!(recorded_slider.role, ElementRole::Slider);
        assert_eq!(recorded_slider.label.as_deref(), Some("0.3"));
        assert_eq!(recorded_slider.source.line, slider_line);
        assert_eq!(
            recorded_slider.drawn_by.map(|origin| origin.name),
            Some("add_value_slider")
        );
        assert!(recorded_slider.rect.width() > 0.0);
        assert_eq!(
            debugger.elements[1].label, None,
            "a slider without the value text has no label"
        );
    }

    /// The preview states select the same looks the live pointer does:
    /// `Hovered` paints the hover fill and grip, `Active` the dragged grip, and
    /// `Idle` the plain fill.
    #[test]
    fn the_preview_states_pick_the_slider_looks() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let slider_look = crate::style::editor_tokens().slider;
        let mut painted_sliders = Vec::new();
        let mut frame_output = egui_context.run_ui(RawInput::default(), |ui| {
            for preview_state in [
                PreviewState::Idle,
                PreviewState::Hovered,
                PreviewState::Active,
            ] {
                let mut slider_value = 1.0;
                let (response, _) = add_value_slider(
                    ui,
                    ValueSlider::new(&mut slider_value, 0.0..=1.0)
                        .with_preview_state(preview_state),
                );
                painted_sliders.push((preview_state, response.rect));
            }
        });
        frame_output.textures_delta.clear();
        let find_rect_fills_at = |slider_rect: Rect| {
            frame_output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(rect_shape) if rect_shape.rect == slider_rect => {
                        Some(rect_shape.fill)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let find_circle_fills_in = |slider_rect: Rect| {
            frame_output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Circle(circle) if slider_rect.contains(circle.center) => {
                        Some(circle.fill)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let idle_fill = crate::style::to_egui_color(slider_look.fill);
        let hover_fill = crate::style::to_egui_color(slider_look.fill_hover);
        assert!(find_rect_fills_at(painted_sliders[0].1).contains(&idle_fill));
        assert!(!find_rect_fills_at(painted_sliders[0].1).contains(&hover_fill));
        assert!(find_rect_fills_at(painted_sliders[1].1).contains(&hover_fill));
        assert!(find_rect_fills_at(painted_sliders[2].1).contains(&hover_fill));
        assert!(find_circle_fills_in(painted_sliders[1].1)
            .contains(&crate::style::to_egui_color(slider_look.grip_hover)));
        assert!(find_circle_fills_in(painted_sliders[2].1)
            .contains(&crate::style::to_egui_color(slider_look.grip_active)));
    }

    /// The value text starts at the track's left padding, and the grip's three
    /// dots are drawn only where they do not cross it.
    #[test]
    fn the_value_text_is_at_the_left_and_the_grip_never_crosses_it() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        for (slider_value, expected_dot_count) in [(0.0, 0), (1.0, 3)] {
            let mut current_value = slider_value;
            let mut track_rect = Rect::NOTHING;
            let mut text_padding = 0.0;
            let mut frame_output = egui_context.run_ui(RawInput::default(), |ui| {
                text_padding = ui.spacing().button_padding.x;
                track_rect = ui
                    .add(ValueSlider::new(&mut current_value, 0.0..=1.0).with_width(SLIDER_WIDTH))
                    .rect;
            });
            frame_output.textures_delta.clear();
            let mut text_left_positions = Vec::new();
            let mut dot_count = 0;
            for clipped in &frame_output.shapes {
                match &clipped.shape {
                    egui::Shape::Text(text) => text_left_positions.push(text.pos.x),
                    egui::Shape::Circle(_) => dot_count += 1,
                    _ => {}
                }
            }
            assert_eq!(text_left_positions, [track_rect.left() + text_padding]);
            assert_eq!(dot_count, expected_dot_count, "at {slider_value}");
        }
    }
}
