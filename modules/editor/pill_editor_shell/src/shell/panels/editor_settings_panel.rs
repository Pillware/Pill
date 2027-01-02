//! The Editor Settings tab: the editor-wide setting rows and the project's
//! gizmo rows.
//!
//! # Responsibilities
//!
//! - `editor_settings_panel`: draws the Editor, Project and Gizmos sections. The
//!   Editor section has one row per editor-wide setting, in the shared
//!   stored-value control its field's kind asks for: a committed change
//!   writes its key at once, and a reset removes it. The Project section
//!   shows the project's name, its remembered and active gizmo settings and
//!   the buttons that change the gizmo. The Gizmos section has one switch
//!   per registered component gizmo.
//! - `draw_gizmo_button_row`: the toggles that change the gizmo's tool, its
//!   space and snapping.
//! - `gizmo_mode_label` and `gizmo_space_label`: the names the gizmo rows show
//!   for a mode and for a space.
//!
//! # Design
//!
//! The globs below are absolute paths. A generated patch crate copies this
//! file's top-level `use` lines into a crate of its own, where a `super::`
//! path would have nothing to point at.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

/// The section key of the Editor Settings tab's editor-wide rows.
pub const EDITOR_SETTINGS_EDITOR_SECTION: &str = "editor_settings.editor";

/// The section key of the Editor Settings tab's project rows.
pub const EDITOR_SETTINGS_PROJECT_SECTION: &str = "editor_settings.project";

/// The section key of the Editor Settings tab's component gizmo switches.
pub const EDITOR_SETTINGS_GIZMOS_SECTION: &str = "editor_settings.gizmos";

/// The value a remembered setting's row shows when the editor settings file never
/// saved it.
pub const UNSET_LABEL: &str = "Unset";

/// Draws the Editor Settings tab as three collapsible sections: the editor-wide
/// rows, then the project's name, its remembered and active gizmo settings and
/// the buttons that change the gizmo, then one switch per component gizmo.
/// `section_session` keeps which of them are folded.
///
/// Each editor-wide row shows the file's value, or its field's fallback when
/// the file has none, in the control its kind asks for. A change is written
/// when it commits (a drag writes once, on release) as a `SetEditorSettings`
/// batch holding that one key, and the row's reset writes blank text, which
/// removes the key. The gizmo buttons queue the same `SetGizmoSettings` commands
/// the shortcuts, the menus and the scripted channel queue.
#[pill_hot_fn]
pub fn draw_editor_settings_panel(
    ui: &mut egui::Ui,
    editor_snapshot: &EditorSnapshot,
    pending_editor_commands: &mut PendingEditorCommands,
    section_session: &mut section::SectionSession,
) {
    let editor_settings_view = &editor_snapshot.editor_settings;
    egui::ScrollArea::vertical().show(ui, |ui| {
        // Step 1: The editor-wide rows.
        section::draw_section(
            ui,
            section_session,
            EDITOR_SETTINGS_EDITOR_SECTION,
            "Editor",
            Some(icons::Icon::Gear),
            &mut |ui| {
                let section_gap = style::editor_tokens().section.bottom_gap;
                ui.add_space(section_gap);
                rows::draw_caption(
                    ui,
                    "Editor settings file: a change is saved at once; reset puts the default back.",
                );
                ui.add_space(section_gap * 0.5);
                for field in editor_settings::EDITOR_SETTING_FIELDS {
                    let mut row_edit = None;
                    let label_tooltip = if field.needs_restart {
                        format!("{} (takes effect after a restart)", field.label)
                    } else {
                        field.label.to_owned()
                    };
                    draw_row(ui, field.label, Some(&label_tooltip), &mut |ui| {
                        row_edit = value_field::draw_stored_value_row(
                            ui,
                            egui::Id::new(("pill_editor_shell.editor_setting", field.key)),
                            &field.kind,
                            editor_settings_view.find_row_text(field.key),
                            editor_settings_view.is_stored(field.key),
                            if editor_settings_view.is_stored(field.key) {
                                "Remove the value from the editor settings file, so the default applies."
                            } else {
                                "The file holds no value; the default applies."
                            },
                            field.needs_restart.then(|| tag::Tag::new("Restart")),
                        );
                    });
                    // Step 2: Preview the value while a drag is held, write the
                    // committed change, or remove the key on a reset.
                    let Some(row_edit) = row_edit else {
                        continue;
                    };
                    match row_edit {
                        value_field::StoredValueEdit::Preview(text) => {
                            pending_editor_commands
                                .push_editor_setting_preview(field.key.to_string(), text);
                        }
                        value_field::StoredValueEdit::Write(text) => {
                            pill_core::debug!(
                                target: telemetry_target::EDITOR,
                                key = field.key,
                                value = text.as_str(),
                                "editor setting applied"
                            );
                            pending_editor_commands.push(vec![EditorCommand::SetEditorSettings {
                                values: vec![(field.key.to_string(), text)],
                            }]);
                        }
                        value_field::StoredValueEdit::Reset => {
                            pill_core::debug!(
                                target: telemetry_target::EDITOR,
                                key = field.key,
                                value = "",
                                "editor setting applied"
                            );
                            pending_editor_commands.push(vec![EditorCommand::SetEditorSettings {
                                values: vec![(field.key.to_string(), String::new())],
                            }]);
                        }
                    }
                }
            },
        );
        // Step 3: The project's name and remembered gizmo, the active gizmo,
        // then the buttons that change it.
        section::draw_section(
            ui,
            section_session,
            EDITOR_SETTINGS_PROJECT_SECTION,
            "Project",
            Some(icons::Icon::FolderOpen),
            &mut |ui| {
                ui.add_space(style::editor_tokens().section.bottom_gap);
                rows::draw_read_only_row(
                    ui,
                    "project",
                    editor_settings_view
                        .project_name
                        .as_deref()
                        .unwrap_or("Unknown"),
                );
                let remembered_gizmo = &editor_settings_view.project_gizmo_settings;
                if editor_settings_view.project_remembered {
                    for (label, value_text) in [
                        (
                            "remembered mode",
                            remembered_gizmo.mode.map_or(UNSET_LABEL, gizmo_mode_label),
                        ),
                        (
                            "remembered space",
                            remembered_gizmo
                                .space
                                .map_or(UNSET_LABEL, gizmo_space_label),
                        ),
                        (
                            "remembered translation/scale snap",
                            remembered_gizmo
                                .snap_translation_and_scale
                                .map_or(UNSET_LABEL, switch_state_label),
                        ),
                        (
                            "remembered angle snap",
                            remembered_gizmo
                                .snap_angle
                                .map_or(UNSET_LABEL, switch_state_label),
                        ),
                    ] {
                        rows::draw_read_only_row(ui, label, value_text);
                    }
                } else {
                    rows::draw_read_only_row(
                        ui,
                        "remembered",
                        "Nothing yet: a tool choice is remembered per project",
                    );
                }
                let active_gizmo = &editor_snapshot.gizmo;
                for (label, value_text) in [
                    ("active mode", gizmo_mode_label(active_gizmo.mode)),
                    ("active space", gizmo_space_label(active_gizmo.space)),
                    ("active translation/scale snap", switch_state_label(active_gizmo.snap_translation_and_scale)),
                    (
                        "active angle snap",
                        switch_state_label(active_gizmo.snap_angle),
                    ),
                ] {
                    rows::draw_read_only_row(ui, label, value_text);
                }
                draw_row(ui, "gizmo", None, &mut |ui| {
                    draw_gizmo_button_row(ui, editor_snapshot, pending_editor_commands);
                });
            },
        );
        // Step 4: One switch per registered component gizmo. The choice is an
        // editor setting, so the executable writes it to the file and applies it
        // again after a reload.
        section::draw_section(
            ui,
            section_session,
            EDITOR_SETTINGS_GIZMOS_SECTION,
            "Gizmos",
            Some(icons::Icon::ArrowsOutCardinal),
            &mut |ui| {
                ui.add_space(style::editor_tokens().section.bottom_gap);
                rows::draw_read_only_row(
                    ui,
                    "gizmos",
                    switch_state_label(editor_snapshot.gizmos_enabled),
                );
                if editor_snapshot.gizmo_types.is_empty() {
                    rows::draw_caption(ui, "No loaded module declares a component gizmo.");
                    return;
                }
                for gizmo_type in &editor_snapshot.gizmo_types {
                    draw_row(ui, &gizmo_type.type_name, None, &mut |ui| {
                        let mut visible = gizmo_type.visible;
                        if switch::add_switch(ui, &mut visible).changed() {
                            pending_editor_commands.push(vec![
                                EditorCommand::SetGizmoTypeVisible {
                                    type_name: gizmo_type.type_name.clone(),
                                    visible,
                                },
                            ]);
                            pill_core::debug!(
                                target: telemetry_target::EDITOR,
                                gizmo_type = gizmo_type.type_name.as_str(),
                                visible,
                                "gizmo type row"
                            );
                        }
                    });
                }
            },
        );
    });
}

/// Draws the toggles of the gizmo row: the three tools, the two spaces and
/// snapping, each group a wider gap apart. The tools and snapping are icons
/// with their name in the tooltip; the spaces keep their names. A click queues
/// the command the viewport toolbar's own button queues.
pub fn draw_gizmo_button_row(
    ui: &mut egui::Ui,
    editor_snapshot: &EditorSnapshot,
    pending_editor_commands: &mut PendingEditorCommands,
) {
    let editor_tokens = style::editor_tokens();
    let button_height = editor_tokens.field.height;
    let button_gap = editor_tokens.toolbar.pill_gap;
    let draw_icon_toggle = |ui: &mut egui::Ui, icon, label: &str, is_on: bool| {
        let toggle_button = icons::IconButton::new(icon, "")
            .filled_at_rest()
            .icon_size(editor_tokens.icons.header)
            .fixed_size(egui::Vec2::splat(button_height))
            .active(is_on);
        tooltip::on_hover_text(icons::add_icon_button(ui, toggle_button), label).clicked()
    };
    let controls_state = gizmo_controls::GizmoControlsState {
        gizmo_settings: editor_snapshot.gizmo,
        is_grid_visible: editor_snapshot.viewport.is_grid_visible(),
        grid_colour: editor_snapshot.viewport.grid_colour,
        tool_frame_name: editor_snapshot.gizmo_frame.as_deref(),
        component_tools: &editor_snapshot.component_tools,
    };
    ui.spacing_mut().item_spacing.x = button_gap;
    for tool_row in gizmo_controls::TOOL_ROWS {
        if draw_icon_toggle(
            ui,
            tool_row.icon(&controls_state),
            tool_row.label(&controls_state),
            tool_row.is_active(&controls_state),
        ) {
            pending_editor_commands.push(vec![tool_row.build_command(&controls_state)]);
        }
    }
    ui.add_space(button_gap);
    for space_row in gizmo_controls::SPACE_ROWS {
        let space_button = icons::IconButton::new(space_row.icon, space_row.short_label)
            .icon_size(editor_tokens.icons.field)
            .fixed_height(button_height)
            .active(editor_snapshot.gizmo.space == space_row.space);
        if icons::add_icon_button(ui, space_button).clicked() {
            pending_editor_commands
                .push(vec![gizmo_controls::build_space_command(space_row.space)]);
        }
    }
    ui.add_space(button_gap);
    let snap_control = gizmo_controls::GizmoControl::Snap;
    if draw_icon_toggle(
        ui,
        snap_control.icon(&controls_state),
        snap_control.label(&controls_state),
        snap_control.is_active(&controls_state),
    ) {
        pending_editor_commands.push(vec![snap_control.build_command(&controls_state)]);
    }
}

/// Returns the name of one gizmo mode, as the Editor Settings tab's rows show it.
pub fn gizmo_mode_label(mode: GizmoMode) -> &'static str {
    match mode {
        GizmoMode::Translate => "Translate",
        GizmoMode::Rotate => "Rotate",
        GizmoMode::Scale => "Scale",
    }
}

/// Returns the name of one gizmo space, as the Editor Settings tab's rows show it.
pub fn gizmo_space_label(space: GizmoSpace) -> &'static str {
    match space {
        GizmoSpace::World => "World",
        GizmoSpace::Local => "Local",
    }
}

/// Returns the word a read-only row shows for a setting that is on or off.
pub fn switch_state_label(is_on: bool) -> &'static str {
    if is_on {
        "On"
    } else {
        "Off"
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

    /// Drawing the Editor Settings tab queues no command: a row writes only when
    /// a change commits.
    #[test]
    fn drawing_the_editor_settings_tab_queues_nothing() {
        let engine = Engine::new();
        let editor_snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let mut pending_editor_commands = PendingEditorCommands::default();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        run_pass_with(&egui_context, Vec::new(), &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.set_max_width(420.0);
                draw_editor_settings_panel(
                    ui,
                    &editor_snapshot,
                    &mut pending_editor_commands,
                    &mut section::SectionSession::default(),
                );
            });
        });
        assert!(
            pending_editor_commands.batches.is_empty(),
            "drawing queues nothing"
        );
    }

    /// An Editor Settings tab draws every row of the tab in one label column, fitted
    /// to the widest label the tab drew, so the controls keep the rest of a
    /// wide panel.
    #[test]
    fn a_wide_editor_settings_panel_fits_its_labels() {
        let row_metrics = style::editor_metrics();
        const PANEL_WIDTH: f32 = 900.0;
        let engine = Engine::new();
        let editor_snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let mut pending_editor_commands = PendingEditorCommands::default();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut draw_tab = |egui_context: &egui::Context| {
            run_pass_with(egui_context, Vec::new(), &mut |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.set_max_width(PANEL_WIDTH);
                    begin_panel_rows(ui, "editor_settings_test");
                    draw_editor_settings_panel(
                        ui,
                        &editor_snapshot,
                        &mut pending_editor_commands,
                        &mut section::SectionSession::default(),
                    );
                    end_panel_rows(ui);
                });
            });
        };
        draw_tab(&egui_context);
        let mut editor_ui_debugger = EditorUiDebugger::default();
        editor_ui_debugger.set_enabled(true);
        begin_pass(&editor_ui_debugger);
        draw_tab(&egui_context);
        end_pass(&mut editor_ui_debugger);

        let recorded_labels: Vec<(&str, egui::Rect)> = editor_ui_debugger
            .elements
            .iter()
            .filter(|recorded| recorded.role == ElementRole::LabelCell)
            .filter_map(|recorded| {
                recorded
                    .label
                    .as_deref()
                    .map(|label| (label, recorded.rect))
            })
            .collect();
        assert!(!recorded_labels.is_empty(), "the tab drew no label cell");
        let label_column_width = recorded_labels[0].1.width();
        for (label, rect) in &recorded_labels {
            assert!(
                (rect.width() - label_column_width).abs() < 0.01,
                "the row {label:?} drew a {}-point label column, the tab's first row {label_column_width}",
                rect.width()
            );
        }
        let widest_label_width = recorded_labels
            .iter()
            .map(|(label, _)| measure_label_text_width(&egui_context, label))
            .fold(0.0_f32, f32::max);
        assert!(
            label_column_width >= widest_label_width + row_metrics.row_label_padding_left,
            "the widest label does not fit the column: {widest_label_width} in {label_column_width}"
        );
        assert!(
            label_column_width <= PANEL_WIDTH * row_metrics.label_column_max_fraction + 0.5,
            "the label column takes {label_column_width} of a {PANEL_WIDTH}-point panel"
        );
        assert!(
            label_column_width < row_metrics.label_column_max_width,
            "the column takes the {}-point cap instead of fitting the tab's labels: {label_column_width}",
            row_metrics.label_column_max_width
        );
    }

    /// The width the editor theme lays `label` out at, in points.
    fn measure_label_text_width(egui_context: &egui::Context, label: &str) -> f32 {
        let mut text_width = 0.0;
        run_pass_with(egui_context, Vec::new(), &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let font = ui.style().text_styles[&egui::TextStyle::Body].clone();
                text_width = ui
                    .painter()
                    .layout_no_wrap(label.to_owned(), font, style::text_muted())
                    .size()
                    .x;
            });
        });
        text_width
    }
}
