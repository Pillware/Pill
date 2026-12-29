//! The Inspector tab: the selection's components and their rows.
//!
//! # Responsibilities
//!
//! - `inspector_panel` and its header: the selected entity's name and the Add
//!   Component popup.
//! - `entity_inspector` and its section headers: one collapsible section per
//!   component, with the rows the inspector's row model asks for.
//! - `inspector_section_commands`: the commands modules place on a component's
//!   registered, drawn at the right end of their component's header bar.
//! - `addable_components`: the components the Add popup and the component menu
//!   offer.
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

/// Draws the Inspector tab for the one subject the selection names: nothing
/// draws a centred, muted `No selection`, an entity draws its header and component
/// sections, an asset draws its kind and import settings, and a resource draws
/// its fields.
///
/// The tab logs `inspector state` at debug once per subject change, naming
/// the state and its subject. Every edit the tab queues is recorded as a
/// `SetField`, `SetArrayElement` or `SetAssetSettings` command. Each widget's
/// edits share one coalesce key, so one drag or one typing run becomes a
/// single undo step.
#[pill_hot_fn]
pub fn inspector_panel(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    selection: &EditorSelection,
    pending: &mut PendingEditorCommands,
    overlay_regions: &mut Vec<ShellRect>,
    session: &mut InspectorSession,
    commands: &mut PlacementHost<'_>,
) {
    // This tab has no scroll area of its own. The dock already wraps the tab
    // body in one, and a nested area sizes itself to its content instead of
    // the body, so its rows would fall outside the scrolled region. The
    // dock's area clips to the visible body, which is logged once per
    // placement for a scripted run to aim at.
    let body_rect = ui.clip_rect();
    if log_rect_once(
        &mut session.body_rect,
        session.log_rects,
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
    let subject = selection.inspector_state();
    // The row log and the remembered rectangles belong to the subject on
    // screen. When the subject changes, forget both: a stale row model could
    // hide the new subject's rows, and a remembered rectangle could point a
    // click at a section that is no longer there.
    if session.subject.as_ref() != Some(&subject) {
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
        session.subject = Some(subject.clone());
        session.row_models.clear();
        session.clear_geometry();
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
            match snapshot
                .detail
                .as_ref()
                .filter(|detail| detail.entity == *entity)
            {
                Some(detail) => {
                    inspector_header(ui, snapshot, detail, pending, overlay_regions, session);
                    entity_inspector(
                        ui,
                        snapshot,
                        detail,
                        pending,
                        overlay_regions,
                        session,
                        commands,
                    );
                    // The strip below the rows carries the component menu
                    // where no section heading can hang it. A right-click
                    // there only offers the Add Component submenu.
                    let empty = ui.allocate_response(empty_area(ui), egui::Sense::click());
                    context_menu("inspector", &empty, overlay_regions, &mut |ui| {
                        component_menu_items(ui, snapshot, detail, None, pending, commands)
                    });
                }
                None => {
                    ui.label(format!("entity {entity} is not alive"));
                }
            }
        }
        InspectorState::Asset(key) => {
            asset_inspector(ui, snapshot, key, pending, overlay_regions, session);
        }
        InspectorState::Resource(name) => {
            if let Some(view) = snapshot.resources.iter().find(|view| view.name == *name) {
                resource_section(ui, &snapshot.icons, view, pending);
            }
        }
    }
}

/// Draws the asset subject: the header with the asset's file name and type,
/// then its import settings as editable rows. The header's tooltip holds the
/// asset's whole path.
///
/// A selection naming an asset the snapshot does not list - a path that left
/// the listing - draws `asset {key} is not listed` instead of an empty tab.
pub fn asset_inspector(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    key: &str,
    pending: &mut PendingEditorCommands,
    overlay_regions: &mut Vec<ShellRect>,
    session: &mut InspectorSession,
) {
    let Some(detail) = snapshot
        .asset_detail
        .as_ref()
        .filter(|detail| detail.key().as_str() == key)
    else {
        ui.label(format!("asset {key} is not listed"));
        return;
    };
    let editor_tokens = style::editor_tokens();
    let header_metrics = editor_tokens.inspector_header;
    let asset_key = detail.key();
    let file_name = asset_key.rsplit('/').next().unwrap_or(&asset_key);
    let standalone_tag = detail.row.standalone.then(|| tag::Tag::new("Standalone"));
    draw_subject_header(
        ui,
        SubjectHeader {
            icon: asset_icon(&detail.row, &snapshot.icons),
            name: file_name,
            name_tooltip: Some(&asset_key),
            second_line_height: if standalone_tag.is_some() {
                editor_tokens.tag.height
            } else {
                header_metrics.second_line_height
            },
        },
        &mut |ui| {
            // The tag keeps its whole width, so a long type name is cut
            // before it.
            ui.spacing_mut().item_spacing.x = header_metrics.tag_gap;
            let tag_width = standalone_tag.map_or(0.0, |standalone_tag| {
                standalone_tag.measure_size(ui).x + header_metrics.tag_gap
            });
            let type_width = ui.available_width() - tag_width;
            draw_second_line_text(ui, detail.row.kind.text(), type_width);
            if let Some(standalone_tag) = standalone_tag {
                tag::add_tag(ui, standalone_tag);
            }
        },
        &mut |_ui| {},
    );
    // A module's resource is shown as it is. Every row only reads, and
    // nothing here can repoint it.
    if detail.row.read_only {
        // Log the read-only notice once per asset per session. The tab
        // redraws every frame, so the drawn notice is there all the time
        // and a suite has no single moment to wait for; this line marks
        // the first draw.
        if session.notices_logged.insert(detail.key()) {
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                asset = detail.key().as_str(),
                "inspector row kind=asset-read-only"
            );
        }
        ui.label(
            egui::RichText::new("provided by the engine - read-only")
                .weak()
                .italics(),
        );
    }
    ui.separator();
    match detail.settings.as_ref() {
        Some(settings) => asset_settings_rows(
            ui,
            &detail.key(),
            settings,
            &detail.references,
            &mut SettingsWalk {
                assets: &snapshot.assets,
                engine_assets: &snapshot.engine_assets,
                icons_declared: &snapshot.icons,
                pending,
                session,
                overlay_regions,
                decorators: detail.decorators.as_slice(),
                read_only: detail.row.read_only,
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
pub fn inspector_header(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    detail: &EntityDetail,
    pending: &mut PendingEditorCommands,
    overlay_regions: &mut Vec<ShellRect>,
    session: &mut InspectorSession,
) {
    let entity_name = format!("entity {}", detail.entity);
    let component_count = format_component_count(detail.components.len());
    let placement = draw_subject_header(
        ui,
        SubjectHeader {
            icon: icons::Icon::Circle,
            name: &entity_name,
            name_tooltip: None,
            second_line_height: style::editor_tokens().inspector_header.second_line_height,
        },
        &mut |ui| {
            draw_second_line_text(ui, &component_count, ui.available_width());
        },
        &mut |ui| {
            let button = tooltip::on_hover_text(
                icons::add_icon_button(
                    ui,
                    icons::IconButton::new(icons::Icon::Plus, "")
                        .filled_at_rest()
                        .fixed_size(egui::Vec2::from(
                            style::editor_tokens().inspector.add_button_size,
                        ))
                        .active(session.add_open),
                ),
                "Add Component",
            );
            if log_rect_once(&mut session.add_rect, true, "add", button.rect, true).is_some() {
                pill_core::debug!(
                    target: telemetry_target::EDITOR,
                    x = button.rect.min.x,
                    y = button.rect.min.y,
                    width = button.rect.width(),
                    height = button.rect.height(),
                    "inspector add rect"
                );
            }
            if button.clicked() {
                session.add_open = !session.add_open;
                if session.add_open {
                    pill_core::debug!(
                        target: telemetry_target::EDITOR,
                        "inspector add opened"
                    );
                }
            }
        },
    );
    // Report the row once per placement, so a suite can check the tile and the
    // name without reading pixels.
    let header_rect = placement.tile_rect.union(placement.name_rect);
    if session
        .header_row
        .is_none_or(|(logged_rect, logged_icon_size, logged_text_size)| {
            !LoggedRects::<String>::same_placement(logged_rect, header_rect)
                || logged_icon_size != placement.icon_size
                || logged_text_size != placement.name_text_size
        })
    {
        session.header_row = Some((header_rect, placement.icon_size, placement.name_text_size));
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            x = header_rect.min.x,
            y = header_rect.min.y,
            width = header_rect.width(),
            height = header_rect.height(),
            icon = placement.icon_size,
            font = placement.name_text_size,
            "inspector header"
        );
    }
    if session.add_open {
        inspector_add_popup(ui, snapshot, detail, pending, overlay_regions, session);
    }
}

/// Draws the Add Component popup, opened under the `+` button. It lists every
/// registered addable component the entity does not carry yet; a pick queues
/// the recorded `add {short}` step that the component menu and the scripted
/// channel also queue.
pub fn inspector_add_popup(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    detail: &EntityDetail,
    pending: &mut PendingEditorCommands,
    overlay_regions: &mut Vec<ShellRect>,
    session: &mut InspectorSession,
) {
    let Some(anchor) = session.add_rect.get(&"add") else {
        return;
    };
    let addable = addable_components(snapshot, detail);
    let mut picked = None;
    let area = egui::Area::new(egui::Id::new("pill_editor_shell.inspector_add"))
        .order(egui::Order::Foreground)
        .fixed_pos(egui::pos2(anchor.max.x - 220.0, anchor.max.y + 2.0))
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
                            if addable.is_empty() {
                                ui.label(egui::RichText::new("every component is attached").weak());
                            }
                            for type_name in &addable {
                                let response = ui.selectable_label(
                                    false,
                                    icons::rich(
                                        editor_icons::resolved_component_icon(
                                            &snapshot.icons,
                                            type_name,
                                        ),
                                        inspector::component_label(type_name),
                                    ),
                                );
                                if log_rect_once(
                                    &mut session.add_entries,
                                    true,
                                    type_name.to_string(),
                                    response.rect,
                                    false,
                                )
                                .is_some()
                                {
                                    pill_core::debug!(
                                        target: telemetry_target::EDITOR,
                                        component = type_name,
                                        x = response.rect.min.x,
                                        y = response.rect.min.y,
                                        width = response.rect.width(),
                                        height = response.rect.height(),
                                        "inspector add entry"
                                    );
                                }
                                if response.clicked() {
                                    picked = Some((*type_name).to_string());
                                    ui.close();
                                }
                            }
                        });
                },
            );
        });
    // The popup floats over the panels, so the frame must treat a press inside
    // it as the UI's and never as a scene pick.
    overlay_regions.push(shell_rect(area.response.rect));
    if let Some(type_name) = picked {
        let (command, label) = inspector::component_add(detail.entity, &type_name);
        pending.push_recorded(vec![command], label, None);
        session.add_open = false;
    } else if addable.is_empty() {
        // Nothing to pick. The popup stays open, and the next click on the
        // button or a press outside closes it.
    }
    // Any pointer press outside the button and outside the popup closes it,
    // whatever button it was.
    let outside = ui.ctx().input(|input| {
        input.pointer.any_pressed()
            && input.pointer.interact_pos().is_some_and(|position| {
                !anchor.contains(position) && !area.response.rect.contains(position)
            })
    });
    if outside {
        session.add_open = false;
    }
}

/// Returns the components the entity can still take: every registered one
/// that is marked addable and that the entity does not carry yet.
pub fn addable_components<'a>(snapshot: &'a EditorSnapshot, detail: &EntityDetail) -> Vec<&'a str> {
    snapshot
        .components
        .iter()
        .filter(|registered| registered.addable)
        .filter(|registered| {
            !detail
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
/// the rows the inspector's row model asks for. The Inspector header actions
/// modules registered for a component sit at the right end of its bar.
pub fn entity_inspector(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    detail: &EntityDetail,
    pending: &mut PendingEditorCommands,
    overlay_regions: &mut Vec<ShellRect>,
    session: &mut InspectorSession,
    commands: &mut PlacementHost<'_>,
) {
    for component in &detail.components {
        let collapsed = session.collapsed.contains(&component.type_name);
        let command_count = header_commands(commands.commands, &component.type_name).count();
        let (header, commands_rect) = inspector_section_header(
            ui,
            &snapshot.icons,
            component,
            collapsed,
            session,
            command_count,
        );
        // Drawn after the bar's own click area, so a command's button sits on
        // top of it and a click on the button never toggles the section.
        if let Some(commands_rect) = commands_rect {
            inspector_section_commands(
                ui,
                commands_rect,
                detail.entity,
                &component.type_name,
                commands,
                session,
            );
        }
        context_menu("inspector", &header, overlay_regions, &mut |ui| {
            component_menu_items(
                ui,
                snapshot,
                detail,
                Some(component.type_name.as_str()),
                pending,
                commands,
            )
        });
        if header.clicked() {
            if collapsed {
                session.collapsed.remove(&component.type_name);
            } else {
                session.collapsed.insert(component.type_name.clone());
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
        let (mut rows, targets) = inspector::take_component_rows(
            session,
            component,
            &snapshot.selected_details,
            detail.entity,
        );
        for cached in &mut rows {
            inspector_field_row(
                ui,
                &snapshot.icons,
                detail.entity,
                component,
                &cached.row,
                &mut cached.logged,
                &targets,
                &snapshot.selected_details,
                &snapshot.assets,
                &snapshot.engine_assets,
                &snapshot.entities,
                pending,
                session,
                overlay_regions,
            );
        }
        inspector::store_component_rows(session, component.type_name.as_str(), rows, targets);
        ui.add_space(style::editor_tokens().inspector.component_gap);
    }
}

/// Draws one component section's header through the shared section header
/// (`section::draw_section_header`): the band, the foldout caret, the
/// component's duotone icon and its label.
///
/// Returns the header's response and, when `action_count` is above zero, the
/// space reserved at its right end for that many Inspector header actions.
/// The whole header is clickable, and the caller toggles the section when the
/// response reports a click. The header logs its rectangle once per placement.
pub fn inspector_section_header(
    ui: &mut egui::Ui,
    icons_declared: &editor_icons::IconRegistry,
    component: &ComponentView,
    collapsed: bool,
    session: &mut InspectorSession,
    action_count: usize,
) -> (egui::Response, Option<egui::Rect>) {
    let inspector_metrics = style::editor_tokens().inspector;
    // The actions sit side by side, each one square, with the row's spacing
    // between them.
    let actions_width = if action_count > 0 {
        action_count as f32 * inspector_metrics.action_size
            + (action_count - 1) as f32 * ui.spacing().item_spacing.x
    } else {
        0.0
    };
    let header = section::draw_section_header(
        ui,
        &component.type_name,
        inspector::component_label(&component.type_name),
        None,
        Some(editor_icons::resolved_component_icon(
            icons_declared,
            &component.type_name,
        )),
        collapsed,
        actions_width,
    );
    let rect = header.response.rect;
    if log_rect_once(
        &mut session.section_rects,
        true,
        component.type_name.clone(),
        rect,
        false,
    )
    .is_some()
    {
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            component = component.type_name.as_str(),
            x = rect.min.x,
            y = rect.min.y,
            width = rect.width(),
            height = rect.height(),
            "inspector section rect"
        );
    }
    (header.response, header.actions_rect)
}

/// Draws the commands the modules placed on one component's header into the
/// space its header bar reserved, right to left in registration order.
///
/// Each command draws from data - its icon, title and the state published for
/// this entity and component - or through the draw function its module
/// registered for that command and place. A click joins the pass's invocation
/// list, which the executable hands to the module that owns the id.
pub fn inspector_section_commands(
    ui: &mut egui::Ui,
    commands_rect: egui::Rect,
    entity: Entity,
    component_type_name: &str,
    commands: &mut PlacementHost<'_>,
    session: &mut InspectorSession,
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
    let matches = |slot: &UiSlot| {
        matches!(slot, UiSlot::InspectorComponentHeader { .. })
            && slot.matches_component(component_type_name)
    };
    let rows = rows_for_slot(commands.commands, commands.states, &matches, &target);
    for command in &rows {
        let Some(slot) = command.placements.iter().find(|slot| matches(slot)) else {
            continue;
        };
        let Some(rect) = commands.draw(&mut buttons_ui, command, slot, &target) else {
            continue;
        };
        let key = format!("{component_type_name}@{}", command.id);
        remember_command_rect(
            &mut session.command_rects,
            session.log_rects,
            &key,
            &command.id,
            slot,
            rect,
        );
    }
}

/// The registered commands that place a button on `type_name`'s header.
pub fn header_commands<'a>(
    commands: &'a [CommandView],
    type_name: &'a str,
) -> impl Iterator<Item = &'a CommandView> + 'a {
    commands.iter().filter(move |command| {
        command.placements.iter().any(|slot| {
            matches!(slot, UiSlot::InspectorComponentHeader { .. })
                && slot.matches_component(type_name)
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
        let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        snapshot.detail = Some(EntityDetail {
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
                values: vec![FieldValue::F32(3.0)],
            }],
        });
        snapshot.asset_detail = Some(AssetDetail {
            row: AssetListing {
                root: String::new(),
                path: "textures/rock.png".to_string(),
                read_only: false,
                kind: AssetKind::Type("file".to_string()),
                standalone: false,
                has_meta: false,
                guid: None,
            },
            settings: Some(serde_json::json!({ "mips": 4 })),
            references: Vec::new(),
            decorators: Vec::new(),
        });
        (entity, snapshot)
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
        let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        snapshot.components = vec![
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
        let detail = EntityDetail {
            entity: Entity::from_raw(1, 0),
            components: vec![ComponentView {
                type_name: "demo::Carried".to_string(),
                persistable: false,
                editable: true,
                fields: Vec::new(),
                values: Vec::new(),
                asset_labels: Vec::new(),
                entity_labels: Vec::new(),
            }],
        };
        assert_eq!(
            addable_components(&snapshot, &detail),
            vec!["demo::Missing"],
            "a carried component is not offered again, and neither is a non-addable one"
        );
    }

    /// Nothing selected paints `No selection` centred in the tab.
    #[test]
    fn the_inspector_paints_no_selection_centred_in_the_tab() {
        let snapshot = EditorSnapshot::default();
        let selection = EditorSelection::default();
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let (painted_texts, tab_rect) = draw_inspector_in_tab(&egui_context, &snapshot, &selection);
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
        let (entity, snapshot) = inspector_subject_fixture();
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut selection = EditorSelection::default();
        selection.select_only(entity);
        let (painted_texts, tab_rect) = draw_inspector_in_tab(&egui_context, &snapshot, &selection);
        let entity_header = format!("entity {entity}");
        assert!(
            painted_texts
                .iter()
                .any(|(text, _)| text.as_str() == entity_header.as_str()),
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
        let (entity, snapshot) = inspector_subject_fixture();
        assert_eq!(
            snapshot.detail.as_ref().map(|detail| detail.entity),
            Some(entity),
            "the snapshot carries the entity detail beside the asset detail"
        );
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut selection = EditorSelection::default();
        selection.select_asset("textures/rock.png".to_string());
        let (painted_texts, tab_rect) = draw_inspector_in_tab(&egui_context, &snapshot, &selection);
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

    /// An asset the snapshot does not list says so instead of leaving the tab
    /// empty.
    #[test]
    fn the_inspector_says_when_the_asset_is_not_listed() {
        let (_, snapshot) = inspector_subject_fixture();
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut selection = EditorSelection::default();
        selection.select_asset("textures/missing.png".to_string());
        let (painted_texts, _tab_rect) =
            draw_inspector_in_tab(&egui_context, &snapshot, &selection);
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
        let detail = EntityDetail {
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
                    values: vec![FieldValue::F32(3.0)],
                },
                ComponentView {
                    asset_labels: Vec::new(),
                    entity_labels: Vec::new(),
                    type_name: "tests::Marker".to_string(),
                    persistable: false,
                    editable: false,
                    fields: Vec::new(),
                    values: Vec::new(),
                },
            ],
        };
        assert_eq!(detail.components.len(), 2);
        assert_eq!(detail.components[0].type_name, "tests::Health");
        assert_eq!(inspector::value_text(&detail.components[0].values[0]), "3");
        // A component with no fields lists no field rows.
        assert_eq!(detail.components[1].type_name, "tests::Marker");
        assert!(detail.components[1].fields.is_empty());

        // The tab draws each subject without panicking.
        let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        snapshot.detail = Some(detail);
        snapshot.asset_detail = Some(pill_editor_core::editor_state::AssetDetail {
            row: pill_editor_core::editor_state::AssetListing {
                root: String::new(),
                path: "textures/rock.png".to_string(),
                read_only: false,
                kind: pill_editor_core::editor_state::AssetKind::Type("file".to_string()),
                standalone: false,
                has_meta: false,
                guid: None,
            },
            settings: Some(serde_json::json!({
                "texture_type": "Color",
                "mips": 4,
                "flip_v": false,
                "waves": [{ "amplitude": 1.0 }],
            })),
            references: Vec::new(),
            decorators: Vec::new(),
        });
        let mut selection = EditorSelection::default();
        let mut pending = PendingEditorCommands::default();
        let context = egui::Context::default();
        style::apply(&context);
        let mut regions = Vec::new();
        let mut inspector_session = InspectorSession::default();
        // One subject per pass: the entity state draws the components, then the
        // asset state draws the import settings.
        for draw_asset in [false, true] {
            if draw_asset {
                selection.select_asset("textures/rock.png".to_string());
            } else {
                selection.select_only(entity);
            }
            run_pass(&context, &mut |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    inspector_panel(
                        ui,
                        &snapshot,
                        &selection,
                        &mut pending,
                        &mut regions,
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
        assert!(pending.batches.is_empty(), "drawing queues no edits");
    }

    /// An Inspector `[Range]` field draws the value slider, and a click on its
    /// track queues the value under the pointer.
    #[test]
    fn the_inspector_range_slider_queues_the_value_under_the_pointer() {
        use pill_editor_core::editor_state::{ComponentFieldView, ComponentView, EntityDetail};
        let mut engine = Engine::new();
        let entity = engine
            .world_mut()
            .create_entity()
            .build()
            .expect("entity builds");
        let detail = EntityDetail {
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
                values: vec![FieldValue::F32(0.0)],
            }],
        };
        let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        snapshot.detail = Some(detail);
        let mut selection = EditorSelection::default();
        selection.select_only(entity);
        let mut pending = PendingEditorCommands::default();
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        let mut regions = Vec::new();
        let mut inspector_session = InspectorSession::default();
        begin_pass(&debugger);
        run_pass_with(&egui_context, Vec::new(), &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                inspector_panel(
                    ui,
                    &snapshot,
                    &selection,
                    &mut pending,
                    &mut regions,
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
        end_pass(&mut debugger);

        let slider = debugger
            .elements
            .iter()
            .find(|recorded_element| recorded_element.role == ElementRole::Slider)
            .expect("the range row records its value slider");
        assert_eq!(
            slider.label.as_deref(),
            Some("0"),
            "the slider records the value text it shows"
        );
        assert_eq!(
            slider.drawn_by.map(|origin| origin.name),
            Some("add_value_slider")
        );

        let pick_position = egui::pos2(
            slider.rect.left() + slider.rect.width() * 0.3,
            slider.rect.center().y,
        );
        run_pass_with(&egui_context, click_at(pick_position), &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                inspector_panel(
                    ui,
                    &snapshot,
                    &selection,
                    &mut pending,
                    &mut regions,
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
        assert_eq!(pending.batches.len(), 1, "the click queues one batch");
        assert_eq!(
            pending.batches[0].commands.as_slice(),
            &[EditorCommand::SetField {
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
        let field = |name: &str| ComponentFieldView {
            name: name.to_string(),
            decorators: Vec::new(),
        };
        let floats = |components: &[f32]| {
            FieldValue::Array(
                components
                    .iter()
                    .map(|value| FieldValue::F32(*value))
                    .collect(),
            )
        };
        let detail = EntityDetail {
            entity,
            components: vec![
                ComponentView {
                    asset_labels: Vec::new(),
                    entity_labels: Vec::new(),
                    type_name: "tests::TransformComponent".to_string(),
                    persistable: true,
                    editable: true,
                    fields: vec![field("translation"), field("rotation"), field("scale")],
                    values: vec![
                        floats(&[0.0, 0.0, 0.0]),
                        floats(&[0.4, 0.8, 0.2, 0.1]),
                        floats(&[1.0, 1.0, 1.0]),
                    ],
                },
                ComponentView {
                    asset_labels: Vec::new(),
                    entity_labels: Vec::new(),
                    type_name: "tests::MeshRendererComponent".to_string(),
                    persistable: true,
                    editable: true,
                    fields: vec![field("mesh"), field("material")],
                    values: vec![FieldValue::unset_asset(), FieldValue::unset_asset()],
                },
            ],
        };
        let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        snapshot.detail = Some(detail);
        snapshot.asset_detail = Some(AssetDetail {
            row: AssetListing {
                root: String::new(),
                path: "settings/pill_physics.physics_settings".to_string(),
                read_only: false,
                kind: AssetKind::Type("pill_physics::PhysicsSettingsAsset".to_string()),
                standalone: true,
                has_meta: false,
                guid: None,
            },
            settings: Some(serde_json::json!({
                "debug_draw": true,
                "fixed_timestep": 0.016666668,
                "gravity": [0.0, -9.81, 0.0],
                "interpolate": false,
                "max_substeps": 8,
            })),
            references: Vec::new(),
            decorators: Vec::new(),
        });
        let mut pending = PendingEditorCommands::default();
        let context = egui::Context::default();
        style::apply(&context);
        let mut regions = Vec::new();
        let mut inspector_session = InspectorSession::default();
        // One subject per pass: the entity state and the asset state each fit the
        // narrow tab on their own.
        for draw_asset in [false, true] {
            let mut selection = EditorSelection::default();
            if draw_asset {
                selection.select_asset("settings/pill_physics.physics_settings".to_string());
            } else {
                selection.select_only(entity);
            }
            let mut tab_right = 0.0f32;
            let mut content_right = 0.0f32;
            // Two passes: an egui scroll area takes its size from the pass before,
            // so the first pass cannot see the finished size.
            for _ in 0..2 {
                run_pass(&context, &mut |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        ui.allocate_ui(egui::vec2(TAB_WIDTH, 700.0), |ui| {
                            tab_right = ui.max_rect().right();
                            egui::ScrollArea::new([false, true]).show(ui, |ui| {
                                egui::Frame::new()
                                    .inner_margin(egui::Margin::same(4))
                                    .show(ui, |ui| {
                                        ui.style_mut().wrap_mode =
                                            Some(egui::TextWrapMode::Truncate);
                                        inspector_panel(
                                            ui,
                                            &snapshot,
                                            &selection,
                                            &mut pending,
                                            &mut regions,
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
                if draw_asset { "asset" } else { "entity" }
            );
        }
    }
}
