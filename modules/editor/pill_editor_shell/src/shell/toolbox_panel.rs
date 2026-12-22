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
pub fn toolbox_overlay(viewer: &mut EditorTabViewer<'_>, ui: &mut egui::Ui, view: usize) {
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
