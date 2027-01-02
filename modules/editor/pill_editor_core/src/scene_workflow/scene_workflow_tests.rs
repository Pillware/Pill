//! Tests for when the open scene counts as unsaved.
//!
//! # Responsibilities
//!
//! - Drive edits, undo, redo and prunes through the drain, the path the editor
//!   takes, and read the scene session's unsaved state after each.
//! - Check the notification about what a scene load could not restore.

// External crates
use pill_engine::{
    component, Engine, Entity, EntityId, FieldValue, SceneLoad, UnresolvedReference,
};

// Current crate
use super::{report_load_losses, SceneSession};
use crate::commands::{ensure_command_resources, PendingEditorCommands};
use crate::drain::{self, HistoryDirection};
use crate::editor_state::{ComponentSeed, EditorCommand, ElementSelection};
use crate::history::CommandHistory;
use crate::hooks::HookNotices;
use crate::notices::NoticeLevel;

// =============================================================================
// Fixtures
// =============================================================================

/// The component the edits write.
#[component]
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct UnsavedProbe {
    /// The field the edits write.
    value: f32,
    /// A second field, so two edits do not merge into one step.
    other: f32,
    /// An entity reference.
    target: Entity,
    /// A fixed-size array.
    samples: [f32; 3],
}

/// The name the world registered the probe component under.
fn probe_component_name() -> String {
    pill_engine::component::ComponentRegistry::registered_name::<UnsavedProbe>()
}

/// An engine whose scene holds one probe entity and counts as saved.
fn build_saved_scene() -> (Engine, Entity) {
    let mut engine = Engine::new();
    let world = engine.world_mut();
    world.register_component_with_layout::<UnsavedProbe>(UnsavedProbe::FIELD_LAYOUT);
    ensure_command_resources(world);
    SceneSession::ensure(world);
    let entity = world
        .create_entity()
        .with(UnsavedProbe::default())
        .build()
        .expect("the probe entity builds");
    mark_scene_saved(&mut engine);
    (engine, entity)
}

/// Marks the scene as saved without writing a file.
fn mark_scene_saved(engine: &mut Engine) {
    engine
        .world_mut()
        .get_resource_mut::<SceneSession>()
        .expect("the scene session exists")
        .scene_revisions
        .mark_saved();
}

/// Whether the scene counts as unsaved.
fn is_scene_unsaved(engine: &Engine) -> bool {
    engine
        .world()
        .get_resource::<SceneSession>()
        .expect("the scene session exists")
        .is_unsaved()
}

/// Queues `commands` as one recorded step and applies it.
fn apply_step(engine: &mut Engine, commands: Vec<EditorCommand>) {
    apply_coalescing_step(engine, commands, None);
}

/// Queues `commands` as one recorded step that merges under `coalesce_key`,
/// and applies it.
fn apply_coalescing_step(
    engine: &mut Engine,
    commands: Vec<EditorCommand>,
    coalesce_key: Option<&str>,
) {
    engine
        .world_mut()
        .get_resource_mut::<PendingEditorCommands>()
        .expect("the command queue exists")
        .push_recorded(commands, "test edit", coalesce_key.map(str::to_string));
    drain::apply_pending_batches(engine, 0);
}

/// Moves the history one step and applies what that queued.
fn walk_history(engine: &mut Engine, direction: HistoryDirection) {
    drain::step_history(engine, direction);
    drain::apply_pending_batches(engine, 0);
}

/// The command that writes one float field of the probe.
fn build_field_write(entity: Entity, field: &str, written_value: f32) -> EditorCommand {
    EditorCommand::SetComponentField {
        entity,
        component: probe_component_name(),
        field: field.to_string(),
        value: FieldValue::F32(written_value),
    }
}

// =============================================================================
// Which commands count
// =============================================================================

/// Every command that changes entities or components makes the scene unsaved,
/// and undoing it back to the save clears that again.
#[test]
fn every_entity_and_component_edit_marks_the_scene() {
    let build_edits: [fn(Entity) -> EditorCommand; 7] = [
        |_| EditorCommand::CreateEntity {
            placeholder: None,
            components: vec![ComponentSeed {
                type_name: probe_component_name(),
                fields: Vec::new(),
            }],
        },
        |entity| EditorCommand::DestroyEntity { entity },
        |entity| EditorCommand::RemoveComponent {
            entity,
            component: probe_component_name(),
        },
        |entity| build_field_write(entity, "value", 2.0),
        |entity| EditorCommand::SetFieldEntity {
            entity,
            component: probe_component_name(),
            field: "target".to_string(),
            reference: Some(entity),
        },
        |entity| EditorCommand::SetArrayElement {
            entity,
            component: probe_component_name(),
            field: "samples".to_string(),
            index: 1,
            value: FieldValue::F32(4.0),
        },
        |entity| EditorCommand::SetElementTransforms {
            entity,
            kind: "point".to_string(),
            moves: Vec::new(),
        },
    ];
    for build_edit in build_edits {
        let (mut engine, entity) = build_saved_scene();
        let edit = build_edit(entity);
        assert!(edit.edits_scene(), "{edit:?}");
        // An element edit needs a tool to write it, so only its class is
        // checked here.
        if matches!(edit, EditorCommand::SetElementTransforms { .. }) {
            continue;
        }
        apply_step(&mut engine, vec![edit.clone()]);
        assert!(is_scene_unsaved(&engine), "{edit:?}");
        // Removing the only component destroys the entity, which the restore
        // of the component alone does not bring back.
        if matches!(edit, EditorCommand::RemoveComponent { .. }) {
            continue;
        }
        walk_history(&mut engine, HistoryDirection::Undo);
        assert!(!is_scene_unsaved(&engine), "undo of {edit:?}");
        walk_history(&mut engine, HistoryDirection::Redo);
        assert!(is_scene_unsaved(&engine), "redo of {edit:?}");
    }
}

/// Selecting something is undoable but changes no scene data, and neither do
/// the edits that go to other files or to the running editor.
#[test]
fn selections_and_edits_outside_the_scene_do_not_mark_it() {
    let (mut engine, entity) = build_saved_scene();
    for selection in [
        EditorCommand::SetSelection {
            entities: vec![entity],
            asset: None,
        },
        EditorCommand::SetElementSelection {
            kind: "point".to_string(),
            elements: Vec::new(),
        },
        EditorCommand::SelectResource {
            resource: Some("Probe".to_string()),
        },
        EditorCommand::RestoreSelection {
            entities: vec![entity],
            asset: None,
            resource: None,
            elements: ElementSelection::default(),
        },
    ] {
        assert!(selection.recordable(), "{selection:?}");
        apply_step(&mut engine, vec![selection.clone()]);
        assert!(!is_scene_unsaved(&engine), "{selection:?}");
        walk_history(&mut engine, HistoryDirection::Undo);
        assert!(!is_scene_unsaved(&engine), "undo of {selection:?}");
    }
    for other_edit in [
        EditorCommand::SetSystemEnabled {
            index: 0,
            enabled: false,
        },
        EditorCommand::DeleteAssetFile {
            path: "prop.material".to_string(),
        },
        EditorCommand::SetResourceField {
            resource: "gizmo".to_string(),
            field: "snap_grid".to_string(),
            value: FieldValue::Bool(true),
        },
    ] {
        assert!(!other_edit.edits_scene(), "{other_edit:?}");
    }
}

#[test]
fn writing_the_stored_value_leaves_a_saved_scene_unmarked() {
    let (mut engine, entity) = build_saved_scene();
    apply_step(&mut engine, vec![build_field_write(entity, "value", 0.0)]);
    assert!(!is_scene_unsaved(&engine));
    apply_step(
        &mut engine,
        vec![EditorCommand::SetFieldEntity {
            entity,
            component: probe_component_name(),
            field: "target".to_string(),
            reference: None,
        }],
    );
    // The default handle and the null handle differ, so only a second clear is
    // sure to repeat the stored value.
    mark_scene_saved(&mut engine);
    apply_step(
        &mut engine,
        vec![EditorCommand::SetFieldEntity {
            entity,
            component: probe_component_name(),
            field: "target".to_string(),
            reference: None,
        }],
    );
    assert!(!is_scene_unsaved(&engine));
}

// =============================================================================
// The save point
// =============================================================================

/// A selection step between the edit and the undo does not change the answer.
#[test]
fn stepping_over_a_selection_keeps_the_answer() {
    let (mut engine, entity) = build_saved_scene();
    apply_step(&mut engine, vec![build_field_write(entity, "value", 1.0)]);
    apply_step(
        &mut engine,
        vec![EditorCommand::SetSelection {
            entities: vec![entity],
            asset: None,
        }],
    );
    walk_history(&mut engine, HistoryDirection::Undo);
    assert!(is_scene_unsaved(&engine), "only the selection was undone");
    walk_history(&mut engine, HistoryDirection::Undo);
    assert!(!is_scene_unsaved(&engine));
}

#[test]
fn undoing_a_delete_after_the_save_marks_the_scene() {
    let (mut engine, entity) = build_saved_scene();
    apply_step(&mut engine, vec![EditorCommand::DestroyEntity { entity }]);
    mark_scene_saved(&mut engine);
    walk_history(&mut engine, HistoryDirection::Undo);
    assert!(is_scene_unsaved(&engine));
    walk_history(&mut engine, HistoryDirection::Redo);
    assert!(!is_scene_unsaved(&engine), "the deleted state is the save");
}

/// The save was made on a branch that a new edit replaced.
#[test]
fn a_save_lost_to_a_new_edit_stays_out_of_reach() {
    let (mut engine, entity) = build_saved_scene();
    apply_step(&mut engine, vec![build_field_write(entity, "value", 1.0)]);
    mark_scene_saved(&mut engine);
    walk_history(&mut engine, HistoryDirection::Undo);
    apply_step(&mut engine, vec![build_field_write(entity, "other", 5.0)]);
    assert!(is_scene_unsaved(&engine));
    walk_history(&mut engine, HistoryDirection::Undo);
    assert!(is_scene_unsaved(&engine));
    walk_history(&mut engine, HistoryDirection::Redo);
    assert!(is_scene_unsaved(&engine));
    mark_scene_saved(&mut engine);
    assert!(!is_scene_unsaved(&engine));
}

#[test]
fn a_save_before_an_evicted_step_stays_out_of_reach() {
    let (mut engine, entity) = build_saved_scene();
    engine
        .world_mut()
        .get_resource_mut::<CommandHistory>()
        .expect("the history exists")
        .set_limits(1, CommandHistory::DEFAULT_MEMORY_BUDGET_BYTES);
    apply_step(&mut engine, vec![build_field_write(entity, "value", 1.0)]);
    apply_step(&mut engine, vec![build_field_write(entity, "other", 1.0)]);
    walk_history(&mut engine, HistoryDirection::Undo);
    walk_history(&mut engine, HistoryDirection::Undo);
    assert!(is_scene_unsaved(&engine));
}

/// Dropping a step after a reload puts a save before it out of reach, and
/// leaves a scene that was saved afterwards saved.
#[test]
fn a_save_before_a_pruned_step_stays_out_of_reach() {
    for is_saved_after_the_steps in [false, true] {
        let (mut engine, entity) = build_saved_scene();
        apply_step(&mut engine, vec![build_field_write(entity, "value", 1.0)]);
        apply_step(&mut engine, vec![build_field_write(entity, "other", 1.0)]);
        apply_step(&mut engine, vec![build_field_write(entity, "value", 2.0)]);
        if is_saved_after_the_steps {
            mark_scene_saved(&mut engine);
        }
        // The registry a reload leaves behind has no `other` field, so the
        // middle step is dropped.
        let history = engine
            .world_mut()
            .get_resource_mut::<CommandHistory>()
            .expect("the history exists");
        let dropped_field = format!("{}.other", probe_component_name());
        assert_eq!(
            history.drop_stale_entries(|identifier| identifier != dropped_field, u64::MAX),
            1
        );
        drain::settle_pruned_steps(engine.world_mut());
        assert_eq!(is_scene_unsaved(&engine), !is_saved_after_the_steps);
        walk_history(&mut engine, HistoryDirection::Undo);
        walk_history(&mut engine, HistoryDirection::Undo);
        assert!(is_scene_unsaved(&engine), "the dropped edit is still there");
        walk_history(&mut engine, HistoryDirection::Redo);
        walk_history(&mut engine, HistoryDirection::Redo);
        assert_eq!(is_scene_unsaved(&engine), !is_saved_after_the_steps);
    }
}

/// An edit made after the save merges into the step before it, so no undo
/// stops at the saved state.
#[test]
fn a_save_inside_a_merged_step_stays_out_of_reach() {
    let (mut engine, entity) = build_saved_scene();
    apply_coalescing_step(
        &mut engine,
        vec![build_field_write(entity, "value", 1.0)],
        Some("value"),
    );
    mark_scene_saved(&mut engine);
    apply_coalescing_step(
        &mut engine,
        vec![build_field_write(entity, "value", 2.0)],
        Some("value"),
    );
    assert!(is_scene_unsaved(&engine));
    walk_history(&mut engine, HistoryDirection::Undo);
    assert!(is_scene_unsaved(&engine));
}

/// A batch that is applied without a step is still there after every undo.
#[test]
fn an_unrecorded_edit_stays_unsaved_through_undo() {
    let (mut engine, entity) = build_saved_scene();
    apply_step(&mut engine, vec![build_field_write(entity, "value", 1.0)]);
    engine
        .world_mut()
        .get_resource_mut::<PendingEditorCommands>()
        .expect("the command queue exists")
        .push(vec![build_field_write(entity, "other", 1.0)]);
    drain::apply_pending_batches(&mut engine, 0);
    walk_history(&mut engine, HistoryDirection::Undo);
    assert!(is_scene_unsaved(&engine));
}

/// An undo whose commands fail leaves the world between two states.
#[test]
fn a_failed_undo_leaves_the_scene_unsaved() {
    let (mut engine, entity) = build_saved_scene();
    apply_step(&mut engine, vec![build_field_write(entity, "value", 1.0)]);
    assert!(engine.world_mut().destroy_entity(entity));
    walk_history(&mut engine, HistoryDirection::Undo);
    assert!(is_scene_unsaved(&engine));
}

/// One notification names the first broken references and counts the rest. A
/// load that lost none raises no notification.
#[test]
fn broken_references_raise_one_notification_with_a_short_list() {
    let mut engine = Engine::new();
    let world = engine.world_mut();
    let unresolved_references = (0..5)
        .map(|index| UnresolvedReference {
            entity_id: EntityId::from_name(&format!("holder {index}")),
            component: "demo::Follower".to_string(),
            field: "target".to_string(),
            referenced_id: EntityId::from_name("missing"),
        })
        .collect();
    let scene_load = SceneLoad {
        unresolved_references,
        ..SceneLoad::default()
    };

    report_load_losses(world, "level.scene", &SceneLoad::default());
    report_load_losses(world, "level.scene", &scene_load);

    let notifications = world
        .get_resource_mut::<HookNotices>()
        .expect("the queue exists")
        .drain();
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0].level, NoticeLevel::Warning);
    assert!(notifications[0].title.contains("level.scene"));
    let detail = &notifications[0].detail;
    assert_eq!(detail.matches("Follower.target on entity").count(), 3);
    assert!(detail.contains("and 2 more"), "{detail}");
}
