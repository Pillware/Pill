//! Applies the world command family: component fields, array elements,
//! entity and component lifecycle, resource fields, and the element transforms
//! a tool writes back.
//!
//! # Responsibilities
//!
//! - Apply the world edits and answer each with the inverse that undoes it,
//!   when one exists.
//! - Refuse a write the component registry cannot resolve, naming the
//!   component or field.
//! - Refuse an element move when no active tool writes element transforms.
//!
//! # Design
//!
//! One `match` over the family's own variants, called from
//! [`EditorCommand::apply_one`](super::EditorCommand). Every successful arm
//! returns a [`CommandOutcome`]: the inverse the history records, or no
//! inverse for a command that cannot be undone. The restore-entity arm also
//! reports the handle the re-created entity got.

// External crates
use pill_core::telemetry::telemetry_target;
use pill_engine::ChangeOrigin;
use pill_engine::Engine;

// Current crate
use super::CommandOutcome;
use super::*;

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the change origin an editor command reports.
///
/// A scope already open wins: the restore-entity and restore-component arms
/// replay their create and add commands inside a `HistoryRestore` scope, and
/// the commands they delegate to must not report that as an authored change.
/// With no scope open the world's origin is `Simulation` (the default), so
/// `editor_default` is used; every caller passes `ChangeOrigin::Authoring`.
fn resolve_editor_origin(engine: &Engine, editor_default: ChangeOrigin) -> ChangeOrigin {
    match engine.world().change_origin() {
        ChangeOrigin::Simulation => editor_default,
        enclosing => enclosing,
    }
}

/// Whether a field holds `expected_value`.
///
/// A write reads its field back through this rather than compare the value it
/// was given, because the component stores the value in the field's own type.
fn is_field_value(
    engine: &Engine,
    entity: Entity,
    component: &str,
    field: &str,
    expected_value: &FieldValue,
) -> bool {
    engine
        .world()
        .read_component_field(entity, component, field)
        .is_ok_and(|stored_value| stored_value == *expected_value)
}

/// Applies one world command.
///
/// # Errors
///
/// Returns a message naming the command and the reason when:
///
/// - a component name is unknown or ambiguous, or a component has no field
///   layout;
/// - a field is missing, is not the kind of field the command needs, or its
///   value is refused (including an array index outside the array);
/// - the component is already on the entity, or not on it;
/// - the entity is gone, or an entity reference names no live entity;
/// - the resource or its field is not editable, or the gizmo state could not
///   be claimed;
/// - the active tool refuses an element move, insert or remove;
/// - a restore re-runs an add or a field edit that fails, or produces no
///   handle for its entity; or
/// - the queued world commands cannot be applied when the queue is flushed.
///
/// # Panics
///
/// Panics when `command` belongs to another family; `EditorCommand::apply_one`
/// routes only world commands here.
pub(super) fn apply(
    engine: &mut Engine,
    command: &EditorCommand,
) -> Result<CommandOutcome, String> {
    match command {
        EditorCommand::CreateEntity { components } => {
            // Step 1: Build and check every component image before touching
            // the world, so one bad seed leaves the world unchanged.
            let mut native_components: Vec<Box<dyn pill_engine::commands::ComponentAdder>> =
                Vec::new();
            let mut descriptor_components = Vec::new();
            for seed in components {
                // Building the image checks that the component has a
                // registered, non-empty field layout.
                let component_image = engine
                    .world()
                    .build_component_image(&seed.type_name, &seed.fields)
                    .map_err(|error| format!("{command:?}: {error}"))?;
                // Two registrations claiming the same name is an error,
                // not a guess, so the editor never writes into the wrong
                // component's storage.
                let component_id = engine
                    .world()
                    .resolve_component_id_by_name_any(&seed.type_name)
                    .map_err(|error| format!("{command:?}: {error}"))?
                    .ok_or_else(|| {
                        format!("{command:?}: `{}` is not registered", seed.type_name)
                    })?;
                if component_id.is_native_storage() {
                    native_components.push(Box::new(
                        pill_engine::commands::ByteComponentAdder::new(
                            component_id,
                            component_image,
                        ),
                    ));
                } else {
                    descriptor_components.push((component_id, component_image));
                }
            }

            // Step 2: Reserve the handle, then queue the creation. `Entity`
            // is `Copy`, and `queue_deferred_commands` runs its closure
            // immediately, so the handle travels into the closure by value.
            // The inverse can then name it directly: no shared cell, no
            // lock, and no lookup that could fail.
            let assigned = engine.world_mut().reserve_entity();
            let origin = resolve_editor_origin(engine, ChangeOrigin::Authoring);
            engine
                .with_change_origin(origin, move |engine| {
                    engine.queue_deferred_commands(move |_world, queue| {
                        queue.create_mixed_entity(
                            assigned,
                            native_components,
                            descriptor_components,
                        );
                    });
                    engine.flush_deferred_commands()
                })
                .map_err(|errors| format!("{command:?}: {errors:?}"))?;
            Ok(CommandOutcome::with_inverse(EditorCommand::DestroyEntity {
                entity: assigned,
            }))
        }

        EditorCommand::DestroyEntity { entity } => {
            // Capture the component values before the destroy: the restore
            // re-creates the entity from them.
            let seeds = super::EditorCommand::capture_seeds(engine, *entity)?;
            let entity_id = engine
                .world()
                .entity_id(*entity)
                .ok_or_else(|| format!("{command:?}: the entity has no stable id"))?;
            // The destroy goes through the command queue, so the scripts on the
            // entity hear that it stops existing before it goes. A capture
            // above already refused an entity that was gone.
            let destroyed_entity = *entity;
            let origin = resolve_editor_origin(engine, ChangeOrigin::Authoring);
            engine
                .with_change_origin(origin, move |engine| {
                    engine.queue_deferred_commands(move |_world, queue| {
                        queue.destroy_entity(destroyed_entity);
                    });
                    engine.flush_deferred_commands()
                })
                .map_err(|errors| format!("{command:?}: {errors:?}"))?;
            Ok(CommandOutcome::with_inverse(EditorCommand::RestoreEntity {
                previous: destroyed_entity,
                entity_id,
                components: seeds,
            }))
        }

        EditorCommand::AddComponent { entity, component } => {
            // Adding needs a registered, non-empty field layout, because the
            // new component starts from its registered default value (or
            // zeros) and without a layout there is no size to fill. The entity
            // must not carry the component yet: attaching it twice is an
            // error, not a no-op.
            if engine
                .world()
                .resolve_entity_component_id(*entity, component)
                .is_some()
            {
                return Err(format!(
                    "{command:?}: `{component}` is already on the entity"
                ));
            }
            let component_image = engine
                .world()
                .build_component_image(component, &[])
                .map_err(|error| format!("{command:?}: {error}"))?;
            let component_id = engine
                .world()
                .resolve_component_id_by_name_any(component)
                .map_err(|error| format!("{command:?}: {error}"))?
                .ok_or_else(|| format!("{command:?}: `{component}` is not registered"))?;
            let origin = resolve_editor_origin(engine, ChangeOrigin::Authoring);
            engine
                .with_change_origin(origin, move |engine| {
                    engine.queue_deferred_commands(move |_world, queue| {
                        if component_id.is_native_storage() {
                            queue.add_component_adder_to_entity(
                                *entity,
                                Box::new(pill_engine::commands::ByteComponentAdder::new(
                                    component_id,
                                    component_image,
                                )),
                            );
                        } else {
                            queue.add_descriptor_component_to_entity(
                                *entity,
                                component_id,
                                component_image,
                            );
                        }
                    });
                    engine.flush_deferred_commands()
                })
                .map_err(|errors| format!("{command:?}: {errors:?}"))?;
            Ok(CommandOutcome::with_inverse(
                EditorCommand::RemoveComponent {
                    entity: *entity,
                    component: component.clone(),
                },
            ))
        }

        EditorCommand::RemoveComponent { entity, component } => {
            let component_id = engine
                .world()
                .resolve_entity_component_id(*entity, component)
                .ok_or_else(|| format!("{command:?}: `{component}` is not on the entity"))?;
            // Capture the field values first: the inverse re-attaches the
            // component with them. A component without a field layout has no
            // values to capture, so removing it cannot be undone.
            let field_names: Vec<String> = engine
                .world()
                .component_field_layout(component_id)
                .map(|layout| {
                    layout
                        .iter()
                        .map(|descriptor| descriptor.name.to_string())
                        .collect()
                })
                .unwrap_or_default();
            let captured_fields = if field_names.is_empty() {
                None
            } else {
                let field_values = engine
                    .world()
                    .read_component_fields(*entity, component)
                    .map_err(|error| format!("{command:?}: {error}"))?;
                Some(
                    field_names
                        .into_iter()
                        .zip(field_values)
                        .collect::<Vec<(String, FieldValue)>>(),
                )
            };
            let removing_entity = *entity;
            let origin = resolve_editor_origin(engine, ChangeOrigin::Authoring);
            engine
                .with_change_origin(origin, move |engine| {
                    engine.queue_deferred_commands(move |_world, queue| {
                        queue.remove_component_by_id(removing_entity, component_id);
                    });
                    engine.flush_deferred_commands()
                })
                .map_err(|errors| format!("{command:?}: {errors:?}"))?;
            Ok(match captured_fields {
                Some(fields) => CommandOutcome::with_inverse(EditorCommand::RestoreComponent {
                    entity: *entity,
                    component: component.clone(),
                    fields,
                }),
                None => CommandOutcome::plain(),
            })
        }

        EditorCommand::RestoreEntity {
            previous,
            entity_id,
            components,
        } => {
            // A restore goes through the creation path so that the fresh
            // handle can be observed. The destroy inverse that path produces
            // is dropped on purpose: a restore replays a history step, it
            // never becomes one.
            let create_command = EditorCommand::CreateEntity {
                components: components.clone(),
            };
            let create_outcome = engine
                .with_change_origin(ChangeOrigin::HistoryRestore, |engine| {
                    super::EditorCommand::apply_one(engine, &create_command)
                })?;
            let Some(EditorCommand::DestroyEntity { entity: assigned }) = create_outcome.inverse
            else {
                return Err(format!("{command:?}: the restore reserved no handle"));
            };
            // The entity is the one that was destroyed, so saved files find it
            // by its old id and the fields that named it name it again.
            let world = engine.world_mut();
            if !world.assign_entity_id(assigned, *entity_id) {
                pill_core::warn!(
                    target: telemetry_target::EDITOR,
                    entity = %assigned,
                    id = %entity_id,
                    "restored entity keeps a new id: another entity has its old one"
                );
            }
            let reference_count = world.replace_entity_references(*previous, assigned);
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                previous = %previous,
                assigned = %assigned,
                references = reference_count,
                "entity restored"
            );
            Ok(CommandOutcome {
                inverse: None,
                entity_remap: Some((*previous, assigned)),
                is_unchanged: false,
            })
        }

        EditorCommand::RestoreComponent {
            entity,
            component,
            fields,
        } => {
            // Attach the component first, then write the captured values, so a
            // restore is validated exactly like the add and field edits the UI
            // queues.
            let add_component_command = EditorCommand::AddComponent {
                entity: *entity,
                component: component.clone(),
            };
            engine.with_change_origin(ChangeOrigin::HistoryRestore, |engine| {
                super::EditorCommand::apply_one(engine, &add_component_command)
            })?;
            for (field, value) in fields {
                let set_field_command = EditorCommand::SetComponentField {
                    entity: *entity,
                    component: component.clone(),
                    field: field.clone(),
                    value: value.clone(),
                };
                super::EditorCommand::apply_one(engine, &set_field_command)?;
            }
            Ok(CommandOutcome::plain())
        }
        EditorCommand::SetComponentField {
            entity,
            component,
            field,
            value,
        } => {
            // Read the old value first: the inverse restores it. A field
            // that cannot be read cannot be written either, because both
            // resolve it the same way.
            let previous = engine
                .world()
                .read_component_field(*entity, component, field)
                .map_err(|error| format!("{command:?}: {error}"))?;
            engine
                .world_mut()
                .write_component_field(*entity, component, field, value.clone())
                .map_err(|error| format!("{command:?}: {error}"))?;
            let is_unchanged = is_field_value(engine, *entity, component, field, &previous);
            Ok(
                CommandOutcome::with_inverse(EditorCommand::SetComponentField {
                    entity: *entity,
                    component: component.clone(),
                    field: field.clone(),
                    value: previous,
                })
                .with_unchanged(is_unchanged),
            )
        }

        EditorCommand::SetFieldAsset {
            entity,
            component,
            field,
            reference,
        } => {
            let previous = engine
                .world()
                .read_component_field(*entity, component, field)
                .map_err(|error| format!("{command:?}: {error}"))?;
            let FieldValue::Asset { asset_type, .. } = &previous else {
                return Err(format!("{command:?}: `{field}` is not an asset reference"));
            };
            let field_value = match reference {
                None => FieldValue::Asset {
                    asset_type: asset_type.clone(),
                    index: u32::MAX,
                    generation: u32::MAX,
                },
                Some(reference) => resolve_asset_reference(engine, reference)
                    .map_err(|error| format!("{command:?}: {error}"))?,
            };
            engine
                .world_mut()
                .write_component_field(*entity, component, field, field_value)
                .map_err(|error| format!("{command:?}: {error}"))?;
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                component = component.as_str(),
                field = field.as_str(),
                asset = reference.as_deref().unwrap_or("none"),
                "asset reference set"
            );
            let is_unchanged = is_field_value(engine, *entity, component, field, &previous);
            Ok(
                CommandOutcome::with_inverse(EditorCommand::SetComponentField {
                    entity: *entity,
                    component: component.clone(),
                    field: field.clone(),
                    value: previous,
                })
                .with_unchanged(is_unchanged),
            )
        }

        EditorCommand::SetFieldEntity {
            entity,
            component,
            field,
            reference,
        } => {
            let previous = engine
                .world()
                .read_component_field(*entity, component, field)
                .map_err(|error| format!("{command:?}: {error}"))?;
            if !matches!(previous, FieldValue::Entity { .. }) {
                return Err(format!("{command:?}: `{field}` is not an entity reference"));
            }
            let field_value = match reference {
                None => FieldValue::Entity {
                    id: Entity::NULL.id(),
                    generation: Entity::NULL.generation(),
                },
                Some(target) => {
                    // A reference to an entity that has gone since the row
                    // was drawn is refused rather than written as a dangling
                    // handle. The component would otherwise keep pointing at
                    // an entity the world no longer has, and the row would
                    // show it missing.
                    if !engine.world().is_entity_valid(*target) {
                        return Err(format!(
                            "{command:?}: no live entity carries the reference {}",
                            EntityListEntry::display_label_of(*target)
                        ));
                    }
                    FieldValue::Entity {
                        id: target.id(),
                        generation: target.generation(),
                    }
                }
            };
            engine
                .world_mut()
                .write_component_field(*entity, component, field, field_value)
                .map_err(|error| format!("{command:?}: {error}"))?;
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                component = component.as_str(),
                field = field.as_str(),
                reference = reference
                    .map(EntityListEntry::display_label_of)
                    .unwrap_or_else(|| "none".to_owned()),
                "entity reference set"
            );
            let is_unchanged = is_field_value(engine, *entity, component, field, &previous);
            Ok(
                CommandOutcome::with_inverse(EditorCommand::SetComponentField {
                    entity: *entity,
                    component: component.clone(),
                    field: field.clone(),
                    value: previous,
                })
                .with_unchanged(is_unchanged),
            )
        }

        EditorCommand::SetArrayElement {
            entity,
            component,
            field,
            index,
            value,
        } => {
            // The field reads back as the whole array, so take the element
            // at `index` as the previous value; the inverse writes it back.
            let current_value = engine
                .world()
                .read_component_field(*entity, component, field)
                .map_err(|error| format!("{command:?}: {error}"))?;
            let FieldValue::Array(array_elements) = &current_value else {
                return Err(format!("{command:?}: `{field}` is not an array field"));
            };
            let previous = array_elements
                .get(*index)
                .cloned()
                .ok_or_else(|| format!("{command:?}: element {index} is outside the array"))?;
            engine
                .world_mut()
                .write_component_array_element(*entity, component, field, *index, value.clone())
                .map_err(|error| format!("{command:?}: {error}"))?;
            let is_unchanged = is_field_value(engine, *entity, component, field, &current_value);
            Ok(
                CommandOutcome::with_inverse(EditorCommand::SetArrayElement {
                    entity: *entity,
                    component: component.clone(),
                    field: field.clone(),
                    index: *index,
                    value: previous,
                })
                .with_unchanged(is_unchanged),
            )
        }

        EditorCommand::SetResourceField {
            resource,
            field,
            value,
        } => {
            let world = engine.world_mut();
            crate::commands::ensure_resource::<crate::gizmo::GizmoState>(world);
            let Some(gizmo_state) = world.get_resource_mut::<crate::gizmo::GizmoState>() else {
                return Err(format!("{command:?}: the gizmo state could not be claimed"));
            };
            let previous =
                crate::gizmo::set_resource_field(&mut gizmo_state.settings, resource, field, value)
                    .map_err(|message| format!("{command:?}: {message}"))?;
            Ok(CommandOutcome::with_inverse(
                EditorCommand::SetResourceField {
                    resource: resource.clone(),
                    field: field.clone(),
                    value: previous,
                },
            ))
        }

        EditorCommand::SetElementTransforms {
            entity,
            kind,
            moves,
        } => {
            let world = engine.world_mut();
            // A copy of the registry, so the report and the write-back calls
            // can use it while the tool gets a mutable borrow of the world.
            let registry = crate::tools::tool_registry_mut(world).clone();
            // Step 1: Read what the tool reports for the moved elements now.
            // These are the values this command replaces, so they become its
            // inverse. Reading happens before the write, so a tool that
            // answers the report from its own state still returns the values
            // from before this write.
            let moved: Vec<u64> = moves.iter().map(|movement| movement.element_id).collect();
            let previous = registry
                .collect_active_elements(*entity, world)
                .into_iter()
                .filter(|element| moved.contains(&element.id))
                .map(|element| crate::tools::ElementMove {
                    element_id: element.id,
                    transform: element.transform,
                })
                .collect::<Vec<_>>();
            // Step 2: Hand the moves to the tool, which owns the component
            // they live in. The editor never guesses that component, so a tool
            // that stopped taking moves refuses the step instead of writing
            // somewhere nobody asked.
            if !registry.set_element_transforms(*entity, moves, world) {
                return Err(format!(
                    "{command:?}: no active tool writes element transforms"
                ));
            }
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                entity = %entity,
                kind = kind.as_str(),
                elements = moves.len(),
                "element transforms written"
            );
            let is_unchanged = previous == *moves;
            Ok(
                CommandOutcome::with_inverse(EditorCommand::SetElementTransforms {
                    entity: *entity,
                    kind: kind.clone(),
                    moves: previous,
                })
                .with_unchanged(is_unchanged),
            )
        }

        EditorCommand::InsertElements {
            entity,
            kind,
            elements,
        } => {
            let world = engine.world_mut();
            let registry = crate::tools::tool_registry_mut(world).clone();
            let mut inserted_element_ids: Vec<u64> = Vec::with_capacity(elements.len());
            let mut refused_element_id = None;
            // Step 1: ask the tool for each element, keeping the ids it
            // answers so the inverse can take exactly those away again.
            for element in elements {
                match registry.insert_element(
                    *entity,
                    kind,
                    Some(element.element_id),
                    element.transform,
                    world,
                ) {
                    Some(id) => inserted_element_ids.push(id),
                    None => {
                        refused_element_id = Some(element.element_id);
                        break;
                    }
                }
            }
            // Step 2: an insert the tool refused puts back what this command
            // already added, so a refused edit changes nothing.
            if let Some(element) = refused_element_id {
                if !inserted_element_ids.is_empty() {
                    registry.remove_elements(*entity, kind, &inserted_element_ids, world);
                }
                return Err(format!(
                    "{command:?}: the tool could not insert element {element}"
                ));
            }
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                entity = %entity,
                kind = kind.as_str(),
                elements = inserted_element_ids.len(),
                "elements inserted"
            );
            Ok(CommandOutcome::with_inverse(
                EditorCommand::RemoveElements {
                    entity: *entity,
                    kind: kind.clone(),
                    elements: inserted_element_ids,
                },
            ))
        }

        EditorCommand::RemoveElements {
            entity,
            kind,
            elements,
        } => {
            let world = engine.world_mut();
            let registry = crate::tools::tool_registry_mut(world).clone();
            // Step 1: read where the named elements are now, so the undo can
            // put the same elements back under the same ids.
            let reported = registry.collect_active_elements(*entity, world);
            let removed_elements: Vec<crate::tools::ElementMove> = elements
                .iter()
                .filter_map(|id| {
                    reported
                        .iter()
                        .find(|element| element.id == *id)
                        .map(|element| crate::tools::ElementMove {
                            element_id: element.id,
                            transform: element.transform,
                        })
                })
                .collect();
            if removed_elements.is_empty() {
                return Err(format!(
                    "{command:?}: the tool reports none of the named elements"
                ));
            }
            // Step 2: hand the ids to the tool, which owns the component.
            let removed_element_ids: Vec<u64> = removed_elements
                .iter()
                .map(|element| element.element_id)
                .collect();
            let Some(removed_element_count) =
                registry.remove_elements(*entity, kind, &removed_element_ids, world)
            else {
                return Err(format!("{command:?}: the active tool removes no elements"));
            };
            if removed_element_count == 0 {
                return Err(format!("{command:?}: the tool removed no element"));
            }
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                entity = %entity,
                kind = kind.as_str(),
                elements = removed_element_count,
                "elements removed"
            );
            Ok(CommandOutcome::with_inverse(
                EditorCommand::InsertElements {
                    entity: *entity,
                    kind: kind.clone(),
                    elements: removed_elements,
                },
            ))
        }

        other => unreachable!("{:?} is not a world command", other.family()),
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod world_tests;
