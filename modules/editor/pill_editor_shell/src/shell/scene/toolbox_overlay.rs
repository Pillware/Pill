//! The floating toolbox that sits over a scene viewport.
//!
//! # Responsibilities
//!
//! - `toolbox_overlay`: one draggable panel per scene viewport, holding the
//!   gizmo's three tools, one row per component tool the selection offers, its
//!   space, its snapping and the two switches. The panel's rectangle and every
//!   row's rectangle are logged whenever the panel moves.
//!
//! # Design
//!
//! The globs below are absolute paths. A generated patch crate replays this
//! file's top-level `use` lines, so a `super::`-relative glob would not
//! resolve there.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

/// Draws the floating toolbox over one scene viewport: the gizmo's tools, one
/// row per component tool the selection is offered, its space, its snapping
/// and the two switches.
///
/// The panel carries the same settings as the viewport menu, always on screen.
/// A press on the handle along the panel's top drags it. A drag is kept inside
/// the viewport; a viewport too small to hold the whole panel keeps the
/// panel's top-left corner at its default spot, so the handle and the upper
/// rows stay reachable.
///
/// The panel floats over the scene's child window, and its rectangle joins the
/// frame's overlay regions, so a click anywhere on it - a row or the gap
/// between rows - belongs to the UI and never becomes a scene pick. The
/// panel's rectangle and every row's rectangle are logged whenever the panel
/// moves, and the scripted suite clicks the centre of the logged rows.
#[pill_hot_fn]
pub fn toolbox_overlay(viewer: &mut EditorPanelViewer<'_>, ui: &mut egui::Ui, view: usize) {
    // Step 1: Read the settings the rows show, then place the panel at its
    // dragged origin or at the viewport's default corner.
    let viewport = ui.max_rect();
    let state = toolbox::ToolboxState {
        gizmo: viewer.snapshot.gizmo,
        grid: viewer.snapshot.grid_enabled,
        gizmos: viewer.snapshot.gizmos_enabled,
        frame: viewer.snapshot.gizmo_frame.as_deref(),
        component_tools: &viewer.snapshot.component_tools,
    };
    let drawn = toolbox::rows(&state);
    // The commands modules placed in this view's toolbox, in registration
    // order. A hidden one takes no row, so the panel closes up.
    let target = CommandTarget::View(view as u8);
    let placed = toolbox_rows(&viewer.snapshot.commands, viewer.command_states, &target);
    let row_count = drawn.len() + placed.len();
    let mut origin = toolbox::clamped_origin(
        viewer
            .toolbox
            .origin(view)
            .unwrap_or_else(|| toolbox::default_origin(viewport)),
        viewport,
        row_count,
    );
    // Step 2: Drag the panel by its handle, which is the one part of the panel
    // a press drags. A click on a row below it still reaches the row's button.
    let handle = toolbox::handle_rect(origin);
    let response = ui.interact(
        handle,
        ui.id().with(("scene-toolbox", view)),
        egui::Sense::drag(),
    );
    if response.dragged() {
        origin = toolbox::clamped_origin(origin + response.drag_delta(), viewport, row_count);
        viewer.toolbox.set_origin(view, origin);
    }
    if response.drag_stopped() {
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            view,
            x = origin.x,
            y = origin.y,
            "toolbox moved"
        );
    }
    // Step 3: Paint the panel's background and its title, then draw its rows.
    let panel = toolbox::panel_rect(origin, row_count);
    ui.painter().rect(
        panel,
        egui::CornerRadius::same(5),
        style::overlay(),
        egui::Stroke::new(1.0, style::overlay_border()),
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        egui::pos2(panel.center().x, handle.center().y),
        egui::Align2::CENTER_CENTER,
        "Tools",
        egui::TextStyle::Small.resolve(ui.style()),
        style::text_muted(),
    );
    // The rows are ordinary buttons, each as wide as its row, so the panel
    // reads as one column of controls: the row of the current setting takes
    // the theme's selection colour, and the rest keep the widget's idle fill.
    // Each button's rectangle is recorded for the layout test, and the
    // scripted suite clicks the centre of each row's logged rectangle.
    let mut faces = Vec::with_capacity(row_count);
    for (index, item) in drawn.iter().enumerate() {
        let rect = toolbox::item_rect(index, origin);
        let item_label = item.label(&state);
        let button = ui
            .scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                widgets::record_response(
                    ElementRole::Button,
                    Some(item_label),
                    ui.add_sized(
                        rect.size(),
                        egui::Button::new(item_label).selected(item.active(&state)),
                    ),
                )
            })
            .inner;
        faces.push(button.rect);
        if button.clicked() {
            viewer.pending.push(vec![item.command(&state)]);
            pill_core::info!(
                target: telemetry_target::EDITOR,
                view,
                item = item.name(&state),
                "toolbox click"
            );
        }
    }
    // The commands modules placed here come after the tool rows, drawn from
    // data: the label the module published, or the command's own title.
    for (offset, command) in placed.iter().enumerate() {
        let rect = toolbox::item_rect(drawn.len() + offset, origin);
        let published = viewer.command_states.state(&command.id, &target);
        let label = published
            .and_then(|published| published.label.clone())
            .unwrap_or_else(|| command.title.clone());
        let checked = published
            .and_then(|published| published.checked)
            .unwrap_or(false);
        let enabled = viewer.command_states.is_enabled(&command.id, &target);
        let button = ui
            .scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                widgets::record_response(
                    ElementRole::Button,
                    Some(label.as_str()),
                    ui.add_enabled(enabled, egui::Button::new(label.as_str()).selected(checked)),
                )
            })
            .inner;
        faces.push(button.rect);
        if button.clicked() && enabled {
            viewer.requests.invocations.push(CommandInvocation {
                id: command.id.clone(),
                target: target.clone(),
            });
            pill_core::info!(
                target: telemetry_target::EDITOR,
                view,
                item = command.id.as_str(),
                "toolbox click"
            );
        }
    }
    // Step 4: Record the panel's rectangle as an overlay region and store the
    // rectangles the row buttons drew in the session. Each time the panel's
    // rectangle changes, the panel and every row are logged once.
    viewer.toolbox.set_faces(view, faces);
    viewer.overlay_regions.push(shell_rect(panel));
    if viewer.toolbox.remember_logged(view, panel) {
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            view,
            x = panel.min.x,
            y = panel.min.y,
            width = panel.width(),
            height = panel.height(),
            "toolbox rect"
        );
        for (item, rect) in std::iter::once(("handle", handle))
            .chain(
                drawn
                    .iter()
                    .enumerate()
                    .map(|(index, item)| (item.name(&state), toolbox::item_rect(index, origin))),
            )
            .chain(placed.iter().enumerate().map(|(offset, command)| {
                (
                    command.id.as_str(),
                    toolbox::item_rect(drawn.len() + offset, origin),
                )
            }))
        {
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                view,
                item,
                x = rect.min.x,
                y = rect.min.y,
                width = rect.width(),
                height = rect.height(),
                "toolbox item"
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
    use pill_engine::Engine;

    /// The floating toolbox draws one ordinary button per row, as wide as the row.
    ///
    /// The panel therefore reads as one column of controls. The active row takes
    /// the theme's selection colour, and a click on a row still queues that row's
    /// command.
    #[test]
    fn the_toolbox_rows_fill_their_width() {
        /// Draw the toolbox over a viewport-sized screen, one frame.
        fn draw(
            context: &egui::Context,
            events: Vec<egui::Event>,
            snapshot: &EditorSnapshot,
            toolbox: &mut ToolboxSession,
            pending: &mut PendingEditorCommands,
            regions: &mut Vec<ShellRect>,
        ) {
            run_pass_with(context, events, &mut |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let mut viewer = EditorPanelViewer {
                        snapshot,
                        selection: &mut EditorSelection::default(),
                        ui_debugger: &mut EditorUiDebugger::default(),
                        asset_dialog: &mut None,
                        hot_badge: None,
                        pressed_badge: None,
                        pending,
                        toolbox,
                        navigation: &mut NavigationSession::default(),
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
                    toolbox_overlay(&mut viewer, ui, 0);
                    *regions = std::mem::take(&mut viewer.overlay_regions);
                });
            });
        }

        let engine = Engine::new();
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
        let mut toolbox = ToolboxSession::default();
        let mut pending = PendingEditorCommands::default();
        let mut regions: Vec<ShellRect> = Vec::new();
        let context = egui::Context::default();
        style::apply(&context);
        let palette = style::palette();

        // One idle pass lays the panel out and records each row's face.
        draw(
            &context,
            Vec::new(),
            &snapshot,
            &mut toolbox,
            &mut pending,
            &mut regions,
        );
        let toolbox_state = toolbox::ToolboxState {
            gizmo: snapshot.gizmo,
            grid: snapshot.grid_enabled,
            gizmos: snapshot.gizmos_enabled,
            frame: snapshot.gizmo_frame.as_deref(),
            component_tools: &snapshot.component_tools,
        };
        let tool_rows = toolbox::rows(&toolbox_state);
        let faces: Vec<egui::Rect> = (0..tool_rows.len())
            .map(|index| {
                toolbox
                    .face(0, index)
                    .expect("every row drew its face this pass")
            })
            .collect();
        // The panel is placed one margin in from the viewport's corner, and the
        // viewport itself sits inside the central panel's margin. The test
        // therefore works the origin out from the first row it drew instead of
        // assuming the screen's corner.
        let origin = faces[0].min
            - egui::vec2(
                toolbox::TOOLBOX_PADDING,
                toolbox::TOOLBOX_HANDLE_HEIGHT + toolbox::TOOLBOX_ITEM_GAP,
            );
        for (index, (item, face)) in tool_rows.iter().zip(&faces).enumerate() {
            let row_rect = toolbox::item_rect(index, origin);
            assert!(
                row_rect.contains_rect(*face),
                "{}'s button {face:?} is not inside its row {row_rect:?}",
                item.name(&toolbox_state)
            );
            assert!(
                (face.width() - row_rect.width()).abs() < 0.5,
                "{}'s button takes the whole row's width: {face:?} in {row_rect:?}",
                item.name(&toolbox_state)
            );
        }

        // The active row (the default tool) is painted with the theme's selection
        // colour by egui's own button, and a row at rest is not.
        let first_face = faces[0];
        let neutral_face = faces[1];
        let selection_fill = palette.selection;
        let mut frame_output = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 720.0),
                )),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let mut viewer = EditorPanelViewer {
                        snapshot: &snapshot,
                        selection: &mut EditorSelection::default(),
                        ui_debugger: &mut EditorUiDebugger::default(),
                        asset_dialog: &mut None,
                        hot_badge: None,
                        pressed_badge: None,
                        pending: &mut PendingEditorCommands::default(),
                        toolbox: &mut toolbox,
                        navigation: &mut NavigationSession::default(),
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
                    toolbox_overlay(&mut viewer, ui, 0);
                });
            },
        );
        frame_output.textures_delta.clear();
        // A painted fill counts for a row when it covers that row's width, so the
        // panel's own background (narrower than a row) never matches.
        let is_row_painted = |face: egui::Rect, fill: egui::Color32| {
            frame_output
                .shapes
                .iter()
                .any(|clipped| match &clipped.shape {
                    egui::Shape::Rect(rect) => {
                        rect.fill == fill
                            && rect.rect.intersects(face)
                            && rect.rect.width() >= face.width() - 2.0
                    }
                    _ => false,
                })
        };
        assert!(
            is_row_painted(first_face, selection_fill),
            "the active row's button takes the selection colour"
        );
        assert!(
            !is_row_painted(neutral_face, selection_fill),
            "a row at rest is not painted as the selection"
        );

        // A press and a release on the face still queue the row's command.
        let center = first_face.center();
        let press = egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        };
        let release = egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        };
        for events in [
            vec![egui::Event::PointerMoved(center), press],
            vec![release],
        ] {
            draw(
                &context,
                events,
                &snapshot,
                &mut toolbox,
                &mut pending,
                &mut regions,
            );
        }
        assert_eq!(
            pending.batches.len(),
            1,
            "the click queued one recorded batch"
        );
        assert!(
            matches!(
                pending.batches[0].commands[0],
                EditorCommand::SetGizmoTool { .. }
            ),
            "the row queues its gizmo command: {:?}",
            pending.batches[0].commands
        );
    }
}
