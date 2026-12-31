//! The Inspector tab: the selection's components and their rows.
//!
//! # Responsibilities
//!
//! - `draw_inspector_panel` and `draw_inspector_header`: the selected entity's
//!   name and the Add Component popup.
//! - `draw_entity_inspector` and `draw_inspector_section_header`: one
//!   collapsible section per component, with the rows the inspector's row
//!   model asks for.
//! - `draw_inspector_section_commands`: the commands modules place on a
//!   component's header, drawn at the right end of its header bar.
//! - `addable_component_type_names`: the components the Add popup and the
//!   component menu offer.
//!
//! The globs below are absolute paths, so a patch crate resolves them too.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

// =============================================================================
// Types
// =============================================================================

// =============================================================================
// Free Functions
// =============================================================================

/// Draws the Inspector tab for the one subject the selection names. With
/// nothing selected it draws a centred, muted `No selection`. An entity draws
/// its header and component sections, an asset its kind and import settings,
/// and a resource its fields.
///
/// The tab logs `inspector state` at debug once per subject change, naming
/// the state and its subject. Every edit the tab queues is recorded as a
/// `SetComponentField`, `SetArrayElement`, `SetFieldAsset`, `SetFieldEntity`,
/// `SetResourceField` or `SetAssetSettings` command, or as `AddComponent` or
/// `RemoveComponent` from the component pickers. Each widget's edits share one
/// coalesce key, so one drag or one typing run becomes a single undo step.
#[pill_hot_fn]
pub fn draw_inspector_panel(
    ui: &mut egui::Ui,
    editor_snapshot: &EditorSnapshot,
    editor_selection: &EditorSelection,
    pending_editor_commands: &mut PendingEditorCommands,
    overlay_regions: &mut Vec<ShellRect>,
    inspector_session: &mut InspectorSession,
    placement_host: &mut PlacementHost<'_>,
) {
    // This tab has no scroll area of its own. The dock already wraps the tab
    // body in one, and a nested area sizes itself to its content instead of
    // the body, so its rows would fall outside the scrolled region. The
    // dock's area clips to the visible body, which is logged once per
    // placement for a scripted run to aim at.
    let body_rect = ui.clip_rect();
    if log_rect_once(
        &mut inspector_session.body_rect,
        inspector_session.should_log_rects,
        (),
        body_rect,
        true,
    )
    .is_some()
    {
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            min_x = body_rect.min.x,
            min_y = body_rect.min.y,
            max_x = body_rect.max.x,
            max_y = body_rect.max.y,
            "inspector body rect"
        );
    }
    let subject = editor_selection.inspector_state();
    // The row log and the remembered rectangles belong to the subject on
    // screen. When the subject changes, forget both. A stale row model could
    // hide the new subject's rows, and a remembered rectangle could point a
    // click at a section that is no longer there.
    if inspector_session.last_drawn_subject.as_ref() != Some(&subject) {
        let state_name = match &subject {
            InspectorState::None => "none",
            InspectorState::Entity(_) => "entity",
            InspectorState::Asset(_) => "asset",
            InspectorState::Resource(_) => "resource",
        };
        let subject_name = match &subject {
            InspectorState::None => "none".to_string(),
            InspectorState::Entity(entity) => entity.to_string(),
            InspectorState::Asset(path) => path.clone(),
            InspectorState::Resource(name) => name.clone(),
        };
        inspector_session.last_drawn_subject = Some(subject.clone());
        inspector_session.row_models.clear();
        inspector_session.clear_geometry();
        // The new subject's fields reuse the old one's egui ids, so a text
        // still being typed would otherwise show up on the new subject.
        number_field::clear_number_drafts(ui.ctx());
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            state = state_name,
            subject = subject_name.as_str(),
            "inspector state"
        );
    }
    match &subject {
        InspectorState::None => {
            ui.centered_and_justified(|ui| {
                ui.label(egui::RichText::new("No selection").color(style::text_muted()));
            });
        }
        InspectorState::Entity(entity) => {
            match editor_snapshot
                .primary_entity_detail
                .as_ref()
                .filter(|detail| detail.entity == *entity)
            {
                Some(detail) => {
                    draw_inspector_header(
                        ui,
                        editor_snapshot,
                        detail,
                        pending_editor_commands,
                        overlay_regions,
                        inspector_session,
                    );
                    draw_entity_inspector(
                        ui,
                        editor_snapshot,
                        detail,
                        pending_editor_commands,
                        overlay_regions,
                        inspector_session,
                        placement_host,
                    );
                    // The strip below the rows owns the component menu,
                    // because there is no section heading to attach it to. A
                    // right-click there only offers the Add Component submenu.
                    let empty_area_response =
                        ui.allocate_response(empty_strip_size(ui), egui::Sense::click());
                    open_context_menu(
                        "inspector",
                        &empty_area_response,
                        overlay_regions,
                        &mut |ui| {
                            draw_component_menu_items(
                                ui,
                                editor_snapshot,
                                detail,
                                None,
                                pending_editor_commands,
                                placement_host,
                            )
                        },
                    );
                }
                None => {
                    ui.label(format!("entity {entity} is not alive"));
                }
            }
        }
        InspectorState::Asset(key) => {
            draw_asset_inspector(
                ui,
                editor_snapshot,
                key,
                pending_editor_commands,
                overlay_regions,
                inspector_session,
            );
        }
        InspectorState::Resource(name) => {
            if let Some(view) = editor_snapshot
                .resources
                .iter()
                .find(|view| view.name == *name)
            {
                draw_resource_section(ui, &editor_snapshot.icons, view, pending_editor_commands);
            }
        }
    }
}

/// Draws the asset subject: the header with the asset's file name and type,
/// then its import settings as editable rows. The header's tooltip holds the
/// asset's whole path.
///
/// When the selection names an asset the snapshot does not list, the tab
/// draws `asset {key} is not listed` instead of staying empty.
pub fn draw_asset_inspector(
    ui: &mut egui::Ui,
    editor_snapshot: &EditorSnapshot,
    selected_asset_key: &str,
    pending_editor_commands: &mut PendingEditorCommands,
    overlay_regions: &mut Vec<ShellRect>,
    inspector_session: &mut InspectorSession,
) {
    let Some(asset_detail) = editor_snapshot
        .asset_detail
        .as_ref()
        .filter(|detail| detail.key().as_str() == selected_asset_key)
    else {
        ui.label(format!("asset {selected_asset_key} is not listed"));
        return;
    };
    let editor_tokens = style::editor_tokens();
    let inspector_header_metrics = editor_tokens.inspector_header;
    let asset_key = asset_detail.key();
    let file_name = asset_key.rsplit('/').next().unwrap_or(&asset_key);
    let standalone_tag = asset_detail
        .listing_row
        .standalone
        .then(|| tag::Tag::new("Standalone"));
    draw_subject_header(
        ui,
        SubjectHeader {
            icon: asset_icon(&asset_detail.listing_row, &editor_snapshot.icons),
            name: file_name,
            name_tooltip: Some(&asset_key),
            second_line_height: if standalone_tag.is_some() {
                editor_tokens.tag.height
            } else {
                inspector_header_metrics.second_line_height
            },
        },
        &mut |ui| {
            // The tag keeps its whole width, so a long type name is cut
            // before it.
            ui.spacing_mut().item_spacing.x = inspector_header_metrics.tag_gap;
            let tag_width = standalone_tag.map_or(0.0, |standalone_tag| {
                standalone_tag.measure_size(ui).x + inspector_header_metrics.tag_gap
            });
            let type_width = ui.available_width() - tag_width;
            draw_second_line_text(ui, asset_detail.listing_row.kind.text(), type_width);
            if let Some(standalone_tag) = standalone_tag {
                tag::add_tag(ui, standalone_tag);
            }
        },
        &mut |_ui| {},
    );
    // A module's resource is shown as it is. Every row only reads, and
    // nothing here can repoint it.
    if asset_detail.listing_row.read_only {
        // Log the read-only notice once per asset per session. The tab
        // redraws every frame, so the drawn notice is there all the time
        // and a suite has no single moment to wait for; this line marks
        // the first draw.
        if inspector_session
            .logged_notice_keys
            .insert(asset_detail.key())
        {
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                asset = asset_detail.key().as_str(),
                "inspector row kind=asset-read-only"
            );
        }
        ui.label(
            egui::RichText::new("provided by the engine - read-only")
                .weak()
                .italics(),
        );
    }
    // A document with no keys and no reference fields has nothing to draw.
    let has_settings = |settings: &&JsonValue| {
        !asset_detail.references.is_empty()
            || settings
                .as_object()
                .is_none_or(|entries| !entries.is_empty())
    };
    match asset_detail
        .import_settings_document
        .as_ref()
        .filter(has_settings)
    {
        Some(settings) => draw_asset_settings_rows(
            ui,
            &asset_detail.key(),
            settings,
            &asset_detail.references,
            &mut SettingsWalk {
                asset_type_name: asset_detail.listing_row.kind.text(),
                assets: &editor_snapshot.assets,
                engine_assets: &editor_snapshot.engine_assets,
                icons_declared: &editor_snapshot.icons,
                pending_editor_commands,
                inspector_session,
                overlay_regions,
                asset_field_decorators: asset_detail.decorators.as_slice(),
                read_only: asset_detail.listing_row.read_only,
            },
        ),
        None => {
            ui.label(egui::RichText::new("no editable settings").weak().italics());
        }
    }
}

/// Draws the Inspector's top row: the entity's icon tile, its name with the
/// component count under it, and the Add Component button aligned to the
/// right. The button opens and closes the popup that lists the components it
/// can attach.
pub fn draw_inspector_header(
    ui: &mut egui::Ui,
    editor_snapshot: &EditorSnapshot,
    entity_detail: &EntityDetail,
    pending_editor_commands: &mut PendingEditorCommands,
    overlay_regions: &mut Vec<ShellRect>,
    inspector_session: &mut InspectorSession,
) {
    let entity_name = format!("entity {}", entity_detail.entity);
    let component_count_text = format_component_count(entity_detail.components.len());
    let subject_header_placement = draw_subject_header(
        ui,
        SubjectHeader {
            icon: icons::Icon::Circle,
            name: &entity_name,
            name_tooltip: None,
            second_line_height: style::editor_tokens().inspector_header.second_line_height,
        },
        &mut |ui| {
            draw_second_line_text(ui, &component_count_text, ui.available_width());
        },
        &mut |ui| {
            let add_button_response = tooltip::on_hover_text(
                icons::add_icon_button(
                    ui,
                    icons::IconButton::new(icons::Icon::Plus, "")
                        .filled_at_rest()
                        .fixed_size(egui::Vec2::from(
                            style::editor_tokens().inspector.add_button_size,
                        ))
                        .active(inspector_session.is_add_popup_open),
                ),
                "Add Component",
            );
            if log_rect_once(
                &mut inspector_session.add_button_rect,
                true,
                "add",
                add_button_response.rect,
                true,
            )
            .is_some()
            {
                pill_core::debug!(
                    target: telemetry_target::EDITOR,
                    x = add_button_response.rect.min.x,
                    y = add_button_response.rect.min.y,
                    width = add_button_response.rect.width(),
                    height = add_button_response.rect.height(),
                    "inspector add rect"
                );
            }
            if add_button_response.clicked() {
                inspector_session.is_add_popup_open = !inspector_session.is_add_popup_open;
                if inspector_session.is_add_popup_open {
                    pill_core::debug!(
                        target: telemetry_target::EDITOR,
                        "inspector add opened"
                    );
                }
            }
        },
    );
    // Report the row once per placement, so a suite can check the icon and the
    // name without reading pixels.
    let header_rect = subject_header_placement
        .icon_rect
        .union(subject_header_placement.name_rect);
    if inspector_session.header_row_geometry.is_none_or(
        |(logged_rect, logged_icon_size, logged_text_size)| {
            !LoggedRects::<String>::is_same_placement(logged_rect, header_rect)
                || logged_icon_size != subject_header_placement.icon_rect.width()
                || logged_text_size != subject_header_placement.name_text_size
        },
    ) {
        inspector_session.header_row_geometry = Some((
            header_rect,
            subject_header_placement.icon_rect.width(),
            subject_header_placement.name_text_size,
        ));
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            x = header_rect.min.x,
            y = header_rect.min.y,
            width = header_rect.width(),
            height = header_rect.height(),
            icon = subject_header_placement.icon_rect.width(),
            font = subject_header_placement.name_text_size,
            "inspector header"
        );
    }
    if inspector_session.is_add_popup_open {
        draw_inspector_add_popup(
            ui,
            editor_snapshot,
            entity_detail,
            pending_editor_commands,
            overlay_regions,
            inspector_session,
        );
    }
}

/// Draws the Add Component popup, opened under the `+` button. It lists every
/// registered addable component the entity does not carry yet; a pick queues
/// the recorded `add {short}` step that the component menu and the scripted
/// channel also queue.
pub fn draw_inspector_add_popup(
    ui: &mut egui::Ui,
    editor_snapshot: &EditorSnapshot,
    entity_detail: &EntityDetail,
    pending_editor_commands: &mut PendingEditorCommands,
    overlay_regions: &mut Vec<ShellRect>,
    inspector_session: &mut InspectorSession,
) {
    let Some(add_button_rect) = inspector_session.add_button_rect.get(&"add") else {
        return;
    };
    let addable_component_type_names = addable_component_type_names(editor_snapshot, entity_detail);
    let mut picked_component_type_name = None;
    let area = egui::Area::new(egui::Id::new("pill_editor_shell.inspector_add"))
        .order(egui::Order::Foreground)
        .fixed_pos(egui::pos2(
            add_button_rect.max.x - 220.0,
            add_button_rect.max.y + 2.0,
        ))
        .show(ui.ctx(), |ui| {
            show_frame(
                ui,
                ElementRole::Frame,
                "component menu",
                egui::Frame::popup(ui.style()),
                |ui| {
                    ui.set_min_width(style::editor_tokens().inspector.add_popup_min_width);
                    egui::ScrollArea::vertical()
                        .max_height(style::editor_tokens().inspector.add_popup_max_height)
                        .show(ui, |ui| {
                            if addable_component_type_names.is_empty() {
                                ui.label(egui::RichText::new("every component is attached").weak());
                            }
                            for type_name in &addable_component_type_names {
                                let label_response = ui.selectable_label(
                                    false,
                                    icons::build_icon_label_text(
                                        editor_icons::resolve_component_icon(
                                            &editor_snapshot.icons,
                                            type_name,
                                        ),
                                        inspector::format_component_label(type_name),
                                    ),
                                );
                                if log_rect_once(
                                    &mut inspector_session.add_entry_rects,
                                    true,
                                    type_name.to_string(),
                                    label_response.rect,
                                    false,
                                )
                                .is_some()
                                {
                                    pill_core::debug!(
                                        target: telemetry_target::EDITOR,
                                        component = type_name,
                                        x = label_response.rect.min.x,
                                        y = label_response.rect.min.y,
                                        width = label_response.rect.width(),
                                        height = label_response.rect.height(),
                                        "inspector add entry"
                                    );
                                }
                                if label_response.clicked() {
                                    picked_component_type_name = Some((*type_name).to_string());
                                    ui.close();
                                }
                            }
                        });
                },
            );
        });
    // The popup floats over the panels, so the frame must treat a press inside
    // it as the UI's and never as a scene pick.
    overlay_regions.push(to_shell_rect(area.response.rect));
    if let Some(type_name) = picked_component_type_name {
        let (command, label) = inspector::build_component_add(entity_detail.entity, &type_name);
        pending_editor_commands.push_recorded(vec![command], label, None);
        inspector_session.is_add_popup_open = false;
    } else if addable_component_type_names.is_empty() {
        // Nothing to pick. The popup stays open, and the next click on the
        // button or a press outside closes it.
    }
    // Any pointer press outside the button and outside the popup closes it,
    // whatever button it was.
    let pointer_pressed_outside = ui.ctx().input(|input| {
        input.pointer.any_pressed()
            && input.pointer.interact_pos().is_some_and(|position| {
                !add_button_rect.contains(position) && !area.response.rect.contains(position)
            })
    });
    if pointer_pressed_outside {
        inspector_session.is_add_popup_open = false;
    }
}

/// Returns the components the entity can still take: every registered one
/// that is marked addable and that the entity does not carry yet.
pub fn addable_component_type_names<'a>(
    editor_snapshot: &'a EditorSnapshot,
    entity_detail: &EntityDetail,
) -> Vec<&'a str> {
    editor_snapshot
        .components
        .iter()
        .filter(|registered| registered.addable)
        .filter(|registered| {
            !entity_detail
                .components
                .iter()
                .any(|carried| carried.type_name == registered.type_name)
        })
        .map(|registered| registered.type_name.as_str())
        .collect()
}

/// Draws one entity's components as collapsible sections. Each one has a
/// header bar (a caret, the component's duotone icon and its label) that
/// toggles the section and opens the component menu on a right-click, then
/// the rows the inspector's row model asks for. The actions modules registered
/// on a component's Inspector header sit at the right end of its bar.
pub fn draw_entity_inspector(
    ui: &mut egui::Ui,
    editor_snapshot: &EditorSnapshot,
    entity_detail: &EntityDetail,
    pending_editor_commands: &mut PendingEditorCommands,
    overlay_regions: &mut Vec<ShellRect>,
    inspector_session: &mut InspectorSession,
    placement_host: &mut PlacementHost<'_>,
) {
    for component in &entity_detail.components {
        let collapsed = inspector_session
            .collapsed_type_names
            .contains(&component.type_name);
        let command_count = header_commands(placement_host.commands, &component.type_name).count();
        let (header_response, commands_rect) = draw_inspector_section_header(
            ui,
            &editor_snapshot.icons,
            component,
            collapsed,
            inspector_session,
            command_count,
        );
        // Drawn after the bar's own click area, so a command's button sits on
        // top of it and a click on the button never toggles the section.
        if let Some(commands_rect) = commands_rect {
            draw_inspector_section_commands(
                ui,
                commands_rect,
                entity_detail.entity,
                &component.type_name,
                placement_host,
                inspector_session,
            );
        }
        open_context_menu("inspector", &header_response, overlay_regions, &mut |ui| {
            draw_component_menu_items(
                ui,
                editor_snapshot,
                entity_detail,
                Some(component.type_name.as_str()),
                pending_editor_commands,
                placement_host,
            )
        });
        if header_response.clicked() {
            if collapsed {
                inspector_session
                    .collapsed_type_names
                    .remove(&component.type_name);
            } else {
                inspector_session
                    .collapsed_type_names
                    .insert(component.type_name.clone());
            }
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                component = component.type_name.as_str(),
                collapsed = !collapsed,
                "inspector section"
            );
        }
        if collapsed {
            continue;
        }
        if !component.editable {
            ui.label(egui::RichText::new("no editable fields").weak().italics());
            ui.add_space(style::editor_tokens().inspector.read_only_gap);
            continue;
        }
        let (mut rows, target_entities) = inspector::take_component_rows(
            inspector_session,
            component,
            &editor_snapshot.selected_details,
            entity_detail.entity,
        );
        for cached_row in &mut rows {
            draw_inspector_field_row(
                ui,
                &editor_snapshot.icons,
                entity_detail.entity,
                component,
                &cached_row.row,
                &mut cached_row.logged_lines,
                &target_entities,
                &editor_snapshot.selected_details,
                &editor_snapshot.assets,
                &editor_snapshot.engine_assets,
                &editor_snapshot.entities,
                pending_editor_commands,
                inspector_session,
                overlay_regions,
            );
        }
        inspector::store_component_rows(
            inspector_session,
            component.type_name.as_str(),
            rows,
            target_entities,
        );
        ui.add_space(style::editor_tokens().inspector.component_gap);
    }
}

/// Draws one component section's header through the shared section header
/// (`section::draw_section_header`): the band, the foldout caret, the
/// component's duotone icon and its label.
///
/// Returns the header's response and, when `command_count` is above zero, the
/// space reserved at its right end for that many Inspector header actions.
/// The whole header is clickable, and the caller toggles the section when the
/// response reports a click. The header logs its rectangle once per placement.
pub fn draw_inspector_section_header(
    ui: &mut egui::Ui,
    declared_icon_registry: &editor_icons::IconRegistry,
    component: &ComponentView,
    collapsed: bool,
    inspector_session: &mut InspectorSession,
    command_count: usize,
) -> (egui::Response, Option<egui::Rect>) {
    let inspector_metrics = style::editor_tokens().inspector;
    // The actions sit side by side, each one square, with the row's spacing
    // between them.
    let actions_width = if command_count > 0 {
        command_count as f32 * inspector_metrics.action_size
            + (command_count - 1) as f32 * ui.spacing().item_spacing.x
    } else {
        0.0
    };
    let section_header = section::draw_section_header(
        ui,
        &component.type_name,
        inspector::format_component_label(&component.type_name),
        None,
        Some(editor_icons::resolve_component_icon(
            declared_icon_registry,
            &component.type_name,
        )),
        collapsed,
        actions_width,
    );
    let section_rect = section_header.response.rect;
    if log_rect_once(
        &mut inspector_session.section_rects,
        true,
        component.type_name.clone(),
        section_rect,
        false,
    )
    .is_some()
    {
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            component = component.type_name.as_str(),
            x = section_rect.min.x,
            y = section_rect.min.y,
            width = section_rect.width(),
            height = section_rect.height(),
            "inspector section rect"
        );
    }
    (section_header.response, section_header.actions_rect)
}

/// Draws the commands the modules placed on one component's header into the
/// space its header bar reserved, right to left in registration order.
///
/// Each command draws from data - its icon, title and the state published for
/// this entity and component - or through the draw function its module
/// registered for that command and place. A click joins the pass's invocation
/// list, which the executable hands to the module that owns the id.
pub fn draw_inspector_section_commands(
    ui: &mut egui::Ui,
    commands_rect: egui::Rect,
    entity: Entity,
    component_type_name: &str,
    placement_host: &mut PlacementHost<'_>,
    inspector_session: &mut InspectorSession,
) {
    // A child that allocates nothing in the parent, so the reserved space is
    // not counted twice in the Inspector's layout.
    let mut buttons_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(commands_rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    // The commands the modules placed on this header, in registration order.
    let target = CommandTarget::Entity {
        entity,
        component: Some(component_type_name.to_string()),
    };
    let matches_slot = |slot: &UiSlot| {
        matches!(slot, UiSlot::InspectorComponentHeader { .. })
            && slot.matches_component(component_type_name)
    };
    let rows = rows_for_slot(
        placement_host.commands,
        placement_host.states,
        &matches_slot,
        &target,
    );
    for command in &rows {
        let Some(slot) = command.placements.iter().find(|slot| matches_slot(slot)) else {
            continue;
        };
        let Some(button_rect) = placement_host.draw_button(&mut buttons_ui, command, slot, &target)
        else {
            continue;
        };
        let rect_key = format!("{component_type_name}@{}", command.id);
        remember_command_rect(
            &mut inspector_session.command_rects,
            inspector_session.should_log_rects,
            &rect_key,
            &command.id,
            slot,
            button_rect,
        );
    }
}

/// Returns the registered commands that place a button on the header of
/// `component_type_name`.
pub fn header_commands<'a>(
    commands: &'a [CommandView],
    component_type_name: &'a str,
) -> impl Iterator<Item = &'a CommandView> + 'a {
    commands.iter().filter(move |command| {
        command.placements.iter().any(|slot| {
            matches!(slot, UiSlot::InspectorComponentHeader { .. })
                && slot.matches_component(component_type_name)
        })
    })
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;
    use pill_engine::Engine;

    /// One entity and a snapshot that holds both its detail and an asset's detail,
    /// so a test can select either subject over the same snapshot.
    #[cfg(test)]
    fn inspector_subject_fixture() -> (Entity, EditorSnapshot) {
        use pill_editor_core::editor_state::{
            AssetDetail, AssetKind, AssetListing, ComponentFieldView, ComponentView, EntityDetail,
        };
        let mut engine = Engine::new();
        let entity = engine
            .world_mut()
            .create_entity()
            .build()
            .expect("entity builds");
        let mut editor_snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        editor_snapshot.primary_entity_detail = Some(EntityDetail {
            entity,
            components: vec![ComponentView {
                asset_labels: Vec::new(),
                entity_labels: Vec::new(),
                type_name: "tests::Health".to_string(),
                persistable: false,
                editable: true,
                fields: vec![ComponentFieldView {
                    name: "current".to_string(),
                    decorators: Vec::new(),
                }],
                field_values: vec![FieldValue::F32(3.0)],
            }],
        });
        editor_snapshot.asset_detail = Some(AssetDetail {
            listing_row: AssetListing {
                root: String::new(),
                path: "textures/rock.png".to_string(),
                read_only: false,
                kind: AssetKind::Type("file".to_string()),
                standalone: false,
                has_meta: false,
                guid: None,
            },
            import_settings_document: Some(serde_json::json!({ "mips": 4 })),
            references: Vec::new(),
            decorators: Vec::new(),
        });
        (entity, editor_snapshot)
    }

    /// The Add list the popup and the component menu share offers only components
    /// that are registered as addable and that the entity does not carry yet.
    #[test]
    fn the_addable_list_omits_the_components_the_entity_carries() {
        let mut engine = Engine::new();
        engine
            .world_mut()
            .create_entity()
            .build()
            .expect("entity builds");
        let mut editor_snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        editor_snapshot.components = vec![
            pill_editor_core::editor_state::RegisteredComponent {
                type_name: "demo::Carried".to_string(),
                addable: true,
            },
            pill_editor_core::editor_state::RegisteredComponent {
                type_name: "demo::Missing".to_string(),
                addable: true,
            },
            pill_editor_core::editor_state::RegisteredComponent {
                type_name: "demo::NotAddable".to_string(),
                addable: false,
            },
        ];
        let entity_detail = EntityDetail {
            entity: Entity::from_raw(1, 0),
            components: vec![ComponentView {
                type_name: "demo::Carried".to_string(),
                persistable: false,
                editable: true,
                fields: Vec::new(),
                field_values: Vec::new(),
                asset_labels: Vec::new(),
                entity_labels: Vec::new(),
            }],
        };
        assert_eq!(
            addable_component_type_names(&editor_snapshot, &entity_detail),
            vec!["demo::Missing"],
            "a carried component is not offered again, and neither is a non-addable one"
        );
    }

    /// Nothing selected paints `No selection` centred in the tab.
    #[test]
    fn the_inspector_paints_no_selection_centred_in_the_tab() {
        let editor_snapshot = EditorSnapshot::default();
        let editor_selection = EditorSelection::default();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let (painted_texts, tab_rect) =
            draw_inspector_in_tab(&egui_context, &editor_snapshot, &editor_selection);
        let (_, label_rect) = painted_texts
            .iter()
            .find(|(text, _)| text.as_str() == "No selection")
            .expect("the none state paints `No selection`");
        let label_center = label_rect.center();
        let tab_center = tab_rect.center();
        assert!(
            (label_center.x - tab_center.x).abs() <= 1.5
                && (label_center.y - tab_center.y).abs() <= 1.5,
            "the label's center {label_center:?} is not the tab's center {tab_center:?}"
        );
    }

    /// The entity state paints the entity header and no asset section.
    #[test]
    fn the_inspector_paints_only_the_entity_subject() {
        let (entity, editor_snapshot) = inspector_subject_fixture();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut editor_selection = EditorSelection::default();
        editor_selection.select_only(entity);
        let (painted_texts, tab_rect) =
            draw_inspector_in_tab(&egui_context, &editor_snapshot, &editor_selection);
        let entity_header_text = format!("entity {entity}");
        assert!(
            painted_texts
                .iter()
                .any(|(text, _)| text.as_str() == entity_header_text.as_str()),
            "the entity state paints the entity header: {painted_texts:?}"
        );
        assert!(
            !painted_texts
                .iter()
                .any(|(text, _)| text.as_str() == "rock.png"),
            "the entity state paints no asset section: {painted_texts:?}"
        );
        assert!(
            painted_texts
                .iter()
                .all(|(_, rect)| tab_rect.contains_rect(*rect)),
            "the entity state paints inside the tab"
        );
    }

    /// The asset state paints the asset section and no entity header.
    #[test]
    fn the_inspector_paints_only_the_asset_subject() {
        let (entity, editor_snapshot) = inspector_subject_fixture();
        assert_eq!(
            editor_snapshot
                .primary_entity_detail
                .as_ref()
                .map(|detail| detail.entity),
            Some(entity),
            "the snapshot carries the entity detail beside the asset detail"
        );
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut editor_selection = EditorSelection::default();
        editor_selection.select_asset("textures/rock.png".to_string());
        let (painted_texts, tab_rect) =
            draw_inspector_in_tab(&egui_context, &editor_snapshot, &editor_selection);
        assert!(
            painted_texts
                .iter()
                .any(|(text, _)| text.as_str() == "rock.png"),
            "the asset state names the asset by its file: {painted_texts:?}"
        );
        assert!(
            painted_texts
                .iter()
                .any(|(text, _)| text.as_str() == "file"),
            "the asset state paints the asset's type: {painted_texts:?}"
        );
        assert!(
            !painted_texts
                .iter()
                .any(|(text, _)| text.starts_with("entity ")),
            "the asset state paints no entity header: {painted_texts:?}"
        );
        assert!(
            painted_texts
                .iter()
                .all(|(_, rect)| tab_rect.contains_rect(*rect)),
            "the asset state paints inside the tab"
        );
    }

    /// An asset's document is drawn as sections: one named after the asset's
    /// type, then one per group. A parameter is one row under its own name,
    /// whether the asset can be edited or not.
    #[test]
    fn an_assets_settings_are_drawn_as_sections() {
        let (_, mut editor_snapshot) = inspector_subject_fixture();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut editor_selection = EditorSelection::default();
        editor_selection.select_asset("textures/rock.png".to_string());
        for read_only in [false, true] {
            let asset_detail = editor_snapshot
                .asset_detail
                .as_mut()
                .expect("the fixture has an asset");
            asset_detail.listing_row.kind =
                pill_editor_core::editor_state::AssetKind::Type("tests::Paint".to_string());
            asset_detail.listing_row.read_only = read_only;
            asset_detail.import_settings_document = Some(serde_json::json!({
                "parameters": { "gloss": { "Scalar": 0.3 } },
                "offset": [1.0, 2.0],
                "textures": {},
            }));
            asset_detail.references = vec![AssetReferenceField {
                key: "textures.base".to_string(),
                target_type_name: "tests::Texture".to_string(),
                guid: None,
                nested: false,
                label: None,
            }];
            let (painted_texts, _) =
                draw_inspector_in_tab(&egui_context, &editor_snapshot, &editor_selection);
            for expected_text in ["Paint", "Textures", "Parameters", "Offset", "Base", "Gloss"] {
                assert!(
                    painted_texts
                        .iter()
                        .any(|(text, _)| text.as_str() == expected_text),
                    "read_only={read_only}: {expected_text} is drawn: {painted_texts:?}"
                );
            }
            assert!(
                !painted_texts
                    .iter()
                    .any(|(text, _)| text.as_str() == "Scalar"),
                "read_only={read_only}: the variant's name is not a row: {painted_texts:?}"
            );
        }
    }

    /// An asset the snapshot does not list says so instead of leaving the tab
    /// empty.
    #[test]
    fn the_inspector_says_when_the_asset_is_not_listed() {
        let (_, editor_snapshot) = inspector_subject_fixture();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut editor_selection = EditorSelection::default();
        editor_selection.select_asset("textures/missing.png".to_string());
        let (painted_texts, _tab_rect) =
            draw_inspector_in_tab(&egui_context, &editor_snapshot, &editor_selection);
        assert!(
            painted_texts
                .iter()
                .any(|(text, _)| text.as_str() == "asset textures/missing.png is not listed"),
            "an asset the snapshot does not list says so: {painted_texts:?}"
        );
    }

    #[test]
    fn the_inspector_lists_the_selections_components_and_fields() {
        use pill_editor_core::editor_state::ComponentView;
        use pill_editor_core::editor_state::{ComponentFieldView, EntityDetail};
        let mut engine = Engine::new();
        let entity = engine
            .world_mut()
            .create_entity()
            .build()
            .expect("entity builds");
        let entity_detail = EntityDetail {
            entity,
            components: vec![
                ComponentView {
                    asset_labels: Vec::new(),
                    entity_labels: Vec::new(),
                    type_name: "tests::Health".to_string(),
                    persistable: false,
                    editable: true,
                    fields: vec![ComponentFieldView {
                        name: "current".to_string(),
                        decorators: Vec::new(),
                    }],
                    field_values: vec![FieldValue::F32(3.0)],
                },
                ComponentView {
                    asset_labels: Vec::new(),
                    entity_labels: Vec::new(),
                    type_name: "tests::Marker".to_string(),
                    persistable: false,
                    editable: false,
                    fields: Vec::new(),
                    field_values: Vec::new(),
                },
            ],
        };
        assert_eq!(entity_detail.components.len(), 2);
        assert_eq!(entity_detail.components[0].type_name, "tests::Health");
        assert_eq!(
            inspector::format_field_value_text(&entity_detail.components[0].field_values[0]),
            "3"
        );
        // A component with no fields carries an empty field list.
        assert_eq!(entity_detail.components[1].type_name, "tests::Marker");
        assert!(entity_detail.components[1].fields.is_empty());

        // The tab draws each subject without panicking.
        let mut editor_snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        editor_snapshot.primary_entity_detail = Some(entity_detail);
        editor_snapshot.asset_detail = Some(pill_editor_core::editor_state::AssetDetail {
            listing_row: pill_editor_core::editor_state::AssetListing {
                root: String::new(),
                path: "textures/rock.png".to_string(),
                read_only: false,
                kind: pill_editor_core::editor_state::AssetKind::Type("file".to_string()),
                standalone: false,
                has_meta: false,
                guid: None,
            },
            import_settings_document: Some(serde_json::json!({
                "texture_type": "Color",
                "mips": 4,
                "flip_v": false,
                "waves": [{ "amplitude": 1.0 }],
            })),
            references: Vec::new(),
            decorators: Vec::new(),
        });
        let mut editor_selection = EditorSelection::default();
        let mut pending_editor_commands = PendingEditorCommands::default();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut overlay_regions = Vec::new();
        let mut inspector_session = InspectorSession::default();
        // One subject per pass: the entity state draws the components, then the
        // asset state draws the import settings.
        for drawing_asset_subject in [false, true] {
            if drawing_asset_subject {
                editor_selection.select_asset("textures/rock.png".to_string());
            } else {
                editor_selection.select_only(entity);
            }
            run_pass(&egui_context, &mut |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    draw_inspector_panel(
                        ui,
                        &editor_snapshot,
                        &editor_selection,
                        &mut pending_editor_commands,
                        &mut overlay_regions,
                        &mut inspector_session,
                        &mut PlacementHost {
                            commands: &[],
                            states: &pill_editor_core::placements::CommandStates::default(),
                            draws: &pill_editor_core::placements::CommandDraws::default(),
                            invocations: &mut Vec::new(),
                        },
                    );
                });
            });
        }
        assert!(
            pending_editor_commands.batches.is_empty(),
            "drawing queues no edits"
        );
    }

    /// An Inspector `[Range]` field draws the value slider, and a drag on its
    /// track queues the value with the drag's distance added.
    #[test]
    fn the_inspector_range_slider_queues_the_dragged_value() {
        use pill_editor_core::editor_state::{ComponentFieldView, ComponentView, EntityDetail};
        let mut engine = Engine::new();
        let entity = engine
            .world_mut()
            .create_entity()
            .build()
            .expect("entity builds");
        let entity_detail = EntityDetail {
            entity,
            components: vec![ComponentView {
                asset_labels: Vec::new(),
                entity_labels: Vec::new(),
                type_name: "tests::Health".to_string(),
                persistable: false,
                editable: true,
                fields: vec![ComponentFieldView {
                    name: "current".to_string(),
                    decorators: vec![pill_engine::component_registry::FieldDecorator::Range {
                        min: 0.0,
                        max: 10.0,
                    }],
                }],
                field_values: vec![FieldValue::F32(0.0)],
            }],
        };
        let mut editor_snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        editor_snapshot.primary_entity_detail = Some(entity_detail);
        let mut editor_selection = EditorSelection::default();
        editor_selection.select_only(entity);
        let mut pending_editor_commands = PendingEditorCommands::default();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut editor_ui_debugger = EditorUiDebugger::default();
        editor_ui_debugger.set_enabled(true);
        let mut overlay_regions = Vec::new();
        let mut inspector_session = InspectorSession::default();
        begin_pass(&editor_ui_debugger);
        run_pass_with(&egui_context, Vec::new(), &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                draw_inspector_panel(
                    ui,
                    &editor_snapshot,
                    &editor_selection,
                    &mut pending_editor_commands,
                    &mut overlay_regions,
                    &mut inspector_session,
                    &mut PlacementHost {
                        commands: &[],
                        states: &pill_editor_core::placements::CommandStates::default(),
                        draws: &pill_editor_core::placements::CommandDraws::default(),
                        invocations: &mut Vec::new(),
                    },
                );
            });
        });
        end_pass(&mut editor_ui_debugger);

        let recorded_slider_element = editor_ui_debugger
            .elements
            .iter()
            .find(|recorded_element| recorded_element.role == ElementRole::Slider)
            .expect("the range row records its value slider");
        assert_eq!(
            recorded_slider_element.label.as_deref(),
            Some("0"),
            "the slider records the value text it shows"
        );
        assert_eq!(
            recorded_slider_element.drawn_by.map(|origin| origin.name),
            Some("add_value_slider")
        );

        let slider_rect = recorded_slider_element.rect;
        let locate_on_track = |track_fraction: f32| {
            egui::pos2(
                slider_rect.left() + slider_rect.width() * track_fraction,
                slider_rect.center().y,
            )
        };
        // The move after the press adds three tenths of the range.
        for events in [
            click_events_at(locate_on_track(0.5))
                .into_iter()
                .filter(|event| !matches!(event, egui::Event::PointerButton { pressed: false, .. }))
                .collect(),
            vec![egui::Event::PointerMoved(locate_on_track(0.8))],
        ] {
            run_pass_with(&egui_context, events, &mut |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    draw_inspector_panel(
                        ui,
                        &editor_snapshot,
                        &editor_selection,
                        &mut pending_editor_commands,
                        &mut overlay_regions,
                        &mut inspector_session,
                        &mut PlacementHost {
                            commands: &[],
                            states: &pill_editor_core::placements::CommandStates::default(),
                            draws: &pill_editor_core::placements::CommandDraws::default(),
                            invocations: &mut Vec::new(),
                        },
                    );
                });
            });
        }
        assert_eq!(
            pending_editor_commands.batches.len(),
            1,
            "the drag queues one batch"
        );
        assert_eq!(
            pending_editor_commands.batches[0].commands.as_slice(),
            &[EditorCommand::SetComponentField {
                entity,
                component: "tests::Health".to_string(),
                field: "current".to_string(),
                value: FieldValue::F32(3.0),
            }]
        );
    }

    /// The Inspector, drawn the way the dock draws a tab in a narrow tab - a
    /// vertical-only scroll area and the body's margin - lays every row out inside
    /// the tab. Nothing reaches past its right edge, where the dock would clip it.
    #[test]
    fn a_narrow_inspector_tab_lays_everything_out_inside_the_tab() {
        use pill_editor_core::editor_state::{
            AssetDetail, AssetKind, AssetListing, ComponentFieldView, ComponentView, EntityDetail,
        };
        const TAB_WIDTH: f32 = 215.0;
        let mut engine = Engine::new();
        let entity = engine
            .world_mut()
            .create_entity()
            .build()
            .expect("entity builds");
        let build_component_field_view = |name: &str| ComponentFieldView {
            name: name.to_string(),
            decorators: Vec::new(),
        };
        let build_float_array_field_value = |components: &[f32]| {
            FieldValue::Array(
                components
                    .iter()
                    .map(|float_value| FieldValue::F32(*float_value))
                    .collect(),
            )
        };
        let entity_detail = EntityDetail {
            entity,
            components: vec![
                ComponentView {
                    asset_labels: Vec::new(),
                    entity_labels: Vec::new(),
                    type_name: "tests::TransformComponent".to_string(),
                    persistable: true,
                    editable: true,
                    fields: vec![
                        build_component_field_view("translation"),
                        build_component_field_view("rotation"),
                        build_component_field_view("scale"),
                    ],
                    field_values: vec![
                        build_float_array_field_value(&[0.0, 0.0, 0.0]),
                        build_float_array_field_value(&[0.4, 0.8, 0.2, 0.1]),
                        build_float_array_field_value(&[1.0, 1.0, 1.0]),
                    ],
                },
                ComponentView {
                    asset_labels: Vec::new(),
                    entity_labels: Vec::new(),
                    type_name: "tests::MeshRendererComponent".to_string(),
                    persistable: true,
                    editable: true,
                    fields: vec![
                        build_component_field_view("mesh"),
                        build_component_field_view("material"),
                    ],
                    field_values: vec![FieldValue::unset_asset(), FieldValue::unset_asset()],
                },
            ],
        };
        let mut editor_snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        editor_snapshot.primary_entity_detail = Some(entity_detail);
        editor_snapshot.asset_detail = Some(AssetDetail {
            listing_row: AssetListing {
                root: String::new(),
                path: "settings/pill_physics.physics_settings".to_string(),
                read_only: false,
                kind: AssetKind::Type("pill_physics::PhysicsSettingsAsset".to_string()),
                standalone: true,
                has_meta: false,
                guid: None,
            },
            import_settings_document: Some(serde_json::json!({
                "debug_draw": true,
                "fixed_timestep": 0.016666668,
                "gravity": [0.0, -9.81, 0.0],
                "interpolate": false,
                "max_substeps": 8,
            })),
            references: Vec::new(),
            decorators: Vec::new(),
        });
        let mut pending_editor_commands = PendingEditorCommands::default();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut overlay_regions = Vec::new();
        let mut inspector_session = InspectorSession::default();
        // One subject per pass: the entity state and the asset state each fit the
        // narrow tab on their own.
        for drawing_asset_subject in [false, true] {
            let mut editor_selection = EditorSelection::default();
            if drawing_asset_subject {
                editor_selection.select_asset("settings/pill_physics.physics_settings".to_string());
            } else {
                editor_selection.select_only(entity);
            }
            let mut tab_right = 0.0f32;
            let mut content_right = 0.0f32;
            // Two passes: an egui scroll area takes its size from the pass before,
            // so the first pass cannot see the finished size.
            for _ in 0..2 {
                run_pass(&egui_context, &mut |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        ui.allocate_ui(egui::vec2(TAB_WIDTH, 700.0), |ui| {
                            tab_right = ui.max_rect().right();
                            egui::ScrollArea::new([false, true]).show(ui, |ui| {
                                egui::Frame::new()
                                    .inner_margin(egui::Margin::same(4))
                                    .show(ui, |ui| {
                                        ui.style_mut().wrap_mode =
                                            Some(egui::TextWrapMode::Truncate);
                                        draw_inspector_panel(
                                            ui,
                                            &editor_snapshot,
                                            &editor_selection,
                                            &mut pending_editor_commands,
                                            &mut overlay_regions,
                                            &mut inspector_session,
                                            &mut PlacementHost {
                                                commands: &[],
                                                states:
                                                    &pill_editor_core::placements::CommandStates::default(),
                                                draws:
                                                    &pill_editor_core::placements::CommandDraws::default(),
                                                invocations: &mut Vec::new(),
                                            },
                                        );
                                        content_right = ui.min_rect().right();
                                    });
                            });
                        });
                    });
                });
            }
            assert!(
                content_right <= tab_right + 0.5,
                "the {} Inspector's content ends at {content_right}, past the tab's edge at {tab_right}",
                if drawing_asset_subject { "asset" } else { "entity" }
            );
        }
    }
}
