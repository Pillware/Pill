//! The Inspector's asset import settings.
//!
//! # Responsibilities
//!
//! - `draw_asset_settings_rows`: draws the selected asset's settings the way
//!   the Inspector draws an entity's components. The asset's own values are one
//!   collapsible section named after its type, and each group of the document
//!   (`textures`, `parameters`, `passes`) is a section of its own.
//! - `draw_settings_section`: one such section's header, fold state and body.
//! - `draw_asset_settings_row`: one value's label and control. A short array
//!   of numbers is a vector row, a value whose type declared its choices is a
//!   dropdown, and a container inside a section folds under its own header.
//! - `resolve_settings_value`: reads through an enum variant's one-key object,
//!   so `parameters.pbr_base.Color` is one `pbr_base` row.
//! - `draw_reference_row`: one row for each reference field the asset's type
//!   declares, drawn through the shared reference field
//!   (`pill_editor_core::reference_field`). `collect_settings_reference_candidates`
//!   builds the rows its dropdown offers. A material's shader and its texture
//!   slots draw through the same row, because the snapshot describes them the
//!   same way and the row needs no renderer type.
//! - `draw_reference_list_rows`, `draw_reference_list_entry_row` and
//!   `update_list_drag`: a list of reference entries that a person reorders by
//!   dragging its rows.
//! - `settings_commit`: the recorded command a committed settings value
//!   queues.
//! - The colour parameter shape (`parameters.<slot>.Color`, an array of
//!   numbers) drawn as a swatch.
//!
//! # Design
//!
//! Every settings edit is one recorded [`EditorCommand::SetAssetSettings`]
//! step that carries the whole patched document, so undo and the file's round
//! trip work the same whichever row made the edit. A row that references
//! another asset writes that asset's **guid**, the form the file holds, and
//! each listing row carries its own guid for this. The first write to a slot
//! the document does not hold yet creates it.
//!
//! The two glob imports below use absolute paths, so a patch crate resolves
//! them too.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

// =============================================================================
// Types
// =============================================================================

/// What the settings rows share while the recursive walk draws them.
///
/// The whole struct is passed down the recursion instead of a long argument
/// list: the listing and engine assets the pickers read, the icons and field
/// decorators the rows draw with, the commands the rows queue, the session's
/// collapse state and remembered rectangles, the frame's overlay regions, and
/// whether the asset may be written at all. Adding a field here reaches every
/// row without touching each signature.
pub struct SettingsWalk<'a> {
    /// The registered type name of the asset the rows belong to: the title and
    /// icon of its main section, and part of every section's fold key, so all
    /// assets of one type fold alike.
    pub asset_type_name: &'a str,
    /// The listing the pickers read.
    pub assets: &'a [AssetListing],
    /// The store's own assets (those built in code, with no file behind them)
    /// that the pickers offer beside the listing.
    pub engine_assets: &'a [EngineAsset],
    /// The icons the loaded editor modules declared, so an asset type's
    /// reference row draws the icon its tile draws.
    pub icons_declared: &'a editor_icons::IconRegistry,
    /// The writes the rows queue.
    pub pending_editor_commands: &'a mut PendingEditorCommands,
    /// The session the collapse state and remembered rectangles live in.
    pub inspector_session: &'a mut InspectorSession,
    /// The frame's overlay regions, so a picker's rectangle is the UI's.
    pub overlay_regions: &'a mut Vec<ShellRect>,
    /// How the asset's type declared its document fields draw: a range as a
    /// slider, a tooltip as the label's hover text. Empty for a type that
    /// declares none.
    pub asset_field_decorators: &'a [AssetFieldDecorator],
    /// Whether the asset belongs to a module, so nothing writes it.
    pub read_only: bool,
}

/// One collapsible section of an asset's settings.
#[derive(Clone, Copy, Debug)]
pub struct SettingsSection<'a> {
    /// The document key the section draws, or an empty text for the asset's own
    /// values.
    pub settings_key: &'a str,
    /// The title before it is painted as capitalized words.
    pub title: &'a str,
    /// The icon beside the title.
    pub icon: icons::Icon,
    /// The number of rows the header shows after the title, for a list.
    pub row_count: Option<usize>,
}

/// What a list entry carries while it is dragged: the family it belongs to and
/// the index it held when the drag began.
#[derive(Clone, Debug)]
pub struct ListEntryDrag {
    /// The settings key of the list it belongs to, such as `passes`.
    pub list_family: String,
    /// The entry's index in that list when the drag began.
    pub index: usize,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the hover text one settings row carries: the tooltip its type
/// declared, or the whole key, which is what says where a short leaf name
/// belongs.
pub fn settings_row_tooltip<'a>(
    asset_field_decorators: &'a [AssetFieldDecorator],
    settings_key: &'a str,
) -> &'a str {
    match AssetFieldDecorator::find(asset_field_decorators, settings_key) {
        Some(FieldDecorator::Tooltip(text)) => text.as_str(),
        _ => settings_key,
    }
}

/// Returns the range one settings row draws as a slider, when its type
/// declared one.
pub fn settings_row_range(
    asset_field_decorators: &[AssetFieldDecorator],
    settings_key: &str,
) -> Option<(f64, f64)> {
    match AssetFieldDecorator::find(asset_field_decorators, settings_key) {
        Some(FieldDecorator::Range { min, max }) => Some((*min, *max)),
        _ => None,
    }
}

/// Returns the names one settings row offers in a dropdown, when its type
/// declared them.
pub fn find_settings_row_choices<'a>(
    asset_field_decorators: &'a [AssetFieldDecorator],
    settings_key: &str,
) -> Option<&'a [String]> {
    match AssetFieldDecorator::find(asset_field_decorators, settings_key) {
        Some(FieldDecorator::Choices(choice_names)) => Some(choice_names),
        _ => None,
    }
}

/// Returns the label a settings row carries: the leaf of its key, or
/// `element 2` for the third entry of a list.
///
/// The section above the row already names the rest of the path, and a
/// truncated `parameters...` names nothing.
pub fn settings_row_label(settings_key: &str) -> String {
    let leaf = settings_key
        .rsplit_once('.')
        .map_or(settings_key, |(_, leaf)| leaf);
    match leaf
        .strip_suffix(']')
        .and_then(|bracketed_leaf| bracketed_leaf.rsplit_once('['))
    {
        Some((_, element_index)) => format!("element {element_index}"),
        None => leaf.to_owned(),
    }
}

/// Returns the key and the value one settings row edits.
///
/// A document stores an enum variant that carries a value as an object with
/// one key, the variant's name, as in `Scalar: 0.3`. Such an object is one
/// value, so this returns the value inside it. The capital first letter tells
/// a variant from a settings group that has one field. Anything else is
/// returned unchanged.
pub fn resolve_settings_value<'a>(
    settings_key: &str,
    settings_value: &'a JsonValue,
) -> (String, &'a JsonValue) {
    if let JsonValue::Object(entries) = settings_value {
        let mut variants = entries.iter();
        if let (Some((variant_name, variant_value)), None) = (variants.next(), variants.next()) {
            if variant_name.starts_with(|letter: char| letter.is_ascii_uppercase())
                && is_single_row_value(variant_value)
            {
                return (format!("{settings_key}.{variant_name}"), variant_value);
            }
        }
    }
    (settings_key.to_owned(), settings_value)
}

/// Returns whether `settings_value` is an array of two to four numbers, which
/// is drawn as a vector row.
pub fn is_number_vector(settings_value: &JsonValue) -> bool {
    settings_value.as_array().is_some_and(|elements| {
        (2..=4).contains(&elements.len()) && elements.iter().all(JsonValue::is_number)
    })
}

/// Returns whether `settings_value` is drawn as one row: a scalar, a vector or
/// a container with nothing in it.
pub fn is_single_row_value(settings_value: &JsonValue) -> bool {
    match settings_value {
        JsonValue::Object(entries) => entries.is_empty(),
        JsonValue::Array(elements) => elements.is_empty() || is_number_vector(settings_value),
        _ => true,
    }
}

/// Returns the text a read-only row shows for `settings_value`.
pub fn format_settings_value(settings_value: &JsonValue) -> String {
    match settings_value {
        JsonValue::Null => "(none)".to_owned(),
        JsonValue::String(text) => text.clone(),
        JsonValue::Object(entries) if entries.is_empty() => "(empty)".to_owned(),
        JsonValue::Array(elements) if elements.is_empty() => "(empty)".to_owned(),
        JsonValue::Array(elements) => elements
            .iter()
            .map(format_settings_value)
            .collect::<Vec<_>>()
            .join(", "),
        other => other.to_string(),
    }
}

/// Draws one section of an asset's settings: the header an entity's component
/// has, and `add_contents` below it while the section is open. A click on the
/// header folds or opens it.
///
/// Returns the header's response.
#[track_caller]
pub fn draw_settings_section(
    ui: &mut egui::Ui,
    settings_section: SettingsSection<'_>,
    settings_walk: &mut SettingsWalk<'_>,
    add_contents: &mut dyn FnMut(&mut egui::Ui, &mut SettingsWalk<'_>),
) -> egui::Response {
    // The `@` keeps the key apart from a component's type name, whose fold
    // state is in the same set.
    let section_key = format!(
        "{}@{}",
        settings_walk.asset_type_name, settings_section.settings_key
    );
    let is_collapsed = settings_walk
        .inspector_session
        .collapsed_type_names
        .contains(&section_key);
    let header_response = match settings_section.row_count {
        Some(row_count) => section::draw_counted_section_header(
            ui,
            &section_key,
            settings_section.title,
            row_count,
            Some(settings_section.icon),
            is_collapsed,
        ),
        None => section::draw_section_header(
            ui,
            &section_key,
            settings_section.title,
            None,
            Some(settings_section.icon),
            is_collapsed,
            0.0,
        ),
    }
    .response;
    if let Some(section_rect) = log_rect_once(
        &mut settings_walk.inspector_session.section_rects,
        true,
        section_key.clone(),
        header_response.rect,
        false,
    ) {
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            section = section_key.as_str(),
            x = section_rect.min.x,
            y = section_rect.min.y,
            width = section_rect.width(),
            height = section_rect.height(),
            "inspector settings section rect"
        );
    }
    if header_response.clicked() {
        toggle_settings_section(settings_walk.inspector_session, &section_key);
    }
    if !is_collapsed {
        add_contents(ui, settings_walk);
        ui.add_space(style::editor_tokens().inspector.component_gap);
    }
    header_response
}

/// Folds the settings section or group `section_key` when it is open, opens it
/// when it is folded, and logs the new state.
pub fn toggle_settings_section(inspector_session: &mut InspectorSession, section_key: &str) {
    let was_collapsed = inspector_session.collapsed_type_names.remove(section_key);
    if !was_collapsed {
        inspector_session
            .collapsed_type_names
            .insert(section_key.to_owned());
    }
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        section = section_key,
        collapsed = !was_collapsed,
        "inspector settings section"
    );
}

/// Draws `add_contents` one settings level in.
///
/// The step comes from this module's own token, because the panel's indent of
/// 16 points is more than a short settings key needs.
#[track_caller]
pub fn draw_settings_level(ui: &mut egui::Ui, add_contents: &mut dyn FnMut(&mut egui::Ui)) {
    let inspector_metrics = style::editor_tokens().inspector;
    let level_container = begin_container(|| {
        RecordedContainer::new(
            ElementRole::SettingsLevel,
            String::from("settings level"),
            Some(SourceLocation::from_caller(std::panic::Location::caller())),
            Some(HelperOrigin::new("settings_level", file!(), line!())),
        )
    });
    let previous_indent = ui.spacing().indent;
    ui.spacing_mut().indent = inspector_metrics.settings_row_indent;
    let response = ui.indent("pill.settings", |ui| add_contents(ui));
    ui.spacing_mut().indent = previous_indent;
    end_container(level_container, response.response.rect);
}

/// Draws the settings document as sections, the way an entity's components are
/// drawn.
///
/// The first section is named after the asset's type and holds the references
/// and values at the top of the document. Each group of reference fields
/// (`textures.<slot>`), each container and each reference list follows as a
/// section of its own. A section with no rows is left out.
///
/// `reference_fields` are the reference fields the asset's type declares: each
/// gets a picker row, whether or not the document binds it yet, and the
/// document key behind it is not drawn again, so one field has one row. With
/// `settings_walk.read_only` set, every row shows its value and edits nothing,
/// because the asset belongs to a module. A document that is not an object
/// draws as one read-only row.
pub fn draw_asset_settings_rows(
    ui: &mut egui::Ui,
    asset_path: &str,
    settings_document: &JsonValue,
    reference_fields: &[AssetReferenceField],
    settings_walk: &mut SettingsWalk<'_>,
) {
    let JsonValue::Object(entries) = settings_document else {
        rows::draw_read_only_row(ui, "settings", &format_settings_value(settings_document));
        return;
    };
    // Step 1: Sort the document into the asset's own rows and its groups. A key
    // a reference field owns is drawn by that field's row. That includes a list
    // family, whose entries arrive as `passes[0]`, `passes[1]`, ... and whose
    // array would otherwise show its guids as text.
    let is_reference_key = |settings_key: &str| {
        reference_fields.iter().any(|field| {
            field.key == settings_key
                || find_reference_group(field) == Some(settings_key)
                || reference_family(field) == Some(settings_key)
        })
    };
    let (own_entries, container_entries): (Vec<_>, Vec<_>) = entries
        .iter()
        .filter(|(settings_key, _)| !is_reference_key(settings_key))
        .partition(|(settings_key, settings_value)| {
            is_single_row_value(resolve_settings_value(settings_key, settings_value).1)
        });
    let own_references: Vec<&AssetReferenceField> = reference_fields
        .iter()
        .filter(|field| reference_family(field).is_none() && find_reference_group(field).is_none())
        .collect();
    let mut reference_groups: Vec<&str> = reference_fields
        .iter()
        .filter_map(find_reference_group)
        .collect();
    reference_groups.dedup();
    // Step 2: Draw the asset's own section.
    if !own_entries.is_empty() || !own_references.is_empty() {
        let own_section = SettingsSection {
            settings_key: "",
            title: inspector::format_component_label(settings_walk.asset_type_name),
            icon: assets_tiles::asset_type_icon(
                settings_walk.icons_declared,
                settings_walk.asset_type_name,
            ),
            row_count: None,
        };
        draw_settings_section(ui, own_section, settings_walk, &mut |ui, settings_walk| {
            for own_reference in &own_references {
                draw_reference_row(
                    ui,
                    asset_path,
                    settings_document,
                    own_reference,
                    settings_walk,
                );
            }
            for (settings_key, settings_value) in &own_entries {
                draw_asset_settings_row(
                    ui,
                    asset_path,
                    settings_document,
                    settings_value,
                    (*settings_key).clone(),
                    settings_walk,
                );
            }
        });
    }
    // Step 3: Draw the groups: references, then containers, then lists.
    for group_key in reference_groups {
        let group_fields: Vec<&AssetReferenceField> = reference_fields
            .iter()
            .filter(|field| find_reference_group(field) == Some(group_key))
            .collect();
        let group_section = SettingsSection {
            settings_key: group_key,
            title: group_key,
            icon: assets_tiles::asset_type_icon(
                settings_walk.icons_declared,
                &group_fields[0].target_type_name,
            ),
            row_count: None,
        };
        draw_settings_section(
            ui,
            group_section,
            settings_walk,
            &mut |ui, settings_walk| {
                for group_field in &group_fields {
                    draw_reference_row(
                        ui,
                        asset_path,
                        settings_document,
                        group_field,
                        settings_walk,
                    );
                }
            },
        );
    }
    for (settings_key, settings_value) in container_entries {
        let container_section = SettingsSection {
            settings_key,
            title: settings_key,
            icon: icons::Icon::SlidersHorizontal,
            row_count: settings_value.as_array().map(Vec::len),
        };
        draw_settings_section(
            ui,
            container_section,
            settings_walk,
            &mut |ui, settings_walk| {
                draw_settings_children(
                    ui,
                    asset_path,
                    settings_document,
                    settings_value,
                    settings_key,
                    settings_walk,
                );
            },
        );
    }
    draw_reference_list_rows(
        ui,
        asset_path,
        settings_document,
        reference_fields,
        settings_walk,
    );
}

/// Draws one row for each child of the container `container_value`, which the
/// document holds at `container_key`. A value with no children draws nothing.
pub fn draw_settings_children(
    ui: &mut egui::Ui,
    asset_path: &str,
    settings_document: &JsonValue,
    container_value: &JsonValue,
    container_key: &str,
    settings_walk: &mut SettingsWalk<'_>,
) {
    let children: Vec<(String, &JsonValue)> = match container_value {
        JsonValue::Object(entries) => entries
            .iter()
            .map(|(child_name, child)| (format!("{container_key}.{child_name}"), child))
            .collect(),
        JsonValue::Array(elements) => elements
            .iter()
            .enumerate()
            .map(|(element_index, child)| (format!("{container_key}[{element_index}]"), child))
            .collect(),
        _ => Vec::new(),
    };
    for (child_key, child) in children {
        draw_asset_settings_row(
            ui,
            asset_path,
            settings_document,
            child,
            child_key,
            settings_walk,
        );
    }
}

/// Draws each list family that the reference fields name, such as
/// `passes[0]`, `passes[1]`, ..., as one editable list: a draggable row per
/// entry, and the picker that appends the next one. The list is one section,
/// whose header shows the number of entries. A read-only asset's list shows
/// its entries only.
///
/// A list family's entries have bracketed keys. A dotted key such as
/// `textures.base_color` belongs to no family and draws as a plain reference
/// row. A drag reorders the list, and a drag or a remove rewrites the whole
/// array in one recorded step, so undo takes back that one change and not the
/// whole file.
pub fn draw_reference_list_rows(
    ui: &mut egui::Ui,
    asset_path: &str,
    settings_document: &JsonValue,
    reference_fields: &[AssetReferenceField],
    settings_walk: &mut SettingsWalk<'_>,
) {
    let mut list_families: Vec<(String, String)> = reference_fields
        .iter()
        .filter_map(|field| {
            let list_family = reference_family(field)?;
            Some((list_family.to_owned(), field.target_type_name.clone()))
        })
        .collect();
    list_families.sort();
    list_families.dedup();
    for (family, target) in list_families {
        let list_entries = reference_entries(settings_document, &family);
        let mut row_rects: Vec<egui::Rect> = Vec::new();
        // The block a drop reads its insertion point from: the header, the
        // list's rows and the row that appends one. A release anywhere on it
        // counts, including on a picker button.
        let mut is_list_open = false;
        let list_section = SettingsSection {
            settings_key: &family,
            title: &family,
            icon: assets_tiles::asset_type_icon(settings_walk.icons_declared, &target),
            row_count: Some(list_entries.len()),
        };
        let list_block = ui.scope(|ui| {
            draw_settings_section(ui, list_section, settings_walk, &mut |ui, settings_walk| {
                is_list_open = true;
                for (index, entry) in list_entries.iter().enumerate() {
                    let field = list_entry_field(reference_fields, &family, index, entry, &target);
                    if settings_walk.read_only {
                        rows::draw_read_only_row(
                            ui,
                            &settings_row_label(&field.key),
                            &reference_text(&field),
                        );
                        continue;
                    }
                    row_rects.push(draw_reference_list_entry_row(
                        ui,
                        asset_path,
                        settings_document,
                        &family,
                        index,
                        &field,
                        settings_walk,
                    ));
                }
                if settings_walk.read_only {
                    return;
                }
                // Appending uses the picker of the entry one past the end. The
                // inserting patch is what creates that entry.
                let append_reference_field = AssetReferenceField {
                    key: format!("{family}[{}]", list_entries.len()),
                    target_type_name: target.clone(),
                    guid: None,
                    nested: true,
                    label: None,
                };
                draw_list_append_row(
                    ui,
                    asset_path,
                    settings_document,
                    &append_reference_field,
                    settings_walk,
                );
            })
        });
        if !is_list_open || settings_walk.read_only {
            continue;
        }
        tooltip::on_hover_text(list_block.inner, "Drag a row to reorder the list");
        update_list_drag(
            ui,
            &family,
            &list_entries,
            &row_rects,
            list_block.response.rect,
            asset_path,
            settings_document,
            settings_walk,
        );
    }
}

/// Returns the entries a reference family's list holds, cloned out of the
/// settings document.
///
/// The family's block draws them, and an entry's remove rewrites the list
/// without the one that was dropped.
pub fn reference_entries(settings_document: &JsonValue, list_family: &str) -> Vec<JsonValue> {
    settings_document
        .get(list_family)
        .and_then(|list| list.as_array())
        .cloned()
        .unwrap_or_default()
}

/// Returns the reference field one list entry draws.
///
/// That is the field the snapshot expanded for the entry's key. When the
/// document holds an entry the snapshot does not name, the field is built from
/// the entry itself, so the row still reads and writes.
pub fn list_entry_field(
    reference_fields: &[AssetReferenceField],
    list_family: &str,
    index: usize,
    list_entry: &JsonValue,
    target: &str,
) -> AssetReferenceField {
    let key = format!("{list_family}[{index}]");
    if let Some(field) = reference_fields.iter().find(|field| field.key == key) {
        return field.clone();
    }
    AssetReferenceField {
        key,
        target_type_name: target.to_owned(),
        guid: reference_guid(list_entry),
        nested: !matches!(list_entry, JsonValue::String(_)),
        label: None,
    }
}

/// Draws one entry of a reference list: its index behind a drag handle, its
/// picker, and the button that drops it from the list.
///
/// The whole row starts a drag, both the handle and the picker beside it,
/// because a person grabs an entry by its name more often than by the handle.
/// The row therefore moves wherever it is held, while a press that does not
/// move still opens the picker. A drop finds its new index from the rows'
/// rectangles.
pub fn draw_reference_list_entry_row(
    ui: &mut egui::Ui,
    asset_path: &str,
    settings_document: &JsonValue,
    list_family: &str,
    index: usize,
    reference_field: &AssetReferenceField,
    settings_walk: &mut SettingsWalk<'_>,
) -> egui::Rect {
    let inspector_metrics = style::editor_tokens().inspector;
    let row_metrics = style::editor_metrics();
    let settings_key = reference_field.key.as_str();
    let drag = ListEntryDrag {
        list_family: list_family.to_owned(),
        index,
    };
    let text = reference_text(reference_field);
    // The row takes exactly the width it is given, so the rows below it keep
    // the panel's width. A layout that sizes itself by its children comes back
    // one item spacing wider each time, and the list drifts out of the panel.
    let row_width = ui.available_width();
    let picker_width = list_picker_width(ui, row_width);
    let mut chosen_reference: Option<Option<String>> = None;
    let mut button_rect = None;
    let mut remove_clicked = false;
    let response = ui
        .allocate_ui_with_layout(
            egui::vec2(row_width, row_metrics.row_height),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                // The handle shows the row's place in the list, which tells a
                // person the row can be dragged. Its drag payload is the value
                // the list block reads back on release.
                let drag_handle_response = ui
                    .add_sized(
                        egui::vec2(label_column_width(ui), row_metrics.row_height),
                        egui::Label::new(
                            icons::build_icon_label_text(
                                icons::Icon::ArrowsOutCardinal,
                                &index.to_string(),
                            )
                            .color(style::text_muted()),
                        )
                        .truncate(),
                    )
                    .interact(egui::Sense::drag());
                drag_handle_response.dnd_set_drag_payload(drag.clone());
                tooltip::on_hover_text(drag_handle_response, "Drag to reorder the list");
                add_label_gap(ui);
                let field_height = style::editor_tokens().field.height;
                // The entry holds a value, so its button is drawn as a field.
                let button = style::draw_in_field_style(ui, |ui| {
                    ui.add_sized(
                        egui::vec2(picker_width, field_height),
                        egui::Button::new(icons::build_icon_label_text(
                            assets_tiles::asset_type_icon(
                                settings_walk.icons_declared,
                                &reference_field.target_type_name,
                            ),
                            &text,
                        ))
                        .truncate(),
                    )
                });
                let drag_button_response = button.interact(egui::Sense::click_and_drag());
                drag_button_response.dnd_set_drag_payload(drag);
                paint_asset_drop_border(ui, &drag_button_response, &|dragged| {
                    listing_guid_for_path(settings_walk.assets, dragged).is_some()
                });
                if let Some(dropped) = dropped_asset_path(&drag_button_response) {
                    chosen_reference =
                        listing_guid_for_path(settings_walk.assets, &dropped).map(Some);
                }
                if drag_button_response.clicked() {
                    settings_walk
                        .inspector_session
                        .reference_picker
                        .open_field_key = Some(settings_key.to_string());
                    settings_walk
                        .inspector_session
                        .reference_picker
                        .search_text
                        .clear();
                    pill_core::debug!(
                        target: telemetry_target::EDITOR,
                        slot = settings_key,
                        target = reference_field.target_type_name.as_str(),
                        "settings reference picker"
                    );
                }
                button_rect = Some(drag_button_response.rect);
                if tooltip::on_hover_text(
                    icons::add_icon_button(
                        ui,
                        icons::IconButton::new(icons::Icon::X, "")
                            .icon_size(style::icon_metrics().field)
                            .fixed_size(egui::vec2(
                                inspector_metrics.list_remove_width,
                                field_height,
                            )),
                    ),
                    "Remove this entry",
                )
                .clicked()
                {
                    remove_clicked = true;
                }
            },
        )
        .response;
    if let Some(rect) = button_rect {
        if let Some(reference) =
            draw_settings_reference_dropdown(ui, rect, reference_field, settings_walk)
        {
            chosen_reference = Some(reference);
        }
    }
    if remove_clicked {
        let mut remaining_entries = reference_entries(settings_document, list_family);
        remaining_entries.remove(index);
        settings_commit(
            settings_walk.pending_editor_commands,
            asset_path,
            settings_document,
            list_family,
            JsonValue::Array(remaining_entries),
        );
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            slot = settings_key,
            "settings list entry removed"
        );
    }
    if let Some(reference) = chosen_reference {
        let settings_value = reference_value(reference_field, reference);
        settings_commit(
            settings_walk.pending_editor_commands,
            asset_path,
            settings_document,
            settings_key,
            settings_value,
        );
    }
    remember_list_row_rect(
        settings_walk.inspector_session,
        asset_path,
        list_family,
        index,
        response.rect,
    );
    response.rect
}

/// Draws the row that appends an entry: the same picker, for the index one past
/// the end, and its choice is what creates the entry.
///
/// The label column stays empty so the button lines up with the rows above it,
/// and the row takes a file dragged from the Assets tab like any other picker.
pub fn draw_list_append_row(
    ui: &mut egui::Ui,
    asset_path: &str,
    settings_document: &JsonValue,
    reference_field: &AssetReferenceField,
    settings_walk: &mut SettingsWalk<'_>,
) {
    let row_metrics = style::editor_metrics();
    let mut chosen_reference: Option<Option<String>> = None;
    let mut button_rect = None;
    let row_width = ui.available_width();
    let picker_width = list_picker_width(ui, row_width);
    ui.allocate_ui_with_layout(
        egui::vec2(row_width, row_metrics.row_height),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            // An empty label column keeps the button under the entries' pickers.
            draw_label_cell(ui, "", None);
            add_label_gap(ui);
            let button = ui.add_sized(
                egui::vec2(picker_width, style::editor_tokens().field.height),
                egui::Button::new(icons::build_icon_label_text(icons::Icon::Plus, "Add")),
            );
            paint_asset_drop_border(ui, &button, &|dragged| {
                listing_guid_for_path(settings_walk.assets, dragged).is_some()
            });
            if let Some(dropped) = dropped_asset_path(&button) {
                chosen_reference = listing_guid_for_path(settings_walk.assets, &dropped).map(Some);
            }
            if button.clicked() {
                settings_walk
                    .inspector_session
                    .reference_picker
                    .open_field_key = Some(reference_field.key.clone());
                settings_walk
                    .inspector_session
                    .reference_picker
                    .search_text
                    .clear();
            }
            button_rect = Some(button.rect);
        },
    );
    if let Some(rect) = button_rect {
        if let Some(reference) =
            draw_settings_reference_dropdown(ui, rect, reference_field, settings_walk)
        {
            chosen_reference = Some(reference);
        }
    }
    if let Some(reference) = chosen_reference {
        let settings_value = reference_value(reference_field, reference);
        settings_commit(
            settings_walk.pending_editor_commands,
            asset_path,
            settings_document,
            &reference_field.key,
            settings_value,
        );
    }
}

/// Turns a dragged list row into a reorder: while a row of this family is over
/// the block, the insertion point is marked, and on release the list is
/// rewritten in one recorded step.
///
/// The drop is read from the drag payload and the pointer, not from a drop
/// target, so a release anywhere over the block counts: on a picker button, in
/// a gap, or on the row that appends. That is what makes dropping between two
/// rows work.
///
/// The arguments are one list's drawn state (`list_family`, `list_entries`,
/// `row_rects`, `list_block_rect`), the settings document a drop commits
/// into, and the walk. Grouping them would add a type that exists only to
/// satisfy the lint.
#[allow(clippy::too_many_arguments)]
pub fn update_list_drag(
    ui: &mut egui::Ui,
    list_family: &str,
    list_entries: &[JsonValue],
    row_rects: &[egui::Rect],
    list_block_rect: egui::Rect,
    asset_path: &str,
    settings_document: &JsonValue,
    settings_walk: &mut SettingsWalk<'_>,
) {
    if !list_block_rect.is_positive() {
        return;
    }
    let Some(dragged_entry) = egui::DragAndDrop::payload::<ListEntryDrag>(ui.ctx())
        .filter(|it| it.list_family == list_family)
    else {
        return;
    };
    let Some(pointer) = ui
        .ctx()
        .pointer_latest_pos()
        .filter(|pointer| list_block_rect.contains(*pointer))
    else {
        return;
    };
    let insert_at_index = insertion_index(row_rects, pointer.y);
    // The dragged row gets an outline of its own, so it stays readable while
    // the line shows where it will go.
    if let Some(source) = row_rects.get(dragged_entry.index) {
        ui.painter().rect_stroke(
            *source,
            2.0,
            egui::Stroke::new(1.0, style::accent()),
            egui::StrokeKind::Inside,
        );
    }
    let line_y = match row_rects.get(insert_at_index) {
        Some(row) => row.top(),
        None => row_rects
            .last()
            .map_or(list_block_rect.bottom(), |row| row.bottom()),
    };
    ui.painter().rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(list_block_rect.left(), line_y - 1.0),
            egui::pos2(list_block_rect.right(), line_y + 1.0),
        ),
        0.0,
        style::accent(),
    );
    if !ui.input(|input| input.pointer.any_released()) {
        return;
    }
    let Some(released_entry) = egui::DragAndDrop::take_payload::<ListEntryDrag>(ui.ctx()) else {
        return;
    };
    let reordered_entries = reordered_entries(list_entries, released_entry.index, insert_at_index);
    if reordered_entries == list_entries {
        return;
    }
    settings_commit(
        settings_walk.pending_editor_commands,
        asset_path,
        settings_document,
        list_family,
        JsonValue::Array(reordered_entries),
    );
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        family = list_family,
        from = released_entry.index,
        to = insert_at_index,
        "settings list reordered"
    );
}

/// Returns the insertion point a pointer at `y` names: the first row whose
/// middle the pointer has not passed, or the end of the list.
pub fn insertion_index(row_rects: &[egui::Rect], y: f32) -> usize {
    row_rects
        .iter()
        .position(|row| y < row.center().y)
        .unwrap_or(row_rects.len())
}

/// Returns the entries with the one at `from_index` moved to the insertion
/// point `to_index`, which is an index in `0..=len`.
///
/// A drop says where the entry goes *between* rows, so a move downwards takes
/// the entry out first and ends one slot earlier than the raw index. An index
/// that does not move the entry leaves the list as it was.
pub fn reordered_entries(
    list_entries: &[JsonValue],
    from_index: usize,
    to_index: usize,
) -> Vec<JsonValue> {
    let mut reordered_entries = list_entries.to_vec();
    if from_index >= reordered_entries.len() {
        return reordered_entries;
    }
    let moved_entry = reordered_entries.remove(from_index);
    let insert_at_index = if to_index > from_index {
        to_index - 1
    } else {
        to_index
    }
    .min(reordered_entries.len());
    reordered_entries.insert(insert_at_index, moved_entry);
    reordered_entries
}

/// Returns the width a list row's picker takes. It is the row's width less
/// its label column, the gap after it, its remove button and the spacing
/// around them, and never less than `editor.metrics.control_min_width`.
///
/// The trailing spacing is egui's own. A row's extent includes the gap its
/// last control leaves, so a row sized without it comes back one gap wider and
/// pushes every row below it out of the panel.
pub fn list_picker_width(ui: &egui::Ui, row_width: f32) -> f32 {
    let inspector_metrics = style::editor_tokens().inspector;
    let row_metrics = style::editor_metrics();
    let spacing = ui.spacing().item_spacing.x;
    (row_width
        - label_column_width(ui)
        - row_metrics.row_label_gap
        - inspector_metrics.list_remove_width
        - 2.0 * spacing)
        .max(row_metrics.control_min_width)
}

/// Remembers a list row's rectangle and logs it once per placement, keyed
/// `asset:family[index]`, so a suite can aim a drag at it.
///
/// The placement is recorded even when logging is off, because the shell's own
/// tests read it. The log line belongs to a scripted run, like every other row
/// rectangle's.
pub fn remember_list_row_rect(
    inspector_session: &mut InspectorSession,
    asset_path: &str,
    list_family: &str,
    index: usize,
    list_row_rect: egui::Rect,
) {
    let placement_key = format!("{asset_path}:{list_family}[{index}]");
    let Some(logged_rect) = log_rect_once(
        &mut inspector_session.settings_row_rects,
        inspector_session.should_log_rects,
        placement_key.clone(),
        list_row_rect,
        true,
    ) else {
        return;
    };
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        row = placement_key.as_str(),
        min_x = logged_rect.min.x,
        min_y = logged_rect.min.y,
        max_x = logged_rect.max.x,
        max_y = logged_rect.max.y,
        "settings list row rect"
    );
}

/// Draws one settings value: a value that fits one row gets the control its
/// kind asks for, and a container folds under a header of its own, with its
/// children one level in. A commit carries the whole patched document.
///
/// A texture slot never arrives here, because the key a reference field owns is
/// left to that field's row. What the rows need travels in [`SettingsWalk`], so
/// the recursion takes one shared value.
#[track_caller]
pub fn draw_asset_settings_row(
    ui: &mut egui::Ui,
    asset_path: &str,
    settings_document: &JsonValue,
    document_value: &JsonValue,
    document_key: String,
    settings_walk: &mut SettingsWalk<'_>,
) {
    let label = settings_row_label(&document_key);
    let (settings_key, current_value) = resolve_settings_value(&document_key, document_value);
    // Step 1: A container with children folds under its own header, open until
    // a person folds it. An entry that has a name is titled by it.
    if !is_single_row_value(current_value) {
        let title = current_value
            .get("name")
            .and_then(JsonValue::as_str)
            .unwrap_or(&label);
        let group_key = format!("{}@{settings_key}", settings_walk.asset_type_name);
        let is_collapsed = settings_walk
            .inspector_session
            .collapsed_type_names
            .contains(&group_key);
        let group_header = section::draw_nested_section_header(
            ui,
            &group_key,
            title,
            false,
            &[],
            is_collapsed,
            0.0,
        );
        if group_header.response.clicked() {
            toggle_settings_section(settings_walk.inspector_session, &group_key);
        }
        if !is_collapsed {
            draw_settings_level(ui, &mut |ui| {
                draw_settings_children(
                    ui,
                    asset_path,
                    settings_document,
                    current_value,
                    &settings_key,
                    settings_walk,
                );
            });
        }
        return;
    }
    if settings_walk.read_only {
        rows::draw_read_only_row(ui, &label, &format_settings_value(current_value));
        return;
    }
    // Step 2: A colour is claimed before the vector row takes its numbers.
    if let Some(channels) = colour_parameter(&settings_key, current_value) {
        draw_colour_parameter_row(
            ui,
            asset_path,
            settings_document,
            &settings_key,
            &label,
            channels,
            settings_walk,
        );
        return;
    }
    let tooltip = settings_row_tooltip(settings_walk.asset_field_decorators, &settings_key);
    if let (JsonValue::Array(elements), true) = (current_value, is_number_vector(current_value)) {
        draw_settings_vector_row(
            ui,
            asset_path,
            settings_document,
            &settings_key,
            &VectorRow {
                label: &label,
                tooltip: Some(tooltip),
                component_count: elements.len(),
                can_link_components: false,
                link_id: egui::Id::new(("pill_editor_shell.settings_vector", &settings_key)),
            },
            elements,
            settings_walk.pending_editor_commands,
        );
        return;
    }
    // Step 3: Draw the leaf with the shared field its value asks for. A
    // declared range turns a number into a slider, and declared choices turn a
    // text into a dropdown.
    let range = settings_row_range(settings_walk.asset_field_decorators, &settings_key);
    let choice_names =
        find_settings_row_choices(settings_walk.asset_field_decorators, &settings_key);
    let mut edited_value = None;
    match current_value {
        JsonValue::Bool(current) => draw_row(ui, &label, Some(tooltip), &mut |ui| {
            let mut is_checked = *current;
            if value_field::draw_bool_field(ui, &mut is_checked).is_some() {
                edited_value = Some(JsonValue::Bool(is_checked));
            }
        }),
        JsonValue::Number(current) => {
            let current_integer = current
                .as_i64()
                .or_else(|| current.as_u64().map(|integer| integer as i64));
            let base_shape = match current_integer {
                Some(_) => value_field::NumberShape::WHOLE,
                None => value_field::NumberShape::FRACTIONAL,
            };
            let shape = match range {
                Some((minimum, maximum)) => base_shape.with_slider(minimum, maximum),
                None => base_shape,
            };
            draw_row(ui, &label, Some(tooltip), &mut |ui| {
                let mut edited_number = current.as_f64().unwrap_or_default();
                if value_field::draw_number_field(ui, &mut edited_number, &shape).is_some() {
                    edited_value = match current_integer {
                        Some(_) => Some(JsonValue::Number((edited_number.round() as i64).into())),
                        None => serde_json::Number::from_f64(edited_number).map(JsonValue::Number),
                    };
                }
            });
        }
        JsonValue::String(current) => draw_row(ui, &label, Some(tooltip), &mut |ui| {
            let mut edited_text = current.clone();
            let field_id = egui::Id::new((
                "pill_editor_shell.asset_setting",
                asset_path,
                settings_key.as_str(),
            ));
            if let Some(choice_names) = choice_names {
                let option_labels: Vec<&str> = choice_names.iter().map(String::as_str).collect();
                let selected_index = option_labels.iter().position(|name| name == current);
                if let Some(picked_index) = value_field::draw_choice_field(
                    ui,
                    field_id,
                    current,
                    &option_labels,
                    selected_index,
                ) {
                    edited_value = Some(JsonValue::String(choice_names[picked_index].clone()));
                }
                return;
            }
            if value_field::draw_text_field(ui, field_id, &mut edited_text, None).is_some() {
                edited_value = Some(JsonValue::String(edited_text));
            }
        }),
        other => {
            rows::draw_read_only_row(ui, &label, &format_settings_value(other));
        }
    }
    // Step 4: Commit a value that moved. A drag's release reports the value it
    // already wrote, which would only add an empty undo step.
    if let Some(edited_value) = edited_value.filter(|edited_value| edited_value != current_value) {
        settings_commit(
            settings_walk.pending_editor_commands,
            asset_path,
            settings_document,
            &settings_key,
            edited_value,
        );
    }
}

/// Returns the channel values of a colour parameter, when `settings_key` names
/// one.
///
/// A colour parameter is a `Color` leaf holding three or four numbers, such as
/// the material document's `parameters.<slot>.Color`. Every other key and
/// every other value shape answers `None`.
pub fn colour_parameter(settings_key: &str, current_value: &JsonValue) -> Option<Vec<f32>> {
    let leaf = settings_key.rsplit('.').next().unwrap_or(settings_key);
    if !leaf.eq_ignore_ascii_case("Color") {
        return None;
    }
    let JsonValue::Array(elements) = current_value else {
        return None;
    };
    if !(3..=4).contains(&elements.len()) {
        return None;
    }
    elements
        .iter()
        .map(|element| element.as_f64().map(|number| number as f32))
        .collect()
}

/// Draws one colour parameter with [`draw_inspector_color_field`]: a swatch whose popup
/// holds the picker, beside the colour's hex code.
///
/// A commit writes the whole array back, as one recorded settings step.
/// The walk's `overlay_regions` receive the picker popup's rectangle.
pub fn draw_colour_parameter_row(
    ui: &mut egui::Ui,
    asset_path: &str,
    settings_document: &JsonValue,
    settings_key: &str,
    label: &str,
    colour_channels: Vec<f32>,
    settings_walk: &mut SettingsWalk<'_>,
) {
    let mut edited_channels = [1.0f32; 4];
    for (channel, value) in edited_channels.iter_mut().zip(&colour_channels) {
        *channel = *value;
    }
    let field_id = egui::Id::new((
        "pill_editor_shell.colour_parameter",
        asset_path,
        settings_key,
    ));
    let mut picked_channels = None;
    draw_row(ui, label, Some(settings_key), &mut |ui| {
        if draw_inspector_color_field(
            ui,
            field_id,
            &mut edited_channels,
            colour_channels.len(),
            settings_walk.overlay_regions,
        ) {
            picked_channels = Some(edited_channels);
        }
    });
    if let Some(edited) = picked_channels {
        let channel_numbers: Option<Vec<JsonValue>> = colour_channels
            .iter()
            .enumerate()
            .map(|(index, _)| {
                serde_json::Number::from_f64(edited[index] as f64).map(JsonValue::Number)
            })
            .collect();
        if let Some(channel_numbers) = channel_numbers {
            settings_commit(
                settings_walk.pending_editor_commands,
                asset_path,
                settings_document,
                settings_key,
                JsonValue::Array(channel_numbers),
            );
        }
    }
}

/// Draws a settings array of numbers as a vector row, one field per element.
///
/// An edit writes only the element it changed, as one recorded settings step.
/// `elements` are the numbers the document holds at `settings_key`.
pub fn draw_settings_vector_row(
    ui: &mut egui::Ui,
    asset_path: &str,
    settings_document: &JsonValue,
    settings_key: &str,
    vector_row: &VectorRow<'_>,
    elements: &[JsonValue],
    pending_editor_commands: &mut PendingEditorCommands,
) {
    draw_vector_row(ui, vector_row, &mut |ui, element_index| {
        let element_value = &elements[element_index];
        let field_value = match element_value.as_i64() {
            Some(integer) => FieldValue::I64(integer),
            None => FieldValue::F64(element_value.as_f64().unwrap_or_default()),
        };
        let Some(edited) = draw_fixed_width_field(ui, &field_value, None, Some(element_index))
        else {
            return;
        };
        let edited_element = match edited.field_value {
            FieldValue::I64(integer) => Some(JsonValue::from(integer)),
            FieldValue::F64(number) => serde_json::Number::from_f64(number).map(JsonValue::Number),
            _ => None,
        };
        // A drag's release reports the value it already wrote.
        if let Some(edited_element) = edited_element.filter(|edited| edited != element_value) {
            settings_commit(
                pending_editor_commands,
                asset_path,
                settings_document,
                &format!("{settings_key}[{element_index}]"),
                edited_element,
            );
        }
    });
}

/// Returns the path an asset from the Assets tab releases onto `response`,
/// when one is being dragged.
///
/// The type is checked first because egui's release helper *takes* the payload
/// it finds. Without the check, a picker the pointer happens to be over would
/// also consume a drag of another kind, such as a list row moving to a new
/// index.
pub fn dropped_asset_path(response: &egui::Response) -> Option<String> {
    if !egui::DragAndDrop::has_payload_of_type::<String>(&response.ctx) {
        return None;
    }
    response
        .dnd_release_payload::<String>()
        .map(|path| (*path).clone())
}

/// Returns the guid a settings reference holds, in either spelling.
///
/// That is the value itself when the document writes a bare guid, or the
/// `guid` field of the object form.
pub fn reference_guid(written_reference: &JsonValue) -> Option<String> {
    match written_reference {
        JsonValue::String(guid) => Some(guid.clone()),
        JsonValue::Object(entries) => entries
            .get("guid")
            .and_then(|guid| guid.as_str())
            .map(str::to_owned),
        _ => None,
    }
}

/// Returns the list family a reference field's key belongs to.
///
/// `passes[3]` is an entry of `passes`. A key without brackets is a plain
/// field, not a list entry, so it answers `None`.
pub fn reference_family(reference_field: &AssetReferenceField) -> Option<&str> {
    reference_field
        .key
        .split_once('[')
        .map(|(family, _)| family)
}

/// Returns the group a reference field's key belongs to.
///
/// `textures.normal` belongs to `textures`. A key with no dot, or a list
/// entry's key, belongs to no group.
pub fn find_reference_group(reference_field: &AssetReferenceField) -> Option<&str> {
    if reference_family(reference_field).is_some() {
        return None;
    }
    reference_field
        .key
        .split_once('.')
        .map(|(group_key, _)| group_key)
}

/// Returns the text a reference row shows for its field.
///
/// That is the label the executable resolved: a listing path, or the name the
/// store loaded the asset under when it has no file. Without a label, the
/// first eight characters of the guid are shown with an ellipsis, and a
/// reference with no guid at all shows `(none)`.
pub fn reference_text(reference_field: &AssetReferenceField) -> String {
    match (
        reference_field.label.as_deref(),
        reference_field.guid.as_deref(),
    ) {
        (Some(label), _) => label.to_owned(),
        (None, Some(guid)) => format!("{}...", guid.chars().take(8).collect::<String>()),
        (None, None) => "(none)".to_string(),
    }
}

/// Returns the listing path of the asset a reference names, when the listing
/// holds it: the row a picker marks as the current choice.
pub fn reference_path<'a>(
    reference_field: &AssetReferenceField,
    assets: &'a [AssetListing],
) -> Option<&'a str> {
    let guid = reference_field.guid.as_deref()?;
    assets
        .iter()
        .find(|row| row.guid.as_deref() == Some(guid))
        .map(|row| row.path.as_str())
}

/// Draws one reference field: the referenced asset's path, or its guid when
/// the listing does not hold it, then the focus button, the clear button, a
/// drop target and a picker over the rows of the type the field accepts.
///
/// Every choice writes the chosen asset's guid in the shape the document
/// already uses: the object form for a nested reference, the bare string for a
/// texture slot. A field the document does not hold yet writes the object
/// form. The same row serves a material's shader and its declared slots,
/// because what differs between them is data. A list entry draws through
/// [`draw_reference_list_entry_row`], which opens the same dropdown.
pub fn draw_reference_row(
    ui: &mut egui::Ui,
    asset_path: &str,
    settings_document: &JsonValue,
    reference_field: &AssetReferenceField,
    settings_walk: &mut SettingsWalk<'_>,
) {
    let settings_key = reference_field.key.as_str();
    let label = settings_row_label(settings_key);
    let text = reference_text(reference_field);
    if settings_walk.read_only {
        rows::draw_read_only_row(ui, &label, &text);
        return;
    }
    let type_icon = assets_tiles::asset_type_icon(
        settings_walk.icons_declared,
        &reference_field.target_type_name,
    );
    let mut chosen_reference: Option<Option<String>> = None;
    draw_row(ui, &label, Some(settings_key), &mut |ui| {
        let assets = settings_walk.assets;
        let candidates = if settings_walk
            .inspector_session
            .reference_picker
            .open_field_key
            .as_deref()
            == Some(settings_key)
        {
            collect_settings_reference_candidates(settings_walk, reference_field)
        } else {
            Vec::new()
        };
        let reference_field_outcome = reference_field::draw_reference_field(
            ui,
            reference_field::ReferenceField {
                field_id: build_settings_reference_field_id(settings_key),
                field_key: settings_key,
                displayed_value: reference_field::ReferenceValue {
                    text: &text,
                    icon: type_icon,
                    is_muted: false,
                    is_set: reference_field.guid.is_some(),
                    is_clearable: true,
                    focus_key: reference_path(reference_field, assets)
                        .and_then(|path| inspector::find_listing_key_for_path(assets, path)),
                },
                focus_icon: icons::Icon::FileMagnifyingGlass,
                search_hint: "Search assets",
                has_none_row: reference_family(reference_field).is_none(),
                candidates: &candidates,
                side_button: None,
                drop_handler: Some(&mut |ui, response| {
                    paint_asset_drop_border(ui, response, &|dragged| {
                        listing_guid_for_path(assets, dragged).is_some()
                    });
                    dropped_asset_path(response)
                        .and_then(|dropped| listing_guid_for_path(assets, &dropped))
                }),
            },
            &mut settings_walk.inspector_session.reference_picker,
            settings_walk.overlay_regions,
        );
        if reference_field_outcome.field_response.clicked() {
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                slot = settings_key,
                target = reference_field.target_type_name.as_str(),
                "settings reference picker"
            );
        }
        match reference_field_outcome.action {
            Some(reference_field::ReferenceAction::Pick(guid)) => {
                chosen_reference = Some(Some(guid))
            }
            Some(reference_field::ReferenceAction::Clear) => chosen_reference = Some(None),
            Some(reference_field::ReferenceAction::Focus(focus)) => {
                settings_walk.pending_editor_commands.focus_asset(focus)
            }
            None => {}
        }
    });

    if let Some(reference) = chosen_reference {
        let settings_value = reference_value(reference_field, reference);
        settings_commit(
            settings_walk.pending_editor_commands,
            asset_path,
            settings_document,
            settings_key,
            settings_value,
        );
    }
}

/// Returns the id the reference field of the settings key `settings_key`
/// draws its buttons and its dropdown under.
pub fn build_settings_reference_field_id(settings_key: &str) -> egui::Id {
    egui::Id::new(("pill_editor_shell.settings_reference", settings_key))
}

/// Returns the rows a settings reference's dropdown offers. First come every
/// asset of the field's target type that the listing holds, then the store's
/// own assets built in code. Each row says whether it is the field's current
/// value.
///
/// Only a listing row that carries a guid can be picked; a row that cannot is
/// offered dimmed, explaining itself on hover.
pub fn collect_settings_reference_candidates(
    settings_walk: &SettingsWalk<'_>,
    reference_field: &AssetReferenceField,
) -> Vec<reference_field::ReferenceCandidate<String>> {
    let current_path = reference_path(reference_field, settings_walk.assets);
    let (listing_rows, built_assets) = inspector::list_asset_picker_candidates(
        settings_walk.assets,
        settings_walk.engine_assets,
        Some(&reference_field.target_type_name),
    );
    let mut candidates = Vec::with_capacity(listing_rows.len() + built_assets.len());
    for listing in listing_rows {
        let from_module = !listing.root.is_empty();
        let pickable = listing.guid.is_some();
        let note = if pickable {
            from_module.then(|| format!("Shipped with the {} module", listing.root))
        } else {
            Some("Shipped with the engine, so its settings are read-only".to_string())
        };
        candidates.push(reference_field::ReferenceCandidate {
            picked_value: listing.guid.clone().unwrap_or_default(),
            name: listing.path.clone(),
            icon: assets_tiles::asset_type_icon(settings_walk.icons_declared, listing.kind.text()),
            group_name: from_module.then_some(reference_field::ENGINE_GROUP),
            focus_key: Some(listing.key().to_string()),
            is_current: current_path == Some(listing.path.as_str()),
            is_pickable: pickable,
            note,
        });
    }
    for built_asset in built_assets {
        candidates.push(reference_field::ReferenceCandidate {
            picked_value: built_asset
                .guid
                .clone()
                .unwrap_or_else(|| built_asset.name.clone()),
            name: built_asset.name.clone(),
            icon: assets_tiles::asset_type_icon(
                settings_walk.icons_declared,
                &built_asset.type_name,
            ),
            group_name: Some(reference_field::ENGINE_GROUP),
            focus_key: None,
            is_current: reference_field.guid.as_deref() == built_asset.guid.as_deref(),
            is_pickable: true,
            note: None,
        });
    }
    candidates
}

/// Draws `reference_field`'s reference dropdown at `dropdown_rect` while the
/// picker is open for its key, and answers the reference the person picked.
///
/// The candidates are collected only while the dropdown is open, so a closed
/// picker does no work for a row that draws every frame.
pub fn draw_settings_reference_dropdown(
    ui: &mut egui::Ui,
    dropdown_rect: egui::Rect,
    reference_field: &AssetReferenceField,
    settings_walk: &mut SettingsWalk<'_>,
) -> Option<Option<String>> {
    let settings_key = reference_field.key.as_str();
    if settings_walk
        .inspector_session
        .reference_picker
        .open_field_key
        .as_deref()
        != Some(settings_key)
    {
        return None;
    }
    let candidates = collect_settings_reference_candidates(settings_walk, reference_field);
    let dropdown_action = reference_field::draw_reference_dropdown(
        ui,
        reference_field::ReferenceDropdown {
            field_id: build_settings_reference_field_id(settings_key),
            field_key: settings_key,
            search_hint: "Search assets",
            has_none_row: false,
            is_set: reference_field.guid.is_some(),
            focus_icon: icons::Icon::FileMagnifyingGlass,
            candidates: &candidates,
        },
        dropdown_rect,
        &mut settings_walk.inspector_session.reference_picker,
        settings_walk.overlay_regions,
    );
    match dropdown_action {
        Some(reference_field::ReferenceAction::Pick(guid)) => Some(Some(guid)),
        Some(reference_field::ReferenceAction::Clear) => Some(None),
        Some(reference_field::ReferenceAction::Focus(focus)) => {
            settings_walk.pending_editor_commands.focus_asset(focus);
            None
        }
        None => None,
    }
}

/// Returns the settings value a chosen reference writes at `reference_field`.
///
/// A nested reference writes the object form the document uses, a texture
/// slot writes the bare guid string, and clearing writes null.
pub fn reference_value(
    reference_field: &AssetReferenceField,
    chosen_guid: Option<String>,
) -> JsonValue {
    match chosen_guid {
        Some(guid) if reference_field.nested => serde_json::json!({ "guid": guid }),
        Some(guid) => JsonValue::String(guid),
        None => JsonValue::Null,
    }
}

/// Returns the guid of the listing row a path names.
///
/// The path is a listing row's key, so a module row is found the same way a
/// project row is. A path the listing does not hold, or a row without a guid,
/// answers `None`.
pub fn listing_guid_for_path(assets: &[AssetListing], listing_path: &str) -> Option<String> {
    assets
        .iter()
        .find(|row| row.key() == listing_path)
        .and_then(|row| row.guid.clone())
}

/// Queues the recorded edit that puts `settings_value` at `settings_key` in the
/// settings, and carries the whole patched document in the command.
///
/// A key that does not parse queues nothing and stays silent. When the patch
/// fails because the document cannot take the value, nothing is queued and a
/// warning carries the key and the error message.
pub fn settings_commit(
    pending_editor_commands: &mut PendingEditorCommands,
    asset_path: &str,
    settings_document: &JsonValue,
    settings_key: &str,
    settings_value: JsonValue,
) {
    let Ok(settings_key_path) = inspector::parse_settings_key_path(settings_key) else {
        return;
    };
    let mut document = settings_document.clone();
    // The inserting rule: a slot or a reference the type declares but the file
    // does not hold yet is created by its first write, which is exactly the
    // unbound-texture case.
    if let Err(message) =
        inspector::patch_or_insert_settings_leaf(&mut document, &settings_key_path, settings_value)
    {
        pill_core::warn!(
            target: telemetry_target::EDITOR,
            key = settings_key,
            error = message.as_str(),
            "asset settings edit refused"
        );
        return;
    }
    let (command, label) = inspector::build_asset_settings_edit(asset_path, document, settings_key);
    pending_editor_commands.push_recorded(
        vec![command],
        label,
        Some(inspector::build_asset_settings_coalesce_key(
            asset_path,
            settings_key,
        )),
    );
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;

    fn listing_row(path: &str, kind: &str, guid: Option<&str>) -> AssetListing {
        AssetListing {
            root: String::new(),
            path: path.to_string(),
            read_only: false,
            kind: AssetKind::parse(kind),
            standalone: true,
            has_meta: guid.is_some(),
            guid: guid.map(str::to_owned),
        }
    }

    /// A reference reads both spellings a document may use: the object form
    /// this build writes, and a bare guid.
    #[test]
    fn a_reference_reads_both_spellings() {
        assert_eq!(
            reference_guid(&serde_json::json!({ "guid": "abc" })).as_deref(),
            Some("abc")
        );
        assert_eq!(
            reference_guid(&serde_json::json!("abc")).as_deref(),
            Some("abc")
        );
        assert_eq!(reference_guid(&serde_json::Value::Null), None);
    }

    /// A picker offers the rows of the type its field accepts, and nothing
    /// else. The same filter serves a shader reference, a texture slot and a
    /// pass entry.
    #[test]
    fn a_reference_lists_the_type_its_field_accepts() {
        let assets = vec![
            listing_row(
                "materials/a.material",
                "pill_rendering::Material",
                Some("m"),
            ),
            listing_row("shaders/pbr.hlsl", "pill_rendering::Shader", Some("s")),
            listing_row("textures/rock.png", "pill_rendering::Texture", Some("t")),
            listing_row(
                "passes/opaque.render_pass",
                "pill_rendering::RenderPass",
                Some("p"),
            ),
        ];
        let listing_paths_for_target = |target: &str| -> Vec<String> {
            let (listing_rows, _) =
                inspector::list_asset_picker_candidates(&assets, &[], Some(target));
            listing_rows.iter().map(|row| row.path.clone()).collect()
        };
        assert_eq!(
            listing_paths_for_target("pill_rendering::Shader"),
            vec!["shaders/pbr.hlsl"]
        );
        assert_eq!(
            listing_paths_for_target("Texture"),
            vec!["textures/rock.png"]
        );
        assert_eq!(
            listing_paths_for_target("RenderPass"),
            vec!["passes/opaque.render_pass"]
        );
    }

    /// A drop resolves through the listing key to the row's guid. A row with
    /// no guid is not pickable, and a key the listing does not hold resolves
    /// to nothing.
    #[test]
    fn a_drop_resolves_to_the_listed_rows_guid() {
        let assets = vec![
            listing_row("textures/rock.png", "pill_rendering::Texture", Some("rock")),
            listing_row("textures/raw.png", "pill_rendering::Texture", None),
        ];
        assert_eq!(
            listing_guid_for_path(&assets, "textures/rock.png"),
            Some("rock".to_string())
        );
        assert_eq!(listing_guid_for_path(&assets, "textures/raw.png"), None);
        assert_eq!(listing_guid_for_path(&assets, "textures/missing.png"), None);
    }

    /// A drop between rows moves the entry there. A move downwards ends one
    /// slot earlier than the raw insertion index, a move upwards ends on it,
    /// and dropping an entry on either half of itself changes nothing.
    #[test]
    fn a_drop_moves_the_entry_to_the_insertion_point() {
        let list_entries = vec![
            serde_json::json!("a"),
            serde_json::json!("b"),
            serde_json::json!("c"),
        ];
        let reordered_entry_names = |from_index: usize, to_index: usize| -> Vec<String> {
            reordered_entries(&list_entries, from_index, to_index)
                .into_iter()
                .map(|entry| entry.as_str().unwrap_or_default().to_owned())
                .collect()
        };
        assert_eq!(reordered_entry_names(0, 0), vec!["a", "b", "c"]);
        assert_eq!(reordered_entry_names(0, 1), vec!["a", "b", "c"]);
        assert_eq!(reordered_entry_names(0, 2), vec!["b", "a", "c"]);
        assert_eq!(reordered_entry_names(0, 3), vec!["b", "c", "a"]);
        assert_eq!(reordered_entry_names(2, 0), vec!["c", "a", "b"]);
        assert_eq!(reordered_entry_names(1, 1), vec!["a", "b", "c"]);
        assert_eq!(reordered_entry_names(1, 2), vec!["a", "b", "c"]);
        assert_eq!(reordered_entry_names(1, 3), vec!["a", "c", "b"]);
        // A drag that began on an entry the list no longer holds leaves it.
        assert_eq!(reordered_entry_names(7, 0), vec!["a", "b", "c"]);
    }

    /// The insertion point is the first row whose middle the pointer has not
    /// passed. Above every row's middle is the list's head, and below every
    /// one is its end.
    #[test]
    fn the_insertion_point_follows_the_pointer() {
        let row_rects: Vec<egui::Rect> = (0..3)
            .map(|index| {
                egui::Rect::from_min_size(
                    egui::pos2(0.0, index as f32 * 20.0),
                    egui::vec2(80.0, 18.0),
                )
            })
            .collect();
        assert_eq!(insertion_index(&row_rects, 0.0), 0);
        assert_eq!(insertion_index(&row_rects, 8.0), 0);
        assert_eq!(insertion_index(&row_rects, 9.0), 1);
        assert_eq!(insertion_index(&row_rects, 29.0), 2);
        assert_eq!(insertion_index(&row_rects, 49.0), 3);
        assert_eq!(insertion_index(&[], 10.0), 0);
    }

    /// A settings row is named by its leaf, because the section above it
    /// names the rest of the path and a truncated `parameters...` names nothing.
    #[test]
    fn a_settings_row_is_named_by_its_leaf() {
        assert_eq!(settings_row_label("shader"), "shader");
        assert_eq!(settings_row_label("textures.base_color"), "base_color");
        assert_eq!(settings_row_label("parameters.pbr_base.Color"), "Color");
        // The section above an array element already names the array.
        assert_eq!(settings_row_label("passes[2]"), "element 2");
    }

    /// An enum variant's one-key object is read through to its value, and a
    /// settings group with one field is not.
    #[test]
    fn a_variants_value_is_drawn_as_one_row() {
        let scalar_parameter = serde_json::json!({ "Scalar": 0.3 });
        let (settings_key, settings_value) =
            resolve_settings_value("parameters.pbr_roughness", &scalar_parameter);
        assert_eq!(settings_key, "parameters.pbr_roughness.Scalar");
        assert_eq!(settings_value, &serde_json::json!(0.3));

        let one_field_group = serde_json::json!({ "filter": "linear" });
        assert_eq!(
            resolve_settings_value("sampling", &one_field_group),
            ("sampling".to_owned(), &one_field_group)
        );
    }

    /// A row offers the names its type declared, and only that row does.
    #[test]
    fn a_settings_row_offers_the_choices_its_type_declared() {
        let choice_names = vec!["Color".to_owned(), "Normal".to_owned()];
        let asset_field_decorators = [AssetFieldDecorator {
            key: "texture_type".to_owned(),
            decorator: FieldDecorator::Choices(choice_names.clone()),
        }];
        assert_eq!(
            find_settings_row_choices(&asset_field_decorators, "texture_type"),
            Some(choice_names.as_slice())
        );
        assert_eq!(
            find_settings_row_choices(&asset_field_decorators, "placement"),
            None
        );
    }

    /// A list row draws the field the snapshot expanded for its key. An entry
    /// the snapshot does not name still reads from the document itself.
    #[test]
    fn a_list_entry_reads_its_own_field() {
        let reference_fields = vec![AssetReferenceField {
            key: "passes[0]".to_string(),
            target_type_name: "pill_rendering::RenderPass".to_string(),
            guid: Some("first".to_string()),
            nested: true,
            label: None,
        }];
        let expanded_field = list_entry_field(
            &reference_fields,
            "passes",
            0,
            &JsonValue::Null,
            "RenderPass",
        );
        assert_eq!(expanded_field.key, "passes[0]");
        assert_eq!(expanded_field.guid.as_deref(), Some("first"));
        let parsed_field = list_entry_field(
            &reference_fields,
            "passes",
            1,
            &serde_json::json!({ "guid": "second" }),
            "RenderPass",
        );
        assert_eq!(parsed_field.key, "passes[1]");
        assert_eq!(parsed_field.guid.as_deref(), Some("second"));
        assert!(parsed_field.nested);
    }

    /// A row's hover text is the tooltip its type declared, and the whole key when
    /// the type declared none.
    #[test]
    fn a_settings_row_shows_the_tooltip_its_type_declared() {
        let asset_field_decorators = [
            AssetFieldDecorator {
                key: "ambient_sinks".to_owned(),
                decorator: FieldDecorator::Tooltip("Voices for sounds in this scene.".to_owned()),
            },
            AssetFieldDecorator {
                key: "ear_separation".to_owned(),
                decorator: FieldDecorator::Range {
                    min: 0.1,
                    max: 10.0,
                },
            },
        ];

        assert_eq!(
            inspector_settings::settings_row_tooltip(&asset_field_decorators, "ambient_sinks"),
            "Voices for sounds in this scene."
        );
        assert_eq!(
            inspector_settings::settings_row_tooltip(&asset_field_decorators, "gain"),
            "gain",
            "an undeclared row keeps its key as the hover text"
        );
    }

    /// A row reports the range its type declared, and a row with no range reports
    /// none.
    #[test]
    fn a_settings_row_reports_the_range_its_type_declared() {
        let asset_field_decorators = [AssetFieldDecorator {
            key: "ear_separation".to_owned(),
            decorator: FieldDecorator::Range {
                min: 0.1,
                max: 10.0,
            },
        }];

        assert_eq!(
            inspector_settings::settings_row_range(&asset_field_decorators, "ear_separation"),
            Some((0.1, 10.0))
        );
        assert_eq!(
            inspector_settings::settings_row_range(&asset_field_decorators, "gain"),
            None,
            "a row without a range keeps its drag value"
        );
    }

    /// Dragging a list row reorders the list.
    ///
    /// The drop rewrites the whole array in one recorded step, so undo takes back
    /// the reorder and not the file. A release on a row's picker button must count
    /// as a drop on the list instead of being taken by the picker.
    #[test]
    fn a_dragged_row_reorders_the_list() {
        const PASS_TYPE: &str = "pill_rendering::RenderPass";
        const ASSET_PATH: &str = "pipelines/main.pipeline";

        #[cfg(test)]
        fn draw_settings_reference_rows(
            egui_context: &egui::Context,
            events: Vec<egui::Event>,
            settings_document: &serde_json::Value,
            reference_fields: &[AssetReferenceField],
            pending_editor_commands: &mut PendingEditorCommands,
            inspector_session: &mut InspectorSession,
            overlay_regions: &mut Vec<ShellRect>,
        ) {
            let declared_icon_registry = editor_icons::IconRegistry::default();
            run_pass_with(egui_context, events, &mut |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.allocate_ui(egui::vec2(420.0, 300.0), |ui| {
                        inspector_settings::draw_reference_list_rows(
                            ui,
                            ASSET_PATH,
                            settings_document,
                            reference_fields,
                            &mut SettingsWalk {
                                asset_type_name: "tests::Pipeline",
                                assets: &[],
                                engine_assets: &[],
                                icons_declared: &declared_icon_registry,
                                pending_editor_commands,
                                inspector_session,
                                overlay_regions,
                                asset_field_decorators: &[],
                                read_only: false,
                            },
                        );
                    });
                });
            });
        }

        let settings_document = serde_json::json!({
            "passes": [{ "guid": "a" }, { "guid": "b" }, { "guid": "c" }]
        });
        let reference_fields: Vec<AssetReferenceField> = ["a", "b", "c"]
            .iter()
            .enumerate()
            .map(|(index, guid)| AssetReferenceField {
                key: format!("passes[{index}]"),
                target_type_name: PASS_TYPE.to_string(),
                guid: Some((*guid).to_string()),
                nested: true,
                label: None,
            })
            .collect();
        let mut pending_editor_commands = PendingEditorCommands::default();
        let mut inspector_session = InspectorSession::default();
        let mut overlay_regions: Vec<ShellRect> = Vec::new();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);

        // One idle pass lays the rows out and records their rectangles.
        draw_settings_reference_rows(
            &egui_context,
            Vec::new(),
            &settings_document,
            &reference_fields,
            &mut pending_editor_commands,
            &mut inspector_session,
            &mut overlay_regions,
        );
        let row_rects: Vec<egui::Rect> = (0..3)
            .map(|index| {
                let settings_key = format!("{ASSET_PATH}:passes[{index}]");
                inspector_session
                    .settings_row_rects
                    .get(&settings_key)
                    .expect("the row drew")
            })
            .collect();

        // Press on the first row's picker, move to the bottom edge of the third
        // row, then release, one frame each: the three frames and event shapes of
        // a scripted drag.
        let drag_start_position = egui::pos2(row_rects[0].right() - 40.0, row_rects[0].center().y);
        let drag_end_position =
            egui::pos2(row_rects[2].right() - 40.0, row_rects[2].bottom() - 1.0);
        let press = egui::Event::PointerButton {
            pos: drag_start_position,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        };
        let release = egui::Event::PointerButton {
            pos: drag_end_position,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        };
        for events in [
            vec![egui::Event::PointerMoved(drag_start_position), press],
            vec![egui::Event::PointerMoved(drag_end_position)],
            vec![release],
        ] {
            draw_settings_reference_rows(
                &egui_context,
                events,
                &settings_document,
                &reference_fields,
                &mut pending_editor_commands,
                &mut inspector_session,
                &mut overlay_regions,
            );
        }

        assert_eq!(
            pending_editor_commands.batches.len(),
            1,
            "the drop queued one recorded edit"
        );
        let EditorCommand::SetAssetSettings { path, settings } =
            &pending_editor_commands.batches[0].commands[0]
        else {
            panic!(
                "the drop writes the settings document: {:?}",
                pending_editor_commands.batches[0].commands
            );
        };
        assert_eq!(path, ASSET_PATH);
        let reordered_pass_guids: Vec<&str> = settings["passes"]
            .as_array()
            .expect("the list stays an array")
            .iter()
            .map(|entry| entry["guid"].as_str().unwrap_or_default())
            .collect();
        assert_eq!(
            reordered_pass_guids,
            vec!["b", "c", "a"],
            "the first row moved to the end"
        );
    }

    /// A list entry's key (`passes[2]`) names the list family it belongs to, and a
    /// plain key names no family.
    ///
    /// The settings walk uses the family to skip a list's raw array, so its guids
    /// are never drawn as JSON rows.
    #[test]
    fn a_reference_keys_family_is_what_a_list_row_belongs_to() {
        let list_key_field = AssetReferenceField {
            key: "passes[2]".to_string(),
            target_type_name: "demo::RenderPass".to_string(),
            guid: None,
            nested: true,
            label: None,
        };
        assert_eq!(
            inspector_settings::reference_family(&list_key_field),
            Some("passes")
        );
        let plain_key_field = AssetReferenceField {
            key: "shader".to_string(),
            ..list_key_field
        };
        assert_eq!(inspector_settings::reference_family(&plain_key_field), None);
    }
}
