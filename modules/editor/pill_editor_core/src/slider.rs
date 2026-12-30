//! The value slider: a rounded track whose filled left part follows the value,
//! with a three-dot grip at the fill's right edge and the value text at the
//! right end.
//!
//! # Responsibilities
//!
//! - [`ValueSlider`]: the widget, which turns the pointer's position across
//!   the track into a value in its range and paints the track, its fill, the
//!   grip and the value text.
//! - [`add_value_slider`]: adds a slider from the shell and records it for the
//!   editor UI debugger.

// Standard library
use std::ops::RangeInclusive;

// External crates
use egui::{Color32, FontId, Pos2, Rect, Response, Sense, StrokeKind, TextStyle, Ui, Vec2, Widget};

// Current crate
use crate::preview::{apply_preview_state, PreviewState};
use crate::ui_debugger::{record_element, ElementRole, HelperOrigin};

// =============================================================================
// Constants
// =============================================================================

/// The digits after the decimal point a slider keeps unless told otherwise.
const DEFAULT_MAX_DECIMALS: usize = 3;

// =============================================================================
// ValueSlider
// =============================================================================

/// A slider that fills its rounded track up to the value and shows the value
/// as text at the track's right end.
///
/// Pressing or dragging anywhere on the track picks the value under the
/// pointer, rounded to the slider's digits and kept inside its range. The
/// response reports `changed` only when the value moved.
pub struct ValueSlider<'a> {
    /// The number the slider reads and writes.
    current_value: &'a mut f64,
    /// The lowest and highest value the slider can pick.
    value_range: RangeInclusive<f64>,
    /// The most digits the picked value keeps after the decimal point.
    max_decimals: usize,
    /// Whether the value text is drawn at the right end of the track.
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

    /// Sets whether the value text is drawn at the track's right end.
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
        let value_span = highest_value - lowest_value;
        if value_span <= 0.0 || !value_span.is_finite() {
            return 0.0;
        }
        (((*self.current_value - lowest_value) / value_span) as f32).clamp(0.0, 1.0)
    }

    /// Returns the value under `pointer_x` on `track_rect`, rounded to the
    /// slider's digits and kept inside its range.
    fn pick_value(&self, pointer_x: f32, track_rect: Rect) -> f64 {
        let lowest_value = *self.value_range.start();
        let highest_value = *self.value_range.end();
        let pointer_fraction = if track_rect.width() > 0.0 {
            ((f64::from(pointer_x) - f64::from(track_rect.left())) / f64::from(track_rect.width()))
                .clamp(0.0, 1.0)
        } else {
            0.0
        };
        let rounding_scale = 10_f64.powi(self.max_decimals as i32);
        let unrounded_value = lowest_value + pointer_fraction * (highest_value - lowest_value);
        ((unrounded_value * rounding_scale).round() / rounding_scale)
            .max(lowest_value)
            .min(highest_value)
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
        // Step 2: Claim the track and write the value under the pointer.
        let track_width = self
            .track_width
            .unwrap_or_else(|| ui.available_width())
            .max(0.0);
        let (track_rect, mut response) = ui.allocate_exact_size(
            Vec2::new(track_width, slider_height),
            Sense::click_and_drag(),
        );
        if let Some(pointer) = response.interact_pointer_pos() {
            let picked_value = self.pick_value(pointer.x, track_rect);
            if picked_value != *self.current_value {
                *self.current_value = picked_value;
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
        paint_grip(ui, track_rect, fill_right_x, grip_colour);
        if self.should_show_value {
            let shown_text = format_decimals(*self.current_value, self.max_decimals);
            let galley = ui
                .painter()
                .layout_no_wrap(shown_text, text_font, text_colour);
            let text_position = Pos2::new(
                track_rect.right() - text_padding - galley.size().x,
                track_rect.center().y - galley.size().y * 0.5,
            );
            ui.painter().galley(text_position, galley, text_colour);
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

/// Adds `slider` to `ui` and records the slider it drew for the editor UI
/// debugger, labelled with the value text it shows.
///
/// See [`crate::icons::add_icon_button`] for why sliders are added through a
/// `#[track_caller]` helper.
#[track_caller]
pub fn add_value_slider(ui: &mut Ui, slider: ValueSlider<'_>) -> Response {
    let shown_text = slider
        .should_show_value
        .then(|| format_decimals(*slider.current_value, slider.max_decimals));
    let response = ui.add(slider);
    record_element(
        ElementRole::Slider,
        shown_text.as_deref(),
        response.rect,
        std::panic::Location::caller(),
        HelperOrigin::new("add_value_slider", file!(), line!()),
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

    /// Clicks the track at `click_fraction` of its width, starting from
    /// `start_value`, and answers the value the slider ended with and whether
    /// the click reported a change.
    fn click_slider_track(
        start_value: f64,
        click_fraction: f32,
        value_range: RangeInclusive<f64>,
        max_decimals: usize,
    ) -> (f64, bool) {
        let egui_context = Context::default();
        let mut current_value = start_value;
        let track_rect = find_slider_track(
            &egui_context,
            &mut current_value,
            value_range.clone(),
            max_decimals,
        );
        let click_position = pos2(
            track_rect.left() + track_rect.width() * click_fraction,
            track_rect.center().y,
        );
        let changed = draw_and_detect_change(
            &egui_context,
            &mut current_value,
            value_range,
            max_decimals,
            vec![
                Event::PointerMoved(click_position),
                build_button_event(click_position, true),
                build_button_event(click_position, false),
            ],
        );
        (current_value, changed)
    }

    /// A click picks the value under the pointer, rounded to the slider's
    /// digits and kept inside its range.
    #[test]
    fn clicking_the_track_picks_the_value_under_the_pointer() {
        assert_eq!(
            click_slider_track(0.0, 0.3, 0.0..=1.0, 3),
            (0.3, true),
            "a click at 30% of a 0 to 1 track picks 0.3"
        );
        assert_eq!(
            click_slider_track(0.0, 1.0, 0.0..=1.0, 3),
            (1.0, true),
            "a click on the right edge picks the top of the range"
        );
        assert_eq!(
            click_slider_track(0.0, 0.3, 0.0..=10.0, 0),
            (3.0, true),
            "a slider with no digits picks whole numbers"
        );
        assert_eq!(
            click_slider_track(2.0, 1.0 / 3.0, 0.0..=1.0, 3),
            (0.333, true),
            "a click at a third of the track picks a third to three digits"
        );
    }

    /// A click on the value the slider already holds leaves it alone and
    /// reports no change.
    #[test]
    fn clicking_the_current_value_changes_nothing() {
        assert_eq!(
            click_slider_track(0.5, 0.5, 0.0..=1.0, 2),
            (0.5, false),
            "a click at the value already held keeps the value"
        );
    }

    /// Pressing on the track and dragging across it moves the value with the
    /// pointer, one change per frame the value moved, and the release keeps
    /// it.
    #[test]
    fn dragging_sweeps_the_value_across_the_track() {
        let egui_context = Context::default();
        let mut current_value = 0.0;
        let track_rect = find_slider_track(&egui_context, &mut current_value, 0.0..=1.0, 2);
        let press_position = pos2(
            track_rect.left() + track_rect.width() * 0.2,
            track_rect.center().y,
        );
        let drag_position = pos2(
            track_rect.left() + track_rect.width() * 0.8,
            track_rect.center().y,
        );
        let drag_steps = [
            (
                "the press picks the value under the pointer",
                vec![
                    Event::PointerMoved(press_position),
                    build_button_event(press_position, true),
                ],
                0.2,
                true,
            ),
            (
                "the drag carries the value with the pointer",
                vec![Event::PointerMoved(drag_position)],
                0.8,
                true,
            ),
            (
                "the release keeps the value and reports no change",
                vec![build_button_event(drag_position, false)],
                0.8,
                false,
            ),
        ];
        for (reason, events, expected_value, expected_changed) in drag_steps {
            let changed =
                draw_and_detect_change(&egui_context, &mut current_value, 0.0..=1.0, 2, events);
            assert_eq!(
                (current_value, changed),
                (expected_value, expected_changed),
                "{reason}"
            );
        }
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
                let response = add_value_slider(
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
}
