//! Applies the selection command family.
//!
//! These commands change the editor's shared selection, and `ArmEntityPick`
//! arms the request the next scene click answers.
//!
//! # Responsibilities
//!
//! - Apply the selection edits (`SetSelection`, `SetElementSelection`,
//!   `SelectResource`, `RestoreSelection`), each answering with the inverse
//!   that puts the previous selection back.
//! - Arm the next scene click (`ArmEntityPick`) without recording anything.
//!
//! # Design
//!
//! One `match` over the family's own variants, called from
//! [`EditorCommand::apply_one`](super::EditorCommand). Every arm for a
//! selection command ends in a [`CommandOutcome`]: the inverse the history
//! records, or `plain()` for a command that cannot be undone. A command of
//! another family hits `unreachable!`.

// External crates
use pill_core::telemetry::telemetry_target;
use pill_engine::Engine;

// Current crate
use super::CommandOutcome;
use super::*;

// =============================================================================
// Free Functions
// =============================================================================

/// Applies one selection command.
///
/// # Errors
///
/// Returns an error message when:
///
/// - a `SetSelection` command names both entities and an asset;
/// - `SetElementSelection` or `RestoreSelection` names elements of more than
///   one entity;
/// - the selection resource cannot be claimed after this function inserted
///   it;
/// - `ArmEntityPick` finds no `EntityPickRequest` resource in the world.
///
/// # Panics
///
/// Panics when `command` belongs to another family; `EditorCommand::apply_one`
/// routes only selection commands here.
pub(super) fn apply(
    engine: &mut Engine,
    command: &EditorCommand,
) -> Result<CommandOutcome, String> {
    match command {
        EditorCommand::SetSelection { entities, asset } => {
            if !entities.is_empty() && asset.is_some() {
                return Err(format!(
                    "{command:?}: a selection cannot hold an entity and an asset together"
                ));
            }
            let world = engine.world_mut();
            crate::commands::ensure_resource::<EditorSelection>(world);
            // Entities the world no longer has are dropped from the
            // selection.
            let mut existing_entities = Vec::with_capacity(entities.len());
            for entity in entities {
                if world.is_entity_valid(*entity) {
                    existing_entities.push(*entity);
                } else {
                    pill_core::debug!(
                        target: telemetry_target::EDITOR,
                        entity = %entity,
                        "selection command dropped; the entity no longer exists"
                    );
                }
            }
            let Some(selection) = world.get_resource_mut::<EditorSelection>() else {
                return Err(format!("{command:?}: the selection could not be claimed"));
            };
            // A new entity set, an asset pick and a clear each replace the
            // picked slots; a clear leaves a resource selection alone. The
            // restore command this arm returns puts every slot back.
            let previous_selection_command = EditorCommand::RestoreSelection {
                entities: selection.entities().to_vec(),
                asset: selection.asset_path().map(str::to_string),
                resource: selection.resource_name().map(str::to_string),
                elements: selection.elements().clone(),
            };
            let previous_elements = selection.elements().clone();
            if !existing_entities.is_empty() {
                selection.set_entities(existing_entities);
            } else if let Some(asset) = asset {
                selection.select_asset(asset.clone());
            } else {
                selection.clear_picked();
            }
            notify_element_change(world, &previous_elements);
            Ok(CommandOutcome::with_inverse(previous_selection_command))
        }

        EditorCommand::SetElementSelection { kind, elements } => {
            let world = engine.world_mut();
            crate::commands::ensure_resource::<EditorSelection>(world);
            // Only the elements of an entity the world still has are kept, the
            // same rule the entity slot follows.
            let existing_elements: Vec<ElementRef> = elements
                .iter()
                .copied()
                .filter(|element| world.is_entity_valid(element.entity))
                .collect();
            let Some(selection) = world.get_resource_mut::<EditorSelection>() else {
                return Err(format!("{command:?}: the selection could not be claimed"));
            };
            let previous_selection_command = EditorCommand::SetElementSelection {
                kind: selection.elements().kind().to_string(),
                elements: selection.elements().elements().to_vec(),
            };
            let previous_elements = selection.elements().clone();
            // An empty list clears the element slot. The kind is cleared with
            // the elements, so nothing reads a kind nobody selected.
            if existing_elements.is_empty() {
                selection.clear_elements();
            } else if !selection.set_elements(kind.clone(), existing_elements) {
                return Err(format!(
                    "{command:?}: a selection cannot mix elements of more than one entity"
                ));
            }
            // The suites read this line to see what a tool selected.
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                kind = kind.as_str(),
                selected = selection.elements().elements().len(),
                entity = selection
                    .elements()
                    .element_owner()
                    .map(|entity| entity.to_string())
                    .unwrap_or_else(|| "none".to_string())
                    .as_str(),
                "elements selected"
            );
            notify_element_change(world, &previous_elements);
            Ok(CommandOutcome::with_inverse(previous_selection_command))
        }

        EditorCommand::SelectResource { resource } => {
            let world = engine.world_mut();
            crate::commands::ensure_resource::<EditorSelection>(world);
            let Some(selection) = world.get_resource_mut::<EditorSelection>() else {
                return Err(format!("{command:?}: the selection could not be claimed"));
            };
            let previous_resource = selection.resource_name().map(str::to_string);
            // Choosing a resource makes it the one subject and drops the
            // entity, asset and element selections. The `RestoreSelection`
            // inverse brings all four slots back on undo. Clearing the
            // resource (`None`) leaves the other slots alone.
            let previous_entities = selection.entities().to_vec();
            let previous_asset = selection.asset_path().map(str::to_string);
            let previous_elements = selection.elements().clone();
            match resource {
                Some(name) => selection.select_resource(name.clone()),
                None => selection.clear_resource(),
            }
            notify_element_change(world, &previous_elements);
            // The egui editor's suite matches this line, so its token and
            // fields are a contract: it checks the selection a resource row
            // makes, and the one its undo restores.
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                resource = resource.as_deref().unwrap_or("none"),
                "resource selected"
            );
            Ok(CommandOutcome::with_inverse(
                EditorCommand::RestoreSelection {
                    entities: previous_entities,
                    asset: previous_asset,
                    resource: previous_resource,
                    elements: previous_elements,
                },
            ))
        }

        EditorCommand::RestoreSelection {
            entities,
            asset,
            resource,
            elements,
        } => {
            let world = engine.world_mut();
            crate::commands::ensure_resource::<EditorSelection>(world);
            let Some(selection) = world.get_resource_mut::<EditorSelection>() else {
                return Err(format!("{command:?}: the selection could not be claimed"));
            };
            let previous_selection_command = EditorCommand::RestoreSelection {
                entities: selection.entities().to_vec(),
                asset: selection.asset_path().map(str::to_string),
                resource: selection.resource_name().map(str::to_string),
                elements: selection.elements().clone(),
            };
            let previous_elements = selection.elements().clone();
            if !selection.restore(
                entities.clone(),
                asset.clone(),
                resource.clone(),
                elements.clone(),
            ) {
                return Err(format!(
                    "{command:?}: a selection cannot mix elements of more than one entity"
                ));
            }
            // The egui editor's suite matches this line as well. After the
            // undo it requires an `entity` that is not `none`, because the
            // undo has to bring the entity slot back. Clearing only the
            // resource slot is not enough.
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                entity = selection
                    .primary_entity()
                    .map(|entity| entity.to_string())
                    .unwrap_or_else(|| "none".to_string())
                    .as_str(),
                resource = resource.as_deref().unwrap_or("none"),
                entities = selection.entities().len(),
                "selection restored"
            );
            notify_element_change(world, &previous_elements);
            Ok(CommandOutcome::with_inverse(previous_selection_command))
        }

        EditorCommand::ArmEntityPick {
            entity,
            component,
            field,
        } => {
            let world = engine.world_mut();
            let entity_pick_request = world
                .get_resource_mut::<crate::editor_state::EntityPickRequest>()
                .ok_or("the world has no entity pick request slot")?;
            entity_pick_request.target = Some(crate::editor_state::EntityPickTarget {
                entity: *entity,
                component_type_name: component.clone(),
                field_name: field.clone(),
            });
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                entity = %entity,
                component = component.as_str(),
                field = field.as_str(),
                "inspector entity pick armed"
            );
            Ok(CommandOutcome::plain())
        }

        other => unreachable!("{:?} is not a selection command", other.family()),
    }
}

/// Tells the active tool that the element selection moved.
///
/// Every arm that can change the element slot calls this with the previous
/// selection, so a tool hears about an undo, a marquee or a scripted command
/// the same way it hears about a click.
fn notify_element_change(world: &pill_engine::World, previous: &ElementSelection) {
    let current = world
        .get_resource::<EditorSelection>()
        .map(|selection| selection.elements().clone())
        .unwrap_or_default();
    let previous_element_ids: Vec<u64> = previous
        .elements()
        .iter()
        .map(|element| element.id)
        .collect();
    let current_element_ids: Vec<u64> = current
        .elements()
        .iter()
        .map(|element| element.id)
        .collect();
    if previous_element_ids == current_element_ids && previous.kind() == current.kind() {
        return;
    }
    let Some(entity) = current.element_owner().or_else(|| previous.element_owner()) else {
        return;
    };
    let Some(registry) = world.get_resource::<crate::tools::ToolRegistry>() else {
        return;
    };
    registry.notify_element_selection_changed(
        entity,
        &previous_element_ids,
        &current_element_ids,
        world,
    );
}
