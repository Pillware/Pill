//! The Entities tab: the entity rows and their menu.
//!
//! # Responsibilities
//!
//! - `DraggedEntity`: the drag payload a row carries to an Inspector
//!   entity-reference field.
//! - `entity_rows` and `entity_row_label`: the rows the tab lists, from the
//!   snapshot's entity list.
//! - `entity_row_icons`: the icons a row draws, one per component the entity
//!   carries.
//! - `entity_row_height`: the one height every row has.
//! - `draw_entity_row`: one selectable row as wide as the tab, with its label
//!   at the left and its component icons at the right.
//! - `entities_panel`: the rows on screen with their selection and context
//!   menus, and the empty strip below the last one.
//! - `entity_menu_items`: the row menu's create and delete actions.
//! - `remember_hierarchy_row_rect`: each row's rectangle, logged for the suites.
//!
//! # Design
//!
//! Both globs below are absolute paths. A generated patch crate replays this
//! file's top-level `use` lines, and a `super::`-relative glob would have
//! nothing to point at there.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

/// The payload an Entities row drags onto an Inspector entity-reference
/// field.
///
/// A newtype, not the bare entity handle. egui matches a drop by the payload
/// type, so an entity and the path string an asset tile drags must not share
/// one.
#[derive(Clone, Copy, Debug)]
pub struct DraggedEntity(pub Entity);

/// Record an Entities row's rectangle in the shell's session.
///
/// The row logs its rectangle on its first draw and whenever it moves, so a
/// suite can drag from a row it cannot otherwise locate.
pub fn remember_hierarchy_row_rect(
    session: &mut InspectorSession,
    entity: Entity,
    rect: egui::Rect,
) {
    let entity_key = entity.to_string();
    session.hierarchy_seen.insert(entity_key.clone());
    if !session.hierarchy_row_rects.remember_exact(entity_key, rect) {
        return;
    }
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        entity = %entity,
        min_x = rect.min.x,
        min_y = rect.min.y,
        max_x = rect.max.x,
        max_y = rect.max.y,
        "hierarchy row rect"
    );
}

/// Returns one row per live entity, for the Entities tab.
///
/// Each row pairs the entity handle with its label, the entity's display name.
pub fn entity_rows(snapshot: &EditorSnapshot) -> Vec<(Entity, String)> {
    snapshot
        .entities
        .iter()
        .map(|entry| (entry.entity, entity_row_label(entry)))
        .collect()
}

/// The label one Entities row shows: the entity's display name. The row's
/// component icons already show what the entity carries.
pub fn entity_row_label(entry: &EntityListEntry) -> String {
    entry.display.clone()
}

/// The height of one Entities row, without the spacing between rows.
///
/// A row is as tall as its text plus the button padding, and never below the
/// interact height. Every row has the same height, which is what lets the tab
/// lay out only the rows on screen.
pub fn entity_row_height(ui: &egui::Ui) -> f32 {
    let text_height = ui.text_style_height(&egui::TextStyle::Button);
    let padded_height = text_height + 2.0 * ui.spacing().button_padding.y;
    padded_height.max(ui.spacing().interact_size.y)
}

/// The icons one Entities row draws, one per component the entity carries, in
/// the order its archetype holds them.
///
/// Every icon surface asks the same registry, so a component's icon here is the
/// one its Inspector section and its scene badge draw.
pub fn entity_row_icons(snapshot: &EditorSnapshot, entry: &EntityListEntry) -> Vec<icons::Icon> {
    entry
        .component_types
        .iter()
        .map(|type_name| editor_icons::resolved_component_icon(&snapshot.icons, type_name))
        .collect()
}

/// Draws one icon of a row's strip at the height of the row's text.
///
/// The strip sits at the right end of the row's selectable rectangle, which
/// senses the whole row, so a click on an icon is the row's click. A person
/// reads the entity first and its components second.
pub fn draw_entity_row_icon(ui: &mut egui::Ui, icon: icons::Icon, selected: bool) {
    let side = ui.text_style_height(&egui::TextStyle::Button);
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(side), egui::Sense::hover());
    let ink = if selected {
        style::text_strong()
    } else {
        style::text_muted()
    };
    icons::paint_duotone(ui.painter(), rect, icon, ink);
}

/// Logs a row's icon strip once per change, so a suite can assert what the row
/// draws without reading a pixel.
pub fn remember_entity_row_icons(
    session: &mut InspectorSession,
    entity: Entity,
    icons: &[icons::Icon],
) {
    if !session.log_rects {
        return;
    }
    let names: Vec<&str> = icons.iter().map(|icon| icon.name()).collect();
    let strip = names.join(",");
    let entity_key = entity.to_string();
    if !session.entity_row_icons.remember(entity_key, &strip) {
        return;
    }
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        entity = %entity,
        count = icons.len(),
        icons = strip.as_str(),
        "entity row icons"
    );
}

/// Adds the entity menu's rows to `ui` and queues the recorded edit of the one
/// that is clicked.
///
/// `entity` is the row the menu was opened on, or `None` for the strip below
/// the rows, where only New Entity is offered. Undo reverses either edit. The
/// commands modules placed in an entity's menu come last, with that entity as
/// their target; the empty strip has no target, so it offers none.
pub fn entity_menu_items(
    ui: &mut egui::Ui,
    entity: Option<Entity>,
    selection: &EditorSelection,
    pending: &mut PendingEditorCommands,
    placements: &mut PlacementHost<'_>,
) {
    if icons::add_icon_button(ui, icons::IconButton::new(icons::Icon::Plus, "New Entity")).clicked()
    {
        let (command, label) = entities::entity_create();
        pending.push_recorded(vec![command], label, None);
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            "new entity queued"
        );
        ui.close();
    }
    if let Some(entity) = entity {
        if icons::add_icon_button(
            ui,
            icons::IconButton::new(icons::Icon::Trash, "Delete Entity"),
        )
        .clicked()
        {
            let (commands, label) = entities::entity_delete(entity, selection.asset.clone());
            pending.push_recorded(commands, label, None);
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                entity = %entity,
                "delete entity queued"
            );
            ui.close();
        }
    }
    // The commands modules placed in an entity's menu, with that entity as
    // their target. The empty strip below the rows has no entity, so it offers
    // none.
    if let Some(entity) = entity {
        let target = CommandTarget::Entity {
            entity,
            component: None,
        };
        let rows = entity_menu_rows(placements.commands, placements.states, &target);
        if !rows.is_empty() {
            ui.separator();
        }
        for command in &rows {
            placements.draw_row(ui, command, &UiSlot::EntityContextMenu, &target);
        }
    }
}

/// The width of the outline a reveal paints around an entity row, in points.
pub const REVEAL_ROW_STROKE_WIDTH: f32 = 2.0;

/// The session state the Entities tab writes through: the row rectangles the
/// suites aim at and the reveal flash a focus request starts.
///
/// One bundle keeps [`entities_panel`]'s argument list short enough for
/// clippy's argument budget, the way [`AssetTileWrites`] does for the Assets
/// tab.
pub struct EntitiesPanelSession<'a> {
    /// The Inspector session whose entity-row rectangles the tab remembers.
    pub inspector: &'a mut InspectorSession,
    /// The reveal in progress: a flashing row is scrolled to once and
    /// outlined while its flash runs.
    pub reveal: &'a mut RevealSession,
}

/// Draws one Entities row: one selectable rectangle as wide as the tab, with
/// the row's label at its left and its component icons at its right.
///
/// The whole rectangle is the selectable element, so its selection fill and
/// hover wash span the row and a press anywhere on it, icon included, is the
/// row's press. The label is cut off where the icon strip starts rather than
/// pushing the strip out of the row.
pub fn draw_entity_row(
    ui: &mut egui::Ui,
    row_label: &str,
    row_icons: &[icons::Icon],
    selected: bool,
    row_height: f32,
) -> egui::Response {
    // Step 1: claim the whole row and paint its selection fill or hover wash.
    let row_width = ui.available_width();
    let (row_rect, row_response) = ui.allocate_exact_size(
        egui::vec2(row_width, row_height),
        egui::Sense::click_and_drag(),
    );
    let visuals = ui.visuals().clone();
    if selected || row_response.hovered() {
        let fill = if selected {
            visuals.selection.bg_fill
        } else {
            visuals.widgets.hovered.weak_bg_fill
        };
        ui.painter()
            .rect_filled(row_rect, egui::CornerRadius::ZERO, fill);
    }
    if selected {
        style::selected_row_bar(ui, row_rect);
    }
    // Step 2: the label fills the room left of the icon strip. The strip is
    // laid out from the row's right edge, so its x does not follow the label's
    // length.
    let content_rect = row_rect.shrink2(egui::vec2(ui.spacing().button_padding.x, 0.0));
    let icon_side = ui.text_style_height(&egui::TextStyle::Button);
    let icon_gap = ui.spacing().item_spacing.x;
    let icon_strip_width = if row_icons.is_empty() {
        0.0
    } else {
        row_icons.len() as f32 * icon_side + (row_icons.len() - 1) as f32 * icon_gap
    };
    let icon_strip_left = content_rect.max.x - icon_strip_width;
    let label_max_x = if row_icons.is_empty() {
        content_rect.max.x
    } else {
        (icon_strip_left - icon_gap).max(content_rect.min.x)
    };
    let label_color = if selected {
        visuals.selection.stroke.color
    } else {
        visuals.text_color()
    };
    let mut label_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(egui::Rect::from_min_max(
                content_rect.min,
                egui::pos2(label_max_x, content_rect.max.y),
            ))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    label_ui.add(egui::Label::new(egui::RichText::new(row_label).color(label_color)).truncate());
    // Step 3: the icon strip, one icon per component, ending at the row's
    // right padding.
    if !row_icons.is_empty() {
        let mut icons_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(egui::Rect::from_min_max(
                    egui::pos2(icon_strip_left, content_rect.min.y),
                    content_rect.max,
                ))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        for icon in row_icons {
            draw_entity_row_icon(&mut icons_ui, *icon, selected);
        }
    }
    row_response
}

/// Draws the Entities tab: one row per live entity, then an empty strip that
/// offers the same create action.
///
/// Only the rows inside the visible part of the list are laid out, so the
/// tab's cost follows the panel's height rather than the world's size. The
/// empty strip follows the last row, so it shows once the list is scrolled to
/// its end.
///
/// A left click selects the row, `Shift` extends the selection over a range
/// and `Ctrl` adds to it. A right click selects the row and opens its menu.
/// Dragging a row carries its entity to an Inspector reference field.
#[pill_hot_fn]
pub fn entities_panel(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    selection: &mut EditorSelection,
    pending: &mut PendingEditorCommands,
    overlay_regions: &mut Vec<ShellRect>,
    session: &mut EntitiesPanelSession<'_>,
    placements: &mut PlacementHost<'_>,
) {
    let EntitiesPanelSession { inspector, reveal } = session;
    let total_rows = snapshot.entities.len();
    let row_height = entity_row_height(ui);
    let mut flash = reveal.poll_flash(pill_core::platform::Instant::now());
    egui::ScrollArea::vertical().show_rows(ui, row_height, total_rows, |ui, visible_rows| {
        let reaches_last_row = visible_rows.end == total_rows;
        if flash.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(REVEAL_REPAINT_MILLIS));
        }
        // Step 1: the entity rows on screen.
        for entry in &snapshot.entities[visible_rows] {
            let entity = entry.entity;
            let selected = selection.contains(entity);
            // Step 1: the row itself - one selectable rectangle with its label
            // and its icon strip, so a press anywhere on the row is its press.
            let row_label = entity_row_label(entry);
            let row_icons = entity_row_icons(snapshot, entry);
            let row_interaction = widgets::record_response(
                ElementRole::ListRow,
                Some(row_label.as_str()),
                draw_entity_row(ui, &row_label, &row_icons, selected, row_height),
            );
            remember_entity_row_icons(inspector, entity, &row_icons);
            // One interaction layer senses both a click and a drag: a press
            // that moves carries the entity to a reference field, and a press
            // that does not is the row's click.
            row_interaction.dnd_set_drag_payload(DraggedEntity(entity));
            remember_hierarchy_row_rect(inspector, entity, row_interaction.rect);
            // A reveal flashes the row a focus request named: it is scrolled
            // into view once and outlined in the selection colour, faded as
            // the flash runs out. The selection stays where it was.
            if let Some((row_flash, part_left)) = flash.as_mut() {
                if row_flash.target == RevealTarget::Entity(entity) {
                    if !row_flash.has_scrolled {
                        ui.scroll_to_rect(row_interaction.rect, Some(egui::Align::Center));
                        row_flash.has_scrolled = true;
                    }
                    let stroke = egui::Stroke::new(
                        REVEAL_ROW_STROKE_WIDTH,
                        icons::with_alpha(ui.visuals().selection.stroke.color, *part_left),
                    );
                    ui.painter().rect_stroke(
                        row_interaction.rect,
                        egui::CornerRadius::ZERO,
                        stroke,
                        egui::StrokeKind::Inside,
                    );
                }
            }
            if row_interaction.clicked() {
                let selection_click = ui.input(|input| click_from_modifiers(&input.modifiers));
                // The list's own order, which a Shift-click reads to select a
                // range. Built only on a click, since it spans every row.
                let row_entities: Vec<Entity> =
                    snapshot.entities.iter().map(|entry| entry.entity).collect();
                select_entity_click(selection, entity, selection_click, &row_entities);
            }
            // A right click selects the row the menu opens for, replacing the
            // entity selection.
            if row_interaction.secondary_clicked() {
                select_entity(selection, entity);
            }
            context_menu("entities", &row_interaction, overlay_regions, &mut |ui| {
                entity_menu_items(ui, Some(entity), selection, pending, placements)
            });
        }
        // Step 2: the empty strip below the rows, once the last row is on
        // screen. Its menu can only create an entity; there is no row to
        // delete.
        if reaches_last_row {
            let empty = widgets::record_response(
                ElementRole::ListRow,
                Some("new entity"),
                ui.allocate_response(empty_area(ui), egui::Sense::click()),
            );
            context_menu("entities", &empty, overlay_regions, &mut |ui| {
                entity_menu_items(ui, None, selection, pending, placements)
            });
        }
    });
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;
    use pill_engine::Engine;

    #[test]
    fn entity_rows_list_the_worlds_entities() {
        let mut engine = Engine::new();
        engine
            .world_mut()
            .create_entity()
            .build()
            .expect("entity builds");
        let second_entity = engine
            .world_mut()
            .create_entity()
            .build()
            .expect("entity builds");
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
        let rows = entity_rows(&snapshot);
        assert_eq!(rows.len(), 2);
        let display_id = format!("{}v{}", second_entity.id(), second_entity.generation());
        assert!(
            rows.iter()
                .any(|(entity, label)| *entity == second_entity && label.contains(&display_id)),
            "the second entity's row carries its display id: {rows:?}"
        );
    }

    #[test]
    fn an_entity_row_draws_one_icon_per_component() {
        /// A row over a list of stored component type names.
        fn entry_with_component_types(component_types: &[&str]) -> EntityListEntry {
            EntityListEntry {
                entity: Entity::from_raw(1, 0),
                display: "1v0".to_string(),
                component_count: component_types.len(),
                archetype_label: component_types.join(", "),
                component_types: component_types
                    .iter()
                    .map(|name| (*name).to_string())
                    .collect(),
            }
        }
        let mut snapshot = EditorSnapshot::default();
        snapshot.icons.declare("demo::Mystery", icons::Icon::Sun);
        // A declared component draws the icon its type declared, an undeclared one
        // the icon its name suggests, and both keep the components' own order.
        assert_eq!(
            entity_row_icons(
                &snapshot,
                &entry_with_component_types(&[
                    "demo::Mystery",
                    "pill_rendering::MeshRendererComponent",
                    "pill_rendering::CameraComponent",
                ])
            ),
            vec![
                icons::Icon::Sun,
                icons::Icon::Cube,
                icons::Icon::MonitorPlay
            ]
        );
        assert!(entity_row_icons(&snapshot, &entry_with_component_types(&[])).is_empty());
    }

    /// An Entities row is one selectable element: its selection fill spans the
    /// row, and the component icons sit inside it at the row's right edge, at the
    /// same x whatever the label's length.
    #[test]
    fn an_entity_rows_icons_sit_inside_its_selectable_row_at_the_right_edge() {
        const TAB_WIDTH: f32 = 260.0;
        /// Every rectangle a pass filled with `fill`, at every nesting depth.
        fn collect_painted_fills(
            shapes: &[egui::epaint::ClippedShape],
            fill: egui::Color32,
        ) -> Vec<egui::Rect> {
            fn collect_nested(
                nested: &[egui::Shape],
                fill: egui::Color32,
                found: &mut Vec<egui::Rect>,
            ) {
                for shape in nested {
                    match shape {
                        egui::Shape::Rect(rect) if rect.fill == fill => found.push(rect.rect),
                        egui::Shape::Vec(children) => collect_nested(children, fill, found),
                        _ => {}
                    }
                }
            }
            let mut fills = Vec::new();
            for clipped in shapes {
                collect_nested(std::slice::from_ref(&clipped.shape), fill, &mut fills);
            }
            fills
        }
        let component_types = vec![
            "demo::Mystery".to_string(),
            "pill_rendering::CameraComponent".to_string(),
        ];
        let mut snapshot = EditorSnapshot::default();
        snapshot.icons.declare("demo::Mystery", icons::Icon::Sun);
        snapshot
            .icons
            .declare("pill_rendering::CameraComponent", icons::Icon::MonitorPlay);
        let short_entity = Entity::from_raw(1, 0);
        let long_entity = Entity::from_raw(2, 0);
        snapshot.entities = vec![
            EntityListEntry {
                entity: short_entity,
                display: "1v0".to_string(),
                component_count: component_types.len(),
                archetype_label: component_types.join(", "),
                component_types: component_types.clone(),
            },
            EntityListEntry {
                entity: long_entity,
                display: "2v0_long_name".to_string(),
                component_count: component_types.len(),
                archetype_label: component_types.join(", "),
                component_types,
            },
        ];
        let mut selection = EditorSelection::default();
        selection.set_entities(vec![short_entity, long_entity]);
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let palette = style::palette();
        let mut pending = PendingEditorCommands::default();
        let mut regions = Vec::new();
        let mut session = InspectorSession::default();
        let mut tab_rect = egui::Rect::NOTHING;
        let mut painted_texts = Vec::new();
        let mut row_fills = Vec::new();
        for _ in 0..2 {
            let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.allocate_ui(egui::vec2(TAB_WIDTH, 200.0), |ui| {
                        tab_rect = ui.max_rect();
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                        entities_panel(
                            ui,
                            &snapshot,
                            &mut selection,
                            &mut pending,
                            &mut regions,
                            &mut EntitiesPanelSession {
                                inspector: &mut session,
                                reveal: &mut RevealSession::default(),
                            },
                            &mut PlacementHost {
                                commands: &[],
                                states: &pill_editor_core::placements::CommandStates::default(),
                                draws: &pill_editor_core::placements::CommandDraws::default(),
                                invocations: &mut Vec::new(),
                            },
                        );
                    });
                });
            });
            frame_output.textures_delta.clear();
            painted_texts = collect_painted_texts(&frame_output.shapes);
            row_fills = collect_painted_fills(&frame_output.shapes, palette.selection);
        }
        row_fills.sort_by(|left, right| left.min.y.total_cmp(&right.min.y));
        assert_eq!(
            row_fills.len(),
            2,
            "each selected row paints one selection fill: {row_fills:?}"
        );
        assert!(
            pending.batches.is_empty(),
            "drawing the rows queues nothing"
        );
        let mut icon_right_edges = Vec::new();
        for (index, fill) in row_fills.iter().enumerate() {
            assert!(
                fill.width() >= tab_rect.width() - 16.0,
                "row {index}'s selection fill spans the tab: fill {fill:?} of tab {tab_rect:?}"
            );
            let row_texts: Vec<(String, egui::Rect)> = painted_texts
                .iter()
                .filter(|(_, rect)| rect.center().y >= fill.min.y && rect.center().y <= fill.max.y)
                .cloned()
                .collect();
            let icon_rects: Vec<egui::Rect> = [icons::Icon::Sun, icons::Icon::MonitorPlay]
                .iter()
                .map(|icon| {
                    let (_, line_glyph) = icon.duotone();
                    row_texts
                        .iter()
                        .find(|(text, _)| *text == line_glyph.to_string())
                        .map(|(_, rect)| *rect)
                        .unwrap_or_else(|| panic!("row {index} paints {icon:?}: {row_texts:?}"))
                })
                .collect();
            for icon_rect in &icon_rects {
                assert!(
                    fill.contains_rect(*icon_rect),
                    "row {index}'s icon {icon_rect:?} sits inside its selectable row {fill:?}"
                );
            }
            let right_edge = icon_rects
                .iter()
                .map(|rect| rect.max.x)
                .fold(f32::MIN, f32::max);
            icon_right_edges.push(right_edge);
        }
        assert!(
            (icon_right_edges[0] - icon_right_edges[1]).abs() <= 0.5,
            "the icon strip ends at one x whatever the label says: {icon_right_edges:?}"
        );
        let row_right_edge = row_fills[0].max.x;
        assert!(
            row_right_edge - icon_right_edges[0] <= 16.0,
            "the icon strip ends at the row's right edge: icons end at {}, row ends at {row_right_edge}",
            icon_right_edges[0]
        );
    }

    /// A focus request's reveal outlines the entity's row in the selection
    /// colour, scrolling it into view once, and the selection stays where it
    /// was.
    #[test]
    fn a_flashing_entity_row_is_outlined_and_the_selection_stays() {
        let flashing = Entity::from_raw(1, 0);
        let other = Entity::from_raw(2, 0);
        let snapshot = EditorSnapshot {
            entities: vec![
                EntityListEntry {
                    entity: other,
                    display: "2v0".to_string(),
                    component_count: 0,
                    archetype_label: String::new(),
                    component_types: Vec::new(),
                },
                EntityListEntry {
                    entity: flashing,
                    display: "1v0".to_string(),
                    component_count: 0,
                    archetype_label: String::new(),
                    component_types: Vec::new(),
                },
            ],
            ..EditorSnapshot::default()
        };
        let mut selection = EditorSelection::default();
        selection.set_entities(vec![other]);
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut pending = PendingEditorCommands::default();
        let mut regions = Vec::new();
        let mut inspector = InspectorSession::default();
        let mut reveal = RevealSession::default();
        reveal.start(
            RevealTarget::Entity(flashing),
            pill_core::platform::Instant::now(),
        );
        let mut strokes = Vec::new();
        for _ in 0..2 {
            let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.allocate_ui(egui::vec2(240.0, 200.0), |ui| {
                        entities_panel(
                            ui,
                            &snapshot,
                            &mut selection,
                            &mut pending,
                            &mut regions,
                            &mut EntitiesPanelSession {
                                inspector: &mut inspector,
                                reveal: &mut reveal,
                            },
                            &mut PlacementHost {
                                commands: &[],
                                states: &pill_editor_core::placements::CommandStates::default(),
                                draws: &pill_editor_core::placements::CommandDraws::default(),
                                invocations: &mut Vec::new(),
                            },
                        );
                    });
                });
            });
            frame_output.textures_delta.clear();
            strokes = collect_painted_stroke_rects(&frame_output.shapes);
        }
        let row_rect = inspector
            .hierarchy_row_rects
            .get(&flashing.to_string())
            .expect("the row records its rectangle");
        assert!(
            strokes
                .iter()
                .any(|(rect, width)| *rect == row_rect && *width == REVEAL_ROW_STROKE_WIDTH),
            "the flashing row is outlined: {strokes:?} against {row_rect:?}"
        );
        assert_eq!(
            selection.entities(),
            &[other],
            "the reveal leaves the selection alone"
        );
        assert!(
            reveal
                .current
                .as_ref()
                .expect("the flash still runs")
                .has_scrolled,
            "the reveal scrolled its row into view"
        );
    }
}
