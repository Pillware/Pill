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
    current: &'a mut f64,
    /// The two ends a press picks the value between, low first.
    range: RangeInclusive<f64>,
    /// The most digits the picked value keeps after the decimal point.
    max_decimals: usize,
    /// Whether the value text is drawn at the right end of the track.
    show_value: bool,
    /// The width the track takes, or `None` for the width left in the row.
    width: Option<f32>,
}

impl<'a> ValueSlider<'a> {
    /// Creates a slider over `range` that reads and writes `current`, keeps
    /// [`DEFAULT_MAX_DECIMALS`] digits and shows the value text.
    pub fn new(current: &'a mut f64, range: RangeInclusive<f64>) -> Self {
        Self {
            current,
            range,
            max_decimals: DEFAULT_MAX_DECIMALS,
            show_value: true,
            width: None,
        }
    }

    /// Sets how many digits after the decimal point the picked value keeps
    /// and the value text shows; `0` picks whole numbers.
    pub fn with_max_decimals(mut self, max_decimals: usize) -> Self {
        self.max_decimals = max_decimals;
        self
    }

    /// Sets whether the value text is drawn at the track's right end.
    pub fn show_value(mut self, show_value: bool) -> Self {
        self.show_value = show_value;
        self
    }

    /// Sets the width the track takes, instead of the width left in the row.
    pub fn with_width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    /// Answers how far along the track the value sits, from `0.0` at the left
    /// end to `1.0` at the right.
    fn track_fraction(&self) -> f32 {
        let low = *self.range.start();
        let high = *self.range.end();
        let span = high - low;
        if span <= 0.0 || !span.is_finite() {
            return 0.0;
        }
        (((*self.current - low) / span) as f32).clamp(0.0, 1.0)
    }

    /// Answers the value under `pointer_x` on `track_rect`, rounded to the
    /// slider's digits and kept inside its range.
    fn pick_value(&self, pointer_x: f32, track_rect: Rect) -> f64 {
        let low = *self.range.start();
        let high = *self.range.end();
        let fraction = if track_rect.width() > 0.0 {
            ((f64::from(pointer_x) - f64::from(track_rect.left())) / f64::from(track_rect.width()))
                .clamp(0.0, 1.0)
        } else {
            0.0
        };
        let scale = 10_f64.powi(self.max_decimals as i32);
        let picked = low + fraction * (high - low);
        ((picked * scale).round() / scale).max(low).min(high)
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
            .unwrap_or_else(|| FontId::proportional(crate::style::metrics().fallback_text_size));
        let text_padding = ui.style().spacing.button_padding.x;
        // Step 2: Claim the track and write the value under the pointer.
        let track_width = self.width.unwrap_or_else(|| ui.available_width()).max(0.0);
        let (track_rect, mut response) = ui.allocate_exact_size(
            Vec2::new(track_width, slider_height),
            Sense::click_and_drag(),
        );
        if let Some(pointer) = response.interact_pointer_pos() {
            let picked = self.pick_value(pointer.x, track_rect);
            if picked != *self.current {
                *self.current = picked;
                response.mark_changed();
            }
        }
        // Step 3: Paint the track, the fill up to the value, the track's border
        // in the widget state the slider is in, the grip at the fill's right
        // edge and the value text at the right end.
        let fill_right = track_rect.left() + track_rect.width() * self.track_fraction();
        let fill_rect = Rect::from_min_max(track_rect.min, Pos2::new(fill_right, track_rect.max.y));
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
        paint_grip(ui, track_rect, fill_right, grip_colour);
        if self.show_value {
            let shown_text = format_decimals(*self.current, self.max_decimals);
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
fn paint_grip(ui: &Ui, track_rect: Rect, fill_right: f32, colour: Color32) {
    let grip = crate::style::editor_tokens().slider;
    let leftmost_x = track_rect.left() + grip.grip_edge_inset;
    let rightmost_x = (track_rect.right() - grip.grip_edge_inset).max(leftmost_x);
    let grip_x = (fill_right - grip.grip_edge_inset).clamp(leftmost_x, rightmost_x);
    for dot in -1..=1 {
        let dot_y = track_rect.center().y + dot as f32 * grip.grip_dot_spacing;
        ui.painter()
            .circle_filled(Pos2::new(grip_x, dot_y), grip.grip_dot_radius, colour);
    }
}

/// Formats `shown` with at most `max_decimals` digits after the decimal point,
/// dropping the trailing zeros so `0.3` reads `0.3` rather than `0.300`.
fn format_decimals(shown: f64, max_decimals: usize) -> String {
    // A negative zero formats as "-0", which is no value a slider shows.
    let zeroed = if shown == 0.0 { 0.0 } else { shown };
    let digits = format!("{:.*}", max_decimals, zeroed);
    let trimmed = if max_decimals == 0 {
        digits
    } else {
        digits
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    };
    if trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed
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
        .show_value
        .then(|| format_decimals(*slider.current, slider.max_decimals));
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
        track: Rect,
        changed: bool,
    }

    /// Draws one slider over `range` for one frame carrying `events`.
    fn draw_slider_pass(
        egui_context: &Context,
        current: &mut f64,
        range: RangeInclusive<f64>,
        max_decimals: usize,
        events: Vec<Event>,
    ) -> SliderFrame {
        let mut changed = false;
        let mut track = Rect::NOTHING;
        let mut frame_output = egui_context.run_ui(
            RawInput {
                screen_rect: Some(screen_rect()),
                events,
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let response = ui.add(
                        ValueSlider::new(current, range.clone())
                            .with_max_decimals(max_decimals)
                            .with_width(SLIDER_WIDTH),
                    );
                    track = response.rect;
                    changed = response.changed();
                });
            },
        );
        frame_output.textures_delta.clear();
        SliderFrame { track, changed }
    }

    /// Draws one frame with no pointer events and answers where the track is.
    fn find_slider_track(
        egui_context: &Context,
        current: &mut f64,
        range: RangeInclusive<f64>,
        max_decimals: usize,
    ) -> Rect {
        let frame = draw_slider_pass(egui_context, current, range, max_decimals, Vec::new());
        frame.track
    }

    /// Draws one frame carrying `events` and answers whether it reported a
    /// change.
    fn measure_slider_change(
        egui_context: &Context,
        current: &mut f64,
        range: RangeInclusive<f64>,
        max_decimals: usize,
        events: Vec<Event>,
    ) -> bool {
        let frame = draw_slider_pass(egui_context, current, range, max_decimals, events);
        frame.changed
    }

    /// Clicks the track at `fraction` of its width, starting from `start`,
    /// and answers the value the slider ended with and whether the click
    /// reported a change.
    fn pick_slider(
        start: f64,
        fraction: f32,
        range: RangeInclusive<f64>,
        max_decimals: usize,
    ) -> (f64, bool) {
        let egui_context = Context::default();
        let mut current = start;
        let track_rect =
            find_slider_track(&egui_context, &mut current, range.clone(), max_decimals);
        let click = pos2(
            track_rect.left() + track_rect.width() * fraction,
            track_rect.center().y,
        );
        let changed = measure_slider_change(
            &egui_context,
            &mut current,
            range,
            max_decimals,
            vec![
                Event::PointerMoved(click),
                build_button_event(click, true),
                build_button_event(click, false),
            ],
        );
        (current, changed)
    }

    /// A click picks the value under the pointer, rounded to the slider's
    /// digits and kept inside its range.
    #[test]
    fn clicking_the_track_picks_the_value_under_the_pointer() {
        assert_eq!(
            pick_slider(0.0, 0.3, 0.0..=1.0, 3),
            (0.3, true),
            "a click at 30% of a 0 to 1 track picks 0.3"
        );
        assert_eq!(
            pick_slider(0.0, 1.0, 0.0..=1.0, 3),
            (1.0, true),
            "a click on the right edge picks the top of the range"
        );
        assert_eq!(
            pick_slider(0.0, 0.3, 0.0..=10.0, 0),
            (3.0, true),
            "a slider with no digits picks whole numbers"
        );
        assert_eq!(
            pick_slider(2.0, 1.0 / 3.0, 0.0..=1.0, 3),
            (0.333, true),
            "a click at a third of the track picks a third to three digits"
        );
    }

    /// A click on the value the slider already holds leaves it alone and
    /// reports no change.
    #[test]
    fn clicking_the_current_value_changes_nothing() {
        assert_eq!(
            pick_slider(0.5, 0.5, 0.0..=1.0, 2),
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
        let mut current = 0.0;
        let track_rect = find_slider_track(&egui_context, &mut current, 0.0..=1.0, 2);
        let pressed_at = pos2(
            track_rect.left() + track_rect.width() * 0.2,
            track_rect.center().y,
        );
        let moved_to = pos2(
            track_rect.left() + track_rect.width() * 0.8,
            track_rect.center().y,
        );
        let sweep = [
            (
                "the press picks the value under the pointer",
                vec![
                    Event::PointerMoved(pressed_at),
                    build_button_event(pressed_at, true),
                ],
                0.2,
                true,
            ),
            (
                "the drag carries the value with the pointer",
                vec![Event::PointerMoved(moved_to)],
                0.8,
                true,
            ),
            (
                "the release keeps the value and reports no change",
                vec![build_button_event(moved_to, false)],
                0.8,
                false,
            ),
        ];
        for (reason, events, expected_value, expected_changed) in sweep {
            let changed = measure_slider_change(&egui_context, &mut current, 0.0..=1.0, 2, events);
            assert_eq!(
                (current, changed),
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
        let mut shown = 0.3;
        let mut hidden = 0.75;
        begin_pass(&debugger);
        let slider_line = line!() + 2;
        let mut frame_output = egui_context.run_ui(RawInput::default(), |ui| {
            add_value_slider(ui, ValueSlider::new(&mut shown, 0.0..=1.0));
            add_value_slider(
                ui,
                ValueSlider::new(&mut hidden, 0.0..=1.0).show_value(false),
            );
        });
        frame_output.textures_delta.clear();
        end_pass(&mut debugger);

        assert_eq!(debugger.elements.len(), 2);
        let recorded = &debugger.elements[0];
        assert_eq!(recorded.role, ElementRole::Slider);
        assert_eq!(recorded.label.as_deref(), Some("0.3"));
        assert_eq!(recorded.source.line, slider_line);
        assert_eq!(
            recorded.drawn_by.map(|origin| origin.name),
            Some("add_value_slider")
        );
        assert!(recorded.rect.width() > 0.0);
        assert_eq!(
            debugger.elements[1].label, None,
            "a slider without the value text has no label"
        );
    }
}
