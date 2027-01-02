//! Tests for what a copy carries and what a paste makes of it.
//!
//! # Responsibilities
//!
//! - Copy live entities, components and fields, apply the paste as a recorded
//!   step, and compare the pasted values with the copied ones.
//! - Check that references between copied entities follow the copies, also
//!   after an undo and a redo.
//! - Check that everything a payload cannot carry or a paste cannot write is
//!   named.

// External crates
use pill_engine::component::ComponentRegistry;
use pill_engine::component_registry::register_all_components;
use pill_engine::{component, AssetGuid, DynamicBuffer, Handle, PillMirror};
use pill_ui_theme::ThemeOverrides;

// Current crate
use super::*;
use crate::commands::{ensure_command_resources, PendingEditorCommands};
use crate::drain::{self, HistoryDirection};
use crate::editor_state::RegisteredComponent;

// =============================================================================
// Fixtures
// =============================================================================

/// An enum field's type.
#[repr(u8)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PillMirror)]
enum ProbeKind {
    #[default]
    Plain,
    Fancy,
}

/// An entity reference inside a struct, the way a list holds one.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, PillMirror)]
struct Friendship {
    /// The entity.
    friend: Entity,
    /// A plain field beside it.
    closeness: f32,
}

impl Friendship {
    /// A friendship with `friend`.
    fn build(friend: Entity) -> Self {
        Self {
            friend,
            closeness: 0.5,
        }
    }
}

impl Default for Friendship {
    fn default() -> Self {
        Self::build(Entity::NULL)
    }
}

/// A component with a field of every kind a scene file holds.
#[component]
#[derive(Debug, Clone, PartialEq)]
struct CopyProbe {
    /// A scalar.
    strength: f32,
    /// An enum.
    kind: ProbeKind,
    /// An array.
    offsets: [f32; 2],
    /// A text.
    title: String,
    /// A list of texts.
    pages: Vec<String>,
    /// A buffer of numbers.
    samples: DynamicBuffer<u32>,
    /// An entity reference.
    target: Entity,
    /// A list of structs with an entity reference.
    friends: Vec<Friendship>,
    /// An asset reference.
    theme: Handle<ThemeOverrides>,
}

impl CopyProbe {
    /// A probe whose fields all differ from their defaults, naming `target`
    /// and `theme`.
    fn build(target: Entity, theme: Handle<ThemeOverrides>) -> Self {
        Self {
            strength: 1.5,
            kind: ProbeKind::Fancy,
            offsets: [0.1, -2.0],
            title: "a \"quoted\" title".to_owned(),
            pages: vec!["one".to_owned(), String::new()],
            samples: DynamicBuffer::from_slice(&[4, 5]),
            target,
            friends: vec![Friendship::default(), Friendship::build(target)],
            theme,
        }
    }

    /// A probe with nothing set.
    fn build_empty() -> Self {
        Self {
            strength: 0.0,
            kind: ProbeKind::Plain,
            offsets: [0.0; 2],
            title: String::new(),
            pages: Vec::new(),
            samples: DynamicBuffer::new(),
            target: Entity::NULL,
            friends: Vec::new(),
            theme: Handle::INVALID,
        }
    }
}

/// The name the world registered the probe under.
fn probe_component_name() -> String {
    ComponentRegistry::registered_name::<CopyProbe>()
}

/// An engine that knows the probe, takes editor commands and holds one asset
/// with a guid.
fn build_engine() -> (Engine, Handle<ThemeOverrides>) {
    let mut engine = Engine::new();
    let world = engine.world_mut();
    register_all_components(world).expect("registration succeeds");
    pill_ui_theme::register(world);
    ensure_command_resources(world);
    let theme = world
        .get_resource_mut::<AssetManager>()
        .expect("the engine owns an asset store")
        .add_named_with_guid(
            "copied.theme",
            AssetGuid::random().expect("a fresh guid"),
            ThemeOverrides::default(),
        )
        .expect("the name is free");
    (engine, theme)
}

/// Creates an entity that carries `probe`.
fn spawn_probe(engine: &mut Engine, probe: &CopyProbe) -> Entity {
    engine
        .world_mut()
        .create_entity()
        .with(probe.clone())
        .build()
        .expect("the probe entity builds")
}

/// The probe of a live entity.
fn read_probe(engine: &Engine, entity: Entity) -> &CopyProbe {
    engine
        .world()
        .get_component::<CopyProbe>(entity)
        .expect("the entity carries the probe")
}

/// A selection holding `entities`.
fn build_selection(entities: &[Entity]) -> EditorSelection {
    let mut selection = EditorSelection::default();
    if let Some((first_entity, other_entities)) = entities.split_first() {
        selection.select_only(*first_entity);
        for entity in other_entities {
            selection.add_entity(*entity);
        }
    }
    selection
}

/// A snapshot whose registry offers `component_type_names`.
fn build_snapshot(component_type_names: &[String]) -> EditorSnapshot {
    EditorSnapshot {
        components: component_type_names
            .iter()
            .map(|type_name| RegisteredComponent {
                type_name: type_name.clone(),
                addable: true,
            })
            .collect(),
        ..EditorSnapshot::default()
    }
}

/// Plans the paste of `document_text` onto `selected_entities`.
fn plan_paste(
    engine: &mut Engine,
    document_text: &str,
    selected_entities: &[Entity],
) -> Result<PastePlan, String> {
    let clipboard_payload = decode(document_text).expect("a well-formed payload");
    build_paste_plan(
        engine,
        &clipboard_payload,
        &build_selection(selected_entities),
        &build_snapshot(&[probe_component_name()]),
    )
}

/// Applies a paste as one recorded step and returns the entities it created,
/// in the order the world lists them.
fn apply_paste(engine: &mut Engine, plan: PastePlan) -> Vec<Entity> {
    let entities_before = list_entities(engine);
    engine
        .world_mut()
        .get_resource_mut::<PendingEditorCommands>()
        .expect("the command queue exists")
        .push_recorded(plan.commands, plan.label, None);
    drain::apply_pending_batches(engine, 0);
    list_entities(engine)
        .into_iter()
        .filter(|entity| !entities_before.contains(entity))
        .collect()
}

/// Every live entity.
fn list_entities(engine: &Engine) -> Vec<Entity> {
    engine
        .world()
        .entity_rows()
        .iter()
        .map(|entity_row| entity_row.entity)
        .collect()
}

/// Moves the history one step and applies what that queued.
fn walk_history(engine: &mut Engine, direction: HistoryDirection) {
    drain::step_history(engine, direction);
    drain::apply_pending_batches(engine, 0);
}

// =============================================================================
// What a copy carries
// =============================================================================

/// Every field comes back on a new entity. A reference to an entity outside
/// the copy keeps its target.
#[test]
fn a_pasted_entity_has_every_field_of_the_copied_one() {
    let (mut engine, theme) = build_engine();
    let outsider = spawn_probe(&mut engine, &CopyProbe::build_empty());
    let probe = CopyProbe::build(outsider, theme);
    let entity = spawn_probe(&mut engine, &probe);

    let encoded_payload = encode_entities(engine.world(), &[entity]).expect("the entity encodes");
    assert_eq!(encoded_payload.uncarried_identifiers, Vec::<String>::new());
    let plan = plan_paste(&mut engine, &encoded_payload.document_text, &[]).expect("it plans");
    assert_eq!(plan.label, "paste entity");
    assert!(plan.skipped_component_and_field_identifiers.is_empty());
    let pasted_entities = apply_paste(&mut engine, plan);
    assert_eq!(pasted_entities.len(), 1);
    assert_eq!(read_probe(&engine, pasted_entities[0]), &probe);
    assert_ne!(
        engine.world().entity_id(pasted_entities[0]),
        engine.world().entity_id(entity)
    );
}

/// Every field comes back when the component is written over one the entity
/// already carries, and one undo takes all of them back.
#[test]
fn a_component_paste_writes_every_field_over_a_carried_component() {
    let (mut engine, theme) = build_engine();
    let outsider = spawn_probe(&mut engine, &CopyProbe::build_empty());
    let probe = CopyProbe::build(outsider, theme);
    let source = spawn_probe(&mut engine, &probe);
    let receiver = spawn_probe(&mut engine, &CopyProbe::build_empty());

    let encoded_payload = encode_component(engine.world(), source, &probe_component_name())
        .expect("the component encodes");
    let plan =
        plan_paste(&mut engine, &encoded_payload.document_text, &[receiver]).expect("it plans");
    assert!(plan
        .commands
        .iter()
        .all(|command| matches!(command, EditorCommand::SetComponentField { .. })));
    assert!(apply_paste(&mut engine, plan).is_empty());
    assert_eq!(read_probe(&engine, receiver), &probe);

    walk_history(&mut engine, HistoryDirection::Undo);
    assert_eq!(read_probe(&engine, receiver), &CopyProbe::build_empty());
}

/// A component paste onto an entity without the component adds it first, in
/// the same step.
#[test]
fn a_component_paste_adds_a_missing_component() {
    let (mut engine, theme) = build_engine();
    let probe = CopyProbe::build(Entity::NULL, theme);
    let source = spawn_probe(&mut engine, &probe);
    let receiver = engine.world_mut().create_entity().build().expect("builds");
    let encoded_payload = encode_component(engine.world(), source, &probe_component_name())
        .expect("the component encodes");
    let plan =
        plan_paste(&mut engine, &encoded_payload.document_text, &[receiver]).expect("it plans");
    assert!(matches!(
        plan.commands[0],
        EditorCommand::AddComponent { entity, .. } if entity == receiver
    ));
    apply_paste(&mut engine, plan);
    assert_eq!(read_probe(&engine, receiver), &probe);
}

/// Each single field travels on its own and writes only itself.
#[test]
fn a_field_paste_writes_one_field_of_any_kind() {
    let (mut engine, theme) = build_engine();
    let target = spawn_probe(&mut engine, &CopyProbe::build_empty());
    let source = spawn_probe(&mut engine, &CopyProbe::build(target, theme));
    let receiver = spawn_probe(&mut engine, &CopyProbe::build_empty());
    let component_name = probe_component_name();
    for field_name in ["title", "pages", "target", "theme", "kind", "offsets"] {
        let encoded_payload = encode_field(engine.world(), source, &component_name, field_name)
            .expect("the field encodes");
        let plan =
            plan_paste(&mut engine, &encoded_payload.document_text, &[receiver]).expect("it plans");
        assert_eq!(plan.commands.len(), 1);
        apply_paste(&mut engine, plan);
        let read_field = |entity| {
            engine
                .world()
                .read_component_field_in_full(entity, &component_name, field_name)
        };
        assert_eq!(read_field(receiver), read_field(source), "{field_name}");
    }
    assert_eq!(read_probe(&engine, receiver).strength, 0.0);
}

// =============================================================================
// Entities copied together
// =============================================================================

/// References between copied entities point at the copies, in fields and in
/// lists, whichever of the two is created first. An undo and a redo keep that.
#[test]
fn entities_copied_together_name_their_own_copies() {
    let (mut engine, theme) = build_engine();
    let first = spawn_probe(&mut engine, &CopyProbe::build_empty());
    let second = spawn_probe(&mut engine, &CopyProbe::build(first, theme));
    let mut first_probe = CopyProbe::build(second, theme);
    first_probe.friends.push(Friendship::build(first));
    *engine
        .world_mut()
        .get_component_mut::<CopyProbe>(first)
        .expect("the entity carries the probe") = first_probe.clone();

    let encoded_payload =
        encode_entities(engine.world(), &[first, second]).expect("the entities encode");
    let plan = plan_paste(&mut engine, &encoded_payload.document_text, &[]).expect("it plans");
    assert_eq!(plan.label, "paste 2 entities");
    apply_paste(&mut engine, plan);

    for _ in 0..2 {
        let pasted_entities: Vec<Entity> = list_entities(&engine)
            .into_iter()
            .filter(|entity| ![first, second].contains(entity))
            .collect();
        let [one_copy, other_copy] = pasted_entities[..] else {
            panic!("two entities are pasted, got {pasted_entities:?}");
        };
        // The copy of `first` is the one with the longer list.
        let (first_copy, second_copy) = if read_probe(&engine, one_copy).friends.len() == 3 {
            (one_copy, other_copy)
        } else {
            (other_copy, one_copy)
        };
        let first_copy_probe = read_probe(&engine, first_copy);
        assert_eq!(first_copy_probe.target, second_copy);
        assert_eq!(
            first_copy_probe.friends,
            [Entity::NULL, second_copy, first_copy].map(Friendship::build)
        );
        let second_copy_probe = read_probe(&engine, second_copy);
        assert_eq!(second_copy_probe.target, first_copy);
        assert_eq!(
            second_copy_probe.friends,
            [Entity::NULL, first_copy].map(Friendship::build)
        );
        // The originals still name each other.
        assert_eq!(read_probe(&engine, first), &first_probe);

        walk_history(&mut engine, HistoryDirection::Undo);
        assert_eq!(engine.world().entity_count(), 2);
        walk_history(&mut engine, HistoryDirection::Redo);
    }
}

// =============================================================================
// What is left out
// =============================================================================

/// A value with no saved form is left out of the payload and named. The paste
/// then does not touch the field.
#[test]
fn a_field_that_cannot_be_copied_is_named() {
    let (mut engine, _theme) = build_engine();
    let nameless_theme = engine
        .world_mut()
        .get_resource_mut::<AssetManager>()
        .expect("the engine owns an asset store")
        .add(ThemeOverrides::default());
    let probe = CopyProbe::build(Entity::NULL, nameless_theme);
    let source = spawn_probe(&mut engine, &probe);
    let encoded_payload = encode_entities(engine.world(), &[source]).expect("the entity encodes");
    assert_eq!(
        encoded_payload.uncarried_identifiers,
        [format!("{}.theme", probe_component_name())]
    );
    let plan = plan_paste(&mut engine, &encoded_payload.document_text, &[]).expect("it plans");
    let pasted_entities = apply_paste(&mut engine, plan);
    let pasted_probe = read_probe(&engine, pasted_entities[0]);
    assert_eq!(pasted_probe.title, probe.title);
    assert_eq!(pasted_probe.theme, Handle::INVALID);
}

/// A paste names the components, fields and references this build cannot take,
/// and still pastes the rest.
#[test]
fn a_paste_names_what_it_skipped() {
    let (mut engine, _theme) = build_engine();
    let component_name = probe_component_name();
    let unknown_id = "000000000000000000000000000000ff";
    let document_text = json!({
        "pill": PAYLOAD_DOCUMENT_VERSION,
        "kind": "entity",
        "entities": [{
            "components": [
                { "type": "Gone", "fields": {} },
                { "type": component_name, "fields": {
                    "strength": 3.0,
                    "title": 7,
                    "offsets": [1.0, 2.0, 3.0],
                    "lost": true,
                    "target": unknown_id,
                    "theme": { "guid": unknown_id },
                }},
            ],
        }],
    })
    .to_string();
    let plan = plan_paste(&mut engine, &document_text, &[]).expect("it plans");
    let mut skipped_identifiers = plan.skipped_component_and_field_identifiers.clone();
    skipped_identifiers.sort();
    let mut expected_identifiers = vec!["Gone".to_owned()];
    expected_identifiers.extend(
        ["lost", "offsets", "target", "theme", "title"]
            .map(|field_name| format!("{component_name}.{field_name}")),
    );
    expected_identifiers.sort();
    assert_eq!(skipped_identifiers, expected_identifiers);
    let pasted_entities = apply_paste(&mut engine, plan);
    assert_eq!(read_probe(&engine, pasted_entities[0]).strength, 3.0);
}

/// Text that is not JSON, another version, an unknown kind and a component
/// whose fields are not an object are each refused.
#[test]
fn a_malformed_payload_is_refused() {
    assert!(decode("not json").is_err());
    let error = decode(r#"{"pill": 1, "kind": "entity", "components": []}"#).unwrap_err();
    assert!(error.contains("version 1 is not 2"), "{error}");
    assert!(decode(r#"{"pill": 2, "kind": "mystery"}"#).is_err());
    assert!(decode(
        r#"{"pill": 2, "kind": "component", "component": {"type": "A", "fields": []}}"#
    )
    .is_err());
}

/// A component or a field needs a selected entity, and an asset paste only
/// moves the selection.
#[test]
fn a_paste_without_a_selected_entity_is_refused() {
    let (mut engine, theme) = build_engine();
    let source = spawn_probe(&mut engine, &CopyProbe::build(Entity::NULL, theme));
    let component_name = probe_component_name();
    for encoded_payload in [
        encode_component(engine.world(), source, &component_name).expect("encodes"),
        encode_field(engine.world(), source, &component_name, "title").expect("encodes"),
    ] {
        let error = plan_paste(&mut engine, &encoded_payload.document_text, &[])
            .expect_err("nothing is selected");
        assert!(error.contains("selected entity"), "{error}");
    }
    let asset_plan =
        plan_paste(&mut engine, &encode_asset("models/fox.gltf"), &[]).expect("it plans");
    assert!(asset_plan.commands.is_empty());
    assert!(
        asset_plan.note.contains("models/fox.gltf"),
        "{}",
        asset_plan.note
    );
}

/// A cut deletes every entity it copies, as one step that clears the selection
/// first.
#[test]
fn a_cut_deletes_every_selected_entity() {
    let (mut engine, _theme) = build_engine();
    let entities = [
        spawn_probe(&mut engine, &CopyProbe::build_empty()),
        spawn_probe(&mut engine, &CopyProbe::build_empty()),
    ];
    let (commands, label) = build_cut_commands(&build_selection(&entities)).expect("a step");
    assert_eq!(label, "delete 2 entities");
    assert!(matches!(commands[0], EditorCommand::SetSelection { .. }));
    assert_eq!(
        commands[1..],
        entities.map(|entity| EditorCommand::DestroyEntity { entity })
    );
    assert!(build_cut_commands(&EditorSelection::default()).is_none());
}
