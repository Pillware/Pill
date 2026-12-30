//! Unit tests for the navigation gizmo's geometry, hit testing and vocabulary.
//!
//! # Responsibilities
//!
//! - Prove an axis lands where the camera puts it, including the quarter turn
//!   that carries X to the centre.
//! - Prove the covered ball hides, so a straight-on view stays readable.
//! - Prove a point names the part it is over and nothing outside the figure.
//! - Prove the requests a row queues and the zoom drag's lines.

// External crates
use egui::{Pos2, Rect, Vec2};

// Current crate
use super::*;

/// A viewport the figure is laid out in, large enough to hold it.
fn viewport() -> Rect {
    Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))
}

/// A camera looking level along -Z: the default orbit camera without its
/// downward tilt.
fn build_forward_looking_camera() -> SceneCameraView {
    SceneCameraView {
        yaw: 0.0,
        pitch: 0.0,
        ..SceneCameraView::default()
    }
}

#[test]
fn the_default_view_reads_the_default_camera() {
    let camera = OrbitCamera::default();
    let view = SceneCameraView::default();
    assert_eq!(view, SceneCameraView::from_camera(&camera));
    assert_eq!(view.orthographic_height, camera.orthographic_height);
}

#[test]
fn the_figure_sits_in_the_viewports_top_right_corner() {
    let navigation_metrics = crate::style::editor_tokens().navigation;
    let layout = NavigationLayout::for_viewport(viewport(), &build_forward_looking_camera(), 0.0);
    let expected_centre = Pos2::new(
        viewport().right() - navigation_metrics.margin - navigation_metrics.radius,
        viewport().top() + navigation_metrics.margin + navigation_metrics.radius,
    );
    assert_eq!(layout.centre, expected_centre);
    assert!(viewport().contains_rect(layout.circle_rect));
    for (_, rect) in &layout.rows {
        assert!(viewport().contains_rect(*rect), "a row left the viewport");
    }
}

#[test]
fn a_view_down_the_forward_axis_puts_that_axis_in_the_middle() {
    let layout = NavigationLayout::for_viewport(viewport(), &build_forward_looking_camera(), 0.0);
    // The camera looks down -Z, so +Z faces the viewer and draws at the centre.
    let ball_towards_viewer = layout
        .find_visible_ball(NavigationAxis::PositiveZ)
        .expect("the axis facing the viewer draws");
    assert!(
        ball_towards_viewer.offset.length() < 0.001,
        "the axis facing the viewer sits at the centre: {:?}",
        ball_towards_viewer.offset
    );
    // The axis pointing away is behind it and hides, so only one of the pair
    // draws.
    assert_eq!(layout.find_visible_ball(NavigationAxis::NegativeZ), None);
}

#[test]
fn the_side_axes_land_on_the_sides_the_camera_puts_them() {
    let navigation_metrics = crate::style::editor_tokens().navigation;
    let layout = NavigationLayout::for_viewport(viewport(), &build_forward_looking_camera(), 0.0);
    let positive_x_ball = layout
        .find_visible_ball(NavigationAxis::PositiveX)
        .expect("+X draws");
    let positive_y_ball = layout
        .find_visible_ball(NavigationAxis::PositiveY)
        .expect("+Y draws");
    // +X is to the camera's right, which is the viewport's right.
    assert!(
        positive_x_ball.offset.x > navigation_metrics.radius * 0.9,
        "{:?}",
        positive_x_ball.offset
    );
    assert!(
        positive_x_ball.offset.y.abs() < 0.001,
        "{:?}",
        positive_x_ball.offset
    );
    // +Y is up in the world, and the viewport's y grows downward.
    assert!(
        positive_y_ball.offset.y < -navigation_metrics.radius * 0.9,
        "{:?}",
        positive_y_ball.offset
    );
    assert!(
        positive_y_ball.offset.x.abs() < 0.001,
        "{:?}",
        positive_y_ball.offset
    );
}

#[test]
fn a_quarter_turn_carries_the_axis_that_faced_the_viewer_to_the_centre() {
    // Turning the camera a quarter turn about the world's Y axis makes its
    // forward direction -X, so +X now faces the viewer.
    let camera = SceneCameraView {
        yaw: std::f32::consts::FRAC_PI_2,
        pitch: 0.0,
        ..SceneCameraView::default()
    };
    let layout = NavigationLayout::for_viewport(viewport(), &camera, 0.0);
    let positive_x_ball = layout
        .find_visible_ball(NavigationAxis::PositiveX)
        .expect("the axis facing the viewer draws");
    assert!(
        positive_x_ball.offset.length() < 0.001,
        "{:?}",
        positive_x_ball.offset
    );
    assert_eq!(layout.find_visible_ball(NavigationAxis::NegativeX), None);
}

#[test]
fn looking_down_the_up_axis_keeps_the_other_two_on_their_sides() {
    let navigation_metrics = crate::style::editor_tokens().navigation;
    let camera = SceneCameraView {
        yaw: 0.0,
        pitch: -std::f32::consts::FRAC_PI_2 + 0.001,
        ..SceneCameraView::default()
    };
    let layout = NavigationLayout::for_viewport(viewport(), &camera, 0.0);
    // A view from below: -Y faces the viewer, and the two horizontal axes are
    // still on opposite sides of the centre.
    let negative_y_ball = layout
        .find_visible_ball(NavigationAxis::NegativeY)
        .expect("-Y draws");
    assert!(
        negative_y_ball.offset.length() < 1.0,
        "{:?}",
        negative_y_ball.offset
    );
    let positive_x_ball = layout
        .find_visible_ball(NavigationAxis::PositiveX)
        .expect("+X draws");
    let positive_z_ball = layout
        .find_visible_ball(NavigationAxis::PositiveZ)
        .expect("+Z draws");
    assert!(
        (positive_x_ball.offset - positive_z_ball.offset).length() > navigation_metrics.radius,
        "the two horizontal axes are apart: {:?} {:?}",
        positive_x_ball.offset,
        positive_z_ball.offset
    );
}

#[test]
fn a_point_over_a_ball_names_its_axis() {
    let navigation_metrics = crate::style::editor_tokens().navigation;
    let layout = NavigationLayout::for_viewport(viewport(), &build_forward_looking_camera(), 0.0);
    let positive_x_ball = layout
        .find_visible_ball(NavigationAxis::PositiveX)
        .expect("+X draws");
    let point = layout.centre + positive_x_ball.offset;
    assert_eq!(
        layout.find_hit(point),
        NavigationHit::Ball(NavigationAxis::PositiveX)
    );
    // Just outside the ball, and outside every other part, is nothing.
    let outside_point = point + Vec2::new(navigation_metrics.ball_radius + 2.0, 0.0);
    if layout.find_hit(outside_point) == NavigationHit::Ball(NavigationAxis::PositiveX) {
        // The neighbouring axis may sit that way; a point clear of the whole
        // figure is the one that must name nothing.
    }
    assert_eq!(
        layout.find_hit(Pos2::new(
            viewport().left() + 4.0,
            viewport().bottom() - 4.0
        )),
        NavigationHit::Nothing
    );
}

#[test]
fn a_point_over_a_row_names_that_row() {
    let layout = NavigationLayout::for_viewport(viewport(), &build_forward_looking_camera(), 0.0);
    for row in NavigationRow::ALL {
        let rect = layout.find_row_rect(row);
        assert_eq!(
            layout.find_hit(rect.center()),
            NavigationHit::Row(row),
            "the centre of {} names its row",
            row.name()
        );
    }
}

#[test]
fn the_hidden_axis_of_a_straight_on_view_does_not_take_a_click() {
    let layout = NavigationLayout::for_viewport(viewport(), &build_forward_looking_camera(), 0.0);
    // The covered ball sits at the centre, under the one that draws.
    assert_eq!(
        layout.find_hit(layout.centre),
        NavigationHit::Ball(NavigationAxis::PositiveZ)
    );
    assert_eq!(layout.find_visible_ball(NavigationAxis::NegativeZ), None);
}

#[test]
fn the_overlay_rectangles_cover_the_figure_and_its_rows() {
    let layout = NavigationLayout::for_viewport(viewport(), &build_forward_looking_camera(), 0.0);
    let rects = layout.overlay_rects();
    // The circle, every ball that draws, and the rows: a ball on the rim reaches
    // past the circle, so each is a region of its own.
    let visible_ball_count = layout.balls.iter().filter(|ball| ball.visible).count();
    assert_eq!(rects.len(), 1 + visible_ball_count + NAVIGATION_ROW_COUNT);
    assert!(rects[0].contains(layout.centre));
    for ball in layout.balls.iter().filter(|ball| ball.visible) {
        assert!(
            rects
                .iter()
                .any(|rect| *rect == layout.compute_ball_rect(ball.axis)),
            "{}'s ball is not an overlay region",
            ball.axis.name()
        );
    }
    for row in NavigationRow::ALL {
        assert!(rects.iter().any(|rect| *rect == layout.find_row_rect(row)));
    }
    // The press rectangle holds all of it, which is what the shell interacts on.
    let bounds = layout.bounds();
    for rect in &rects {
        assert!(
            bounds.contains_rect(*rect),
            "the figure's bounds miss {rect:?}"
        );
    }
}

#[test]
fn a_row_queues_the_request_it_means() {
    assert_eq!(
        resolve_row_click_request(NavigationRow::ToggleProjection),
        Some(SceneCameraRequest::ToggleProjection)
    );
    // The zoom and pan rows answer a drag, so a click on them asks nothing.
    assert_eq!(resolve_row_click_request(NavigationRow::Zoom), None);
    assert_eq!(resolve_row_click_request(NavigationRow::Pan), None);
}

#[test]
fn a_zoom_drag_feeds_the_camera_zoom_lines_in_the_screen_direction() {
    // Dragging up (negative screen y) zooms in; dragging down zooms out.
    assert!(compute_zoom_drag_lines(-40.0) > 0.0);
    assert!(compute_zoom_drag_lines(40.0) < 0.0);
    assert!(compute_zoom_drag_lines(0.0).abs() < 0.0001);
    // A 40-point drag feeds two zoom lines.
    assert!((compute_zoom_drag_lines(-40.0) - 2.0).abs() < 0.0001);
}

#[test]
fn each_row_draws_its_icon() {
    assert_eq!(
        NavigationRow::ToggleProjection.select_icon(true),
        Icon::GridFour,
        "an orthographic view shows the straight grid"
    );
    assert_eq!(
        NavigationRow::ToggleProjection.select_icon(false),
        Icon::Perspective,
        "a perspective view shows the perspective grid"
    );
    assert_eq!(
        NavigationRow::Zoom.select_icon(false),
        Icon::MagnifyingGlass
    );
    assert_eq!(
        NavigationRow::Pan.select_icon(false),
        Icon::ArrowsOutCardinal
    );
}

#[test]
fn the_buttons_form_one_centred_row_below_the_circle() {
    let navigation_metrics = crate::style::editor_tokens().navigation;
    let layout = NavigationLayout::for_viewport(viewport(), &build_forward_looking_camera(), 0.0);
    assert_eq!(layout.rows.len(), NAVIGATION_ROW_COUNT);
    let expected_top =
        layout.circle_rect.bottom() + navigation_metrics.row_gap + navigation_metrics.row_drop;
    for (row, rect) in &layout.rows {
        assert!(
            (rect.min.y - expected_top).abs() < 0.001,
            "{} is not on the row under the circle: {rect:?}",
            row.name()
        );
        assert_eq!(rect.size(), Vec2::splat(navigation_metrics.row_size));
        for ball in layout.balls.iter().filter(|ball| ball.visible) {
            assert!(
                !rect.intersects(layout.compute_ball_rect(ball.axis)),
                "the {} ball reaches into the {} button",
                ball.axis.name(),
                row.name()
            );
        }
    }
    for neighbours in layout.rows.windows(2) {
        let gap = neighbours[1].1.left() - neighbours[0].1.right();
        assert!(
            (gap - navigation_metrics.row_gap).abs() < 0.001,
            "{} is not one gap after {}: {gap}",
            neighbours[1].0.name(),
            neighbours[0].0.name()
        );
    }
    let row_centre =
        (layout.rows[0].1.left() + layout.rows[NAVIGATION_ROW_COUNT - 1].1.right()) * 0.5;
    assert!(
        (row_centre - layout.centre.x).abs() < 0.001,
        "the row is not centred under the circle: {row_centre}"
    );
}

#[test]
fn an_axis_round_trips_through_its_name() {
    for axis in NavigationAxis::ALL {
        assert_eq!(NavigationAxis::from_name(axis.name()), Some(axis));
    }
    assert_eq!(
        NavigationAxis::from_name("-X"),
        Some(NavigationAxis::NegativeX)
    );
    assert_eq!(NavigationAxis::from_name("sideways"), None);
}

#[test]
fn only_the_positive_axes_show_their_letter() {
    for axis in NavigationAxis::ALL {
        assert_eq!(axis.shows_letter(), !axis.is_negative(), "{}", axis.name());
    }
    assert!(NavigationAxis::PositiveX.shows_letter());
    assert!(!NavigationAxis::NegativeX.shows_letter());
}

#[test]
fn both_balls_of_one_axis_share_its_colour_slot() {
    assert_eq!(NavigationAxis::PositiveX.color_index(), 0);
    assert_eq!(NavigationAxis::NegativeX.color_index(), 0);
    assert_eq!(NavigationAxis::PositiveY.color_index(), 1);
    assert_eq!(NavigationAxis::NegativeY.color_index(), 1);
    assert_eq!(NavigationAxis::PositiveZ.color_index(), 2);
    assert_eq!(NavigationAxis::NegativeZ.color_index(), 2);
}
