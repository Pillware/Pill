//! The navigation gizmo that sits over a scene viewport's top-right corner.
//!
//! # Responsibilities
//!
//! - `draw_navigation_overlay`: draws one scene view's figure - the six axis balls on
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

/// Draws one scene view's navigation gizmo and queues the camera request that
/// a press on it makes.
///
/// The figure is drawn from the camera the executable published on the snapshot
/// - its yaw and pitch place the balls and its projection decides the toggle's
/// letter - so the shell still reads no world. A click on a ball asks the view
/// to snap to that axis, a click on the projection button toggles the
/// projection, and a drag on the zoom or pan button sends that move; a drag on
/// the circle orbits. The figure floats over the scene's child window, so its
/// rectangles join the frame's overlay regions.
#[pill_hot_fn]
pub fn draw_navigation_overlay(
    viewer: &mut EditorPanelViewer<'_>,
    ui: &mut egui::Ui,
    view_index: usize,
) {
    let navigation_metrics = style::editor_tokens().navigation;
    // Step 1: The camera this view draws with, and the layout built from it. A
    // view the executable has not published yet draws the default camera.
    let camera = viewer
        .snapshot
        .scene_view_cameras
        .get(view_index)
        .copied()
        .unwrap_or_default();
    let layout = navigation::NavigationLayout::for_viewport(
        ui.max_rect(),
        &camera,
        measure_navigation_top_inset(),
    );
    // Step 2: One press target over the whole figure, made before the circle
    // is painted so the circle's colour can read this pass's hover and held
    // state. It covers the whole figure because a ball on the circle's rim
    // reaches past the circle itself.
    let circle_response = ui.interact(
        layout.bounds(),
        ui.id().with(("scene-navigation", view_index)),
        egui::Sense::click_and_drag(),
    );
    let painter = ui.painter();
    // Step 3: The circle, drawn only while the pointer is over the figure (the
    // muted text colour) or the button is held on it (the text colour).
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
            navigation_metrics.radius,
            egui::Stroke::new(navigation_metrics.circle_stroke_width, ring_colour),
        );
    }
    // Step 4: An axis line from the centre to each positive ball that draws,
    // then the balls themselves in the model's order - farthest first, so the
    // nearest one covers the one behind it. A positive ball is lettered; a
    // negative one is a dimmed click target with no line.
    let axis_ink = |axis: navigation::NavigationAxis| {
        let ink = inspector::axis_color(axis.color_index());
        if axis.is_negative() {
            icons::scale_alpha(ink, navigation_metrics.negative_ball_alpha)
        } else {
            ink
        }
    };
    for ball in &layout.balls {
        if !ball.visible {
            continue;
        }
        // The axis facing the viewer sits on the centre and has no line.
        if ball.offset.length() <= navigation_metrics.ball_radius {
            continue;
        }
        // A ball pointing away is a dimmed click target with no line.
        if ball.axis.is_negative() {
            continue;
        }
        painter.line_segment(
            [layout.centre, layout.centre + ball.offset],
            egui::Stroke::new(navigation_metrics.axis_line_width, axis_ink(ball.axis)),
        );
    }
    for drawn_ball in &layout.balls {
        if !drawn_ball.visible {
            continue;
        }
        let centre = layout.centre + drawn_ball.offset;
        painter.circle_filled(
            centre,
            navigation_metrics.ball_radius,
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
    let mut scene_camera_request = None;
    if circle_response.dragged() {
        let circle_drag_delta = circle_response.drag_delta();
        scene_camera_request = Some(navigation::SceneCameraRequest::Orbit {
            delta_x: circle_drag_delta.x,
            delta_y: circle_drag_delta.y,
        });
    } else if circle_response.clicked() {
        if let Some(pointer) = circle_response.interact_pointer_pos() {
            if let navigation::NavigationHit::Ball(axis) = layout.find_hit(pointer) {
                scene_camera_request = Some(navigation::SceneCameraRequest::SnapToAxis { axis });
            }
        }
    }
    // Step 6: The three round buttons in one row under the figure, in the
    // viewport toolbar's look: the overlay fill and border, the overlay's hover
    // fill under the pointer, its open fill while held and the icon in the
    // strong text colour while hovered or held. A button that is neither is
    // drawn at the theme's rest opacity, so the row stays out of the scene's
    // way. The projection button takes a
    // click; the zoom and pan buttons are drag handles, so they take a drag and
    // no click.
    let icon_side = navigation_metrics.row_icon_size;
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
                ui.id()
                    .with(("scene-navigation-row", view_index, row.name())),
                sense,
            ),
        );
        let is_held = button.is_pointer_button_down_on() || button.dragged();
        let (fill, icon_colour) = if is_held {
            (style::overlay_open(), style::text_strong())
        } else if button.hovered() {
            (style::overlay_hover(), style::text_strong())
        } else {
            (style::overlay(), style::text())
        };
        let mut button_painter = ui.painter().clone();
        if !is_held && !button.hovered() {
            button_painter.multiply_opacity(navigation_metrics.row_rest_opacity);
        }
        button_painter.rect(
            *rect,
            rect.height() * 0.5,
            fill,
            egui::Stroke::new(
                style::editor_tokens().floating_panel.border_width,
                style::overlay_border(),
            ),
            egui::StrokeKind::Inside,
        );
        icons::paint_duotone(
            &button_painter,
            egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(icon_side)),
            row.select_icon(camera.orthographic),
            icon_colour,
        );
        let hovered_button = tooltip::on_hover_text(button, row.label());
        if hovered_button.clicked() {
            scene_camera_request = navigation::resolve_row_click_request(*row);
        }
        if hovered_button.dragged() {
            let drag_delta = hovered_button.drag_delta();
            scene_camera_request = match row {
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
    if let Some(request) = scene_camera_request {
        viewer
            .pending_editor_commands
            .request_scene_camera(view_index, request);
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            view = view_index,
            request = request.describe().as_str(),
            "navigation click"
        );
    }
    // Step 8: The figure's rectangles belong to the UI, and the log reports them
    // once per placement so a suite can aim at them.
    for rect in layout.overlay_rects() {
        viewer.overlay_regions.push(to_shell_rect(rect));
    }
    if viewer
        .navigation
        .remember_logged_rect(view_index, layout.circle_rect)
    {
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            view = view_index,
            x = layout.circle_rect.min.x,
            y = layout.circle_rect.min.y,
            width = layout.circle_rect.width(),
            height = layout.circle_rect.height(),
            "navigation gizmo"
        );
        for ball in layout.balls.iter().filter(|ball| ball.visible) {
            let centre = layout.centre + ball.offset;
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                view = view_index,
                item = ball.axis.name(),
                x = centre.x,
                y = centre.y,
                width = navigation_metrics.ball_radius * 2.0,
                height = navigation_metrics.ball_radius * 2.0,
                "navigation item"
            );
        }
        for (row, rect) in &layout.rows {
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                view = view_index,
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
        let mut frame_output = egui_context.run_ui(raw_input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let mut viewer = EditorPanelViewer {
                    unfocused_front_tabs: Vec::new(),
                    snapshot,
                    selection: &mut EditorSelection::default(),
                    ui_debugger: &mut EditorUiDebugger::default(),
                    asset_dialog: &mut None,
                    hot_badge: None,
                    pressed_badge: None,
                    pending_editor_commands: &mut pending,
                    viewport_toolbar: &mut ViewportToolbarSession::default(),
                    navigation: &mut navigation_session,
                    sections: &mut section::SectionSession::default(),
                    browser: &mut ProjectBrowser::default(),
                    inspector: &mut InspectorSession::default(),
                    reveal: &mut RevealSession::default(),
                    widgets_gallery: &mut WidgetsGallerySession::default(),
                    scene_rects: Vec::new(),
                    game_rect: None,
                    overlay_regions: Vec::new(),
                    frames_per_second: 60.0,
                    deferred_frame_requests: &mut FrameRequests::default(),
                    console_filters: &mut ConsoleFilterSettings::default(),
                    console_session: &mut ConsoleSession::default(),
                    shell_requests: &mut ShellRequests::default(),
                    statistics_session: &mut StatisticsSession::default(),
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
                };
                let viewport_rect = ui.max_rect();
                draw_navigation_overlay(&mut viewer, ui, 0);
                drawn_layout = Some(navigation::NavigationLayout::for_viewport(
                    viewport_rect,
                    &camera,
                    measure_navigation_top_inset(),
                ));
            });
        });
        frame_output.textures_delta.clear();
        NavigationPass {
            layout: drawn_layout.expect("the pass recorded the layout"),
            frame_output,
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
            let mut line_segments = Vec::new();
            visit_painted_shapes(shapes, |shape| {
                if let egui::Shape::LineSegment { points, stroke } = shape {
                    line_segments.push((*points, *stroke));
                }
            });
            line_segments
        }

        fn collect_ball_fills(
            shapes: &[egui::epaint::ClippedShape],
        ) -> Vec<(egui::Pos2, f32, egui::Color32)> {
            let mut ball_fills = Vec::new();
            visit_painted_shapes(shapes, |shape| match shape {
                egui::Shape::Circle(circle) if circle.fill.a() > 0 => {
                    ball_fills.push((circle.center, circle.radius, circle.fill));
                }
                _ => {}
            });
            ball_fills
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
        style::apply_current_theme(&egui_context);
        let mut drawn_pass = None;
        for _ in 0..2 {
            drawn_pass = Some(draw_navigation_pass(
                &egui_context,
                &snapshot,
                egui::RawInput::default(),
            ));
        }
        let pass = drawn_pass.expect("the pass ran");
        let layout = pass.layout;
        let frame_output = pass.frame_output;
        let painted_segments = collect_lines(&frame_output.shapes);
        let painted_texts = collect_painted_texts(&frame_output.shapes);
        let ball_fills = collect_ball_fills(&frame_output.shapes);
        let mut side_ball_count = 0;
        for ball in layout.balls.iter().filter(|ball| ball.visible) {
            let ball_centre = layout.centre + ball.offset;
            let line_reaches_ball = painted_segments.iter().any(|(points, _stroke)| {
                (points[0] - layout.centre).length() < 0.01
                    && (points[1] - ball_centre).length() < 0.01
            });
            if ball.offset.length() > style::editor_tokens().navigation.ball_radius {
                side_ball_count += 1;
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
                    && (*radius - style::editor_tokens().navigation.ball_radius).abs() < 0.01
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
            side_ball_count >= 4,
            "the view down -Z shows four side balls: {side_ball_count}"
        );

        // Each row is one icon button: its icon is painted inside its rectangle and
        // no plain text glyph stands in for it.
        for (row, rect) in &layout.rows {
            let (_, line_glyph) = row.select_icon(camera.orthographic).duotone_glyphs();
            let icon_painted = painted_texts.iter().any(|(text, painted_rect)| {
                *text == line_glyph.to_string() && rect.expand(1.0).contains_rect(*painted_rect)
            });
            assert!(
                icon_painted,
                "{} paints its icon inside its row {rect:?}: {painted_texts:?}",
                row.name()
            );
            let plain_glyph_painted = painted_texts.iter().any(|(text, painted_rect)| {
                matches!(text.as_str(), "P" | "O" | "+" | "-" | "o")
                    && rect.intersects(*painted_rect)
            });
            assert!(
                !plain_glyph_painted,
                "{} paints a plain text glyph: {painted_texts:?}",
                row.name()
            );
        }
    }

    /// The circle is hidden while no pointer is over the figure, shows in the
    /// muted text colour while the pointer is over it, and in the text colour
    /// while the pointer button is held on it.
    #[test]
    fn the_navigation_circle_shows_only_on_hover_and_in_gray_while_held() {
        fn collect_circle_strokes(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Stroke> {
            let navigation_metrics = style::editor_tokens().navigation;
            let mut circle_strokes = Vec::new();
            visit_painted_shapes(shapes, |shape| match shape {
                egui::Shape::Circle(circle)
                    if circle.stroke.width > 0.0
                        && (circle.radius - navigation_metrics.radius).abs() < 0.01 =>
                {
                    circle_strokes.push(circle.stroke);
                }
                _ => {}
            });
            circle_strokes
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
        style::apply_current_theme(&egui_context);
        let screen_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let raw_input_with_events = |events: Vec<egui::Event>| egui::RawInput {
            screen_rect: Some(screen_rect),
            events,
            ..egui::RawInput::default()
        };
        // Scenario 0 is a warm-up pass on the fixed screen: it records the
        // figure's centre, which the later passes aim the pointer at to hover
        // and press it.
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
            let pass =
                draw_navigation_pass(&egui_context, &snapshot, raw_input_with_events(events));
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
        assert_eq!(
            hover_strokes[0].width,
            style::editor_tokens().navigation.circle_stroke_width
        );
        let held_strokes = &strokes_per_pass[3];
        assert_eq!(
            held_strokes.len(),
            1,
            "one circle draws while the button is held"
        );
        assert_eq!(held_strokes[0].color, style::text());
    }

    /// Each button in the row under the figure is filled with the overlay's
    /// fill at the theme's rest opacity at rest, its hover fill while the pointer is over it and its open
    /// fill while the button is held.
    #[test]
    fn the_navigation_buttons_are_translucent_until_hovered_or_held() {
        fn collect_rect_fills(
            shapes: &[egui::epaint::ClippedShape],
            target_rect: egui::Rect,
        ) -> Vec<egui::Color32> {
            let mut rect_fills = Vec::new();
            visit_painted_shapes(shapes, |shape| match shape {
                egui::Shape::Rect(rect_shape)
                    if rect_shape.rect == target_rect && rect_shape.fill.a() > 0 =>
                {
                    rect_fills.push(rect_shape.fill);
                }
                _ => {}
            });
            rect_fills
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
        style::apply_current_theme(&egui_context);
        let screen_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let raw_input_with_events = |events: Vec<egui::Event>| egui::RawInput {
            screen_rect: Some(screen_rect),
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
            let pass =
                draw_navigation_pass(&egui_context, &snapshot, raw_input_with_events(events));
            if scenario == 0 {
                row_rect = pass
                    .layout
                    .find_row_rect(navigation::NavigationRow::ToggleProjection);
                row_centre = row_rect.center();
            }
            fills_per_pass.push(collect_rect_fills(&pass.frame_output.shapes, row_rect));
        }
        let idle_fills = &fills_per_pass[1];
        assert_eq!(idle_fills.len(), 1, "one button fill draws at rest");
        assert_eq!(
            idle_fills[0],
            style::overlay().gamma_multiply(style::editor_tokens().navigation.row_rest_opacity),
            "the button at rest takes the overlay's fill at the rest opacity"
        );
        let hover_fills = &fills_per_pass[2];
        assert_eq!(hover_fills.len(), 1, "one button fill draws on hover");
        assert_eq!(
            hover_fills[0],
            style::overlay_hover(),
            "the hovered button takes the overlay's hover fill"
        );
        let held_fills = &fills_per_pass[3];
        assert_eq!(held_fills.len(), 1, "one button fill draws while held");
        assert_eq!(
            held_fills[0],
            style::overlay_open(),
            "the held button takes the overlay's open fill"
        );
    }
}
