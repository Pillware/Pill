//! Tests for deleting entities other entities refer to, and undoing it.
//!
//! # Responsibilities
//!
//! - Drive deletes and creates through the drain, undo and redo them, and
//!   check that references and stable ids survive every direction.

// External crates
use pill_engine::{component, Engine, Entity, FieldValue};

// Current crate
use crate::commands::{ensure_command_resources, PendingEditorCommands};
use crate::drain::{self, HistoryDirection};
use crate::editor_state::{ComponentSeed, EditorCommand};
use crate::history::CommandHistory;

// =============================================================================
// Fixtures
// =============================================================================

/// A component that names other entities.
#[component]
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct ReferenceProbe {
    /// A single reference.
    target: Entity,
    /// A fixed array of references.
    neighbours: [Entity; 2],
    /// A plain field beside them.
    strength: f32,
}

/// A component whose fields own buffers.
#[component]
#[derive(Debug, Clone, PartialEq)]
struct NotebookProbe {
    /// A text.
    title: String,
    /// A list of texts.
    pages: Vec<String>,
    /// A list of numbers.
    marks: Vec<f32>,
}

/// The name the world registered the probe component under.
fn probe_component_name() -> String {
    pill_engine::component::ComponentRegistry::registered_name::<ReferenceProbe>()
}

/// An engine that knows the probe component and takes editor commands.
fn build_engine() -> Engine {
    let mut engine = Engine::new();
    let world = engine.world_mut();
    world.register_component_with_layout::<ReferenceProbe>(ReferenceProbe::FIELD_LAYOUT);
    ensure_command_resources(world);
    engine
}

/// Creates an entity whose references all name `target`.
fn spawn_probe(engine: &mut Engine, target: Entity) -> Entity {
    engine
        .world_mut()
        .create_entity()
        .with(ReferenceProbe {
            target,
            neighbours: [Entity::NULL, target],
            strength: 1.0,
        })
        .build()
        .expect("the probe entity builds")
}

/// Points every reference of `entity` at `target`.
fn set_probe_target(engine: &mut Engine, entity: Entity, target: Entity) {
    let probe = engine
        .world_mut()
        .get_component_mut::<ReferenceProbe>(entity)
        .expect("the entity carries the probe");
    probe.target = target;
    probe.neighbours = [Entity::NULL, target];
}

/// The probe component of a live entity.
fn read_probe(engine: &Engine, entity: Entity) -> ReferenceProbe {
    *engine
        .world()
        .get_component::<ReferenceProbe>(entity)
        .expect("the entity carries the probe")
}

/// Queues `commands` as one recorded step and applies it.
fn apply_step(engine: &mut Engine, commands: Vec<EditorCommand>) {
    engine
        .world_mut()
        .get_resource_mut::<PendingEditorCommands>()
        .expect("the command queue exists")
        .push_recorded(commands, "test edit", None);
    drain::apply_pending_batches(engine, 0);
}

/// Moves the history one step and applies what that queued.
fn walk_history(engine: &mut Engine, direction: HistoryDirection) {
    drain::step_history(engine, direction);
    drain::apply_pending_batches(engine, 0);
}

/// The steps left to undo and to redo.
fn read_history_depths(engine: &Engine) -> (usize, usize) {
    let history = engine
        .world()
        .get_resource::<CommandHistory>()
        .expect("the history exists");
    (history.undo_depth(), history.redo_depth())
}

// =============================================================================
// Undoing a delete
// =============================================================================

/// The entity comes back under its own id, everything that named it names it
/// again, and a save writes every one of those fields.
#[test]
fn undoing_a_delete_restores_the_references_to_the_entity() {
    let mut engine = build_engine();
    let target = spawn_probe(&mut engine, Entity::NULL);
    let referrer = spawn_probe(&mut engine, target);
    let target_id = engine.world().entity_id(target).expect("a stable id");

    for _ in 0..2 {
        let live_target = engine
            .world()
            .entity_by_id(target_id)
            .expect("the target is alive");
        if read_history_depths(&engine) == (0, 0) {
            apply_step(
                &mut engine,
                vec![EditorCommand::DestroyEntity {
                    entity: live_target,
                }],
            );
        } else {
            walk_history(&mut engine, HistoryDirection::Redo);
        }
        assert_eq!(engine.world().entity_by_id(target_id), None);
        walk_history(&mut engine, HistoryDirection::Undo);

        let restored = engine
            .world()
            .entity_by_id(target_id)
            .expect("the entity keeps its stable id");
        let referrer_probe = read_probe(&engine, referrer);
        assert_eq!(referrer_probe.target, restored);
        assert_eq!(referrer_probe.neighbours, [Entity::NULL, restored]);
        assert_eq!(read_history_depths(&engine), (0, 1));
    }

    let (_, scene_save) = pill_engine::save_scene(
        engine.world(),
        &pill_engine::AssetManager::new(),
        &pill_engine::ImportRegistry::default(),
        None,
    );
    assert!(
        !scene_save
            .skipped_fields
            .iter()
            .any(|skipped_field| skipped_field.ends_with(".target")),
        "{:?}",
        scene_save.skipped_fields
    );
}

/// Two entities deleted in one step name each other again after the undo, and
/// after a second undo of the redone delete.
#[test]
fn entities_that_name_each_other_survive_a_joint_delete() {
    let mut engine = build_engine();
    let first = spawn_probe(&mut engine, Entity::NULL);
    let second = spawn_probe(&mut engine, first);
    set_probe_target(&mut engine, first, second);
    let first_id = engine.world().entity_id(first).expect("a stable id");
    let second_id = engine.world().entity_id(second).expect("a stable id");

    apply_step(
        &mut engine,
        vec![
            EditorCommand::DestroyEntity { entity: first },
            EditorCommand::DestroyEntity { entity: second },
        ],
    );
    for is_last_undo in [false, true] {
        walk_history(&mut engine, HistoryDirection::Undo);
        let restored_first = engine.world().entity_by_id(first_id).expect("restored");
        let restored_second = engine.world().entity_by_id(second_id).expect("restored");
        assert_eq!(read_probe(&engine, restored_first).target, restored_second);
        assert_eq!(read_probe(&engine, restored_second).target, restored_first);
        assert_eq!(
            read_probe(&engine, restored_first).neighbours[1],
            restored_second
        );
        if !is_last_undo {
            walk_history(&mut engine, HistoryDirection::Redo);
            assert_eq!(engine.world().entity_count(), 0);
        }
    }
}

/// An entity that names itself still does after the undo.
#[test]
fn an_entity_that_names_itself_survives_a_delete() {
    let mut engine = build_engine();
    let entity = spawn_probe(&mut engine, Entity::NULL);
    set_probe_target(&mut engine, entity, entity);
    let entity_id = engine.world().entity_id(entity).expect("a stable id");
    apply_step(&mut engine, vec![EditorCommand::DestroyEntity { entity }]);
    walk_history(&mut engine, HistoryDirection::Undo);
    let restored = engine.world().entity_by_id(entity_id).expect("restored");
    assert_eq!(read_probe(&engine, restored).target, restored);
}

/// A step recorded before the delete still writes the reference it recorded,
/// although the entity it names has a new handle.
#[test]
fn a_recorded_reference_follows_the_restored_entity() {
    let mut engine = build_engine();
    let target = spawn_probe(&mut engine, Entity::NULL);
    let referrer = spawn_probe(&mut engine, Entity::NULL);
    let target_id = engine.world().entity_id(target).expect("a stable id");
    apply_step(
        &mut engine,
        vec![EditorCommand::SetFieldEntity {
            entity: referrer,
            component: probe_component_name(),
            field: "target".to_string(),
            reference: Some(target),
        }],
    );
    apply_step(
        &mut engine,
        vec![EditorCommand::SetFieldEntity {
            entity: referrer,
            component: probe_component_name(),
            field: "target".to_string(),
            reference: None,
        }],
    );
    apply_step(
        &mut engine,
        vec![EditorCommand::DestroyEntity { entity: target }],
    );

    // The undo of the second step writes the reference back from a recorded
    // value, and the redo of the first one from the command itself.
    walk_history(&mut engine, HistoryDirection::Undo);
    let restored = engine.world().entity_by_id(target_id).expect("restored");
    walk_history(&mut engine, HistoryDirection::Undo);
    assert_eq!(read_probe(&engine, referrer).target, restored);
    walk_history(&mut engine, HistoryDirection::Undo);
    assert_eq!(read_probe(&engine, referrer).target, Entity::NULL);
    walk_history(&mut engine, HistoryDirection::Redo);
    assert_eq!(read_probe(&engine, referrer).target, restored);
}

/// Text and list fields come back with their contents, after the entity or
/// the component alone was removed.
#[test]
fn undoing_a_delete_restores_text_and_list_fields() {
    let mut engine = Engine::new();
    pill_engine::component_registry::register_all_components(engine.world_mut())
        .expect("registration succeeds");
    ensure_command_resources(engine.world_mut());
    let notebook = NotebookProbe {
        title: "field notes".to_owned(),
        pages: vec!["first".to_owned(), "second".to_owned()],
        marks: vec![1.0, 2.5],
    };
    let entity = engine
        .world_mut()
        .create_entity()
        .with(ReferenceProbe::default())
        .with(notebook.clone())
        .build()
        .expect("the entity builds");
    let entity_id = engine.world().entity_id(entity).expect("a stable id");
    let removals = [
        EditorCommand::RemoveComponent {
            entity,
            component: pill_engine::component::ComponentRegistry::registered_name::<NotebookProbe>(
            ),
        },
        EditorCommand::DestroyEntity { entity },
    ];
    for removal in removals {
        apply_step(&mut engine, vec![removal]);
        assert!(engine
            .world()
            .get_component::<NotebookProbe>(entity)
            .is_none());
        walk_history(&mut engine, HistoryDirection::Undo);
        let restored = engine
            .world()
            .entity_by_id(entity_id)
            .expect("the entity is alive");
        assert_eq!(
            engine.world().get_component::<NotebookProbe>(restored),
            Some(&notebook)
        );
    }
}

// =============================================================================
// Redoing a create
// =============================================================================

/// A redone create brings the same entity back, so the steps after it can be
/// redone and undone too.
#[test]
fn redoing_a_create_keeps_the_later_steps_working() {
    let mut engine = build_engine();
    apply_step(
        &mut engine,
        vec![EditorCommand::CreateEntity {
            placeholder: None,
            components: vec![ComponentSeed {
                type_name: probe_component_name(),
                fields: Vec::new(),
            }],
        }],
    );
    let created = engine.world().entity_rows()[0].entity;
    let created_id = engine.world().entity_id(created).expect("a stable id");
    apply_step(
        &mut engine,
        vec![EditorCommand::SetComponentField {
            entity: created,
            component: probe_component_name(),
            field: "strength".to_string(),
            value: FieldValue::F32(7.0),
        }],
    );

    for _ in 0..2 {
        walk_history(&mut engine, HistoryDirection::Undo);
        walk_history(&mut engine, HistoryDirection::Undo);
        assert_eq!(engine.world().entity_count(), 0);
        walk_history(&mut engine, HistoryDirection::Redo);
        let recreated = engine
            .world()
            .entity_by_id(created_id)
            .expect("the redo brings the same entity back");
        assert_eq!(read_probe(&engine, recreated).strength, 0.0);
        walk_history(&mut engine, HistoryDirection::Redo);
        assert_eq!(read_probe(&engine, recreated).strength, 7.0);
        assert_eq!(read_history_depths(&engine), (2, 0));
    }
}

/// Undos queued in one frame are read from the history before the first one
/// ran, so the later ones must follow the handle it assigned.
#[test]
fn undos_queued_together_follow_the_restored_entity() {
    let mut engine = build_engine();
    let entity = spawn_probe(&mut engine, Entity::NULL);
    let entity_id = engine.world().entity_id(entity).expect("a stable id");
    apply_step(
        &mut engine,
        vec![EditorCommand::SetComponentField {
            entity,
            component: probe_component_name(),
            field: "strength".to_string(),
            value: FieldValue::F32(7.0),
        }],
    );
    apply_step(&mut engine, vec![EditorCommand::DestroyEntity { entity }]);
    drain::step_history(&mut engine, HistoryDirection::Undo);
    drain::step_history(&mut engine, HistoryDirection::Undo);
    drain::apply_pending_batches(&mut engine, 0);
    let restored = engine.world().entity_by_id(entity_id).expect("restored");
    assert_eq!(read_probe(&engine, restored).strength, 1.0);
    assert_eq!(read_history_depths(&engine), (0, 2));
}
