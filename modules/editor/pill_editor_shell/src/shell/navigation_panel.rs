//! The navigation gizmo that sits over a scene viewport's top-right corner.
//!
//! # Responsibilities
//!
//! - `navigation_overlay`: draws one scene view's figure - the six axis balls on
//!   their circle, the projection toggle and the zoom and pan rows - and turns a
//!   press on one into the camera request it means.
//! - Reports every rectangle it drew through the frame's overlay regions, so a
//!   click on the figure never becomes a scene pick, and logs them once per
//!   placement so a suite can click them.
//!
//! # Design
//!
//! The geometry, the hit test and the request vocabulary are the shared data in
//! `pill_editor_core::navigation`; this module only paints what that model says
//! and forwards what a press asked for. The globs below are absolute paths: a
//! generated patch crate replays this file's top-level `use` lines.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

/// How much of the axis colour a ball pointing away keeps, so the positive and
/// the negative ball of one axis read apart.
const NEGATIVE_BALL_ALPHA: f32 = 0.45;

/// How wide the circle's outline draws, in points.
const CIRCLE_STROKE: f32 = 1.2;

/// Draws one scene view's navigation gizmo and queues what a press on it asked
/// for.
///
/// The figure is drawn from the camera the executable published on the snapshot
/// - its yaw and pitch place the balls and its projection decides the toggle's
/// letter - so the shell still reads no world. A press on a ball asks the view to
/// snap to that axis, a press on a row asks for what the row means, and a drag on
/// the circle orbits. The figure floats over the scene's child window, so its
/// rectangles join the frame's overlay regions.
#[pill_hot_fn]
pub fn navigation_overlay(viewer: &mut EditorTabViewer<'_>, ui: &mut egui::Ui, view: usize) {
    // Step 1: The camera this view draws with, and the figure that follows from
    // it. A view the executable has not published yet draws the default camera.
    let camera = viewer
        .snapshot
        .scene_view_cameras
        .get(view)
        .copied()
        .unwrap_or_default();
    let layout = navigation::NavigationLayout::at(ui.max_rect(), &camera);
    let painter = ui.painter();
    let output = painter.circle_stroke(
        layout.centre,
        navigation::NAVIGATION_RADIUS,
        egui::Stroke::new(CIRCLE_STROKE, style::overlay_border()),
    );
    let _ = output;
    // Step 2: The balls, in the model's order - farthest first, so the nearest
    // one covers the one behind it - each in its axis's colour and lettered.
    let mut ball_rects = Vec::with_capacity(layout.balls.len());
    for ball in &layout.balls {
        if !ball.visible {
            continue;
        }
        let centre = layout.centre + ball.offset;
        let axis_index = match ball.axis.letter() {
            "X" => 0,
            "Y" => 1,
            _ => 2,
        };
        let mut ink = inspector::axis_color(axis_index);
        if ball.axis.is_negative() {
            ink = icons::with_alpha(ink, NEGATIVE_BALL_ALPHA);
        }
        painter.circle_filled(centre, navigation::NAVIGATION_BALL_RADIUS, ink);
        painter.text(
            centre,
            egui::Align2::CENTER_CENTER,
            ball.axis.letter(),
            egui::TextStyle::Small.resolve(ui.style()),
            style::overlay(),
        );
        ball_rects.push(egui::Rect::from_center_size(
            centre,
            egui::Vec2::splat(navigation::NAVIGATION_BALL_RADIUS * 2.0),
        ));
    }
    // Step 3: One press either on the circle or on a row. The circle answers
    // clicks and drags; the pan row answers a drag of its own. The press
    // rectangle holds the whole figure, because a ball on the circle's rim
    // reaches past the circle itself.
    let circle_response = ui.interact(
        layout.bounds(),
        ui.id().with(("scene-navigation", view)),
        egui::Sense::click_and_drag(),
    );
    let mut request = None;
    if circle_response.dragged() {
        let delta = circle_response.drag_delta();
        request = Some(navigation::SceneCameraRequest::Orbit {
            delta_x: delta.x,
            delta_y: delta.y,
        });
    } else if circle_response.clicked() {
        if let Some(pointer) = circle_response.interact_pointer_pos() {
            if let navigation::NavigationHit::Ball(axis) = layout.hit(pointer) {
                request = Some(navigation::SceneCameraRequest::SnapToAxis { axis });
            }
        }
    }
    // Step 4: The rows under the figure, each a small button. The pan row is a
    // drag handle, so it takes a drag and no click.
    for (row, rect) in &layout.rows {
        if *row == navigation::NavigationRow::Pan {
            let pan = ui.interact(
                *rect,
                ui.id().with(("scene-navigation-pan", view)),
                egui::Sense::drag(),
            );
            if pan.dragged() {
                let delta = pan.drag_delta();
                request = Some(navigation::SceneCameraRequest::Pan {
                    delta_x: delta.x,
                    delta_y: delta.y,
                });
            }
            ui.painter().rect_stroke(
                *rect,
                egui::CornerRadius::same(3),
                egui::Stroke::new(1.0, style::overlay_border()),
                egui::StrokeKind::Inside,
            );
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                row.glyph(camera.orthographic),
                egui::TextStyle::Small.resolve(ui.style()),
                style::text_muted(),
            );
            continue;
        }
        let button = ui
            .scope_builder(egui::UiBuilder::new().max_rect(*rect), |ui| {
                widgets::record_response(
                    ElementRole::Button,
                    Some(row.label()),
                    ui.add_sized(
                        rect.size(),
                        egui::Button::new(row.glyph(camera.orthographic)),
                    ),
                )
            })
            .inner
            .on_hover_text(row.label());
        if button.clicked() {
            request = navigation::row_request(*row);
        }
    }
    // Step 5: Hand the request to the executable, which owns the cameras, and
    // say what it was so the suite reads the click rather than guessing.
    if let Some(request) = request {
        viewer.pending.request_scene_camera(view, request);
        pill_core::info!(
            target: telemetry_target::EDITOR,
            view,
            request = request.describe().as_str(),
            "navigation click"
        );
    }
    // Step 6: The figure's rectangles belong to the UI, and the log reports them
    // once per placement so a suite can aim at them.
    for rect in layout.overlay_rects() {
        viewer.overlay_regions.push(shell_rect(rect));
    }
    let _ = ball_rects;
    if viewer.navigation.remember_logged(view, layout.circle) {
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            view,
            x = layout.circle.min.x,
            y = layout.circle.min.y,
            width = layout.circle.width(),
            height = layout.circle.height(),
            "navigation gizmo"
        );
        for ball in layout.balls.iter().filter(|ball| ball.visible) {
            let centre = layout.centre + ball.offset;
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                view,
                item = ball.axis.name(),
                x = centre.x,
                y = centre.y,
                width = navigation::NAVIGATION_BALL_RADIUS * 2.0,
                height = navigation::NAVIGATION_BALL_RADIUS * 2.0,
                "navigation item"
            );
        }
        for (row, rect) in &layout.rows {
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                view,
                item = row.name(),
                x = rect.min.x,
                y = rect.min.y,
                width = rect.width(),
                height = rect.height(),
                "navigation item"
            );
        }
    }
}
