//! The navigation gizmo that sits over a scene viewport's top-right corner.
//!
//! # Responsibilities
//!
//! - `navigation_overlay`: draws one scene view's figure - the six axis balls on
//!   their circle, the positive axes with their coloured line, the projection
//!   toggle and the zoom and pan rows - and turns a press on one into the
//!   camera request it means. The circle itself draws only while the pointer is
//!   over the figure or the button is held on it.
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

/// How wide an axis line draws, in points.
const AXIS_LINE_WIDTH: f32 = 2.0;

/// How opaque a row's button is while the pointer is away from it.
const ROW_BUTTON_IDLE_OPACITY: f32 = 0.4;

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
pub fn navigation_overlay(viewer: &mut EditorPanelViewer<'_>, ui: &mut egui::Ui, view: usize) {
    // Step 1: The camera this view draws with, and the figure that follows from
    // it. A view the executable has not published yet draws the default camera.
    let camera = viewer
        .snapshot
        .scene_view_cameras
        .get(view)
        .copied()
        .unwrap_or_default();
    let layout =
        navigation::NavigationLayout::at(ui.max_rect(), &camera, measure_navigation_top_inset());
    // Step 2: The one press target over the whole figure, taken before the
    // circle is painted so its look reads this pass's hover and held state. It
    // holds the whole figure, because a ball on the circle's rim reaches past
    // the circle itself.
    let circle_response = ui.interact(
        layout.bounds(),
        ui.id().with(("scene-navigation", view)),
        egui::Sense::click_and_drag(),
    );
    let painter = ui.painter();
    // Step 3: The circle, only while the button is held on the figure (a
    // lighter gray) or the pointer is over it (the theme's muted gray).
    let circle_colour = if circle_response.is_pointer_button_down_on() {
        Some(style::text())
    } else if circle_response.hovered() {
        Some(style::text_muted())
    } else {
        None
    };
    if let Some(ring_colour) = circle_colour {
        let _ = painter.circle_stroke(
            layout.centre,
            navigation::NAVIGATION_RADIUS,
            egui::Stroke::new(CIRCLE_STROKE, ring_colour),
        );
    }
    // Step 4: An axis line from the centre to each positive ball that draws,
    // then the balls themselves in the model's order - farthest first, so the
    // nearest one covers the one behind it. A positive ball is lettered; a
    // negative one is a dimmed click target with no line.
    let axis_ink = |axis: navigation::NavigationAxis| {
        let ink = inspector::axis_color(axis.color_index());
        if axis.is_negative() {
            icons::with_alpha(ink, NEGATIVE_BALL_ALPHA)
        } else {
            ink
        }
    };
    for ball in &layout.balls {
        if !ball.visible {
            continue;
        }
        // The axis facing the viewer sits on the centre and has no line.
        if ball.offset.length() <= navigation::NAVIGATION_BALL_RADIUS {
            continue;
        }
        // A ball pointing away is a dimmed click target with no line.
        if ball.axis.is_negative() {
            continue;
        }
        painter.line_segment(
            [layout.centre, layout.centre + ball.offset],
            egui::Stroke::new(AXIS_LINE_WIDTH, axis_ink(ball.axis)),
        );
    }
    for drawn_ball in &layout.balls {
        if !drawn_ball.visible {
            continue;
        }
        let centre = layout.centre + drawn_ball.offset;
        painter.circle_filled(
            centre,
            navigation::NAVIGATION_BALL_RADIUS,
            axis_ink(drawn_ball.axis),
        );
        if drawn_ball.axis.shows_letter() {
            painter.text(
                centre,
                egui::Align2::CENTER_CENTER,
                drawn_ball.axis.letter(),
                egui::TextStyle::Small.resolve(ui.style()),
                style::overlay(),
            );
        }
    }
    // Step 5: What the press on the circle means: a drag on it orbits, a click
    // on a ball snaps to that axis. The rows under it answer their own presses.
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
    // Step 6: The three buttons in one row under the figure, filled with the
    // theme's light gray: half transparent at rest and opaque while hovered or
    // held. The projection button takes a click; the zoom and pan buttons are
    // drag handles, so they take a drag and no click.
    let icon_side = ui.text_style_height(&egui::TextStyle::Button);
    for (row, rect) in &layout.rows {
        let sense = match row {
            navigation::NavigationRow::ToggleProjection => egui::Sense::click(),
            navigation::NavigationRow::Zoom | navigation::NavigationRow::Pan => egui::Sense::drag(),
        };
        let button = widgets::record_response(
            ElementRole::Button,
            Some(row.label()),
            ui.interact(
                *rect,
                ui.id().with(("scene-navigation-row", view, row.name())),
                sense,
            ),
        );
        let opaque = button.hovered() || button.is_pointer_button_down_on() || button.dragged();
        let opacity = if opaque { 1.0 } else { ROW_BUTTON_IDLE_OPACITY };
        let fill = icons::with_alpha(style::text(), opacity);
        let icon_colour = icons::with_alpha(style::frame(), opacity);
        ui.painter().rect(
            *rect,
            ui.style().visuals.widgets.inactive.corner_radius,
            fill,
            egui::Stroke::NONE,
            egui::StrokeKind::Inside,
        );
        icons::paint_duotone(
            ui.painter(),
            egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(icon_side)),
            row.select_icon(camera.orthographic),
            icon_colour,
        );
        let hovered_button = button.on_hover_text(row.label());
        if hovered_button.clicked() {
            request = navigation::row_request(*row);
        }
        if hovered_button.dragged() {
            let drag_delta = hovered_button.drag_delta();
            request = match row {
                navigation::NavigationRow::Zoom => Some(navigation::SceneCameraRequest::Zoom {
                    lines: navigation::compute_zoom_drag_lines(drag_delta.y),
                }),
                navigation::NavigationRow::Pan => Some(navigation::SceneCameraRequest::Pan {
                    delta_x: drag_delta.x,
                    delta_y: drag_delta.y,
                }),
                navigation::NavigationRow::ToggleProjection => None,
            };
        }
    }
    // Step 7: Hand the request to the executable, which owns the cameras, and
    // say what it was so the suite reads the click rather than guessing.
    if let Some(request) = request {
        viewer.pending.request_scene_camera(view, request);
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            view,
            request = request.describe().as_str(),
            "navigation click"
        );
    }
    // Step 8: The figure's rectangles belong to the UI, and the log reports them
    // once per placement so a suite can aim at them.
    for rect in layout.overlay_rects() {
        viewer.overlay_regions.push(shell_rect(rect));
    }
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

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;

    /// One drawn navigation pass: the layout it drew and the output egui
    /// produced.
    struct NavigationPass {
        layout: navigation::NavigationLayout,
        frame_output: egui::FullOutput,
    }

    /// Draws one pass of the scene tab's navigation gizmo over a panel and
    /// returns the layout it drew and the pass's output.
    fn draw_navigation_pass(
        egui_context: &egui::Context,
        snapshot: &EditorSnapshot,
        raw_input: egui::RawInput,
    ) -> NavigationPass {
        let camera = snapshot
            .scene_view_cameras
            .first()
            .copied()
            .unwrap_or_default();
        let mut drawn_layout = None;
        let mut pending = PendingEditorCommands::default();
        let mut navigation_session = NavigationSession::default();
        let mut rendered = egui_context.run_ui(raw_input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let mut viewer = EditorPanelViewer {
                    snapshot,
                    selection: &mut EditorSelection::default(),
                    ui_debugger: &mut EditorUiDebugger::default(),
                    asset_dialog: &mut None,
                    hot_badge: None,
                    pressed_badge: None,
                    pending: &mut pending,
                    viewport_toolbar: &mut ViewportToolbarSession::default(),
                    label_columns: &mut LabelColumnSession::default(),
                    navigation: &mut navigation_session,
                    sections: &mut section::SectionSession::default(),
                    browser: &mut ProjectBrowser::default(),
                    inspector: &mut InspectorSession::default(),
                    reveal: &mut RevealSession::default(),
                    scene_rects: Vec::new(),
                    game_rect: None,
                    overlay_regions: Vec::new(),
                    frames_per_second: 60.0,
                    accent_panel: None,
                    deferred: &mut FrameRequests::default(),
                    console_filters: &mut ConsoleFilterSettings::default(),
                    console_session: &mut ConsoleSession::default(),
                    requests: &mut ShellRequests::default(),
                    stats: &mut StatisticsSession::default(),
                    panels: &PanelRegistry::default(),
                    panel_budget: &mut PanelBudget::default(),
                    panel_commands: &mut Vec::new(),
                    command_states: &pill_editor_core::placements::CommandStates::default(),
                    command_draws: &pill_editor_core::placements::CommandDraws::default(),
                    panel_entities: &[],
                    panel_detail: None,
                    panel_answer: None,
                    panel_window_requests: &mut Vec::new(),
                    pending_panel_window: None,
                    pending_panel_window_used: false,
                    clipboard: &mut pill_editor_core::clipboard::EditorClipboard::default(),
                    previews: &mut pill_editor_core::session::PreviewStates::default(),
                    badges: &[],
                    marquee: None,
                    gizmo_label: None,
                    game_capture: None,
                    unsaved_asset_paths: &[],
                };
                let viewport = ui.max_rect();
                navigation_overlay(&mut viewer, ui, 0);
                drawn_layout = Some(navigation::NavigationLayout::at(
                    viewport,
                    &camera,
                    measure_navigation_top_inset(),
                ));
            });
        });
        rendered.textures_delta.clear();
        NavigationPass {
            layout: drawn_layout.expect("the pass recorded the layout"),
            frame_output: rendered,
        }
    }

    /// The navigation gizmo draws a coloured axis line from its centre to every
    /// visible positive ball that is off the centre, and only a positive ball
    /// carries its letter; a negative ball is a dimmed filled circle with no
    /// line.
    #[test]
    fn the_navigation_gizmo_draws_positive_axis_lines_and_plain_negative_balls() {
        fn collect_lines(
            shapes: &[egui::epaint::ClippedShape],
        ) -> Vec<([egui::Pos2; 2], egui::Stroke)> {
            fn walk(
                shapes: &[egui::Shape],
                found_segments: &mut Vec<([egui::Pos2; 2], egui::Stroke)>,
            ) {
                for shape in shapes {
                    match shape {
                        egui::Shape::LineSegment { points, stroke } => {
                            found_segments.push((*points, *stroke))
                        }
                        egui::Shape::Vec(children) => walk(children, found_segments),
                        _ => {}
                    }
                }
            }
            let mut collected = Vec::new();
            for clipped in shapes {
                walk(std::slice::from_ref(&clipped.shape), &mut collected);
            }
            collected
        }

        fn collect_ball_fills(
            shapes: &[egui::epaint::ClippedShape],
        ) -> Vec<(egui::Pos2, f32, egui::Color32)> {
            fn walk(
                shapes: &[egui::Shape],
                found_fills: &mut Vec<(egui::Pos2, f32, egui::Color32)>,
            ) {
                for shape in shapes {
                    match shape {
                        egui::Shape::Circle(circle) if circle.fill.a() > 0 => {
                            found_fills.push((circle.center, circle.radius, circle.fill));
                        }
                        egui::Shape::Vec(children) => walk(children, found_fills),
                        _ => {}
                    }
                }
            }
            let mut collected = Vec::new();
            for clipped in shapes {
                walk(std::slice::from_ref(&clipped.shape), &mut collected);
            }
            collected
        }

        let camera = navigation::SceneCameraView {
            yaw: 0.0,
            pitch: 0.0,
            ..navigation::SceneCameraView::default()
        };
        let snapshot = EditorSnapshot {
            scene_view_cameras: vec![camera],
            ..EditorSnapshot::default()
        };
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut painted = None;
        for _ in 0..2 {
            painted = Some(draw_navigation_pass(
                &egui_context,
                &snapshot,
                egui::RawInput::default(),
            ));
        }
        let pass = painted.expect("the pass ran");
        let layout = pass.layout;
        let frame_output = pass.frame_output;
        let painted_segments = collect_lines(&frame_output.shapes);
        let painted_texts = collect_painted_texts(&frame_output.shapes);
        let ball_fills = collect_ball_fills(&frame_output.shapes);
        let mut side_balls = 0;
        for ball in layout.balls.iter().filter(|ball| ball.visible) {
            let ball_centre = layout.centre + ball.offset;
            let line_reaches_ball = painted_segments.iter().any(|(points, _stroke)| {
                (points[0] - layout.centre).length() < 0.01
                    && (points[1] - ball_centre).length() < 0.01
            });
            if ball.offset.length() > navigation::NAVIGATION_BALL_RADIUS {
                side_balls += 1;
                if ball.axis.is_negative() {
                    assert!(
                        !line_reaches_ball,
                        "{} points away and must have no line",
                        ball.axis.name()
                    );
                } else {
                    let axis_color = inspector::axis_color(ball.axis.color_index());
                    let solid_line = painted_segments.iter().any(|(points, stroke)| {
                        if (points[0] - layout.centre).length() >= 0.01
                            || (points[1] - ball_centre).length() >= 0.01
                        {
                            return false;
                        }
                        let alpha = stroke.color.a() as u32;
                        if alpha != 255 {
                            return false;
                        }
                        // An opaque `Color32` stores the colour's own channels.
                        stroke.color.r().abs_diff(axis_color.r()) <= 2
                            && stroke.color.g().abs_diff(axis_color.g()) <= 2
                            && stroke.color.b().abs_diff(axis_color.b()) <= 2
                    });
                    assert!(
                        solid_line,
                        "{} has no opaque coloured line from the centre to its ball",
                        ball.axis.name()
                    );
                }
            }
            let fill_at_ball = ball_fills.iter().find(|(centre, radius, _fill)| {
                (*centre - ball_centre).length() < 0.01
                    && (*radius - navigation::NAVIGATION_BALL_RADIUS).abs() < 0.01
            });
            let (_, _, fill) =
                fill_at_ball.unwrap_or_else(|| panic!("{} has no filled ball", ball.axis.name()));
            if ball.axis.is_negative() {
                assert!(
                    fill.a() > 0 && fill.a() < 255,
                    "{} should be a dimmed ball: alpha {}",
                    ball.axis.name(),
                    fill.a()
                );
            } else {
                assert_eq!(
                    fill.a(),
                    255,
                    "{} should be an opaque ball",
                    ball.axis.name()
                );
            }
            let letter_at_ball = painted_texts.iter().any(|(text, rect)| {
                *text == ball.axis.letter() && (rect.center() - ball_centre).length() < 4.0
            });
            assert_eq!(
                letter_at_ball,
                ball.axis.shows_letter(),
                "{} letter at its ball",
                ball.axis.name()
            );
        }
        assert!(
            side_balls >= 4,
            "the view down -Z shows four side balls: {side_balls}"
        );

        // Each row is one icon button: its icon is painted inside its rectangle and
        // no plain text glyph stands in for it.
        for (row, rect) in &layout.rows {
            let (_, line_glyph) = row.select_icon(camera.orthographic).duotone();
            let icon_painted = painted_texts.iter().any(|(text, painted_rect)| {
                *text == line_glyph.to_string() && rect.expand(1.0).contains_rect(*painted_rect)
            });
            assert!(
                icon_painted,
                "{} paints its icon inside its row {rect:?}: {painted_texts:?}",
                row.name()
            );
            let plain_glyph = painted_texts.iter().any(|(text, painted_rect)| {
                matches!(text.as_str(), "P" | "O" | "+" | "-" | "o")
                    && rect.intersects(*painted_rect)
            });
            assert!(
                !plain_glyph,
                "{} paints a plain text glyph: {painted_texts:?}",
                row.name()
            );
        }
    }

    /// The circle is hidden while no pointer is over the figure, shows as the
    /// theme's muted gray while the pointer is over it, and as a lighter gray
    /// while the pointer button is held on it.
    #[test]
    fn the_navigation_circle_shows_only_on_hover_and_in_gray_while_held() {
        fn collect_circle_strokes(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Stroke> {
            fn walk(shapes: &[egui::Shape], found_strokes: &mut Vec<egui::Stroke>) {
                for shape in shapes {
                    match shape {
                        egui::Shape::Circle(circle)
                            if circle.stroke.width > 0.0
                                && (circle.radius - navigation::NAVIGATION_RADIUS).abs() < 0.01 =>
                        {
                            found_strokes.push(circle.stroke);
                        }
                        egui::Shape::Vec(children) => walk(children, found_strokes),
                        _ => {}
                    }
                }
            }
            let mut collected = Vec::new();
            for clipped in shapes {
                walk(std::slice::from_ref(&clipped.shape), &mut collected);
            }
            collected
        }

        let snapshot = EditorSnapshot {
            scene_view_cameras: vec![navigation::SceneCameraView {
                yaw: 0.0,
                pitch: 0.0,
                ..navigation::SceneCameraView::default()
            }],
            ..EditorSnapshot::default()
        };
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let input_with = |events: Vec<egui::Event>| egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..egui::RawInput::default()
        };
        // Scenario 0 is a warm-up pass on the fixed screen: it records the
        // figure's press rectangle, against which the later passes read their
        // hover and press, and gives the others a point on the figure.
        let mut centre = egui::Pos2::ZERO;
        let mut strokes_per_pass: Vec<Vec<egui::Stroke>> = Vec::new();
        for scenario in 0..4 {
            let events = match scenario {
                0 | 1 => Vec::new(),
                2 => vec![egui::Event::PointerMoved(centre)],
                _ => vec![
                    egui::Event::PointerMoved(centre),
                    egui::Event::PointerButton {
                        pos: centre,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            };
            let pass = draw_navigation_pass(&egui_context, &snapshot, input_with(events));
            if scenario == 0 {
                centre = pass.layout.centre;
            }
            strokes_per_pass.push(collect_circle_strokes(&pass.frame_output.shapes));
        }
        assert!(
            strokes_per_pass[1].is_empty(),
            "no circle draws while the pointer is away from the figure"
        );
        let hover_strokes = &strokes_per_pass[2];
        assert_eq!(
            hover_strokes.len(),
            1,
            "one circle draws while the pointer is over it"
        );
        assert_eq!(hover_strokes[0].color, style::text_muted());
        assert_eq!(hover_strokes[0].width, CIRCLE_STROKE);
        let held_strokes = &strokes_per_pass[3];
        assert_eq!(
            held_strokes.len(),
            1,
            "one circle draws while the button is held"
        );
        assert_eq!(held_strokes[0].color, style::text());
    }

    /// Each button in the row under the figure is filled with the theme's
    /// light gray, half transparent at rest and fully opaque while the pointer
    /// is over it or the button is held.
    #[test]
    fn the_navigation_buttons_are_translucent_until_hovered_or_held() {
        fn collect_rect_fills(
            shapes: &[egui::epaint::ClippedShape],
            target: egui::Rect,
        ) -> Vec<egui::Color32> {
            fn walk(
                shapes: &[egui::Shape],
                target: egui::Rect,
                found_fills: &mut Vec<egui::Color32>,
            ) {
                for shape in shapes {
                    match shape {
                        egui::Shape::Rect(rect_shape)
                            if rect_shape.rect == target && rect_shape.fill.a() > 0 =>
                        {
                            found_fills.push(rect_shape.fill);
                        }
                        egui::Shape::Vec(children) => walk(children, target, found_fills),
                        _ => {}
                    }
                }
            }
            let mut collected = Vec::new();
            for clipped in shapes {
                walk(std::slice::from_ref(&clipped.shape), target, &mut collected);
            }
            collected
        }

        let camera = navigation::SceneCameraView {
            yaw: 0.0,
            pitch: 0.0,
            ..navigation::SceneCameraView::default()
        };
        let snapshot = EditorSnapshot {
            scene_view_cameras: vec![camera],
            ..EditorSnapshot::default()
        };
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let input_with = |events: Vec<egui::Event>| egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..egui::RawInput::default()
        };
        let mut row_rect = egui::Rect::NOTHING;
        let mut row_centre = egui::Pos2::ZERO;
        let mut fills_per_pass: Vec<Vec<egui::Color32>> = Vec::new();
        for scenario in 0..4 {
            let events = match scenario {
                0 | 1 => Vec::new(),
                2 => vec![egui::Event::PointerMoved(row_centre)],
                _ => vec![
                    egui::Event::PointerMoved(row_centre),
                    egui::Event::PointerButton {
                        pos: row_centre,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            };
            let pass = draw_navigation_pass(&egui_context, &snapshot, input_with(events));
            if scenario == 0 {
                row_rect = pass
                    .layout
                    .row_rect(navigation::NavigationRow::ToggleProjection);
                row_centre = row_rect.center();
            }
            fills_per_pass.push(collect_rect_fills(&pass.frame_output.shapes, row_rect));
        }
        let idle_fills = &fills_per_pass[1];
        assert_eq!(idle_fills.len(), 1, "one button fill draws at rest");
        assert_eq!(
            idle_fills[0],
            icons::with_alpha(style::text(), ROW_BUTTON_IDLE_OPACITY),
            "the button at rest is dimmed to its idle opacity"
        );
        let hover_fills = &fills_per_pass[2];
        assert_eq!(hover_fills.len(), 1, "one button fill draws on hover");
        assert_eq!(
            hover_fills[0],
            style::text(),
            "the hovered button is opaque"
        );
        let held_fills = &fills_per_pass[3];
        assert_eq!(held_fills.len(), 1, "one button fill draws while held");
        assert_eq!(held_fills[0], style::text(), "the held button is opaque");
    }
}
