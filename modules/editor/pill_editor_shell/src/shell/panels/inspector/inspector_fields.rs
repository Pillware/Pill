//! The Inspector's field rows: one row of a component section, with the
//! decorators and separators that row draws.
//!
//! # Responsibilities
//!
//! - `draw_inspector_field_row`: draws one row the Inspector's row model
//!   produced: a `[Header]` or `[Space]` separator, one field with the widget
//!   its `[Tooltip]`, `[Range]` or `[Min]` asked for, a vector row, a colour
//!   row, or a value shown read-only.
//! - `draw_inspector_asset_row` and `draw_inspector_entity_row`: a reference
//!   row. It names the target it points at and offers a picker, a clear button
//!   and a drop target for an asset or entity dragged out of another tab.
//!   `AssetRowInput` and `EntityRowInput` carry what those rows draw from.
//! - `queue_field_edit` and `queue_element_edit`: the one recorded step a row's
//!   edit becomes, for every selected entity that carries the component.
//! - `draw_vector_row`: the label, the lock button of a row whose components
//!   can be linked, and one field per component. `queue_vector_edit` queues
//!   the edit of one component, or of all of them while they are linked.
//! - `draw_inspector_row` and `is_scalar_field`: the shared label/control row,
//!   and whether a value has a widget of its own.
//! - `field_widget_name` and the row's `LoggedRowLines` memory: the once-per-row log
//!   line the suites assert on.
//! - `remember_asset_row_text`, `remember_asset_row_rect` and their entity
//!   twins: a row's current text (logged when it changes) and its rectangle
//!   (logged once per placement), which the editor suite waits on.
//!
//! The two globs below spell the whole path, so a patch crate resolves them
//! too.

// Current crate
use pill_editor_core::hooks::FieldEditPhase;
use pill_editor_core::vector_link::{is_row_held, VectorLink};
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

// =============================================================================
// Types
// =============================================================================

/// What one asset reference row draws from: the field, its component, the
/// selection it writes to, and the assets the picker offers.
pub struct AssetRowInput<'a> {
    /// The primary entity the row describes.
    pub primary_entity: Entity,
    /// The icons the loaded editor modules declared, so the row's asset type
    /// draws the same icon its tile draws.
    pub icons_declared: &'a editor_icons::IconRegistry,
    /// The component section the row belongs to.
    pub component: &'a ComponentView,
    /// The field's position in the component's field list.
    pub field_index: usize,
    /// The field's registered name.
    pub field_name: &'a str,
    /// The registered asset type the field references, when recorded.
    pub asset_type: Option<&'a str>,
    /// The field's `[Tooltip]`, if it declared one.
    pub tooltip: Option<&'a str>,
    /// Every entity the edit reaches (the primary first).
    pub target_entities: &'a [Entity],
    /// The selected entities' details, for the mixed-value marker.
    pub entity_details: &'a [EntityDetail],
    /// The project's assets, as the Assets tab lists them.
    pub asset_listings: &'a [AssetListing],
    /// The store's own assets that no file backs. The picker offers them
    /// beside the listing's rows and badges them as the engine's.
    pub engine_assets: &'a [EngineAsset],
}

/// What one entity reference row draws from: the field, its component, the
/// selection it writes to, and the scene's entities the picker offers.
pub struct EntityRowInput<'a> {
    /// The primary entity the row describes.
    pub primary_entity: Entity,
    /// The component section the row belongs to.
    pub component: &'a ComponentView,
    /// The field's position in the component's field list.
    pub field_index: usize,
    /// The field's registered name.
    pub field_name: &'a str,
    /// The field's `[Tooltip]`, if it declared one.
    pub tooltip: Option<&'a str>,
    /// Every entity the edit reaches (the primary first).
    pub target_entities: &'a [Entity],
    /// The selected entities' details, for the mixed-value marker.
    pub entity_details: &'a [EntityDetail],
    /// The scene's entities, as the Entities tab lists them.
    pub scene_entities: &'a [EntityListEntry],
}

/// What one vector row shows, and whether its components can be linked.
#[derive(Clone, Copy, Debug)]
pub struct VectorRow<'a> {
    /// The row's label.
    pub label: &'a str,
    /// The field's `[Tooltip]`, if it declared one.
    pub tooltip: Option<&'a str>,
    /// How many components the row draws.
    pub component_count: usize,
    /// Whether the row draws the lock button beside its label. While the lock
    /// is closed, an edit of one component changes the others too. When this
    /// is `false` the row has no such button and a kept link is ignored.
    pub can_link_components: bool,
    /// The id the row's link state is kept under.
    pub link_id: egui::Id,
}

/// Where the edits of one vector row go.
pub struct VectorEditTarget<'a> {
    /// Every entity the edit reaches (the primary first).
    pub target_entities: &'a [Entity],
    /// The primary entity the row describes.
    pub primary_entity: Entity,
    /// The component section the row belongs to.
    pub component: &'a ComponentView,
    /// The row's components, in the order it draws them.
    pub leaves: &'a [inspector::RowLeaf],
}

// =============================================================================
// Free Functions
// =============================================================================

/// Logs one drawn Inspector row's line, once per row.
///
/// The row's own memory decides whether the line has already been logged: its
/// place in the session's cached model already identifies it, so nothing has
/// to be keyed or allocated. It is a macro rather than a function because the
/// log fields are typed, and a `pixels` number and a `text` string must reach
/// the log as themselves.
macro_rules! log_row_once {
    ($logged:expr, $flag:expr, $type_name:expr, $kind:literal, $($field:tt)*) => {
        if !$logged.has($flag) {
            $logged.mark($flag);
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                component = $type_name,
                $($field)*
                "inspector row kind={}",
                $kind
            );
        }
    };
}

// The parameters are the borrows one row draws from. A struct grouping them
// would have to be built again for every row of every component.
#[allow(clippy::too_many_arguments)]
/// Draws one row of a component section.
///
/// The row comes from the Inspector's row model: a separator line or gap, one
/// field with its widget, a vector row (side-by-side fields with axis labels
/// in the gizmo's colours), a colour row, an asset or entity reference row, or
/// a value shown read-only.
#[track_caller]
pub fn draw_inspector_field_row(
    ui: &mut egui::Ui,
    icons_declared: &editor_icons::IconRegistry,
    primary_entity: Entity,
    component: &ComponentView,
    row: &inspector::FieldRow,
    logged: &mut inspector::LoggedRowLines,
    target_entities: &[Entity],
    entity_details: &[EntityDetail],
    asset_listings: &[AssetListing],
    engine_assets: &[EngineAsset],
    scene_entities: &[EntityListEntry],
    pending: &mut PendingEditorCommands,
    session: &mut InspectorSession,
    overlay_regions: &mut Vec<ShellRect>,
) {
    let type_name = component.type_name.as_str();
    match row {
        inspector::FieldRow::Header { text } => {
            log_row_once!(
                logged,
                inspector::LoggedRowLines::ROW_LINE,
                type_name,
                "header",
                text = text.as_str(),
            );
            let inspector_metrics = style::editor_tokens().inspector;
            ui.add_space(inspector_metrics.header_gap_above);
            ui.label(egui::RichText::new(text).strong());
            ui.add_space(inspector_metrics.header_gap_below);
        }
        inspector::FieldRow::Space { pixels } => {
            log_row_once!(
                logged,
                inspector::LoggedRowLines::ROW_LINE,
                type_name,
                "space",
                pixels = *pixels,
            );
            ui.add_space(*pixels);
        }
        inspector::FieldRow::Single {
            field_index: index,
            field_name: field,
            widget,
            tooltip,
        } => {
            let Some(field_value) = component.field_values.get(*index) else {
                return;
            };
            let tooltip = tooltip.as_deref();
            if row_is_mixed(entity_details, type_name, *index, field_value) {
                log_row_once!(
                    logged,
                    inspector::LoggedRowLines::MIXED_LINE,
                    type_name,
                    "mixed",
                    field = field.as_str(),
                    entities = target_entities.len(),
                );
            }
            log_row_once!(
                logged,
                inspector::LoggedRowLines::ROW_LINE,
                type_name,
                "field",
                field = field.as_str(),
                widget = field_widget_name(widget),
                tooltip = tooltip.unwrap_or_default(),
            );
            let has_editor = !matches!(widget, inspector::FieldWidget::ReadOnly)
                && has_field_editor(field_value);
            draw_inspector_row(
                ui,
                &row_label(field, entity_details, type_name, *index, field_value),
                tooltip,
                &mut |ui| {
                    // A read-only row shows its text form. The row model's
                    // widget decides first, so a value kind cannot draw an
                    // editor the model did not ask for.
                    if !has_editor {
                        value_field::draw_read_only_field(
                            ui,
                            &inspector::format_field_value_text(field_value),
                        );
                        return;
                    }
                    // The control takes exactly the width left and crops a
                    // long value inside it, so a narrow panel squashes the
                    // field instead of the row growing.
                    if let Some(edited) =
                        draw_fixed_width_field(ui, field_value, Some(widget), None)
                    {
                        queue_field_edit(
                            pending,
                            target_entities,
                            primary_entity,
                            type_name,
                            field,
                            edited.field_value,
                            edited.phase,
                        );
                    }
                },
            );
        }
        inspector::FieldRow::Vector {
            field_index: index,
            field_name: field,
            element_count: elements,
            can_link_components,
            tooltip,
            ..
        } => {
            let Some(FieldValue::Array(array_elements)) = component.field_values.get(*index) else {
                return;
            };
            if row_is_mixed(
                entity_details,
                type_name,
                *index,
                &FieldValue::Array(array_elements.clone()),
            ) {
                log_row_once!(
                    logged,
                    inspector::LoggedRowLines::MIXED_LINE,
                    type_name,
                    "mixed",
                    field = field.as_str(),
                    entities = target_entities.len(),
                );
            }
            log_row_once!(
                logged,
                inspector::LoggedRowLines::ROW_LINE,
                type_name,
                "vector",
                field = field.as_str(),
                tooltip = tooltip.as_deref().unwrap_or_default(),
            );
            let vector_row = VectorRow {
                label: field,
                tooltip: tooltip.as_deref(),
                component_count: (*elements).min(array_elements.len()),
                can_link_components: *can_link_components,
                link_id: build_vector_link_id(type_name, field),
            };
            draw_vector_row(ui, &vector_row, &mut |ui, element_index| {
                if let Some(edited) = draw_fixed_width_field(
                    ui,
                    &array_elements[element_index],
                    None,
                    Some(element_index),
                ) {
                    let leaves: Vec<inspector::RowLeaf> = (0..vector_row.component_count)
                        .map(|element_index| inspector::RowLeaf {
                            field_index: *index,
                            field_name: field.clone(),
                            element_index: Some(element_index),
                        })
                        .collect();
                    queue_vector_edit(
                        ui.ctx(),
                        pending,
                        &vector_row,
                        &VectorEditTarget {
                            target_entities,
                            primary_entity,
                            component,
                            leaves: &leaves,
                        },
                        element_index,
                        edited,
                    );
                }
            });
        }
        inspector::FieldRow::Color {
            leaves,
            row_label: field,
            tooltip,
        } => {
            let leaf_field_values = leaf_values(component, leaves);
            log_row_once!(
                logged,
                inspector::LoggedRowLines::ROW_LINE,
                type_name,
                "color",
                field = field.as_str(),
                channels = leaves.len(),
                tooltip = tooltip.as_deref().unwrap_or_default(),
            );
            draw_inspector_row(ui, field, tooltip.as_deref(), &mut |ui| {
                let Some(mut channels) = color_channels(&leaf_field_values) else {
                    // The picker only reads floats. A colour held as integers is
                    // drawn one channel at a time, so it can still be edited.
                    draw_vector_slots(ui, leaf_field_values.len(), &mut |ui, axis_index| {
                        let channel_value = &leaf_field_values[axis_index];
                        if let Some(edited) =
                            draw_fixed_width_field(ui, channel_value, None, Some(axis_index))
                        {
                            let leaf = &leaves[axis_index];
                            match leaf.element_index {
                                Some(element) => queue_element_edit(
                                    pending,
                                    target_entities,
                                    primary_entity,
                                    type_name,
                                    &leaf.field_name,
                                    element,
                                    edited.field_value,
                                    edited.phase,
                                ),
                                None => queue_field_edit(
                                    pending,
                                    target_entities,
                                    primary_entity,
                                    type_name,
                                    &leaf.field_name,
                                    edited.field_value,
                                    edited.phase,
                                ),
                            }
                        }
                    });
                    return;
                };
                // The field edits linear channels, and that is what the
                // component holds, so no colour conversion happens here.
                let field_id = egui::Id::new(("pill_editor_shell.color_field", type_name, field));
                if draw_inspector_color_field(
                    ui,
                    field_id,
                    &mut channels,
                    leaves.len(),
                    overlay_regions,
                ) {
                    let edited_field_values: Vec<FieldValue> = leaves
                        .iter()
                        .zip(channels)
                        .map(
                            |(leaf, channel)| match component.field_values.get(leaf.field_index) {
                                Some(FieldValue::F64(_)) => FieldValue::F64(channel as f64),
                                _ => FieldValue::F32(channel),
                            },
                        )
                        .collect();
                    let (commands, label, coalesce_key) = inspector::build_selection_leaf_edit(
                        target_entities,
                        primary_entity,
                        type_name,
                        leaves,
                        &edited_field_values,
                    );
                    pending.push_recorded(commands, label, Some(coalesce_key));
                }
            });
        }
        inspector::FieldRow::VectorGroup {
            leaves,
            widget,
            row_label: field,
            can_link_components,
            tooltip,
        } => {
            // A grouped vector and a `[f32; 3]` field are two rows, and each
            // cached row carries its own logged flags, so both log a line.
            log_row_once!(
                logged,
                inspector::LoggedRowLines::ROW_LINE,
                type_name,
                "vector",
                field = field.as_str(),
                axes = leaves.len(),
                tooltip = tooltip.as_deref().unwrap_or_default(),
            );
            // This draws the same row as a `[f32; 3]` field, but the three
            // values come from three scalar fields of their own.
            let vector_row = VectorRow {
                label: field,
                tooltip: tooltip.as_deref(),
                component_count: leaves.len(),
                can_link_components: *can_link_components,
                link_id: build_vector_link_id(type_name, field),
            };
            draw_vector_row(ui, &vector_row, &mut |ui, axis_index| {
                let leaf = &leaves[axis_index];
                let Some(field_value) = component.field_values.get(leaf.field_index) else {
                    return;
                };
                if let Some(edited) =
                    draw_fixed_width_field(ui, field_value, Some(widget), Some(axis_index))
                {
                    queue_vector_edit(
                        ui.ctx(),
                        pending,
                        &vector_row,
                        &VectorEditTarget {
                            target_entities,
                            primary_entity,
                            component,
                            leaves,
                        },
                        axis_index,
                        edited,
                    );
                }
            });
        }
        inspector::FieldRow::Asset {
            field_index: index,
            field_name: field,
            asset_type,
            tooltip,
        } => {
            draw_inspector_asset_row(
                ui,
                AssetRowInput {
                    primary_entity,
                    icons_declared,
                    component,
                    field_index: *index,
                    field_name: field,
                    asset_type: asset_type.as_deref(),
                    tooltip: tooltip.as_deref(),
                    target_entities,
                    entity_details,
                    asset_listings,
                    engine_assets,
                },
                pending,
                session,
                overlay_regions,
            );
        }
        inspector::FieldRow::Entity {
            field_index: index,
            field_name: field,
            tooltip,
        } => {
            draw_inspector_entity_row(
                ui,
                EntityRowInput {
                    primary_entity,
                    component,
                    field_index: *index,
                    field_name: field,
                    tooltip: tooltip.as_deref(),
                    target_entities,
                    entity_details,
                    scene_entities,
                },
                pending,
                session,
                overlay_regions,
            );
        }
        inspector::FieldRow::ReadOnly {
            field_index: index,
            field_name: field,
            tooltip,
        } => {
            let Some(field_value) = component.field_values.get(*index) else {
                return;
            };
            log_row_once!(
                logged,
                inspector::LoggedRowLines::ROW_LINE,
                type_name,
                "read-only",
                field = field.as_str(),
                tooltip = tooltip.as_deref().unwrap_or_default(),
            );
            draw_inspector_row(ui, field, tooltip.as_deref(), &mut |ui| {
                ui.label(
                    egui::RichText::new(inspector::format_field_value_text(field_value)).weak(),
                );
            });
        }
    }
}

/// Whether a file dragged out of the Assets tab may be dropped on an asset row.
///
/// `dragged_listing_key` is the listing key the Assets tab drags. It fits when
/// it is one of the files the row's own picker offers, which are the listed
/// files of the field's asset type. Without this check a mesh dropped one row
/// too low, on a material slot, would be queued and only refused by the
/// engine.
pub fn asset_drop_fits(dragged_listing_key: &str, row_input: &AssetRowInput<'_>) -> bool {
    let (file_listings, _) = inspector::list_asset_picker_candidates(
        row_input.asset_listings,
        row_input.engine_assets,
        row_input.asset_type,
    );
    file_listings
        .iter()
        .any(|candidate| candidate.key() == dragged_listing_key)
}

/// The rows an asset reference's dropdown offers: the listing's files of the
/// field's type, then the store's own assets built in code, each marked with
/// whether it is the row's current value.
///
/// A file shipped by a module is put in the engine group and gets a hover
/// note naming the module, so it reads apart from the project's files.
pub fn collect_asset_picker_candidates(
    row_input: &AssetRowInput<'_>,
    label: &AssetReferenceLabel,
) -> Vec<reference_field::ReferenceCandidate<String>> {
    let (files, built) = inspector::list_asset_picker_candidates(
        row_input.asset_listings,
        row_input.engine_assets,
        row_input.asset_type,
    );
    let mut candidates = Vec::with_capacity(files.len() + built.len());
    for listing in files {
        let from_module = !listing.root.is_empty();
        candidates.push(reference_field::ReferenceCandidate {
            picked_value: listing.path.clone(),
            name: listing.path.clone(),
            icon: assets_tiles::asset_type_icon(row_input.icons_declared, listing.kind.text()),
            group_name: from_module.then_some(reference_field::ENGINE_GROUP),
            focus_key: Some(listing.key().to_string()),
            is_current: matches!(label, AssetReferenceLabel::Named(name) if *name == listing.path),
            is_pickable: true,
            note: from_module.then(|| format!("Shipped with the {} module", listing.root)),
        });
    }
    for built_asset in built {
        candidates.push(reference_field::ReferenceCandidate {
            picked_value: built_asset
                .guid
                .clone()
                .unwrap_or_else(|| built_asset.name.clone()),
            name: built_asset.name.clone(),
            icon: assets_tiles::asset_type_icon(row_input.icons_declared, &built_asset.type_name),
            group_name: Some(reference_field::ENGINE_GROUP),
            focus_key: None,
            is_current: matches!(label, AssetReferenceLabel::Named(name) if *name == built_asset.name),
            is_pickable: true,
            note: None,
        });
    }
    candidates
}

/// Draws one asset reference row.
///
/// The row is a button naming the referenced asset. It opens a picker of
/// every asset of the field's type, carries a clear button, and is a drop
/// target for a file of the field's asset type dragged out of the Assets tab
/// ([`asset_drop_fits`]).
///
/// Every choice becomes one recorded `SetFieldAsset` step for the whole
/// selection. An asset that is not loaded yet is loaded when the step is
/// applied.
#[track_caller]
pub fn draw_inspector_asset_row(
    ui: &mut egui::Ui,
    row_input: AssetRowInput<'_>,
    pending: &mut PendingEditorCommands,
    session: &mut InspectorSession,
    overlay_regions: &mut Vec<ShellRect>,
) {
    let type_name = row_input.component.type_name.as_str();
    let reference_label = row_input
        .component
        .asset_labels
        .get(row_input.field_index)
        .cloned()
        .flatten()
        .unwrap_or(AssetReferenceLabel::Missing);
    let row_text = reference_label.text().to_owned();
    // Step 1: log the asset this row draws, once per row and text.
    //
    // A suite can then wait for a pick to show up, and for the previous asset
    // to come back after an undo. The entity is part of the key: two entities
    // that hold the same asset are two rows.
    let row_key = format!(
        "{}.{type_name}.{}",
        row_input.primary_entity, row_input.field_name
    );
    if remember_asset_row_text(session, &row_key, &row_text) {
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            entity = %row_input.primary_entity,
            component = type_name,
            field = row_input.field_name,
            asset_type = row_input.asset_type.unwrap_or_default(),
            asset = row_text.as_str(),
            "inspector row kind=asset"
        );
    }

    // Step 2: draw the row and collect the reference it picks.
    //
    // `Some(None)` clears the reference and `Some(Some(path))` points it at an
    // asset. The choice is queued once, after the row has drawn.
    let mut chosen_reference: Option<Option<String>> = None;
    let mut field_response = None;
    let row_label_text = match row_input.component.field_values.get(row_input.field_index) {
        Some(value) => row_label(
            row_input.field_name,
            row_input.entity_details,
            type_name,
            row_input.field_index,
            value,
        ),
        None => row_input.field_name.to_owned(),
    };
    draw_inspector_row(ui, &row_label_text, row_input.tooltip, &mut |ui| {
        let candidates =
            if session.reference_picker.open_field_key.as_deref() == Some(row_key.as_str()) {
                collect_asset_picker_candidates(&row_input, &reference_label)
            } else {
                Vec::new()
            };
        let focus_key = match &reference_label {
            AssetReferenceLabel::Named(name) => {
                inspector::find_listing_key_for_path(row_input.asset_listings, name)
            }
            _ => None,
        };
        let reference_field_outcome = reference_field::draw_reference_field(
            ui,
            reference_field::ReferenceField {
                field_id: egui::Id::new(("pill_editor_shell.asset_row", row_key.as_str())),
                field_key: row_key.as_str(),
                displayed_value: reference_field::ReferenceValue {
                    text: &row_text,
                    icon: assets_tiles::asset_type_icon(
                        row_input.icons_declared,
                        row_input.asset_type.unwrap_or_default(),
                    ),
                    is_muted: !matches!(reference_label, AssetReferenceLabel::Named(_)),
                    is_set: !matches!(reference_label, AssetReferenceLabel::Unset),
                    is_clearable: true,
                    focus_key,
                },
                focus_icon: icons::Icon::FileMagnifyingGlass,
                search_hint: "Search assets",
                has_none_row: true,
                candidates: &candidates,
                side_button: None,
                drop_handler: Some(&mut |ui, response| {
                    paint_asset_drop_border(ui, response, &|dragged| {
                        asset_drop_fits(dragged, &row_input)
                    });
                    if let Some(dragged) = response.dnd_release_payload::<String>() {
                        if asset_drop_fits(&dragged, &row_input) {
                            return Some((*dragged).clone());
                        }
                        pill_core::debug!(
                            target: telemetry_target::EDITOR,
                            entity = %row_input.primary_entity,
                            field = row_input.field_name,
                            asset_type = row_input.asset_type.unwrap_or_default(),
                            asset = dragged.as_str(),
                            "asset drop refused: wrong asset type"
                        );
                    }
                    None
                }),
            },
            &mut session.reference_picker,
            overlay_regions,
        );
        match reference_field_outcome.action {
            Some(reference_field::ReferenceAction::Pick(path)) => {
                chosen_reference = Some(Some(path))
            }
            Some(reference_field::ReferenceAction::Clear) => chosen_reference = Some(None),
            Some(reference_field::ReferenceAction::Focus(focus)) => pending.focus_asset(focus),
            None => {}
        }
        field_response = Some(reference_field_outcome.field_response);
    });
    if let Some(response) = field_response {
        let is_visible = response.interact_rect.contains(response.rect.center());
        remember_asset_row_rect(session, &row_key, response.rect, is_visible);
    }

    // Step 3: queue the reference the row chose, as one recorded step.
    if let Some(reference) = chosen_reference {
        let (commands, label, coalesce_key) = inspector::build_selection_asset_reference_edit(
            row_input.target_entities,
            row_input.primary_entity,
            type_name,
            row_input.field_name,
            reference,
        );
        pending.push_recorded(commands, label, Some(coalesce_key));
    }
}

/// Draws one entity reference row.
///
/// The row is a button naming the referenced entity. It opens a picker over
/// the scene, carries a target button that arms a scene click and a clear
/// button, and is a drop target for an entity dragged out of the Entities
/// tab.
///
/// Every choice becomes one recorded `SetFieldEntity` step for the whole
/// selection. A reference whose entity is gone reads `(missing)` rather than
/// disappearing: the field still holds the handle, and hiding it would leave
/// the row looking unset while the stored bytes say otherwise.
#[track_caller]
pub fn draw_inspector_entity_row(
    ui: &mut egui::Ui,
    row_input: EntityRowInput<'_>,
    pending: &mut PendingEditorCommands,
    session: &mut InspectorSession,
    overlay_regions: &mut Vec<ShellRect>,
) {
    let type_name = row_input.component.type_name.as_str();
    let reference_label = row_input
        .component
        .entity_labels
        .get(row_input.field_index)
        .cloned()
        .flatten()
        .unwrap_or(EntityReferenceLabel::Unset);
    let row_text = reference_label.text().to_owned();
    // Step 1: log the entity this row draws, once per row and text, so a suite
    // can wait for a pick to show up and for an undo to restore the previous
    // one.
    let row_key = format!(
        "{}.{type_name}.{}",
        row_input.primary_entity, row_input.field_name
    );
    if remember_entity_row_text(session, &row_key, &row_text) {
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            entity = %row_input.primary_entity,
            component = type_name,
            field = row_input.field_name,
            reference = row_text.as_str(),
            "inspector row kind=entity"
        );
    }

    // Step 2: draw the row and collect the reference it picks.
    //
    // `Some(None)` clears the reference and `Some(Some(entity))` points it at
    // one. The choice is queued once, after the row has drawn.
    let mut chosen_reference: Option<Option<Entity>> = None;
    let mut scene_pick_armed = false;
    let mut field_response = None;
    let row_label_text = match row_input.component.field_values.get(row_input.field_index) {
        Some(value) => row_label(
            row_input.field_name,
            row_input.entity_details,
            type_name,
            row_input.field_index,
            value,
        ),
        None => row_input.field_name.to_owned(),
    };
    draw_inspector_row(ui, &row_label_text, row_input.tooltip, &mut |ui| {
        let candidates: Vec<reference_field::ReferenceCandidate<Entity>> =
            if session.reference_picker.open_field_key.as_deref() == Some(row_key.as_str()) {
                inspector::list_entity_candidates(row_input.scene_entities)
                    .into_iter()
                    .map(|candidate| reference_field::ReferenceCandidate {
                        picked_value: candidate.entity,
                        name: candidate.display_label.clone(),
                        icon: icons::Icon::TreeStructure,
                        group_name: None,
                        focus_key: Some(candidate.display_label.clone()),
                        is_current: matches!(&reference_label, EntityReferenceLabel::Live(name)
                            if *name == candidate.display_label),
                        is_pickable: true,
                        note: None,
                    })
                    .collect()
            } else {
                Vec::new()
            };
        let reference_field_outcome = reference_field::draw_reference_field(
            ui,
            reference_field::ReferenceField {
                field_id: egui::Id::new(("pill_editor_shell.entity_row", row_key.as_str())),
                field_key: row_key.as_str(),
                displayed_value: reference_field::ReferenceValue {
                    text: &row_text,
                    icon: icons::Icon::TreeStructure,
                    is_muted: !matches!(reference_label, EntityReferenceLabel::Live(_)),
                    is_set: !matches!(reference_label, EntityReferenceLabel::Unset),
                    is_clearable: true,
                    focus_key: match &reference_label {
                        EntityReferenceLabel::Live(name) => Some(name.clone()),
                        _ => None,
                    },
                },
                focus_icon: icons::Icon::MagnifyingGlass,
                search_hint: "Search entities",
                has_none_row: true,
                candidates: &candidates,
                side_button: Some(&mut |ui| {
                    let reference_metrics = style::editor_tokens().reference_field;
                    if tooltip::on_hover_text(
                        icons::add_icon_button(
                            ui,
                            icons::IconButton::new(icons::Icon::Cursor, "")
                                .icon_size(style::icon_metrics().field)
                                .fixed_size(egui::vec2(
                                    reference_metrics.side_button_width,
                                    reference_metrics.side_button_height,
                                )),
                        ),
                        "Pick the reference by clicking it in the scene",
                    )
                    .clicked()
                    {
                        scene_pick_armed = true;
                    }
                }),
                drop_handler: Some(&mut |ui, response| {
                    if response.dnd_hover_payload::<DraggedEntity>().is_some() {
                        outline::paint_drop_border(ui, response.rect, true);
                    } else if response.dnd_hover_payload::<String>().is_some() {
                        // An asset is not an entity, so the drop is refused.
                        outline::paint_drop_border(ui, response.rect, false);
                    }
                    response
                        .dnd_release_payload::<DraggedEntity>()
                        .map(|dragged| dragged.0)
                }),
            },
            &mut session.reference_picker,
            overlay_regions,
        );
        match reference_field_outcome.action {
            Some(reference_field::ReferenceAction::Pick(entity)) => {
                chosen_reference = Some(Some(entity))
            }
            Some(reference_field::ReferenceAction::Clear) => chosen_reference = Some(None),
            Some(reference_field::ReferenceAction::Focus(label)) => {
                // A focus request names the entity by its Hierarchy label.
                if let Ok(Some(entity)) = inspector::parse_entity_reference(&label) {
                    pending.focus_entity(entity);
                }
            }
            None => {}
        }
        field_response = Some(reference_field_outcome.field_response);
    });
    if let Some(response) = field_response {
        let is_visible = response.interact_rect.contains(response.rect.center());
        remember_entity_row_rect(session, &row_key, response.rect, is_visible);
    }

    // Step 3: queue what the row asked for. A press on the target button arms
    // a scene click first; a reference the picker or a drop chose is queued
    // after it.
    if scene_pick_armed {
        // The scene's own click names the reference, so the request goes
        // through the command queue to the executable that reads scene picks.
        // The shell only draws rows; it does not own the scene.
        pending.push(vec![EditorCommand::ArmEntityPick {
            entity: row_input.primary_entity,
            component: type_name.to_owned(),
            field: row_input.field_name.to_owned(),
        }]);
    }

    if let Some(reference) = chosen_reference {
        let (commands, label, coalesce_key) = inspector::build_selection_entity_reference_edit(
            row_input.target_entities,
            row_input.primary_entity,
            type_name,
            row_input.field_name,
            reference,
        );
        pending.push_recorded(commands, label, Some(coalesce_key));
    }
}

/// Records the text an entity row draws and answers whether it changed since
/// the last frame that drew the row.
pub fn remember_entity_row_text(
    session: &mut InspectorSession,
    row_key: &str,
    row_text: &str,
) -> bool {
    session
        .entity_row_texts
        .remember(row_key.to_owned(), row_text)
}

/// Logs an entity row's rectangle once per placement, keyed by
/// `entity.component.field`, so a suite can drop an entity onto it.
///
/// Only a row whose centre is inside its visible area reaches the log: a row
/// scrolled out of the panel cannot be clicked or dropped on. The placement is
/// recorded whether or not the line is logged, and the line goes out only when
/// the session logs rectangles.
pub fn remember_entity_row_rect(
    session: &mut InspectorSession,
    row_key: &str,
    row_rect: egui::Rect,
    visible: bool,
) {
    if !visible {
        return;
    }
    let Some(logged_rect) = log_rect_once(
        &mut session.entity_row_rects,
        session.should_log_rects,
        row_key.to_owned(),
        row_rect,
        true,
    ) else {
        return;
    };
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        row = row_key,
        min_x = logged_rect.min.x,
        min_y = logged_rect.min.y,
        max_x = logged_rect.max.x,
        max_y = logged_rect.max.y,
        "inspector entity row rect"
    );
}

/// Records the text an asset row draws and answers whether it changed since
/// the last frame that drew the row.
///
/// The row logs its current asset on its first draw and on every change, so a
/// suite can wait for a pick to show up and for an undo to bring the previous
/// asset back.
pub fn remember_asset_row_text(
    session: &mut InspectorSession,
    row_key: &str,
    row_text: &str,
) -> bool {
    session
        .asset_row_texts
        .remember(row_key.to_owned(), row_text)
}

/// Logs an asset row's rectangle once per placement, keyed by
/// `entity.component.field`, so a suite can drop an asset onto it.
///
/// Only a row whose centre is inside its visible area reaches the log: a row
/// scrolled out of the panel cannot be clicked or dropped on. The placement is
/// recorded whether or not the line is logged, and the line goes out only when
/// the session logs rectangles.
pub fn remember_asset_row_rect(
    session: &mut InspectorSession,
    row_key: &str,
    row_rect: egui::Rect,
    visible: bool,
) {
    if !visible {
        return;
    }
    let Some(logged_rect) = log_rect_once(
        &mut session.asset_row_rects,
        session.should_log_rects,
        row_key.to_owned(),
        row_rect,
        true,
    ) else {
        return;
    };
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        row = row_key,
        min_x = logged_rect.min.x,
        min_y = logged_rect.min.y,
        max_x = logged_rect.max.x,
        max_y = logged_rect.max.y,
        "inspector asset row rect"
    );
}

/// Returns the current value of each leaf of a grouped row, in the row's own
/// order. A leaf inside an array value reads that element.
pub fn leaf_values(component: &ComponentView, leaves: &[inspector::RowLeaf]) -> Vec<FieldValue> {
    leaves
        .iter()
        .filter_map(|leaf| match leaf.element_index {
            Some(element) => component
                .field_values
                .get(leaf.field_index)
                .and_then(|field_value| inspector::read_array_element(field_value, element)),
            None => component.field_values.get(leaf.field_index).cloned(),
        })
        .collect()
}

/// Returns the channels a colour row's values hold, as the unmultiplied linear
/// floats the picker takes, or `None` when a value is not a float.
///
/// Three channels stay opaque and four carry their alpha. Any other length is
/// not a colour the picker can draw.
pub fn color_channels(field_values: &[FieldValue]) -> Option<[f32; 4]> {
    if !(3..=4).contains(&field_values.len()) {
        return None;
    }
    let mut channels = [1.0f32; 4];
    for (channel, value) in channels.iter_mut().zip(field_values) {
        *channel = match value {
            FieldValue::F32(number) => *number,
            FieldValue::F64(number) => *number as f32,
            _ => return None,
        };
    }
    Some(channels)
}

/// Returns the label a row draws, with a `(mixed)` mark when the selection
/// disagrees on its value.
pub fn row_label(
    field_name: &str,
    entity_details: &[EntityDetail],
    type_name: &str,
    field_index: usize,
    field_value: &FieldValue,
) -> String {
    if row_is_mixed(entity_details, type_name, field_index, field_value) {
        format!("{field_name} (mixed)")
    } else {
        field_name.to_string()
    }
}

/// Queues one field edit for **every** selected entity that carries the
/// component, as one recorded step.
///
/// `target_entities` is the row model's cached answer
/// ([`inspector::take_component_rows`]): the primary entity first, then the
/// other selected entities that carry the component. One batch is one undo
/// step however many entities the row wrote, and the coalesce key comes from
/// the primary, so a drag across a multi-selection still collapses into a
/// single step.
pub fn queue_field_edit(
    pending: &mut PendingEditorCommands,
    target_entities: &[Entity],
    primary_entity: Entity,
    type_name: &str,
    field_name: &str,
    field_value: FieldValue,
    phase: FieldEditPhase,
) {
    let (commands, label, coalesce_key) = inspector::build_selection_field_edit(
        target_entities,
        primary_entity,
        type_name,
        field_name,
        field_value,
    );
    pending.push_recorded_with_phase(commands, label, Some(coalesce_key), phase);
}

// The parameters mirror `inspector::build_selection_element_edit`; bundling them
// into a struct would only rename the same list.
/// Queues one array-element edit for every target entity, as one recorded
/// step.
#[allow(clippy::too_many_arguments)]
pub fn queue_element_edit(
    pending: &mut PendingEditorCommands,
    target_entities: &[Entity],
    primary_entity: Entity,
    type_name: &str,
    field_name: &str,
    element_index: usize,
    field_value: FieldValue,
    phase: FieldEditPhase,
) {
    let (commands, label, coalesce_key) = inspector::build_selection_element_edit(
        target_entities,
        primary_entity,
        type_name,
        field_name,
        element_index,
        field_value,
    );
    pending.push_recorded_with_phase(commands, label, Some(coalesce_key), phase);
}

/// Returns the id the link state of the vector field `field_name` of the
/// component `type_name` is kept under. Every entity shares it, so a scale
/// stays linked while the selection changes.
pub fn build_vector_link_id(type_name: &str, field_name: &str) -> egui::Id {
    egui::Id::new(("vector_link", type_name, field_name))
}

/// Queues the edit of the component `edited_index` of `vector_row`.
///
/// While the row's components are linked, the edit writes all of them as one
/// recorded step: a typed number goes to every component, and a drag adds the
/// same distance to each. Otherwise it writes the edited component alone.
pub fn queue_vector_edit(
    egui_context: &egui::Context,
    pending: &mut PendingEditorCommands,
    vector_row: &VectorRow<'_>,
    edit_target: &VectorEditTarget<'_>,
    edited_index: usize,
    edited: FieldEditResponse,
) {
    let type_name = edit_target.component.type_name.as_str();
    let mut vector_link = VectorLink::load(egui_context, vector_row.link_id);
    let current_field_values = leaf_values(edit_target.component, edit_target.leaves);
    let current_numbers: Option<Vec<f64>> = current_field_values.iter().map(read_number).collect();
    // Step 1: all the components, when they are linked and all hold numbers.
    if let (true, Some(current_numbers), Some(edited_number)) = (
        vector_row.can_link_components && vector_link.modify_linked,
        current_numbers.filter(|numbers| numbers.len() == edit_target.leaves.len()),
        read_number(&edited.field_value),
    ) {
        let linked_field_values: Vec<FieldValue> = vector_link
            .compute_component_values(&current_numbers, edited_index, edited_number, edited.phase)
            .into_iter()
            .zip(&current_field_values)
            .map(|(number, field_value)| replace_number(field_value, number))
            .collect();
        vector_link.store(egui_context, vector_row.link_id);
        let (commands, label, coalesce_key) = inspector::build_selection_leaf_edit(
            edit_target.target_entities,
            edit_target.primary_entity,
            type_name,
            edit_target.leaves,
            &linked_field_values,
        );
        pending.push_recorded_with_phase(commands, label, Some(coalesce_key), edited.phase);
        return;
    }
    // Step 2: the edited component alone.
    let leaf = &edit_target.leaves[edited_index];
    match leaf.element_index {
        Some(element_index) => queue_element_edit(
            pending,
            edit_target.target_entities,
            edit_target.primary_entity,
            type_name,
            &leaf.field_name,
            element_index,
            edited.field_value,
            edited.phase,
        ),
        None => queue_field_edit(
            pending,
            edit_target.target_entities,
            edit_target.primary_entity,
            type_name,
            &leaf.field_name,
            edited.field_value,
            edited.phase,
        ),
    }
}

/// Returns the number `field_value` holds, or `None` for a kind without one.
pub fn read_number(field_value: &FieldValue) -> Option<f64> {
    match field_value {
        FieldValue::F32(number) => Some(f64::from(*number)),
        FieldValue::F64(number) => Some(*number),
        other => Number::from_field_value(other).map(|number| number.current_value),
    }
}

/// Returns `field_value` holding `number` instead, in its own kind. A whole
/// kind takes the nearest number inside its bounds, and a value that holds no
/// number is returned as it was.
pub fn replace_number(field_value: &FieldValue, number: f64) -> FieldValue {
    match field_value {
        FieldValue::F32(_) => FieldValue::F32(number as f32),
        FieldValue::F64(_) => FieldValue::F64(number),
        other => match Number::from_field_value(other) {
            Some(whole_number) => (whole_number.rebuild_field_value)(
                number
                    .round()
                    .clamp(whole_number.kind_min, whole_number.kind_max),
            ),
            None => other.clone(),
        },
    }
}

/// Returns whether the selected entities disagree on this row's value.
pub fn row_is_mixed(
    entity_details: &[EntityDetail],
    type_name: &str,
    field_index: usize,
    field_value: &FieldValue,
) -> bool {
    entity_details.iter().any(|detail| {
        detail
            .components
            .iter()
            .find(|view| view.type_name == type_name)
            .and_then(|view| view.field_values.get(field_index))
            .is_some_and(|other| other != field_value)
    })
}

/// Returns the name a row's widget logs under, so a suite can assert which
/// widget the model chose without reading pixels.
pub fn field_widget_name(widget: &inspector::FieldWidget) -> &'static str {
    match widget {
        inspector::FieldWidget::Checkbox => "checkbox",
        inspector::FieldWidget::Integer => "integer",
        inspector::FieldWidget::Float => "float",
        inspector::FieldWidget::ReadOnly => "read-only",
        inspector::FieldWidget::FloatSlider { .. } => "float-slider",
        inspector::FieldWidget::IntegerSlider { .. } => "integer-slider",
        inspector::FieldWidget::FloatDrag { .. } => "float-drag",
        inspector::FieldWidget::IntegerDrag { .. } => "integer-drag",
        inspector::FieldWidget::Enum => "enum",
    }
}

/// Draws the Inspector's field row: the shared label/control row
/// ([`draw_row`]), with the field's label on the left and its widget in the
/// control column. A `[Tooltip]` shows while the pointer rests on the label.
#[track_caller]
pub fn draw_inspector_row(
    ui: &mut egui::Ui,
    label: &str,
    tooltip: Option<&str>,
    draw_widget: &mut dyn FnMut(&mut egui::Ui),
) {
    draw_row(ui, label, tooltip, draw_widget);
}

/// Returns whether a field's value has an editor in the Inspector: every
/// scalar kind and every declared enum. Any other kind is shown as text.
pub fn has_field_editor(field_value: &FieldValue) -> bool {
    is_scalar_field(field_value)
        || matches!(field_value, FieldValue::Isize(_) | FieldValue::Enum { .. })
}

/// Returns the width of one component's slot in a vector row: the width left
/// in the row, shared equally by `component_count` slots and the gaps between
/// them. A narrow panel squashes every slot alike, down to the axis tab and
/// `editor.metrics.control_min_width` for the number, and the value is
/// cropped inside its field.
pub fn vector_slot_width(ui: &egui::Ui, component_count: usize) -> f32 {
    let inspector_metrics = style::editor_tokens().inspector;
    let row_metrics = style::editor_metrics();
    slot_width_within(ui.available_width(), component_count)
        .max(inspector_metrics.axis_tab_width + row_metrics.control_min_width)
}

/// Draws a vector row: the label, then one field per component, the components
/// sharing the control column equally. `draw_component` draws component
/// `index`'s field in its slot.
///
/// A row whose components can be linked has a lock button right after the
/// label's text, which links and unlinks them. While they are linked and one of
/// them is dragged or typed into, every component draws its active look.
///
/// When the control column is too narrow to give every component
/// `editor.inspector.vector_slot_min_width`, the fields move to their own line
/// under the label and share the panel's whole width there, the way Unity lays
/// out a vector in a narrow Inspector. Nothing runs past the panel's edge
/// either way.
#[track_caller]
pub fn draw_vector_row(
    ui: &mut egui::Ui,
    vector_row: &VectorRow<'_>,
    draw_component: &mut dyn FnMut(&mut egui::Ui, usize),
) {
    let inspector_metrics = style::editor_tokens().inspector;
    let row_metrics = style::editor_metrics();
    let caller = std::panic::Location::caller();
    let drawn_by = HelperOrigin::new("vector_row", file!(), line!());
    let row_container = begin_container(|| {
        RecordedContainer::new(
            ElementRole::VectorRow,
            vector_row.label.to_string(),
            Some(SourceLocation::from_caller(caller)),
            Some(drawn_by),
        )
    });
    let spacing = ui.spacing().item_spacing.x;
    let control_width =
        ui.available_width() - label_column_width(ui) - row_metrics.row_label_gap - spacing;
    let beside_label = slot_width_within(control_width, vector_row.component_count)
        >= inspector_metrics.vector_slot_min_width;
    if beside_label {
        let response = ui.horizontal(|ui| {
            draw_vector_label_cell(ui, vector_row, caller, drawn_by);
            add_label_gap(ui);
            draw_linked_slots(ui, vector_row, draw_component);
        });
        end_container(row_container, response.response.rect);
        return;
    }
    let label_line = ui.horizontal(|ui| {
        draw_vector_label_cell(ui, vector_row, caller, drawn_by);
    });
    let control_line = ui.horizontal(|ui| {
        ui.add_space(inspector_metrics.vector_own_line_indent);
        draw_linked_slots(ui, vector_row, draw_component);
    });
    end_container(
        row_container,
        label_line.response.rect.union(control_line.response.rect),
    );
}

/// Draws a vector row's label cell, with the lock button right after the
/// label's text when the row's components can be linked. The cell is as wide as
/// any other row's, and a long label is cut before the button.
pub fn draw_vector_label_cell(
    ui: &mut egui::Ui,
    vector_row: &VectorRow<'_>,
    caller: &'static std::panic::Location<'static>,
    drawn_by: HelperOrigin,
) {
    let column_width = label_column_width(ui);
    if !vector_row.can_link_components {
        draw_attributed_label_cell(
            ui,
            column_width,
            vector_row.label,
            vector_row.tooltip,
            caller,
            drawn_by,
        );
        return;
    }
    // Step 1: the label, in a cell that leaves room for the button.
    let inspector_metrics = style::editor_tokens().inspector;
    let extra_right_padding = inspector_metrics.link_button_extra_right_padding;
    let button_size = egui::vec2(
        inspector_metrics.link_button_size + extra_right_padding,
        inspector_metrics.link_button_size,
    );
    let button_room = button_size.x + inspector_metrics.link_button_gap;
    let (cell_rect, _) = ui.allocate_exact_size(
        egui::vec2(column_width, style::editor_metrics().row_height),
        egui::Sense::hover(),
    );
    let mut cell_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(cell_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let label_response = draw_attributed_label_cell(
        &mut cell_ui,
        (column_width - button_room).max(0.0),
        vector_row.label,
        vector_row.tooltip,
        caller,
        drawn_by,
    );
    // Step 2: the button, a toggle: while the components are linked it takes
    // the selection's fill and its icon is a closed lock.
    let button_rect = egui::Rect::from_min_size(
        egui::pos2(
            label_response.rect.right() + inspector_metrics.link_button_gap,
            cell_rect.center().y - button_size.y / 2.0,
        ),
        button_size,
    );
    let mut vector_link = VectorLink::load(ui.ctx(), vector_row.link_id);
    let (lock_icon, button_tooltip) = if vector_link.modify_linked {
        (icons::Icon::LockSimple, "Unlink the components")
    } else {
        (icons::Icon::LockSimpleOpen, "Link the components")
    };
    let mut button_ui = ui.new_child(egui::UiBuilder::new().max_rect(button_rect));
    let button_response = tooltip::on_hover_text(
        icons::add_icon_button(
            &mut button_ui,
            icons::IconButton::new(lock_icon, "")
                .active(vector_link.modify_linked)
                .fixed_size(button_rect.size())
                .icon_size(inspector_metrics.link_icon_size)
                // The button centres its icon, so half the extra width moves
                // it back to where the narrower button would hold it.
                .with_icon_offset(egui::vec2(-extra_right_padding / 2.0, 0.0)),
        ),
        button_tooltip,
    );
    if button_response.clicked() {
        vector_link.modify_linked = !vector_link.modify_linked;
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            field = vector_row.label,
            linked = vector_link.modify_linked,
            "inspector vector link"
        );
        vector_link.store(ui.ctx(), vector_row.link_id);
    }
}

/// Draws the row's slots ([`draw_vector_slots`]), and keeps the row's link
/// state when its components can be linked.
pub fn draw_linked_slots(
    ui: &mut egui::Ui,
    vector_row: &VectorRow<'_>,
    draw_component: &mut dyn FnMut(&mut egui::Ui, usize),
) {
    let component_count = vector_row.component_count;
    if !vector_row.can_link_components {
        draw_vector_slots(ui, component_count, draw_component);
        return;
    }
    let slots_left = ui.cursor().left();
    let vector_link = VectorLink::load(ui.ctx(), vector_row.link_id);
    if vector_link.modify_linked && vector_link.is_held {
        draw_vector_slots(ui, component_count, &mut |ui, component_index| {
            preview::draw_in_preview_state(PreviewState::Active, || {
                draw_component(ui, component_index);
            });
        });
    } else {
        draw_vector_slots(ui, component_count, draw_component);
    }
    // Drawing a component may have stored a new state, so it is read again.
    let slots_rect = ui.min_rect().with_min_x(slots_left);
    let is_held = is_row_held(ui.ctx(), slots_rect);
    let mut vector_link = VectorLink::load(ui.ctx(), vector_row.link_id);
    vector_link.finish_row(ui.ctx(), is_held);
    vector_link.store(ui.ctx(), vector_row.link_id);
}

/// Draws `component_count` slots across the width left in the row, each
/// holding the field `draw_component` draws at the slot's left edge
/// ([`control_layout`]).
pub fn draw_vector_slots(
    ui: &mut egui::Ui,
    component_count: usize,
    draw_component: &mut dyn FnMut(&mut egui::Ui, usize),
) {
    let inspector_metrics = style::editor_tokens().inspector;
    let slot_width = vector_slot_width(ui, component_count);
    // The gap between two slots is exactly the token's value.
    ui.spacing_mut().item_spacing.x = inspector_metrics.vector_slot_gap;
    for component_index in 0..component_count {
        ui.allocate_ui_with_layout(
            egui::vec2(slot_width, style::editor_metrics().row_height),
            control_layout(),
            |ui| {
                draw_component(ui, component_index);
            },
        );
    }
}

/// The width each of `component_count` slots gets in `available_width` points,
/// with `editor.inspector.vector_slot_gap` between two slots.
pub fn slot_width_within(available_width: f32, component_count: usize) -> f32 {
    let inspector_metrics = style::editor_tokens().inspector;
    let slot_count = component_count.max(1) as f32;
    (available_width - inspector_metrics.vector_slot_gap * (slot_count - 1.0)) / slot_count
}

/// Returns whether a value has a widget kind of its own.
pub fn is_scalar_field(field_value: &FieldValue) -> bool {
    matches!(
        field_value,
        FieldValue::F32(_)
            | FieldValue::F64(_)
            | FieldValue::I8(_)
            | FieldValue::I16(_)
            | FieldValue::I32(_)
            | FieldValue::I64(_)
            | FieldValue::U8(_)
            | FieldValue::U16(_)
            | FieldValue::U32(_)
            | FieldValue::U64(_)
            | FieldValue::Usize(_)
            | FieldValue::Bool(_)
    )
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;
    use pill_engine::Engine;

    /// Dragging an asset tile from the grid onto its Inspector asset row queues
    /// the reference edit, through egui's drag-and-drop payload.
    #[test]
    fn a_dropped_asset_tile_queues_the_reference_edit() {
        const MESH_TYPE: &str = "pill_rendering::Mesh";
        /// Draw the grid and the asset row, one frame.
        #[allow(clippy::too_many_arguments)]
        fn draw(
            egui_context: &egui::Context,
            events: Vec<egui::Event>,
            snapshot: &EditorSnapshot,
            browser: &mut ProjectBrowser,
            selection: &mut EditorSelection,
            dialog: &mut Option<AssetDialog>,
            pending: &mut PendingEditorCommands,
            overlay_regions: &mut Vec<ShellRect>,
            drag_out: &mut Option<String>,
            inspector_session: &mut InspectorSession,
            view: &ComponentView,
            primary_entity: Entity,
        ) {
            run_pass_with(egui_context, events, &mut |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.allocate_ui(egui::vec2(640.0, 300.0), |ui| {
                        let mut previews = pill_editor_core::session::PreviewStates::default();
                        let mut writes = AssetTileWrites {
                            selection,
                            dialog,
                            pending,
                            overlay_regions,
                            drag_out,
                            previews: &mut previews,
                            placements: &mut PlacementHost {
                                commands: &[],
                                states: &pill_editor_core::placements::CommandStates::default(),
                                draws: &pill_editor_core::placements::CommandDraws::default(),
                                invocations: &mut Vec::new(),
                            },
                        };
                        draw_assets_grid(
                            ui,
                            snapshot,
                            browser,
                            &mut writes,
                            &mut RevealSession::default(),
                        );
                    });
                    inspector_fields::draw_inspector_asset_row(
                        ui,
                        inspector_fields::AssetRowInput {
                            primary_entity,
                            icons_declared: &snapshot.icons,
                            component: view,
                            field_index: 0,
                            field_name: "mesh",
                            asset_type: Some(MESH_TYPE),
                            tooltip: None,
                            target_entities: std::slice::from_ref(&primary_entity),
                            entity_details: &[],
                            asset_listings: &snapshot.assets,
                            engine_assets: &[],
                        },
                        pending,
                        inspector_session,
                        overlay_regions,
                    );
                });
            });
        }

        let engine = Engine::new();
        let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        snapshot.assets = vec![AssetListing {
            root: String::new(),
            path: "cube.obj".to_string(),
            read_only: false,
            kind: AssetKind::parse(MESH_TYPE),
            standalone: false,
            has_meta: true,
            guid: None,
            guid_owner: None,
        }];
        let primary_entity = Entity::from_raw(1, 0);
        let view = ComponentView {
            type_name: "demo::MeshRenderer".to_string(),
            persistable: false,
            editable: true,
            fields: Vec::new(),
            field_values: vec![FieldValue::Asset {
                asset_type: Some(MESH_TYPE.to_string()),
                index: u32::MAX,
                generation: u32::MAX,
            }],
            asset_labels: vec![Some(AssetReferenceLabel::Unset)],
            entity_labels: vec![None],
        };
        let mut browser = ProjectBrowser::default();
        let mut selection = EditorSelection::default();
        let mut dialog: Option<AssetDialog> = None;
        let mut pending = PendingEditorCommands::default();
        let mut overlay_regions: Vec<ShellRect> = Vec::new();
        let mut drag_out: Option<String> = None;
        let mut inspector_session = InspectorSession::default();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);

        // One idle pass lays both ends out and records their rectangles.
        draw(
            &egui_context,
            Vec::new(),
            &snapshot,
            &mut browser,
            &mut selection,
            &mut dialog,
            &mut pending,
            &mut overlay_regions,
            &mut drag_out,
            &mut inspector_session,
            &view,
            primary_entity,
        );
        let tile_rect = browser
            .tile_rects
            .get(&"cube.obj".to_string())
            .expect("the tile drew");
        let row_rect = inspector_session
            .asset_row_rects
            .iter()
            .next()
            .map(|(_, rect)| rect)
            .expect("the asset row drew");
        let drag_start_position = tile_rect.center();
        let drag_end_position = row_rect.center();

        // Press on the tile, move onto the row, then release, one frame each: the
        // same three frames and event shapes the input bridge produces for a
        // scripted drag.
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
            draw(
                &egui_context,
                events,
                &snapshot,
                &mut browser,
                &mut selection,
                &mut dialog,
                &mut pending,
                &mut overlay_regions,
                &mut drag_out,
                &mut inspector_session,
                &view,
                primary_entity,
            );
        }

        assert_eq!(
            pending.batches.len(),
            1,
            "the drop queued one recorded edit"
        );
        assert!(
            matches!(
                pending.batches[0].commands.as_slice(),
                [EditorCommand::SetFieldAsset { field, reference: Some(path), .. }]
                    if field == "mesh" && path == "cube.obj"
            ),
            "the drop points the field at the tile's asset: {:?}",
            pending.batches[0].commands
        );
    }

    /// A row's rectangle is logged once per placement. A jitter smaller than a
    /// point logs nothing new; a real move logs again.
    #[test]
    fn a_rows_placement_is_logged_once_per_place() {
        let mut logged_rects = LoggedRects::default();
        let rect = egui::Rect::from_min_max(egui::pos2(10.0, 20.0), egui::pos2(110.0, 40.0));
        let placement = |logged: &mut LoggedRects<String>, rect: egui::Rect| {
            log_rect_once(logged, true, "row".to_owned(), rect, true)
        };
        assert!(placement(&mut logged_rects, rect).is_some());
        assert!(placement(&mut logged_rects, rect).is_none());
        let jittered = rect.translate(egui::vec2(0.2, -0.3));
        assert!(
            placement(&mut logged_rects, jittered).is_none(),
            "a fraction of a point is the same placement"
        );
        let moved = rect.translate(egui::vec2(0.0, 12.0));
        assert!(
            placement(&mut logged_rects, moved).is_some(),
            "a real move logs"
        );
    }

    /// Every component of a vector keeps the same width. A value too long for its
    /// field is cropped inside it instead of widening the row, so the axis labels
    /// beside it never move.
    #[test]
    fn a_vectors_components_keep_one_width() {
        let inspector_metrics = style::editor_tokens().inspector;
        let field_values = [
            FieldValue::F32(1.0),
            FieldValue::F32(-123_456.75),
            FieldValue::F32(0.000_125),
        ];
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut widths = Vec::new();
        run_pass(&egui_context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.set_max_width(360.0);
                for value in &field_values {
                    let row = ui.horizontal_wrapped(|ui| {
                        ui.allocate_ui_with_layout(
                            egui::vec2(
                                inspector_metrics.vector_field_width,
                                style::editor_metrics().row_height,
                            ),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                draw_fixed_width_field(ui, value, None, Some(1));
                            },
                        );
                    });
                    widths.push(row.response.rect.width());
                }
            });
        });
        assert_eq!(
            widths[0], widths[1],
            "a long value widens the row: {widths:?}"
        );
        assert_eq!(
            widths[0], widths[2],
            "a value with many decimals widens the row: {widths:?}"
        );
        assert!(
            widths[0] <= inspector_metrics.vector_field_width + 8.0,
            "the row stays the width of its group: {widths:?}"
        );
        // The same value in a plain row does grow the row. That growth is what the
        // fixed-width field in a vector row prevents.
        let mut plain_width = 0.0f32;
        run_pass(&egui_context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.set_max_width(360.0);
                let row = ui.horizontal_wrapped(|ui| {
                    draw_scalar_edit(ui, &field_values[1], Some(1));
                });
                plain_width = row.response.rect.width();
            });
        });
        assert!(
            plain_width > widths[1],
            "an unconstrained editor already fits its value ({plain_width} vs {})",
            widths[1]
        );
    }

    /// A row of three components with `label`.
    fn build_test_row(label: &str, can_link_components: bool) -> VectorRow<'_> {
        VectorRow {
            label,
            tooltip: None,
            component_count: 3,
            can_link_components,
            link_id: build_vector_link_id("tests::Transform", label),
        }
    }

    /// Queues an edit of the second component of a `[1.0, 2.0, 3.0]` scale to
    /// `edited_value` on a row whose link is closed, and returns the commands
    /// it queued.
    fn queue_test_edit(
        can_link_components: bool,
        edited_value: f32,
        phase: FieldEditPhase,
    ) -> Vec<EditorCommand> {
        let egui_context = egui::Context::default();
        let mut engine = Engine::new();
        let entity = engine
            .world_mut()
            .create_entity()
            .build()
            .expect("entity builds");
        let component = ComponentView {
            asset_labels: Vec::new(),
            entity_labels: Vec::new(),
            type_name: "tests::Transform".to_string(),
            persistable: true,
            editable: true,
            fields: Vec::new(),
            field_values: vec![FieldValue::Array(
                [1.0, 2.0, 3.0].map(FieldValue::F32).to_vec(),
            )],
        };
        let leaves: Vec<inspector::RowLeaf> = (0..3)
            .map(|element_index| inspector::RowLeaf {
                field_index: 0,
                field_name: "scale".to_string(),
                element_index: Some(element_index),
            })
            .collect();
        let vector_row = build_test_row("scale", can_link_components);
        let mut vector_link = VectorLink::default();
        vector_link.modify_linked = true;
        vector_link.store(&egui_context, vector_row.link_id);
        let mut pending = PendingEditorCommands::default();
        queue_vector_edit(
            &egui_context,
            &mut pending,
            &vector_row,
            &VectorEditTarget {
                target_entities: &[entity],
                primary_entity: entity,
                component: &component,
                leaves: &leaves,
            },
            1,
            FieldEditResponse {
                field_value: FieldValue::F32(edited_value),
                phase,
            },
        );
        assert_eq!(pending.batches.len(), 1, "one edit is one recorded step");
        pending.batches[0].commands.clone()
    }

    /// Reads the element values a list of array writes holds, in order.
    fn read_written_elements(commands: &[EditorCommand]) -> Vec<(usize, FieldValue)> {
        commands
            .iter()
            .map(|command| match command {
                EditorCommand::SetArrayElement { index, value, .. } => (*index, value.clone()),
                other => panic!("the edit writes array elements, not {other:?}"),
            })
            .collect()
    }

    /// A linked row writes a typed number to every component and adds a drag's
    /// distance to each. A row that cannot be linked ignores a kept link.
    #[test]
    fn a_linked_edit_writes_every_component() {
        for (can_link_components, edited_value, phase, expected_elements) in [
            (
                true,
                5.0,
                FieldEditPhase::Committed,
                vec![(0, 5.0), (1, 5.0), (2, 5.0)],
            ),
            (
                true,
                2.5,
                FieldEditPhase::Interactive,
                vec![(0, 1.5), (1, 2.5), (2, 3.5)],
            ),
            (false, 5.0, FieldEditPhase::Committed, vec![(1, 5.0)]),
        ] {
            let commands = queue_test_edit(can_link_components, edited_value, phase);
            let expected_elements: Vec<(usize, FieldValue)> = expected_elements
                .into_iter()
                .map(|(component_index, number)| (component_index, FieldValue::F32(number)))
                .collect();
            assert_eq!(read_written_elements(&commands), expected_elements);
        }
    }

    /// The lock button stands right after the label's text, and a click on it
    /// links the components. A row that cannot be linked has no button.
    #[test]
    fn the_lock_button_links_the_components() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let draw_and_find_buttons = |can_link_components: bool, events: Vec<egui::Event>| {
            let mut debugger = EditorUiDebugger::default();
            debugger.set_enabled(true);
            begin_pass(&debugger);
            run_pass_with(&egui_context, events, &mut |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    draw_vector_row(
                        ui,
                        &build_test_row("scale", can_link_components),
                        &mut |ui, axis| {
                            draw_fixed_width_field(ui, &FieldValue::F32(1.0), None, Some(axis));
                        },
                    );
                });
            });
            end_pass(&mut debugger);
            debugger
                .elements
                .iter()
                .filter(|recorded_element| recorded_element.role == ElementRole::IconButton)
                .map(|recorded_element| recorded_element.rect)
                .collect::<Vec<_>>()
        };
        assert!(draw_and_find_buttons(false, Vec::new()).is_empty());
        let button_rects = draw_and_find_buttons(true, Vec::new());
        assert_eq!(button_rects.len(), 1);
        let read_link =
            || VectorLink::load(&egui_context, build_test_row("scale", true).link_id).modify_linked;
        assert!(!read_link());
        for expected_link in [true, false] {
            draw_and_find_buttons(true, click_events_at(button_rects[0].center()));
            assert_eq!(read_link(), expected_link);
        }
    }

    /// The lock button stands on the selection's fill while the components are
    /// linked, and on none while they are not.
    #[test]
    fn the_lock_button_is_filled_while_the_components_are_linked() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let inspector_metrics = style::editor_tokens().inspector;
        let button_width =
            inspector_metrics.link_button_size + inspector_metrics.link_button_extra_right_padding;
        let vector_row = build_test_row("scale", true);
        for is_linked in [false, true] {
            let mut vector_link = VectorLink::load(&egui_context, vector_row.link_id);
            vector_link.modify_linked = is_linked;
            vector_link.store(&egui_context, vector_row.link_id);
            let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
                draw_vector_row(ui, &vector_row, &mut |_, _| {});
            });
            frame_output.textures_delta.clear();
            let mut has_selected_button = false;
            visit_painted_shapes(&frame_output.shapes, |shape| {
                if let egui::Shape::Rect(rect_shape) = shape {
                    has_selected_button |= rect_shape.fill == style::selection()
                        && (rect_shape.rect.width() - button_width).abs() < 0.01;
                }
            });
            assert_eq!(has_selected_button, is_linked);
        }
    }

    /// A vector row's component field fills its slot and keeps its number at the
    /// left, right after the axis tab.
    #[test]
    fn a_vector_field_keeps_its_number_beside_the_axis_tab() {
        let inspector_metrics = style::editor_tokens().inspector;
        let tab_right = style::editor_tokens().field.border_width
            + inspector_metrics.axis_tab_width
            + inspector_metrics.axis_tab_gap;
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let component_values = [
            FieldValue::F32(1.5),
            FieldValue::F32(-2.25),
            FieldValue::F32(0.75),
        ];
        let mut field_rects: Vec<egui::Rect> = Vec::new();
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui(egui::vec2(420.0, 80.0), |ui| {
                    draw_vector_row(
                        ui,
                        &build_test_row("Position", false),
                        &mut |slot_ui, axis| {
                            field_rects.push(egui::Rect::from_min_size(
                                slot_ui.cursor().min,
                                egui::vec2(
                                    slot_ui.available_width(),
                                    style::editor_metrics().row_height,
                                ),
                            ));
                            draw_fixed_width_field(
                                slot_ui,
                                &component_values[axis],
                                None,
                                Some(axis),
                            );
                        },
                    );
                });
            });
        });
        frame_output.textures_delta.clear();
        let painted_text_rects = collect_painted_text_rects(&frame_output.shapes);
        for (axis, field_rect) in field_rects.iter().enumerate() {
            let number_rect = painted_text_rects
                .iter()
                .find(|rect| {
                    field_rect.x_range().contains(rect.center().x)
                        && field_rect.y_range().contains(rect.center().y)
                })
                .unwrap_or_else(|| panic!("component {axis} paints its number inside its field"));
            let left_gap = number_rect.left() - field_rect.left();
            let right_gap = field_rect.right() - number_rect.right();
            assert!(
                (left_gap - tab_right).abs() <= 1.0,
                "component {axis}'s number starts {left_gap} points from the field's left edge"
            );
            assert!(
                right_gap > left_gap,
                "component {axis}'s number sits left in the field: {left_gap} points on the left, {right_gap} on the right"
            );
        }
    }

    /// In a panel narrower than the label column plus roomy fields, a row keeps
    /// its label column and squashes its fields. A scalar row and a three-axis row
    /// both end inside the panel instead of running past its edge.
    #[test]
    fn a_narrow_panel_squashes_fields_and_keeps_labels() {
        let row_metrics = style::editor_metrics();
        const PANEL_WIDTH: f32 = 230.0;
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let field_values = [
            FieldValue::F32(1.5),
            FieldValue::F32(-123_456.75),
            FieldValue::F32(0.25),
        ];
        let mut label_width = 0.0f32;
        let mut row_rights = Vec::new();
        let mut panel_right = 0.0f32;
        run_pass(&egui_context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui(egui::vec2(PANEL_WIDTH, 200.0), |ui| {
                    panel_right = ui.max_rect().right();
                    label_width = label_column_width(ui);
                    let scalar_row = ui.horizontal(|ui| {
                        draw_label_cell(ui, "gravity_scale", None);
                        add_label_gap(ui);
                        draw_fixed_width_field(ui, &field_values[1], None, None);
                    });
                    row_rights.push(scalar_row.response.rect.right());
                    let vector_rows = ui.vertical(|ui| {
                        draw_vector_row(
                            ui,
                            &build_test_row("linear_velocity", true),
                            &mut |ui, axis| {
                                draw_fixed_width_field(ui, &field_values[axis], None, Some(axis));
                            },
                        );
                    });
                    row_rights.push(vector_rows.response.rect.right());
                });
            });
        });
        assert_eq!(
            label_width, row_metrics.label_column_min_width,
            "the labels keep their column"
        );
        for right in &row_rights {
            assert!(
                *right <= panel_right + 0.5,
                "a row runs past the panel's edge: rows end at {row_rights:?}, the panel at {panel_right}"
            );
        }
    }
}
