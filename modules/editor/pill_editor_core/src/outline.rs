//! The outlines that show a state around a field or a drop target.
//!
//! # Responsibilities
//!
//! - [`paint_dashed_outline`]: a dashed rounded outline, for a read-only field
//!   and for the strip that takes a dropped file.
//! - [`paint_drop_border`]: the solid border of a field while an item is
//!   dragged over it, in one colour when it fits and another when it does not.
//! - [`select_drop_border_color`]: the colour that border takes.
//! - [`paint_dashed_outline_in_state`] and [`paint_drop_border_in_state`]: the
//!   same outlines in a widgets-gallery preview state.

// External crates
use egui::{pos2, Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Ui};

// Current crate
use crate::preview::PreviewState;
use crate::style;

// =============================================================================
// Constants
// =============================================================================

/// How many straight pieces draw one rounded corner of a dashed outline.
const CORNER_SEGMENT_COUNT: usize = 4;

// =============================================================================
// Free Functions
// =============================================================================

/// Paints a dashed outline just inside `outline_rect`, its corners rounded
/// by `corner_radius`. The dash and the gap are the theme's `editor.metrics`
/// `dash_length` and `dash_gap`. A rectangle with no room inside the stroke
/// paints nothing: a panel squeezed to nothing still draws its fields.
pub fn paint_dashed_outline(
    painter: &Painter,
    outline_rect: Rect,
    corner_radius: f32,
    stroke: Stroke,
) {
    let editor_metrics = style::editor_metrics();
    // The stroke is centred on its path, so the path sits half a width in.
    let path_rect = outline_rect.shrink(stroke.width / 2.0);
    if !path_rect.is_positive() {
        return;
    }
    painter.extend(Shape::dashed_line(
        &build_rounded_path(path_rect, corner_radius - stroke.width / 2.0),
        stroke,
        editor_metrics.dash_length,
        editor_metrics.dash_gap,
    ));
}

/// Paints the border of the field at `field_rect` while an item is dragged
/// over it. `does_fit` says whether the field takes the item.
pub fn paint_drop_border(ui: &Ui, field_rect: Rect, does_fit: bool) {
    let field_style = style::editor_tokens().field;
    ui.painter().rect_stroke(
        field_rect,
        field_style.corner_radius,
        Stroke::new(field_style.border_width, select_drop_border_color(does_fit)),
        StrokeKind::Inside,
    );
}

/// Paints the dashed outline in the preview `preview_state`: `Invalid` makes
/// the stroke the danger colour and every other state keeps `stroke`.
pub fn paint_dashed_outline_in_state(
    painter: &Painter,
    outline_rect: Rect,
    corner_radius: f32,
    stroke: Stroke,
    preview_state: PreviewState,
) {
    let state_stroke = if preview_state == PreviewState::Invalid {
        Stroke::new(stroke.width, style::danger())
    } else {
        stroke
    };
    paint_dashed_outline(painter, outline_rect, corner_radius, state_stroke);
}

/// Paints the drop border in the preview `preview_state`: `Refused` and
/// `Invalid` draw the refused colour and every other state the accepted one.
pub fn paint_drop_border_in_state(ui: &Ui, field_rect: Rect, preview_state: PreviewState) {
    let does_fit = !matches!(preview_state, PreviewState::Refused | PreviewState::Invalid);
    paint_drop_border(ui, field_rect, does_fit);
}

/// Returns the border colour of a drop target: the active border when the
/// dragged item fits, and the danger colour when it is refused.
pub fn select_drop_border_color(does_fit: bool) -> Color32 {
    if does_fit {
        style::field_border_active()
    } else {
        style::danger()
    }
}

/// Builds the closed path around `rect`, clockwise from the left end of its
/// top edge, with each corner drawn as short straight pieces. `rect` must have
/// a positive width and height.
fn build_rounded_path(rect: Rect, corner_radius: f32) -> Vec<Pos2> {
    let limited_radius = corner_radius.clamp(0.0, rect.width().min(rect.height()) / 2.0);
    // Each corner's circle centre, and the angle its arc starts at: the arcs
    // run a quarter turn clockwise on a screen whose y axis points down.
    let corner_arcs = [
        (
            pos2(rect.right() - limited_radius, rect.top() + limited_radius),
            -90.0_f32,
        ),
        (
            pos2(
                rect.right() - limited_radius,
                rect.bottom() - limited_radius,
            ),
            0.0,
        ),
        (
            pos2(rect.left() + limited_radius, rect.bottom() - limited_radius),
            90.0,
        ),
        (
            pos2(rect.left() + limited_radius, rect.top() + limited_radius),
            180.0,
        ),
    ];
    let mut path = vec![pos2(rect.left() + limited_radius, rect.top())];
    for (corner_center, start_degrees) in corner_arcs {
        for segment_index in 0..=CORNER_SEGMENT_COUNT {
            let turned_fraction = segment_index as f32 / CORNER_SEGMENT_COUNT as f32;
            let angle = (start_degrees + 90.0 * turned_fraction).to_radians();
            path.push(corner_center + limited_radius * egui::vec2(angle.cos(), angle.sin()));
        }
    }
    path
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The rectangle the outline path tests draw around.
    const OUTLINE_RECT: Rect = Rect {
        min: pos2(10.0, 20.0),
        max: pos2(110.0, 48.0),
    };

    /// The path closes, touches all four edges and stays inside the rectangle.
    #[test]
    fn the_outline_follows_the_rectangles_edges() {
        let path = build_rounded_path(OUTLINE_RECT, 4.0);
        let first_point = path[0];
        let last_point = path[path.len() - 1];
        assert!(first_point.distance(last_point) < 0.01, "{path:?}");
        let path_bounds = Rect::from_points(&path);
        assert!(path_bounds.min.distance(OUTLINE_RECT.min) < 0.01);
        assert!(path_bounds.max.distance(OUTLINE_RECT.max) < 0.01);
    }

    /// No point of a rounded path reaches the rectangle's own corner.
    #[test]
    fn the_outline_rounds_its_corners() {
        let path = build_rounded_path(OUTLINE_RECT, 4.0);
        // A quarter circle's middle is this far from the corner it replaces.
        let corner_distance = 4.0 * (2.0_f32.sqrt() - 1.0);
        for corner in [
            OUTLINE_RECT.left_top(),
            OUTLINE_RECT.right_top(),
            OUTLINE_RECT.right_bottom(),
            OUTLINE_RECT.left_bottom(),
        ] {
            for point in &path {
                assert!(
                    point.distance(corner) >= corner_distance - 0.01,
                    "{point:?} is in the corner {corner:?}"
                );
            }
        }
    }

    /// A radius larger than the rectangle allows becomes a half circle.
    #[test]
    fn a_large_radius_is_limited_by_the_rectangle() {
        let path_bounds = Rect::from_points(&build_rounded_path(OUTLINE_RECT, 500.0));
        assert!(path_bounds.min.distance(OUTLINE_RECT.min) < 0.01);
        assert!(path_bounds.max.distance(OUTLINE_RECT.max) < 0.01);
    }

    /// A field in a panel squeezed to nothing has a rectangle narrower than its
    /// own stroke. It paints no outline, and it does not panic.
    #[test]
    fn a_rectangle_with_no_room_inside_paints_nothing() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            for size in [
                egui::vec2(0.0, 28.0),
                egui::vec2(0.5, 28.0),
                egui::vec2(100.0, 0.0),
            ] {
                paint_dashed_outline(
                    ui.painter(),
                    Rect::from_min_size(OUTLINE_RECT.min, size),
                    4.0,
                    Stroke::new(1.0, style::control_hover()),
                );
            }
        });
        frame_output.textures_delta.clear();
        assert!(!frame_output
            .shapes
            .iter()
            .any(|clipped| matches!(clipped.shape, egui::Shape::LineSegment { .. })));
    }

    #[test]
    fn a_refused_item_turns_the_border_red() {
        assert_eq!(select_drop_border_color(true), style::field_border_active());
        assert_eq!(select_drop_border_color(false), style::danger());
    }

    /// The preview states pick the outline colours the live states use: the
    /// accepted drop border, the refused one and the invalid dashed outline.
    #[test]
    fn the_preview_states_pick_the_outline_colours() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut drop_rects = Vec::new();
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            for preview_state in [PreviewState::Idle, PreviewState::Refused] {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(100.0, 28.0), egui::Sense::hover());
                paint_drop_border_in_state(ui, rect, preview_state);
                drop_rects.push(rect);
            }
            let (dashed_rect, _) =
                ui.allocate_exact_size(egui::vec2(100.0, 28.0), egui::Sense::hover());
            paint_dashed_outline_in_state(
                ui.painter(),
                dashed_rect,
                4.0,
                Stroke::new(1.0, style::control_hover()),
                PreviewState::Invalid,
            );
        });
        frame_output.textures_delta.clear();
        let find_stroke_color_at = |rect: Rect| {
            frame_output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(rect_shape) if rect_shape.rect == rect => {
                        Some(rect_shape.stroke.color)
                    }
                    _ => None,
                })
        };
        assert_eq!(
            find_stroke_color_at(drop_rects[0]),
            Some(style::field_border_active())
        );
        assert_eq!(find_stroke_color_at(drop_rects[1]), Some(style::danger()));
        let dashed_colours: Vec<Color32> = frame_output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::LineSegment { stroke, .. } => Some(stroke.color),
                _ => None,
            })
            .collect();
        assert!(
            !dashed_colours.is_empty(),
            "the dashed outline painted no dash"
        );
        assert!(dashed_colours
            .iter()
            .all(|colour| *colour == style::danger()));
    }
}
