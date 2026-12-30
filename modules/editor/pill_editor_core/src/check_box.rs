//! The check box: an on/off value drawn as a small box with a tick, with an
//! optional label at its right.
//!
//! # Responsibilities
//!
//! - [`add_check_box`]: draws the box in the theme's check box look, toggles
//!   the value on a click and reports the change on the response.
//!
//! # Design
//!
//! egui's own check box draws its tick from three points at the box's edges,
//! with square line ends. The editor's tick has round ends and its own
//! proportions, so the box is painted here instead. The fills, borders and text
//! colours still come from the widget states
//! [`crate::style::apply_check_box_style`] writes.

// External crates
use egui::{
    pos2, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, WidgetType,
};

// Current crate
use crate::style;

// =============================================================================
// Constants
// =============================================================================

/// The tick's three points - its left end, its corner and its right end - as
/// shares of the square it is drawn in.
const TICK_POINTS: [[f32; 2]; 3] = [[0.208, 0.521], [0.396, 0.708], [0.792, 0.3125]];

// =============================================================================
// Free Functions
// =============================================================================

/// Draws a check box for `is_checked` with `label` at its right, or alone when
/// `label` is empty. A click anywhere on the box or the label toggles the value
/// and marks the response changed.
pub fn add_check_box(ui: &mut Ui, is_checked: &mut bool, label: &str) -> Response {
    style::draw_in_check_box_style(ui, *is_checked, |ui| {
        let check_box = style::editor_tokens().check_box;
        // Step 1: claim the box and the label, at least as tall as a row's
        // control so the whole height answers a click.
        let label_gap = if label.is_empty() {
            0.0
        } else {
            ui.spacing().icon_spacing
        };
        let label_galley = egui::WidgetText::from(label).into_galley(
            ui,
            None,
            ui.available_width() - check_box.size - label_gap,
            egui::TextStyle::Button,
        );
        let label_size = if label.is_empty() {
            Vec2::ZERO
        } else {
            label_galley.size()
        };
        let widget_size = Vec2::new(
            check_box.size + label_gap + label_size.x,
            label_size.y.max(check_box.size),
        )
        .max(Vec2::splat(ui.spacing().interact_size.y));
        let (widget_rect, mut response) = ui.allocate_exact_size(widget_size, Sense::click());
        if response.clicked() {
            *is_checked = !*is_checked;
            response.mark_changed();
        }
        response.widget_info(|| {
            WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), *is_checked, label)
        });

        // Step 2: paint the box, the tick and the label.
        let widget_visuals = *ui.style().interact(&response);
        let box_rect = Rect::from_center_size(
            pos2(
                widget_rect.left() + check_box.size / 2.0,
                widget_rect.center().y,
            ),
            Vec2::splat(check_box.size),
        );
        ui.painter().rect(
            box_rect,
            widget_visuals.corner_radius,
            widget_visuals.bg_fill,
            widget_visuals.bg_stroke,
            StrokeKind::Inside,
        );
        if *is_checked {
            let tick_stroke =
                Stroke::new(check_box.check_stroke_width, widget_visuals.fg_stroke.color);
            paint_tick(ui, box_rect, tick_stroke);
        }
        if !label.is_empty() {
            let label_position = pos2(
                box_rect.right() + label_gap,
                widget_rect.center().y - label_size.y / 2.0,
            );
            ui.painter()
                .galley(label_position, label_galley, widget_visuals.text_color());
        }
        response
    })
}

/// Paints the tick in the middle of `box_rect`, its line ends and its corner
/// rounded.
fn paint_tick(ui: &Ui, box_rect: Rect, tick_stroke: Stroke) {
    let tick_rect = Rect::from_center_size(
        box_rect.center(),
        Vec2::splat(style::editor_tokens().check_box.check_size),
    );
    let tick_points: Vec<Pos2> = TICK_POINTS
        .iter()
        .map(|[share_x, share_y]| tick_rect.lerp_inside(Vec2::new(*share_x, *share_y)))
        .collect();
    // egui ends a line squarely, so a dot as wide as the line rounds each end.
    for tick_point in &tick_points {
        ui.painter()
            .circle_filled(*tick_point, tick_stroke.width / 2.0, tick_stroke.color);
    }
    ui.painter().line(tick_points, tick_stroke);
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Modifiers, PointerButton, RawInput};

    /// Draws one check box in a frame carrying `events` and returns its
    /// rectangle, whether it reported a change and how many lines it painted.
    fn draw_check_box(
        egui_context: &Context,
        is_checked: &mut bool,
        events: Vec<Event>,
    ) -> (Rect, bool, usize) {
        let mut check_box_rect = Rect::NOTHING;
        let mut is_changed = false;
        let raw_input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::splat(200.0))),
            events,
            ..RawInput::default()
        };
        let mut frame_output = egui_context.run_ui(raw_input, |ui| {
            let response = add_check_box(ui, is_checked, "Keep the guid");
            check_box_rect = response.rect;
            is_changed = response.changed();
        });
        frame_output.textures_delta.clear();
        let line_count = frame_output
            .shapes
            .iter()
            .filter(|clipped| matches!(clipped.shape, egui::Shape::Path(_)))
            .count();
        (check_box_rect, is_changed, line_count)
    }

    /// A click on the label toggles the value once, and only a checked box
    /// paints a tick.
    #[test]
    fn a_click_toggles_the_box_and_its_tick() {
        let egui_context = Context::default();
        style::apply_current_theme(&egui_context);
        let mut is_checked = false;
        let (check_box_rect, _, line_count) =
            draw_check_box(&egui_context, &mut is_checked, Vec::new());
        assert_eq!(line_count, 0, "an unchecked box has no tick");
        let click_position = pos2(check_box_rect.right() - 4.0, check_box_rect.center().y);
        let mut events = vec![Event::PointerMoved(click_position)];
        for pressed in [true, false] {
            events.push(Event::PointerButton {
                pos: click_position,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::default(),
            });
        }
        let (_, is_changed, _) = draw_check_box(&egui_context, &mut is_checked, events);
        assert!(is_changed && is_checked);
        let (_, is_changed, line_count) =
            draw_check_box(&egui_context, &mut is_checked, Vec::new());
        assert!(!is_changed);
        assert_eq!(line_count, 1, "a checked box paints its tick");
    }
}
