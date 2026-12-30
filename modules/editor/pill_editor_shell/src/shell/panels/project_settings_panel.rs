//! The Project Settings tab: every setting the project and its modules
//! declare, with where each value comes from.
//!
//! # Responsibilities
//!
//! - `project_settings_panel`: draws the line that explains the source icons,
//!   the picker of the layer an edit writes to, the Build targets section, then
//!   one collapsible section per entry - `host`, `engine` and `editor`, then
//!   the modules the project lists - with one row per setting: its name, its
//!   source icon with a tooltip, and its value in effect in the shared value
//!   control.
//! - `draw_target_name_field`: a text field with its buttons inside its box.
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

/// Draws the Project Settings tab: the source icons' line, the layer picker,
/// the Build targets section, then one collapsible section per entry.
/// `section_session` keeps which of them are folded.
#[pill_hot_fn]
pub fn draw_project_settings_panel(
    ui: &mut egui::Ui,
    editor_snapshot: &EditorSnapshot,
    pending_editor_commands: &mut PendingEditorCommands,
    section_session: &mut section::SectionSession,
) {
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
        // Step 1: What each source icon means, and why a write was refused.
        draw_source_legend(ui);
        if let Some(refusal) = project_settings_view.refusal.as_deref() {
            ui.colored_label(ui.visuals().error_fg_color, refusal);
        }
        // Step 2: The layer an edit writes to, picked once for every row.
        let settings_layer =
            draw_layer_picker(ui, project_settings_view, project_directory.as_str());
        ui.add_space(style::editor_tokens().section.bottom_gap);
        // Step 3: The targets the picked file holds, and the controls that add,
        // rename, delete and point one at an embedded device config.
        draw_build_targets_section(
            ui,
            project_settings_view,
            &settings_layer,
            project_directory.as_str(),
            pending_editor_commands,
            section_session,
        );
        // Step 4: One section per entry, in the view's own order.
        for entry in project_settings_view.entry_names() {
            let off_note = entry_is_off(project_settings_view, entry).then_some("(off)");
            section::draw_section_with_note(
                ui,
                section_session,
                &format!("project_settings.{entry}"),
                entry,
                off_note,
                Some(select_entry_icon(entry)),
                &mut |ui| {
                    ui.add_space(style::editor_tokens().section.bottom_gap * 0.5);
                    for row in project_settings_view.rows_for(entry) {
                        draw_project_setting_row(
                            ui,
                            row,
                            project_directory.as_str(),
                            &settings_layer,
                            pending_editor_commands,
                        );
                    }
                },
            );
        }
    });
}

/// Returns the icon in the header of `entry_name`'s section: the host, the
/// engine and the editor have their own, and every module shares one.
pub fn select_entry_icon(entry_name: &str) -> icons::Icon {
    match entry_name {
        "host" => icons::Icon::Cpu,
        "engine" => icons::Icon::Engine,
        "editor" => icons::Icon::AppWindow,
        _ => icons::Icon::Cube,
    }
}

/// Draws the line that names the source each icon stands for, wrapped at the
/// panel's edge. A source's tooltip says where its values come from.
pub fn draw_source_legend(ui: &mut egui::Ui) {
    use project_settings::SettingProvenance;
    let editor_tokens = style::editor_tokens();
    let legend_metrics = editor_tokens.project_settings;
    let icon_size = editor_tokens.icons.setting;
    ui.add_space(legend_metrics.legend_padding);
    let legend_margin = egui::Margin {
        left: editor_tokens.metrics.row_label_padding_left as i8,
        ..egui::Margin::ZERO
    };
    egui::Frame::new()
        .inner_margin(legend_margin)
        .show(ui, |ui| {
            // A line takes its first height from this, so it has to be set before
            // the lines start: the text's own height, not a button's.
            ui.spacing_mut().interact_size.y = icon_size;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(
                    legend_metrics.legend_column_gap,
                    legend_metrics.legend_row_gap,
                );
                draw_legend_item(ui, None, "Sources:");
                // An embedded device config's and a target's own values carry the
                // name that set them; here one source stands for all of them.
                for (provenance, source_name) in [
                    (SettingProvenance::Default, "Default"),
                    (SettingProvenance::Project, "Project"),
                    (SettingProvenance::Local, "Local"),
                    (SettingProvenance::Environment, "Environment"),
                    (
                        SettingProvenance::EmbeddedDevice("the embedded device".to_string()),
                        "Embedded Device",
                    ),
                    (
                        SettingProvenance::Target("the target".to_string()),
                        "Target",
                    ),
                ] {
                    let source_response =
                        draw_legend_item(ui, Some(provenance.glyph()), source_name);
                    tooltip::on_hover_text(
                        source_response,
                        provenance.tooltip(pill_engine::ApplyTiming::Startup),
                    );
                }
            });
        });
    ui.add_space(legend_metrics.legend_padding);
}

/// Draws one part of the sources line: `text` small and muted, after `icon`
/// when it has one. The two are one item, so a line never breaks between them.
pub fn draw_legend_item(
    ui: &mut egui::Ui,
    icon: Option<icons::Icon>,
    text: &str,
) -> egui::Response {
    let editor_tokens = style::editor_tokens();
    let icon_size = editor_tokens.icons.setting;
    let text_galley = ui.painter().layout_no_wrap(
        text.to_string(),
        egui::TextStyle::Small.resolve(ui.style()),
        style::text_muted(),
    );
    let text_left = if icon.is_some() {
        icon_size + editor_tokens.project_settings.legend_icon_gap
    } else {
        0.0
    };
    let (item_rect, item_response) = ui.allocate_exact_size(
        egui::vec2(
            text_left + text_galley.size().x,
            icon_size.max(text_galley.size().y),
        ),
        egui::Sense::hover(),
    );
    if let Some(icon) = icon {
        let icon_rect = egui::Rect::from_center_size(
            egui::pos2(item_rect.left() + icon_size * 0.5, item_rect.center().y),
            egui::Vec2::splat(icon_size),
        );
        icons::paint_duotone(ui.painter(), icon_rect, icon, style::text_muted());
    }
    let text_position = egui::pos2(
        item_rect.left() + text_left,
        item_rect.center().y - text_galley.size().y * 0.5,
    );
    ui.painter()
        .galley(text_position, text_galley, style::text_muted());
    item_response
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
    let selected_layer_index = ui.data_mut(|data| {
        data.get_temp_mut_or(selected_layer_index_id, 0usize)
            .to_owned()
    });
    let shown_layer = project_settings_view
        .layers
        .get(selected_layer_index)
        .cloned()
        .unwrap_or(project_layer);
    let layer_labels: Vec<String> = project_settings_view
        .layers
        .iter()
        .map(project_settings::SettingsLayerChoice::picker_label)
        .collect();
    let option_labels: Vec<&str> = layer_labels.iter().map(String::as_str).collect();
    let layer_tooltip = format!(
        "An edit writes {} in {}.",
        shown_layer.block_text(),
        shown_layer.file.name()
    );
    let mut picked_option = None;
    draw_row(ui, "Layer", Some(&layer_tooltip), &mut |ui| {
        picked_option = value_field::draw_choice_field(
            ui,
            egui::Id::new(("project_settings_layer_combo", project_directory)),
            &shown_layer.picker_label(),
            &option_labels,
            Some(selected_layer_index),
        );
    });
    let Some(picked_layer_index) = picked_option else {
        return shown_layer;
    };
    ui.data_mut(|data| data.insert_temp(selected_layer_index_id, picked_layer_index));
    project_settings_view
        .layers
        .get(picked_layer_index)
        .cloned()
        .unwrap_or(shown_layer)
}

/// Draws the Build targets section, folded or open as `section_session`
/// keeps it. Its body lists the build targets the picked file holds, one
/// block per frontend: one row per target with its rename and delete buttons,
/// a row with the target's embedded device config, then a name field that adds
/// another target.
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
        Some(icons::Icon::Target),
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

/// Draws the Build targets section's body: per frontend, the rows of each
/// target and the name field that adds another.
pub fn draw_build_targets(
    ui: &mut egui::Ui,
    project_settings_view: &project_settings::ProjectSettingsView,
    settings_layer: &project_settings::SettingsLayerChoice,
    project_directory: &str,
    pending_editor_commands: &mut PendingEditorCommands,
) {
    ui.add_space(style::editor_tokens().section.bottom_gap);
    for frontend in pill_engine::settings::Frontend::ALL {
        let frontend_name = frontend.as_str();
        let targets: Vec<String> = project_settings_view
            .target_names(settings_layer.file, frontend_name)
            .into_iter()
            .map(str::to_string)
            .collect();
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
        draw_add_target_row(
            ui,
            settings_layer,
            project_directory,
            frontend_name,
            pending_editor_commands,
        );
    }
}

/// Draws a text field for a target's name with `button_count` icon buttons
/// inside the right end of its box, which `draw_buttons` adds. `placeholder`
/// shows while the field is empty, and `record_name` names the field in the
/// editor UI debugger.
pub fn draw_target_name_field(
    ui: &mut egui::Ui,
    target_name: &mut String,
    placeholder: &str,
    record_name: &str,
    button_count: usize,
    draw_buttons: &mut dyn FnMut(&mut egui::Ui),
) -> egui::Response {
    let button_metrics = style::editor_tokens().reference_field;
    let buttons_width =
        button_metrics.side_button_width * button_count as f32 + button_metrics.right_padding;
    let field_width = ui.available_width();
    let field_response = widgets::record_response(
        ElementRole::TextField,
        Some(record_name),
        style::draw_field_text_edit(
            ui,
            egui::TextEdit::singleline(target_name)
                .hint_text(placeholder)
                .margin(egui::Margin {
                    left: (button_metrics.left_padding
                        + style::editor_tokens().field.text_inset_left)
                        as i8,
                    right: (buttons_width + button_metrics.part_gap) as i8,
                    ..egui::Margin::ZERO
                })
                .desired_width(field_width),
        ),
    );
    // The buttons are added after the text box, so a press on one goes to the
    // button and not to the text.
    let mut buttons_rect = field_response.rect;
    buttons_rect.min.x = buttons_rect.right() - buttons_width;
    let mut buttons_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(buttons_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    buttons_ui.spacing_mut().item_spacing.x = 0.0;
    draw_buttons(&mut buttons_ui);
    field_response
}

/// Draws one icon button of a target name field and returns whether it was
/// clicked. `button_name` names it in the editor UI debugger.
pub fn draw_target_button(
    ui: &mut egui::Ui,
    icon: icons::Icon,
    button_name: &str,
    button_tooltip: &str,
    is_enabled: bool,
) -> bool {
    let editor_tokens = style::editor_tokens();
    let button_metrics = editor_tokens.reference_field;
    let button_response = widgets::record_response(
        ElementRole::IconButton,
        Some(button_name),
        ui.add_enabled(
            is_enabled,
            icons::IconButton::new(icon, "")
                .icon_size(editor_tokens.icons.field)
                .fixed_size(egui::vec2(
                    button_metrics.side_button_width,
                    button_metrics.side_button_height,
                )),
        ),
    );
    tooltip::on_hover_text(button_response, button_tooltip).clicked()
}

/// Draws one target: its name with the rename and delete buttons, then its
/// embedded device config when the target is an embedded device target.
///
/// The rename button is enabled once the typed name differs from the target's.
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
    // Step 1: The name field. Its text starts at the target's own name, so an
    // untouched field asks for nothing.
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
    let mut is_rename_clicked = false;
    let mut is_delete_clicked = false;
    draw_row(ui, frontend_name, None, &mut |ui| {
        // The buttons are drawn from the name as it was before this pass's
        // typing; the next pass draws them from the new one.
        let is_renamed = rename_buffer != target_name;
        draw_target_name_field(
            ui,
            &mut rename_buffer,
            "Target name",
            "target name",
            2,
            &mut |ui| {
                is_rename_clicked = draw_target_button(
                    ui,
                    icons::Icon::PencilSimple,
                    "rename",
                    if is_renamed {
                        "Rename this target, keeping everything inside it."
                    } else {
                        "Type a new name to rename this target."
                    },
                    is_renamed,
                );
                is_delete_clicked = draw_target_button(
                    ui,
                    icons::Icon::X,
                    "delete",
                    "Delete this target, with the comment above it.",
                    true,
                );
            },
        );
    });
    if is_rename_clicked {
        pending_editor_commands.push(vec![EditorCommand::RenameBuildTarget {
            directory: project_directory.to_string(),
            local,
            frontend: frontend_name.to_string(),
            from: target_name.to_string(),
            to: rename_buffer,
        }]);
        ui.data_mut(|data| data.remove::<String>(rename_buffer_id));
        return;
    }
    ui.data_mut(|data| data.insert_temp(rename_buffer_id, rename_buffer));
    if is_delete_clicked {
        pending_editor_commands.push(vec![EditorCommand::DeleteBuildTarget {
            directory: project_directory.to_string(),
            local,
            frontend: frontend_name.to_string(),
            name: target_name.to_string(),
        }]);
    }
    // Step 2: The embedded device config the target is built for.
    if frontend_name == pill_engine::settings::Frontend::EmbeddedDevice.as_str() {
        draw_embedded_device_config_row(
            ui,
            project_settings_view,
            settings_layer,
            project_directory,
            target_name,
            pending_editor_commands,
        );
    }
}

/// Draws the row that picks the embedded device config of the embedded device
/// target `target_name`, or none.
pub fn draw_embedded_device_config_row(
    ui: &mut egui::Ui,
    project_settings_view: &project_settings::ProjectSettingsView,
    settings_layer: &project_settings::SettingsLayerChoice,
    project_directory: &str,
    target_name: &str,
    pending_editor_commands: &mut PendingEditorCommands,
) {
    let frontend_name = pill_engine::settings::Frontend::EmbeddedDevice.as_str();
    let config_names = &project_settings_view.embedded_device_config_names;
    let current_config_name = project_settings_view
        .target_layer(settings_layer.file, frontend_name, target_name)
        .and_then(|layer| layer.embedded_device_config_name.as_deref());
    // The first option is no config; the configs follow in the view's order.
    let option_labels: Vec<&str> = std::iter::once("None")
        .chain(config_names.iter().map(String::as_str))
        .collect();
    let selected_index = match current_config_name {
        Some(current_name) => config_names
            .iter()
            .position(|config_name| config_name == current_name)
            .map(|config_index| config_index + 1),
        None => Some(0),
    };
    let config_tooltip = if config_names.is_empty() {
        "The embedded device this target is built for. The workspace has no embedded device config."
    } else {
        "The embedded device this target is built for."
    };
    let mut picked_index = None;
    draw_row(ui, "Device Config", Some(config_tooltip), &mut |ui| {
        picked_index = value_field::draw_choice_field(
            ui,
            egui::Id::new((
                "target_embedded_device_config",
                project_directory,
                settings_layer.file.name(),
                target_name,
            )),
            current_config_name.unwrap_or("None"),
            &option_labels,
            selected_index,
        );
    });
    if let Some(picked_index) = picked_index {
        pending_editor_commands.push(vec![EditorCommand::SetBuildTargetEmbeddedDeviceConfig {
            directory: project_directory.to_string(),
            local: settings_layer.file == project_settings::SettingsFile::Local,
            frontend: frontend_name.to_string(),
            name: target_name.to_string(),
            embedded_device: picked_index
                .checked_sub(1)
                .and_then(|config_index| config_names.get(config_index).cloned()),
        }]);
    }
}

/// Draws the row whose name field and add button add a target to
/// `frontend_name`.
pub fn draw_add_target_row(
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
    let mut add_buffer = ui.data_mut(|data| {
        data.get_temp_mut_or_default::<String>(add_buffer_id)
            .clone()
    });
    let mut is_add_clicked = false;
    draw_row(ui, frontend_name, None, &mut |ui| {
        let has_name = !add_buffer.trim().is_empty();
        draw_target_name_field(
            ui,
            &mut add_buffer,
            "New target name",
            "new target",
            1,
            &mut |ui| {
                is_add_clicked = draw_target_button(
                    ui,
                    icons::Icon::Plus,
                    "add",
                    "Add a target with nothing in it: it uses the frontend's shared settings until a row writes into it.",
                    has_name,
                );
            },
        );
    });
    if is_add_clicked {
        pending_editor_commands.push(vec![EditorCommand::AddBuildTarget {
            directory: project_directory.to_string(),
            local: settings_layer.file == project_settings::SettingsFile::Local,
            frontend: frontend_name.to_string(),
            name: add_buffer.trim().to_string(),
        }]);
        add_buffer.clear();
    }
    ui.data_mut(|data| data.insert_temp(add_buffer_id, add_buffer));
}

/// Draws one setting's row: its name, then its source icon and its value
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
    let editor_tokens = style::editor_tokens();
    let value_kind = resolve_setting_value_kind(project_setting_row);
    let is_stored =
        project_setting_row.project_text.is_some() || project_setting_row.local_text.is_some();
    let reset_tooltip = if is_stored {
        format!(
            "Remove the key from {} in {}.",
            settings_layer.block_text(),
            settings_layer.file.name()
        )
    } else {
        "Nothing to reset: no file sets it.".to_string()
    };
    let mut row_edit = None;
    let row_tooltip = project_setting_row.tooltip();
    draw_row(
        ui,
        project_setting_row.label(),
        Some(row_tooltip.as_str()),
        &mut |ui| {
            let (source_rect, source_response) = ui.allocate_exact_size(
                egui::vec2(
                    editor_tokens.project_settings.source_column_width,
                    editor_tokens.field.height,
                ),
                egui::Sense::hover(),
            );
            icons::paint_duotone(
                ui.painter(),
                egui::Rect::from_center_size(
                    source_rect.center(),
                    egui::Vec2::splat(editor_tokens.icons.setting),
                ),
                project_setting_row.provenance.glyph(),
                style::text_muted(),
            );
            tooltip::on_hover_text(source_response, row_tooltip.as_str());
            if project_setting_row.embedded_device_only {
                tooltip::on_hover_text(
                    value_field::draw_read_only_field(
                        ui,
                        project_setting_row.effective_text.as_str(),
                    ),
                    "Only an embedded device config may set this value.",
                );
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
                is_stored,
                &reset_tooltip,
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

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;

    /// Draws one row for a pass and returns its rectangle.
    fn draw_row_pass(
        egui_context: &egui::Context,
        events: Vec<egui::Event>,
        draw_target_row: &mut dyn FnMut(&mut egui::Ui),
    ) -> egui::Rect {
        let mut row_rect = egui::Rect::NOTHING;
        run_pass_with(egui_context, events, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                row_rect = ui.scope(|ui| draw_target_row(ui)).response.rect;
            });
        });
        row_rect
    }

    /// Draws one row, then clicks the button `buttons_from_right` places left
    /// of its last one.
    fn click_target_button(
        egui_context: &egui::Context,
        buttons_from_right: f32,
        draw_target_row: &mut dyn FnMut(&mut egui::Ui),
    ) {
        draw_row_pass(egui_context, Vec::new(), draw_target_row);
        let row_rect = draw_row_pass(egui_context, Vec::new(), draw_target_row);
        let button_metrics = style::editor_tokens().reference_field;
        let click_position = egui::pos2(
            row_rect.right()
                - button_metrics.right_padding
                - button_metrics.side_button_width * (buttons_from_right + 0.5),
            row_rect.center().y,
        );
        for is_pressed in [true, false] {
            draw_row_pass(
                egui_context,
                vec![
                    egui::Event::PointerMoved(click_position),
                    egui::Event::PointerButton {
                        pos: click_position,
                        button: egui::PointerButton::Primary,
                        pressed: is_pressed,
                        modifiers: egui::Modifiers::default(),
                    },
                ],
                draw_target_row,
            );
        }
    }

    /// Returns the one command the clicks queued.
    fn take_only_command(pending_editor_commands: PendingEditorCommands) -> EditorCommand {
        let mut commands: Vec<EditorCommand> = pending_editor_commands
            .batches
            .into_iter()
            .flat_map(|batch| batch.commands)
            .collect();
        assert_eq!(commands.len(), 1, "one click queues one command");
        commands.remove(0)
    }

    /// Builds a context in the editor's theme whose memory holds `typed_name`
    /// as the text of the name field stored under `buffer_id`.
    fn build_context_with_typed_name(buffer_id: egui::Id, typed_name: &str) -> egui::Context {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        egui_context.data_mut(|data| data.insert_temp(buffer_id, typed_name.to_string()));
        egui_context
    }

    /// The buttons sit inside the name field's box, so a click has to reach
    /// the button under it and not the text: add, rename and delete each queue
    /// their own command.
    #[test]
    fn the_buttons_inside_a_target_name_field_take_their_clicks() {
        let settings_layer = project_settings::SettingsLayerChoice::for_base_document(
            project_settings::SettingsFile::Project,
        );
        let file_name = settings_layer.file.name();

        let add_buffer_id = egui::Id::new(("target_add", "project", file_name, "web"));
        let egui_context = build_context_with_typed_name(add_buffer_id, "demo");
        let mut added = PendingEditorCommands::default();
        click_target_button(&egui_context, 0.0, &mut |ui| {
            draw_add_target_row(ui, &settings_layer, "project", "web", &mut added);
        });
        assert!(matches!(
            take_only_command(added),
            EditorCommand::AddBuildTarget { name, .. } if name == "demo"
        ));

        let project_settings_view = project_settings::ProjectSettingsView::default();
        let rename_buffer_id =
            egui::Id::new(("target_rename", "project", file_name, "web", "demo"));
        for (buttons_from_right, is_rename) in [(1.0, true), (0.0, false)] {
            let rename_context = build_context_with_typed_name(rename_buffer_id, "page");
            let mut changed = PendingEditorCommands::default();
            click_target_button(&rename_context, buttons_from_right, &mut |ui| {
                draw_build_target_row(
                    ui,
                    &project_settings_view,
                    &settings_layer,
                    "project",
                    "web",
                    "demo",
                    &mut changed,
                );
            });
            match take_only_command(changed) {
                EditorCommand::RenameBuildTarget { from, to, .. } => {
                    assert!(is_rename && from == "demo" && to == "page");
                }
                EditorCommand::DeleteBuildTarget { name, .. } => {
                    assert!(!is_rename && name == "demo");
                }
                other_command => panic!("unexpected command {other_command:?}"),
            }
        }
    }
}
