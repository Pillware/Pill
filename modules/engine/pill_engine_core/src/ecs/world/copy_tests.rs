//! Tests for copying a world at Play, covering the entity storage and the
//! game-state resources.
//!
//! # Responsibilities
//!
//! - Show that each column of the copy follows the rule that fits it: a
//!   `Clone` type is cloned row by row, and a layout that holds no heap data
//!   and a foreign column the engine knows only from a descriptor are copied
//!   byte for byte. Changing the original afterwards must not reach the copy.
//! - Show that a type the copy cannot include refuses the whole copy and is
//!   named, with every such type listed.
//! - Show that entity handles, the allocator's counters and the stable ids are
//!   identical in the copy.
//! - Show the resource copy: a `Clone` resource and a foreign payload are
//!   copied independently, a `Keep` or `Rebuild` resource is left out, and an
//!   unmarked resource the engine cannot copy is refused by name.
//! - Show that a resource which is not `Clone` is copied as its saved bytes and
//!   read back through its deserializer, and that a copy a reload dropped
//!   leaves the live value in place.
//!
//! # Design
//!
//! The tests live beside the world instead of next to `Engine` because
//! `copy_entity_storage`, and the `EntityStorage` it returns, are visible only
//! inside this crate. A copy is a value the engine keeps for one play session,
//! and game code never builds one. Play and Stop themselves are covered from
//! the outside, through `Engine::enter_play` and `Engine::exit_play`.

// Standard library
use std::collections::HashMap;

// Current crate
use super::*;
use crate::component_registry::ComponentFieldDescriptor;
use crate::entity::EntityId;
use crate::resource::ErasedResource;
use crate::test_fixtures::Position;

// =============================================================================
// Fixtures
// =============================================================================

/// The layout recorded for [`Position`], which is two `f32` fields and no
/// container.
const POSITION_FIELDS: &[ComponentFieldDescriptor] = &[
    ComponentFieldDescriptor {
        name: "x",
        type_tag: "f32",
        offset: 0,
        size: 4,
        align: 4,
        element_count: 0,
        decorators: std::borrow::Cow::Borrowed(&[]),
    },
    ComponentFieldDescriptor {
        name: "y",
        type_tag: "f32",
        offset: 4,
        size: 4,
        align: 4,
        element_count: 0,
        decorators: std::borrow::Cow::Borrowed(&[]),
    },
];

/// A component that owns heap data and implements `Clone`, so a copy has to
/// clone its rows rather than copy their bytes.
#[derive(Debug, Clone, PartialEq)]
struct Inventory {
    /// The item ids the entity carries.
    item_ids: Vec<u32>,
}

impl Component for Inventory {}

/// A component that owns heap data and is not `Clone`, so no copy rule fits it.
///
/// The field exists to make the type own heap data; the tests never read it.
#[derive(Debug)]
#[allow(dead_code)]
struct Ledger {
    /// The ledger's entry ids.
    entry_ids: Vec<u32>,
}

impl Component for Ledger {}

/// A second component the copy cannot include, so the refusal has to name two
/// types.
#[derive(Debug)]
#[allow(dead_code)]
struct Journal {
    /// The journal's entry text.
    entry_text: String,
}

impl Component for Journal {}

/// A game-state resource the copy clones.
#[derive(Debug, Clone, PartialEq)]
struct SessionScore {
    /// The running total.
    points: u32,
}

impl crate::resource::Resource for SessionScore {
    // A hand-written resource has to answer the copy hook itself. The
    // `PillResource` derive writes this for the type it is applied to.
    fn clone_erased(
        erased_resource: &crate::resource::ErasedResource,
    ) -> Option<crate::resource::ErasedResource> {
        Some(crate::resource::ErasedResource::new(
            erased_resource.get::<Self>()?.clone(),
        ))
    }
}

/// An infrastructure resource, which a session leaves live, so Stop keeps
/// whatever the game did to it.
///
/// The field only gives the value some state; the tests never read it.
#[allow(dead_code)]
struct KeptRegistry {
    /// How many entries the registry holds.
    entry_count: u32,
}

impl crate::resource::Resource for KeptRegistry {
    fn play_state() -> crate::resource::PlayState {
        crate::resource::PlayState::Keep
    }
}

/// A manager that mirrors the world somewhere else, such as the physics world.
/// A session leaves it live and rebuilds it from the world after Stop.
#[allow(dead_code)]
struct RebuiltMirror {
    /// How many bodies the mirror holds.
    body_count: u32,
}

impl crate::resource::Resource for RebuiltMirror {
    fn play_state() -> crate::resource::PlayState {
        crate::resource::PlayState::Rebuild
    }
}

/// A resource that owns heap data, is not `Clone` and carries no play-state
/// marker.
struct UncopyableResource {
    /// Its own heap buffer, which a byte copy would duplicate.
    #[allow(dead_code)]
    buffer: Vec<u8>,
}

impl crate::resource::Resource for UncopyableResource {}

/// A resource that is not `Clone` but declares persistence, so the copy can
/// carry it as its persisted bytes.
#[derive(Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct PersistedLedger {
    /// The running total.
    points: u32,
    /// The entries the session started with.
    history: Vec<u32>,
}

impl crate::resource::Resource for PersistedLedger {}

/// Collects the rows a storage holds for one component and reads each one as
/// `T`.
fn rows_of<T: Component + Clone>(storage: &EntityStorage, component_id: ComponentId) -> Vec<T> {
    let mut rows = Vec::new();
    for archetype in storage.archetypes.values() {
        let Some(column) = archetype.component_storages.get(component_id) else {
            continue;
        };
        rows.extend(column.rows::<T>().iter().cloned());
    }
    rows
}

// =============================================================================
// The entity storage
// =============================================================================

/// A copy carries a `Clone` component, a layout with no heap data and a
/// descriptor row, and changing the original does not reach the copy.
#[test]
fn a_copy_duplicates_every_column_by_the_rule_that_fits_it() {
    let mut world = World::new();
    world.register_component::<Inventory>();
    world.record_component_clone::<Inventory>();
    world.register_component::<Position>();
    world.record_component_clone::<Position>();
    let position_id = ComponentId::of::<Position>();
    world.record_component_field_layout(position_id, POSITION_FIELDS);
    let descriptor_id = world
        .register_component_descriptor(
            0xD1,
            "Project.Foreign",
            8,
            4,
            41,
            Blittability::engine_verified(),
        )
        .expect("the descriptor registers");
    let inventory_id = ComponentId::of::<Inventory>();

    let entity = world
        .create_entity()
        .with(Inventory {
            item_ids: vec![1, 2, 3],
        })
        .with(Position { x: 1.5, y: -2.5 })
        .build()
        .expect("the entity builds");
    let mut descriptor_row = Vec::new();
    descriptor_row.extend_from_slice(&7u32.to_ne_bytes());
    descriptor_row.extend_from_slice(&9u32.to_ne_bytes());
    world
        .add_descriptor_component(entity, descriptor_id, &descriptor_row)
        .expect("the descriptor row is added");

    let copy = world.copy_entity_storage().unwrap_or_else(|refusal| {
        panic!(
            "every column follows a copy rule, but these could not: {:?}",
            refusal.type_names
        )
    });

    // The `Clone` column is cloned, so both sides own their own buffer.
    assert_eq!(
        rows_of::<Inventory>(&copy, inventory_id),
        vec![Inventory {
            item_ids: vec![1, 2, 3]
        }]
    );
    // A layout with no heap data and the descriptor column are copied byte for
    // byte, and both still read back as the values they held.
    assert_eq!(
        rows_of::<Position>(&copy, position_id),
        vec![Position { x: 1.5, y: -2.5 }]
    );
    let mut copied_descriptor_rows = Vec::new();
    for archetype in copy.archetypes.values() {
        let Some(column) = archetype.component_storages.get(descriptor_id) else {
            continue;
        };
        for index in 0..column.len() {
            copied_descriptor_rows.push(column.bytes(index).expect("the row exists").to_vec());
        }
    }
    assert_eq!(copied_descriptor_rows, vec![descriptor_row.clone()]);

    // The original is untouched, and changing it does not reach the copy.
    world
        .get_component_mut::<Inventory>(entity)
        .expect("the row exists")
        .item_ids
        .push(4);
    assert_eq!(
        rows_of::<Inventory>(&copy, inventory_id),
        vec![Inventory {
            item_ids: vec![1, 2, 3]
        }]
    );
    // Both values are dropped at the end of the test. If the copy had been a
    // byte copy of a type that owns heap data, the two drops would free the same
    // buffer twice.
}

/// Every type the copy cannot include is named, not just the first.
#[test]
fn uncopyable_components_are_all_named_in_one_refusal() {
    let mut world = World::new();
    world.register_component::<Ledger>();
    world.register_component::<Journal>();
    world
        .create_entity()
        .with(Ledger {
            entry_ids: vec![1, 2],
        })
        .with(Journal {
            entry_text: String::from("first"),
        })
        .build()
        .expect("the entity builds");

    let refusal = world
        .copy_entity_storage()
        .err()
        .expect("neither type can be copied");
    let mut refused_type_names = refusal.type_names;
    refused_type_names.sort();
    let mut expected = vec![
        crate::type_names::stable_type_name::<Ledger>().to_string(),
        crate::type_names::stable_type_name::<Journal>().to_string(),
    ];
    expected.sort();
    assert_eq!(refused_type_names, expected);
}

/// Handles, the allocator's counters and the stable ids are identical in the
/// copy, so the copy and the original describe the same entities.
#[test]
fn a_copy_keeps_the_handles_the_allocator_and_the_stable_ids() {
    let mut world = World::new();
    world.register_component::<Position>();
    world.record_component_clone::<Position>();
    let destroyed_entity = world
        .create_entity()
        .with(Position { x: 1.0, y: 1.0 })
        .build()
        .expect("the first entity builds");
    let surviving_entity = world
        .create_entity()
        .with(Position { x: 2.0, y: 2.0 })
        .build()
        .expect("the second entity builds");
    // A destroyed entity leaves a free id behind, and the copy has to carry
    // that too.
    assert!(
        world.destroy_entity(destroyed_entity),
        "the first entity dies"
    );
    let stable_ids_before: HashMap<Entity, EntityId> = world
        .storage
        .entity_ids
        .iter()
        .map(|(entity, stable_id)| (*entity, *stable_id))
        .collect();

    let copy = world
        .copy_entity_storage()
        .expect("the copy takes a clone type");

    let stable_ids_after: HashMap<Entity, EntityId> = copy
        .entity_ids
        .iter()
        .map(|(entity, stable_id)| (*entity, *stable_id))
        .collect();
    assert_eq!(stable_ids_after, stable_ids_before);
    assert!(stable_ids_after.contains_key(&surviving_entity));
    assert_eq!(
        copy.next_fresh_entity_id,
        world.storage.next_fresh_entity_id
    );
    assert_eq!(copy.free_entity_ids, world.storage.free_entity_ids);
    assert_eq!(
        copy.entity_locations.len(),
        world.storage.entity_locations.len(),
        "the copy locates every entity the original does"
    );
    assert!(
        copy.entity_locations.contains_key(&surviving_entity),
        "the surviving entity keeps its row in the copy"
    );
    assert_eq!(
        copy.archetype_generation,
        world.storage.archetype_generation
    );
}

// =============================================================================
// The game-state resources
// =============================================================================

/// A `Clone` resource and a foreign payload are copied, and changing the live
/// value leaves the copy alone.
#[test]
fn the_resource_copy_clones_a_cloneable_resource_and_copies_a_foreign_payload() {
    let mut world = World::new();
    world.insert_resource(SessionScore { points: 3 });
    let foreign_id = world
        .register_foreign_resource(
            "project::SharedSettings",
            "Project.SharedSettings",
            8,
            4,
            91,
        )
        .expect("the foreign resource registers");
    let mut foreign_payload_bytes = Vec::new();
    foreign_payload_bytes.extend_from_slice(&11u32.to_ne_bytes());
    foreign_payload_bytes.extend_from_slice(&13u32.to_ne_bytes());
    world
        .insert_foreign_resource_bytes(foreign_id, &foreign_payload_bytes)
        .expect("the payload is stored");

    let copy = world
        .copy_game_state_resources()
        .expect("both values can be copied");

    // The copy holds both values, and the score in it is the cloned one.
    let score_id = crate::resource::ResourceId::of::<SessionScore>();
    let copied_score = copy
        .values
        .get(&score_id)
        .and_then(|erased_score| erased_score.get::<SessionScore>())
        .expect("the score is copied");
    assert_eq!(copied_score.points, 3);
    assert_eq!(
        copy.values
            .get(&foreign_id)
            .map(|erased_payload| erased_payload.bytes().to_vec()),
        Some(foreign_payload_bytes.clone())
    );

    // A change the game makes during the session stays in the live world only.
    world
        .get_resource_mut::<SessionScore>()
        .expect("the score is live")
        .points = 99;
    assert_eq!(
        copy.values
            .get(&score_id)
            .and_then(|erased_score| erased_score.get::<SessionScore>())
            .expect("the score is copied")
            .points,
        3
    );
}

/// A `Keep` and a `Rebuild` resource are left out of the copy, so Stop never
/// puts the edit-world value back over the game's changes.
#[test]
fn kept_and_rebuilt_resources_are_left_out_of_the_copy() {
    let mut world = World::new();
    world.insert_resource(KeptRegistry { entry_count: 5 });
    world.insert_resource(RebuiltMirror { body_count: 7 });

    let copy = world
        .copy_game_state_resources()
        .expect("nothing has to be copied");

    assert!(copy.values.is_empty());
}

/// A resource that is not `Clone`, is not foreign and carries no play-state
/// marker refuses the copy, and the refusal names its type.
#[test]
fn an_unmarked_uncopyable_resource_is_refused_by_name() {
    let mut world = World::new();
    world.insert_resource(UncopyableResource {
        buffer: vec![1, 2, 3],
    });

    let refusal = world
        .copy_game_state_resources()
        .err()
        .expect("the resource cannot be copied");

    assert_eq!(refusal.type_names.len(), 1);
    assert!(
        refusal.type_names[0].ends_with("UncopyableResource"),
        "the refusal names the type: {:?}",
        refusal.type_names
    );
}

/// A reload that drops a `Restore` resource also releases the copy held for
/// Play. Stop then keeps the live value instead of removing it.
#[test]
fn a_reload_that_drops_a_copy_leaves_the_live_value_alone() {
    let mut world = World::new();
    world.insert_resource(SessionScore { points: 3 });
    let copy = world
        .copy_game_state_resources()
        .expect("the score can be copied");
    world.hold_resource_copy(copy);

    // The reload retires the type, so the live value and its copy are released
    // here, while the image that owns them is still mapped.
    let dropped_resource_count =
        world.drop_resources(&[crate::resource::ResourceId::of::<SessionScore>()]);
    assert_eq!(
        dropped_resource_count, 2,
        "the live value and its held copy are both released"
    );

    // The game stores a value of the type again during the session. Stop has no
    // copy for it, and this type lost its copy to a reload, so the value stays
    // instead of being removed as a play-only insertion.
    world.insert_resource(SessionScore { points: 42 });
    assert!(world.restore_held_resources());

    assert_eq!(
        world
            .get_resource::<SessionScore>()
            .map(|score| score.points),
        Some(42),
        "Stop keeps the value the game holds when the copy is gone"
    );
}

/// A persistable resource that is not `Clone` is copied as its own bytes and
/// comes back through the type's deserializer at Stop.
#[test]
fn a_persistable_resource_is_copied_as_its_bytes() {
    let mut world = World::new();
    world.register_persistable_resource::<PersistedLedger>();
    world.insert_resource(PersistedLedger {
        points: 3,
        history: vec![1, 2],
    });

    let copy = world
        .copy_game_state_resources()
        .expect("a persistable resource can be copied");

    assert!(
        copy.values.is_empty(),
        "the value is copied as bytes, not as an erased value"
    );
    assert!(
        copy.persisted_values
            .contains_key(&crate::resource::ResourceId::of::<PersistedLedger>()),
        "the copy holds the resource's persisted bytes"
    );

    // The game changes it during the session. Stop reads the copied bytes back
    // through the type's deserializer, the same path a snapshot load uses.
    world
        .get_resource_mut::<PersistedLedger>()
        .expect("the value is live")
        .points = 99;
    world.hold_resource_copy(copy);
    assert!(world.restore_held_resources(), "a copy was held");

    assert_eq!(
        world.get_resource::<PersistedLedger>(),
        Some(&PersistedLedger {
            points: 3,
            history: vec![1, 2],
        }),
        "Stop restores the edit-world value"
    );
}

/// Putting a copy back replaces the live value, which is what Stop does.
#[test]
fn putting_a_resource_copy_back_replaces_the_live_value() {
    let mut world = World::new();
    world.insert_resource(SessionScore { points: 3 });
    let copy = world
        .copy_game_state_resources()
        .expect("the score can be copied");
    world
        .get_resource_mut::<SessionScore>()
        .expect("the score is live")
        .points = 99;

    let score_id = crate::resource::ResourceId::of::<SessionScore>();
    let restored: ErasedResource = copy
        .values
        .get(&score_id)
        .map(|erased_score| {
            erased_score
                .get::<SessionScore>()
                .expect("the copy is a score")
        })
        .map(|copied_score| ErasedResource::new(copied_score.clone()))
        .expect("the score is in the copy");
    world.put_back_resource(score_id, restored);

    assert_eq!(
        world
            .get_resource::<SessionScore>()
            .expect("the score is live")
            .points,
        3
    );
}
