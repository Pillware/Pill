//! The derive form of the three declaration macros still declares types.
//!
//! # Responsibilities
//!
//! - Prove that one component, one resource and one asset declared with
//!   `#[derive(PillComponent)]` / `#[derive(PillResource)]` /
//!   `#[derive(PillAsset)]` still reach the world, so the form the declaration
//!   attributes expand to keeps working.
//! - Prove that each one is declared the same way its attribute form declares
//!   it: the component through `register_all_components`, the resource and the
//!   asset through `run_artifact_registration`.
//!
//! # Design
//!
//! `#[component]`, `#[resource]` and `#[asset]` each expand to the matching
//! derive. The derive form is therefore the documented expansion, and the macro
//! crate keeps it available for a generated file. Every other test in this
//! crate declares a component, a resource or an asset with the attribute; this
//! file is the one that keeps the derive covered.

// External crates
use pill_engine::component_registry::{no_registration, register_all_components};
use pill_engine::{
    Asset, AssetLoadResult, AssetManager, Component, Engine, ImportRegistry, ImportedAsset,
    PillAsset, PillComponent, PillResource, Resource, ResourceId,
};

// =============================================================================
// Declarations
// =============================================================================

/// A component declared with the derive.
#[derive(Debug, Clone, Copy, Default, PillComponent)]
#[pill(shared = "derive_forms::DerivedProbe")]
struct DerivedProbe {
    /// One number, so the component has a plain field to register.
    value: f32,
}

/// A resource declared with the derive.
#[derive(Clone, PillResource)]
#[pill(shared = "derive_forms::DerivedSession")]
struct DerivedSession {
    /// The number of frames the session has run.
    frame_count: u64,
}

/// An imported asset declared with the derive.
#[derive(Debug, Default, PillAsset)]
#[pill(imported)]
struct DerivedNote {
    /// The name the importer was given.
    name: String,
}

// Registers the derived asset type with the store's `dyn Asset` columns. The
// `#[asset]` form emits this line; the derive form leaves it to the author, so
// it is written here by hand.
trait_type_map::impl_trait_accessible!(dyn Asset; DerivedNote);

impl Asset for DerivedNote {
    fn shared_name() -> Option<&'static str> {
        Some("derive_forms::DerivedNote")
    }
}

impl ImportedAsset for DerivedNote {
    type ImportSettings = DerivedNoteSettings;
    const SOURCE_EXTENSIONS: &'static [&'static str] = &["derived_note"];

    fn import(
        name: &str,
        _source_bytes: &[u8],
        _settings: &Self::ImportSettings,
    ) -> AssetLoadResult<Self> {
        Ok(Self {
            name: name.to_owned(),
        })
    }
}

/// What an importer stores beside a note's source bytes in its `.meta` file. A
/// note's file says everything, so there is nothing to store.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct DerivedNoteSettings {}

// =============================================================================
// Tests
// =============================================================================

/// The derived component is still registered by `register_all_components`.
#[test]
fn a_derived_component_is_registered() {
    let mut world = pill_engine::World::new();
    register_all_components(&mut world).expect("the derive declarations register");

    let entity = world
        .create_entity()
        .with(DerivedProbe { value: 1.5 })
        .build()
        .expect("entity builds");
    let component_names = world
        .entity_component_names(entity)
        .expect("the entity reports the components it carries");
    assert!(component_names
        .iter()
        .any(|name| name.ends_with("DerivedProbe")));
    assert_eq!(
        DerivedProbe::shared_name(),
        Some("derive_forms::DerivedProbe")
    );
}

/// The derived resource is still declared by `run_artifact_registration`.
#[test]
fn a_derived_resource_is_declared_by_the_entry_point() {
    let mut engine = Engine::new();
    let registration_sequence = engine.world().resource_registration_sequence();

    let registration_status =
        pill_engine::component_registry::run_artifact_registration(&mut engine, no_registration);

    assert_eq!(registration_status, 0);
    let declared = engine
        .world()
        .resource_ids_registered_since(registration_sequence);
    assert!(
        declared.contains(&ResourceId::of::<DerivedSession>()),
        "the entry point must declare the derived resource; declared: {declared:?}"
    );
    assert_eq!(
        DerivedSession::shared_name(),
        Some("derive_forms::DerivedSession")
    );

    engine
        .world_mut()
        .insert_resource(DerivedSession { frame_count: 4 });
    assert_eq!(
        engine
            .world()
            .get_resource::<DerivedSession>()
            .map(|session| session.frame_count),
        Some(4)
    );
}

/// The derived asset is still declared, and still usable through the store.
#[test]
fn a_derived_asset_is_declared_and_stored() {
    let mut engine = Engine::new();
    let registration_status =
        pill_engine::component_registry::run_artifact_registration(&mut engine, no_registration);
    assert_eq!(registration_status, 0);
    let import_registry = engine
        .world()
        .get_resource::<ImportRegistry>()
        .expect("declaring an imported asset stores the import registry");
    assert_eq!(
        import_registry.type_for_extension("derived_note"),
        Some(<DerivedNote as ImportedAsset>::metadata_type_name())
    );

    let mut assets = AssetManager::new();
    let asset_handle = assets
        .add_named(
            "res/note.derived_note",
            DerivedNote {
                name: "res/note.derived_note".to_owned(),
            },
        )
        .expect("the name is free");
    let stored_asset = assets
        .get(asset_handle)
        .expect("the asset sits in the column its type registered");
    assert_eq!(stored_asset.name, "res/note.derived_note");
}
