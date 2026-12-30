//! A component's text and list fields survive a scene file.
//!
//! # Responsibilities
//!
//! - Save a component that holds a text, a list of texts, a list of numbers, a
//!   dynamic buffer, a list of asset references and a list of structs that
//!   name entities, load the file into a fresh engine, and find every value
//!   again. Empty lists come back empty.
//! - Prove that saving an unchanged world twice gives the same bytes.
//! - Prove that a component built from field values keeps its other defaults,
//!   and that one owning data no field value describes is refused by name.
//! - Prove that a write replaces a live list and leaves it alone when the new
//!   value is refused.
//!
//! # Design
//!
//! The components are declared with `#[component]` and registered the way a
//! module registers them, because the derive is what records how a list is
//! reached.

// Standard library
use std::path::{Path, PathBuf};

// External crates
use pill_engine::asset_store::mount_directory;
use pill_engine::component_registry::register_all_components;
use pill_engine::{
    component, render_standalone, save_scene, AssetGuid, AssetManager, ComponentFieldError,
    DynamicBuffer, Engine, Entity, EntityId, FieldValue, Handle, ImportRegistry, PillMirror, Scene,
    SceneDocument,
};

// =============================================================================
// Test Types
// =============================================================================

/// How a traveller waits at a stop.
#[repr(u8)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PillMirror)]
enum StopKind {
    #[default]
    Rest,
    Trade,
}

/// One stop of a route, a struct inside a list.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, PillMirror)]
struct RouteStop {
    /// Where the stop is.
    position: [f32; 2],
    /// The entity that waits there.
    host: Entity,
    /// What the stop is for.
    kind: StopKind,
}

impl Default for RouteStop {
    fn default() -> Self {
        Self {
            position: [0.0; 2],
            host: Entity::NULL,
            kind: StopKind::Rest,
        }
    }
}

/// A component with one field of every text and list kind.
#[component]
#[derive(Debug, Clone, PartialEq)]
pub struct Traveller {
    /// A text.
    label: String,
    /// A list of texts.
    nicknames: Vec<String>,
    /// A list of numbers.
    weights: Vec<f32>,
    /// A buffer the engine owns.
    samples: DynamicBuffer<u32>,
    /// A list of asset references.
    props: Vec<Handle<Scene>>,
    /// A list of structs, each with an entity reference and an enum.
    route: Vec<RouteStop>,
    /// A fixed array of entity references.
    companions: [Entity; 2],
}

/// A component whose default is neither zeros nor empty.
#[component]
#[derive(Debug, Clone, PartialEq)]
pub struct Backpack {
    /// A plain field with a default of its own.
    capacity: f32,
    /// A list with a default of its own.
    contents: Vec<String>,
}

impl Default for Backpack {
    fn default() -> Self {
        Self {
            capacity: 2.5,
            contents: vec!["rope".to_owned()],
        }
    }
}

/// A struct that owns text.
#[derive(Debug, Clone, Default)]
pub struct Inscription {
    /// The text.
    #[allow(dead_code)]
    words: String,
}

/// A component that owns data through a nested struct.
#[component]
pub struct Statue {
    /// The struct.
    inscription: Inscription,
}

/// The scratch asset directory of one test.
struct ScratchDirectory {
    root_path: PathBuf,
}

impl Drop for ScratchDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root_path);
    }
}

// =============================================================================
// Test Helpers
// =============================================================================

/// An engine with this file's components and the scene asset type.
fn build_engine() -> Engine {
    let mut engine = Engine::new();
    register_all_components(engine.world_mut()).expect("registration succeeds");
    engine.world_mut().register_standalone_asset::<Scene>();
    engine
}

/// The scene file `engine`'s world saves to. Panics when a field is left out.
fn render_world(engine: &Engine, scene_guid: AssetGuid) -> Vec<u8> {
    let world = engine.world();
    let registry = world.get_resource::<ImportRegistry>().unwrap();
    let assets = world.get_resource::<AssetManager>().unwrap();
    let (document, save_report) = save_scene(world, assets, registry, None);
    assert!(
        save_report.skipped_fields.is_empty() && save_report.skipped_components.is_empty(),
        "{save_report:?}"
    );
    render_standalone::<Scene>(scene_guid, &document).expect("the scene renders")
}

/// The registered name of [`Traveller`].
const TRAVELLER_NAME: &str = "scene_container_fields::Traveller";

// =============================================================================
// Tests
// =============================================================================

/// Every value of every text and list field comes back from the file.
#[test]
fn text_and_list_fields_survive_a_scene_file() {
    // Step 1: a scratch asset directory with one asset to reference.
    let scratch_directory = ScratchDirectory {
        root_path: std::env::temp_dir().join(format!("pill-scene-lists-{}", std::process::id())),
    };
    let _ = std::fs::remove_dir_all(&scratch_directory.root_path);
    std::fs::create_dir_all(&scratch_directory.root_path).unwrap();
    mount_directory(&scratch_directory.root_path);
    let prop_guid = AssetGuid::random().unwrap();
    std::fs::write(
        scratch_directory.root_path.join("prop.scene"),
        render_standalone::<Scene>(prop_guid, &SceneDocument::default()).unwrap(),
    )
    .unwrap();

    // Step 2: a world with a full traveller and one whose lists are empty.
    let mut engine = build_engine();
    let world = engine.world_mut();
    let prop = world
        .get_resource_mut::<AssetManager>()
        .unwrap()
        .import_standalone_asset::<Scene>(Path::new("prop.scene"))
        .expect("the prop loads")
        .handle;
    let host_id = EntityId::from_name("host");
    let host = world.create_entity().with_id(host_id).build().unwrap();
    let full_traveller = Traveller {
        label: "Zażółć: \"quoted\"\nsecond line".to_owned(),
        nicknames: vec!["one".to_owned(), String::new(), "three".to_owned()],
        weights: vec![1.5, -2.0],
        samples: DynamicBuffer::from_slice(&[7, 8, 9]),
        props: vec![prop, Handle::INVALID],
        route: vec![
            RouteStop {
                position: [3.0, 4.0],
                host,
                kind: StopKind::Trade,
            },
            RouteStop::default(),
        ],
        companions: [host, Entity::NULL],
    };
    let empty_traveller = Traveller {
        label: String::new(),
        nicknames: Vec::new(),
        weights: Vec::new(),
        samples: DynamicBuffer::new(),
        props: Vec::new(),
        route: Vec::new(),
        companions: [Entity::NULL; 2],
    };
    let (full_id, empty_id) = (EntityId::from_name("full"), EntityId::from_name("empty"));
    for (id, traveller) in [(full_id, &full_traveller), (empty_id, &empty_traveller)] {
        world
            .create_entity()
            .with_id(id)
            .with(traveller.clone())
            .build()
            .unwrap();
    }

    // Step 3: two saves of the unchanged world are the same file.
    let scene_guid = AssetGuid::random().unwrap();
    let scene_file_bytes = render_world(&engine, scene_guid);
    assert_eq!(scene_file_bytes, render_world(&engine, scene_guid));
    std::fs::write(
        scratch_directory.root_path.join("main.scene"),
        &scene_file_bytes,
    )
    .unwrap();

    // Step 4: when the entity they name is missing, the references inside a
    // list of structs and a fixed array are reported by the field holding them.
    let scene_text = String::from_utf8(scene_file_bytes.clone()).unwrap();
    let missing_id = EntityId::from_name("missing").to_string();
    let host_definition = format!(" id: {host_id}");
    assert_eq!(scene_text.matches(&host_definition).count(), 1);
    std::fs::write(
        scratch_directory.root_path.join("broken.scene"),
        scene_text.replace(&host_definition, &format!(" id: {missing_id}")),
    )
    .unwrap();
    let broken_report = build_engine().load_scene_file("broken.scene").unwrap();
    let broken_fields: Vec<(EntityId, &str, EntityId)> = broken_report
        .unresolved_references
        .iter()
        .map(|reference| {
            (
                reference.entity_id,
                reference.field.as_str(),
                reference.referenced_id,
            )
        })
        .collect();
    assert_eq!(
        broken_fields,
        [
            (full_id, "companions", host_id),
            (full_id, "route", host_id)
        ]
    );

    // Step 5: a fresh engine reads the file back.
    let mut loaded_engine = build_engine();
    let load_report = loaded_engine.load_scene_file("main.scene").unwrap();
    assert!(load_report.skipped_fields.is_empty(), "{load_report:?}");
    assert!(load_report.failed_components.is_empty(), "{load_report:?}");
    assert_eq!(load_report.unresolved_references, []);

    let world = loaded_engine.world();
    let loaded_host = world.entity_by_id(host_id).unwrap();
    let assets = world.get_resource::<AssetManager>().unwrap();
    let traveller = world
        .get_component::<Traveller>(world.entity_by_id(full_id).unwrap())
        .unwrap();
    assert_eq!(traveller.label, full_traveller.label);
    assert_eq!(traveller.nicknames, full_traveller.nicknames);
    assert_eq!(traveller.weights, full_traveller.weights);
    assert_eq!(traveller.samples, full_traveller.samples);
    assert_eq!(traveller.props.len(), 2);
    assert_eq!(assets.guid_of(traveller.props[0]), Some(prop_guid));
    assert_eq!(traveller.props[1], Handle::INVALID);
    assert_eq!(traveller.route[0].position, [3.0, 4.0]);
    assert_eq!(traveller.route[0].host, loaded_host);
    assert_eq!(traveller.route[0].kind, StopKind::Trade);
    assert_eq!(traveller.route[1], RouteStop::default());
    assert_eq!(traveller.companions, [loaded_host, Entity::NULL]);
    assert_eq!(
        world.get_component::<Traveller>(world.entity_by_id(empty_id).unwrap()),
        Some(&empty_traveller)
    );
}

/// A write replaces the live list, and a refused one changes nothing.
#[test]
fn a_list_write_replaces_the_list_or_leaves_it_alone() {
    let mut engine = build_engine();
    let world = engine.world_mut();
    let entity = world
        .create_entity()
        .with(Traveller {
            label: "before".to_owned(),
            nicknames: vec!["a".to_owned(), "b".to_owned()],
            weights: vec![1.0],
            samples: DynamicBuffer::new(),
            props: Vec::new(),
            route: Vec::new(),
            companions: [Entity::NULL; 2],
        })
        .build()
        .unwrap();

    let new_nicknames = FieldValue::Elements(vec![FieldValue::Text("c".to_owned())]);
    world
        .write_component_field(entity, TRAVELLER_NAME, "nicknames", new_nicknames.clone())
        .expect("a list of texts is written");
    world
        .write_component_field(
            entity,
            TRAVELLER_NAME,
            "label",
            FieldValue::Text("after".to_owned()),
        )
        .expect("a text is written");
    assert_eq!(
        world.read_component_field_in_full(entity, TRAVELLER_NAME, "nicknames"),
        Ok(new_nicknames)
    );

    // The second element does not fit, so the first is not written either.
    let mixed_weights = FieldValue::Elements(vec![FieldValue::F32(9.0), FieldValue::U8(1)]);
    assert!(world
        .write_component_field(entity, TRAVELLER_NAME, "weights", mixed_weights)
        .is_err());
    // A count without elements is not a list to write.
    let counted_weights = world
        .read_component_field(entity, TRAVELLER_NAME, "weights")
        .unwrap();
    assert!(world
        .write_component_field(entity, TRAVELLER_NAME, "weights", counted_weights)
        .is_err());
    let traveller = world.get_component::<Traveller>(entity).unwrap();
    assert_eq!(traveller.weights, [1.0]);
    assert_eq!(traveller.label, "after");
    assert_eq!(traveller.nicknames, ["c"]);
}

/// A component built from field values keeps the defaults of its plain fields
/// and starts with empty lists.
#[test]
fn a_built_component_with_a_list_keeps_its_plain_defaults() {
    let mut engine = build_engine();
    let component_image = engine
        .world()
        .build_component_image("scene_container_fields::Backpack", &[])
        .expect("the component builds");
    let entity = engine.world_mut().create_entity().build().unwrap();
    engine.queue_deferred_commands(move |_world, queue| {
        queue.add_component_adder_to_entity(entity, Box::new(component_image));
    });
    engine.flush_deferred_commands().expect("it is attached");
    assert_eq!(
        engine.world().get_component::<Backpack>(entity),
        Some(&Backpack {
            capacity: 2.5,
            contents: Vec::new(),
        })
    );
}

/// A component whose value cannot be made from field values is refused with
/// the field that stands in the way, never attached half-built.
#[test]
fn a_component_that_owns_other_data_is_refused_by_field_name() {
    let engine = build_engine();
    let refusal = engine
        .world()
        .build_component_image("scene_container_fields::Statue", &[])
        .err()
        .expect("the component is refused");
    assert!(
        matches!(
            &refusal,
            ComponentFieldError::UnsupportedField { field, .. } if field == "inscription"
        ),
        "{refusal:?}"
    );
}
