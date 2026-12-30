//! The Project Settings tab: every setting the project and its modules
//! declare, with where each value comes from.
//!
//! # Responsibilities
//!
//! - `project_settings_panel`: draws the picker of the layer an edit writes
//!   to, the Build targets section, the glyph legend, then one collapsible
//!   section per entry - `host`, `engine` and `editor`, then the modules the
//!   project lists - with one row per setting: its name, its provenance glyph
//!   with a tooltip, and its value in effect in the shared value control.
//! - `resolve_setting_value_kind`: the control a setting's kind is edited with.
//! - A row's commands: a committed change writes the value to the picked
//!   layer, and its reset removes the key from that layer's file.
//!
//! # Design
//!
//! The values and their sources come from the executable, which works out each
//! value from the schemas the host and the loaded modules declare. The tab only
//! draws them and queues writes. A row shows the value in effect; the value
//! being dragged, or just written, stays on screen only briefly, until the file
//! is read again (see `pill_editor_core::value_field`).
//!
//! The globs below are absolute paths. A generated patch crate copies this
//! file's top-level `use` lines into a crate of its own, where a `super::`
//! path would have nothing to point at.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

/// The section key of the Project Settings tab's build targets.
pub const PROJECT_SETTINGS_BUILD_TARGETS_SECTION: &str = "project_settings.build_targets";

/// Draws the Project Settings tab: the layer picker, the Build targets section,
/// the glyph legend, then one collapsible section per entry. `section_session`
/// keeps which of them are folded.
#[pill_hot_fn]
pub fn draw_project_settings_panel(
    ui: &mut egui::Ui,
    editor_snapshot: &EditorSnapshot,
    pending_editor_commands: &mut PendingEditorCommands,
    section_session: &mut section::SectionSession,
) {
    let icon_metrics = style::icon_metrics();
    let project_settings_view = &editor_snapshot.project_settings;
    let Some(project_directory) = project_settings_view.project_directory.clone() else {
        ui.vertical_centered(|ui| {
            ui.add_space(style::editor_metrics().empty_message_top);
            ui.strong("No project is open");
            ui.weak("A project's settings are listed once the editor runs one.");
        });
        return;
    };
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.heading("Project settings");
        ui.label(
            egui::RichText::new(
                "An edit writes the layer picked below, in the project file or in the local override that never commits.",
            )
            .weak(),
        );
        if let Some(refusal) = project_settings_view.refusal.as_deref() {
            ui.colored_label(ui.visuals().error_fg_color, refusal);
        }
        // Step 1: the layer an edit writes to, picked once for every row.
        let settings_layer = draw_layer_picker(ui, project_settings_view, project_directory.as_str());
        // Step 2: the targets the picked file holds, and the controls that add,
        // rename, delete and point one at an embedded device config.
        draw_build_targets_section(ui, project_settings_view, &settings_layer, project_directory.as_str(), pending_editor_commands, section_session);
        // Step 3: what each glyph means, once, above the rows that use them.
        ui.horizontal_wrapped(|ui| {
            for provenance in [
                project_settings::SettingProvenance::Default,
                project_settings::SettingProvenance::Project,
                project_settings::SettingProvenance::Local,
                project_settings::SettingProvenance::Environment,
                // An embedded device config's and a target's own values carry the name that set
                // them, so these two stand for every row of their kind.
                project_settings::SettingProvenance::EmbeddedDevice("the embedded device".to_string()),
                project_settings::SettingProvenance::Target("the target".to_string()),
            ] {
                ui.label(egui::RichText::new(provenance.icon()).weak());
                tooltip::on_hover_text(
                    ui.label(
                        egui::RichText::new(provenance.glyph().glyph().to_string())
                            .family(egui::FontFamily::Name(icons::REGULAR_FAMILY.into()))
                            .size(icon_metrics.setting),
                    ),
                    provenance.tooltip(pill_engine::ApplyTiming::Startup),
                );
            }
        });
        // Step 4: one section per entry, in the view's own order.
        for entry in project_settings_view.entry_names() {
            let off_note = entry_is_off(project_settings_view, entry).then_some("(off)");
            section::draw_section_with_note(
                ui,
                section_session,
                &format!("project_settings.{entry}"),
                entry,
                off_note,
                None,
                &mut |ui| {
                    for row in project_settings_view.rows_for(entry) {
                        draw_project_setting_row(ui, row, project_directory.as_str(), &settings_layer, pending_editor_commands);
                    }
                },
            );
        }
    });
}

/// Draws the layer picker and returns the layer an edit writes to.
///
/// The choice lives in egui's own memory under the project's directory, like a
/// row's edited text: a different project starts at its own first layer, and a
/// shell reload clears it, so the first layer is picked again.
pub fn draw_layer_picker(
    ui: &mut egui::Ui,
    project_settings_view: &project_settings::ProjectSettingsView,
    project_directory: &str,
) -> project_settings::SettingsLayerChoice {
    let project_layer = project_settings::SettingsLayerChoice::for_base_document(
        project_settings::SettingsFile::Project,
    );
    let selected_layer_index_id = egui::Id::new(("project_settings_layer", project_directory));
    let mut selected_layer_index = ui.data_mut(|data| {
        data.get_temp_mut_or(selected_layer_index_id, 0usize)
            .to_owned()
    });
    let mut picked_layer = project_settings_view
        .layers
        .get(selected_layer_index)
        .cloned()
        .unwrap_or(project_layer);
    ui.horizontal(|ui| {
        ui.label("Layer");
        // The picker's button is a field and its list's rows are menu rows.
        style::draw_in_field_style(ui, |ui| {
            egui::ComboBox::from_id_salt(("project_settings_layer_combo", project_directory))
                .selected_text(picked_layer.picker_label())
                .show_ui(ui, |ui| {
                    style::draw_in_menu_row_style(ui, |ui| {
                        for (index, layer) in project_settings_view.layers.iter().enumerate() {
                            let layer_label = layer.picker_label();
                            if widgets::record_response(
                                ElementRole::ListRow,
                                Some(layer_label.as_str()),
                                ui.selectable_label(
                                    index == selected_layer_index,
                                    layer_label.as_str(),
                                ),
                            )
                            .clicked()
                            {
                                selected_layer_index = index;
                                picked_layer = layer.clone();
                            }
                        }
                    });
                });
        });
        ui.weak(format!(
            "An edit writes {} in {}.",
            picked_layer.block_text(),
            picked_layer.file.name()
        ));
    });
    ui.data_mut(|data| data.insert_temp(selected_layer_index_id, selected_layer_index));
    picked_layer
}

/// Draws the Build targets section, folded or open as `section_session`
/// keeps it. Its body lists the build targets the picked file holds, one
/// block per frontend: one row per target with its embedded device config
/// picker and its rename and delete controls, then a name field that adds
/// another.
///
/// Every control queues a command against the picked layer's file, so the
/// same project file and local override can be edited from here and each
/// edit is a step of its own.
pub fn draw_build_targets_section(
    ui: &mut egui::Ui,
    project_settings_view: &project_settings::ProjectSettingsView,
    settings_layer: &project_settings::SettingsLayerChoice,
    project_directory: &str,
    pending_editor_commands: &mut PendingEditorCommands,
    section_session: &mut section::SectionSession,
) {
    section::draw_section(
        ui,
        section_session,
        PROJECT_SETTINGS_BUILD_TARGETS_SECTION,
        "Build targets",
        None,
        &mut |ui| {
            draw_build_targets(
                ui,
                project_settings_view,
                settings_layer,
                project_directory,
                pending_editor_commands,
            )
        },
    );
}

/// Draws the Build targets section's body: per frontend, one row per target
/// and the name field that adds another.
pub fn draw_build_targets(
    ui: &mut egui::Ui,
    project_settings_view: &project_settings::ProjectSettingsView,
    settings_layer: &project_settings::SettingsLayerChoice,
    project_directory: &str,
    pending_editor_commands: &mut PendingEditorCommands,
) {
    ui.weak(format!(
        "Add, rename, delete and point a target at an embedded device config, in {}.",
        settings_layer.file.name()
    ));
    for frontend in pill_engine::settings::Frontend::ALL {
        let frontend_name = frontend.as_str();
        let targets: Vec<String> = project_settings_view
            .target_names(settings_layer.file, frontend_name)
            .into_iter()
            .map(str::to_string)
            .collect();
        ui.horizontal(|ui| {
            ui.label(frontend_name);
            if targets.is_empty() {
                ui.weak("no named target");
            }
        });
        for target in targets {
            draw_build_target_row(
                ui,
                project_settings_view,
                settings_layer,
                project_directory,
                frontend_name,
                target.as_str(),
                pending_editor_commands,
            );
        }
        add_target_row(
            ui,
            settings_layer,
            project_directory,
            frontend_name,
            pending_editor_commands,
        );
    }
}

/// Draws one target: its name, its embedded device config when the target is
/// an embedded device target, and the controls that rename and delete it.
pub fn draw_build_target_row(
    ui: &mut egui::Ui,
    project_settings_view: &project_settings::ProjectSettingsView,
    settings_layer: &project_settings::SettingsLayerChoice,
    project_directory: &str,
    frontend_name: &str,
    target_name: &str,
    pending_editor_commands: &mut PendingEditorCommands,
) {
    let local = settings_layer.file == project_settings::SettingsFile::Local;
    ui.horizontal(|ui| {
        ui.label(format!("  {target_name}"));
        if frontend_name == pill_engine::settings::Frontend::EmbeddedDevice.as_str() {
            let current_embedded_device = project_settings_view
                .target_layer(settings_layer.file, frontend_name, target_name)
                .and_then(|layer| layer.embedded_device_config_name.clone());
            let mut chosen_embedded_device = current_embedded_device.clone();
            // The picker's button is a field and its list's rows are menu rows.
            style::draw_in_field_style(ui, |ui| {
                egui::ComboBox::from_id_salt((
                    "target_embedded_device_config",
                    project_directory,
                    settings_layer.file.name(),
                    frontend_name,
                    target_name,
                ))
                .selected_text(
                    current_embedded_device
                        .clone()
                        .unwrap_or_else(|| "no embedded device config".to_string()),
                )
                .show_ui(ui, |ui| {
                    style::draw_in_menu_row_style(ui, |ui| {
                        if widgets::record_response(
                            ElementRole::ListRow,
                            Some("no embedded device config"),
                            ui.selectable_label(
                                current_embedded_device.is_none(),
                                "no embedded device config",
                            ),
                        )
                        .clicked()
                        {
                            chosen_embedded_device = None;
                        }
                        for embedded_device in &project_settings_view.embedded_device_config_names {
                            if widgets::record_response(
                                ElementRole::ListRow,
                                Some(embedded_device.as_str()),
                                ui.selectable_label(
                                    current_embedded_device.as_deref()
                                        == Some(embedded_device.as_str()),
                                    embedded_device,
                                ),
                            )
                            .clicked()
                            {
                                chosen_embedded_device = Some(embedded_device.clone());
                            }
                        }
                    });
                });
            });
            if chosen_embedded_device != current_embedded_device {
                pending_editor_commands.push(vec![
                    EditorCommand::SetBuildTargetEmbeddedDeviceConfig {
                        directory: project_directory.to_string(),
                        local,
                        frontend: frontend_name.to_string(),
                        name: target_name.to_string(),
                        embedded_device: chosen_embedded_device.clone(),
                    },
                ]);
            }
            if project_settings_view
                .embedded_device_config_names
                .is_empty()
            {
                ui.weak("no embedded device config folder");
            }
        }
        // The rename buffer starts at the target's own name, so an untouched
        // field asks for nothing.
        let rename_buffer_id = egui::Id::new((
            "target_rename",
            project_directory,
            settings_layer.file.name(),
            frontend_name,
            target_name,
        ));
        let mut rename_buffer = ui.data_mut(|data| {
            data.get_temp_mut_or(rename_buffer_id, target_name.to_string())
                .clone()
        });
        let rename_field_response = style::draw_field_text_edit(
            ui,
            egui::TextEdit::singleline(&mut rename_buffer)
                .desired_width(style::editor_metrics().short_text_field_width),
        );
        widgets::record_response(
            ElementRole::TextField,
            Some("target name"),
            rename_field_response,
        );
        if tooltip::on_hover_text(
            widgets::record_response(
                ElementRole::Button,
                Some("rename"),
                ui.add_enabled(
                    rename_buffer != target_name,
                    egui::Button::new("rename").small(),
                ),
            ),
            "Rename this target, keeping everything inside it.",
        )
        .clicked()
        {
            pending_editor_commands.push(vec![EditorCommand::RenameBuildTarget {
                directory: project_directory.to_string(),
                local,
                frontend: frontend_name.to_string(),
                from: target_name.to_string(),
                to: rename_buffer.clone(),
            }]);
            ui.data_mut(|data| data.remove::<String>(rename_buffer_id));
            return;
        }
        ui.data_mut(|data| data.insert_temp(rename_buffer_id, rename_buffer));
        if tooltip::on_hover_text(
            widgets::record_response(
                ElementRole::Button,
                Some("delete"),
                ui.small_button("delete"),
            ),
            "Delete this target, with the comment above it.",
        )
        .clicked()
        {
            pending_editor_commands.push(vec![EditorCommand::DeleteBuildTarget {
                directory: project_directory.to_string(),
                local,
                frontend: frontend_name.to_string(),
                name: target_name.to_string(),
            }]);
        }
    });
}

/// Draws the name field that adds a target to `frontend_name`.
pub fn add_target_row(
    ui: &mut egui::Ui,
    settings_layer: &project_settings::SettingsLayerChoice,
    project_directory: &str,
    frontend_name: &str,
    pending_editor_commands: &mut PendingEditorCommands,
) {
    let add_buffer_id = egui::Id::new((
        "target_add",
        project_directory,
        settings_layer.file.name(),
        frontend_name,
    ));
    ui.horizontal(|ui| {
        ui.label("  new");
        let mut add_buffer = ui.data_mut(|data| data.get_temp_mut_or_default::<String>(add_buffer_id).clone());
        let add_field_response = style::draw_field_text_edit(
            ui,
            egui::TextEdit::singleline(&mut add_buffer)
                .desired_width(style::editor_metrics().short_text_field_width),
        );
        widgets::record_response(ElementRole::TextField, Some("new target"), add_field_response);
        if tooltip::on_hover_text(
            widgets::record_response(
                ElementRole::Button,
                Some("add"),
                ui.add_enabled(!add_buffer.trim().is_empty(), egui::Button::new("add").small()),
            ),
            "Add a target with nothing in it: it uses the frontend's shared settings until a row writes into it.",
        )
        .clicked()
        {
            pending_editor_commands.push(vec![EditorCommand::AddBuildTarget {
                directory: project_directory.to_string(),
                local: settings_layer.file == project_settings::SettingsFile::Local,
                frontend: frontend_name.to_string(),
                name: add_buffer.trim().to_string(),
            }]);
            add_buffer.clear();
        }
        ui.data_mut(|data| data.insert_temp(add_buffer_id, add_buffer));
    });
}

/// Draws one setting's row: its name, then its provenance glyph and its value
/// in the shared stored-value control its kind asks for, with a reset.
///
/// A committed change writes the value into the picked layer, and the reset
/// removes the key from that layer's file. A value only the embedded device
/// config may state is shown but not edited, because a file that wrote it
/// would invent hardware.
pub fn draw_project_setting_row(
    ui: &mut egui::Ui,
    project_setting_row: &project_settings::ProjectSettingRow,
    project_directory: &str,
    settings_layer: &project_settings::SettingsLayerChoice,
    pending_editor_commands: &mut PendingEditorCommands,
) {
    let icon_metrics = style::icon_metrics();
    let value_kind = resolve_setting_value_kind(project_setting_row);
    let mut row_edit = None;
    let tooltip = project_setting_row.tooltip();
    pill_editor_shell::shell::draw_row(
        ui,
        project_setting_row.label(),
        Some(tooltip.as_str()),
        &mut |ui| {
            tooltip::on_hover_text(
                ui.label(
                    egui::RichText::new(project_setting_row.provenance.glyph().glyph().to_string())
                        .family(egui::FontFamily::Name(icons::REGULAR_FAMILY.into()))
                        .size(icon_metrics.setting),
                ),
                tooltip.as_str(),
            );
            if project_setting_row.embedded_device_only {
                ui.label(project_setting_row.effective_text.as_str());
                ui.weak("embedded device only");
                return;
            }
            row_edit = value_field::draw_stored_value_row(
                ui,
                egui::Id::new((
                    "pill_editor_shell.project_setting",
                    project_setting_row.full_path.as_str(),
                )),
                &value_kind,
                project_setting_row.effective_text.as_str(),
                project_setting_row.project_text.is_some()
                    || project_setting_row.local_text.is_some(),
                &format!(
                    "Remove the key from {} in {}.",
                    settings_layer.block_text(),
                    settings_layer.file.name()
                ),
                None,
            );
        },
    );
    match row_edit {
        Some(value_field::StoredValueEdit::Write(text)) => {
            queue_write(
                pending_editor_commands,
                project_setting_row,
                project_directory,
                text.as_str(),
                settings_layer,
            );
        }
        Some(value_field::StoredValueEdit::Reset) => {
            pending_editor_commands.push(vec![EditorCommand::ResetProjectSetting {
                directory: project_directory.to_string(),
                write_path: settings_layer.write_path(project_setting_row.full_path.as_str()),
                local: Some(settings_layer.file == project_settings::SettingsFile::Local),
            }]);
        }
        // Project settings have no live preview; a held drag only shows its
        // draft in the control until release writes it.
        Some(value_field::StoredValueEdit::Preview(_)) | None => {}
    }
}

/// Returns the control a setting's value is edited with: a checkbox for a
/// switch, a number kept inside the declared bounds, and a text field for
/// text, lists and tables. Lists and tables are written as their text.
pub fn resolve_setting_value_kind(
    project_setting_row: &project_settings::ProjectSettingRow,
) -> value_field::ValueKind {
    use value_field::{NumberShape, ValueKind};
    match project_setting_row.kind {
        pill_engine::SettingKind::Bool => ValueKind::Bool,
        pill_engine::SettingKind::Integer => ValueKind::Number(
            NumberShape::WHOLE
                .with_bounds(project_setting_row.minimum, project_setting_row.maximum),
        ),
        pill_engine::SettingKind::Float => ValueKind::Number(
            NumberShape::FRACTIONAL
                .with_bounds(project_setting_row.minimum, project_setting_row.maximum),
        ),
        pill_engine::SettingKind::Text
        | pill_engine::SettingKind::List
        | pill_engine::SettingKind::Table => ValueKind::Text,
    }
}

/// Queues one write into the chosen layer, and reports what it will do in the
/// log.
pub fn queue_write(
    pending_editor_commands: &mut PendingEditorCommands,
    project_setting_row: &project_settings::ProjectSettingRow,
    project_directory: &str,
    value_text: &str,
    settings_layer: &project_settings::SettingsLayerChoice,
) {
    pending_editor_commands.push(vec![EditorCommand::SetProjectSetting {
        directory: project_directory.to_string(),
        write_path: settings_layer.write_path(project_setting_row.full_path.as_str()),
        value: value_text.to_string(),
        local: settings_layer.file == project_settings::SettingsFile::Local,
    }]);
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        setting = project_setting_row.full_path.as_str(),
        layer = settings_layer.picker_label().as_str(),
        "project setting edit queued"
    );
}

/// Whether the entry's own `enabled` row reads off, which is what the section
/// header's `(off)` note marks.
pub fn entry_is_off(
    project_settings_view: &project_settings::ProjectSettingsView,
    entry_name: &str,
) -> bool {
    project_settings_view
        .rows_for(entry_name)
        .find(|row| row.path == pill_engine::ENABLED_KEY)
        .is_some_and(|row| row.effective_text == "off" || row.effective_text == "false")
}
