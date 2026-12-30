//! The `.scene` asset. It holds the entities of a world, the components that
//! can be saved and the references they carry, all in one standalone file in
//! `res`. [`save_scene`] writes it and [`load_scene`] reads it back.
//!
//! # Responsibilities
//!
//! - [`SceneDocument`]: what a `.scene` file holds - one entry per entity, its
//!   stable [`EntityId`], and its components by registered type name, each a
//!   map of field name to the value the field layer reads.
//! - [`save_scene`]: a world's entities as that document, with references in
//!   their saved form.
//! - [`load_scene`]: the document back into a world - entities created under
//!   the ids it carries, components re-attached by name, asset references
//!   loaded on demand and entity references resolved once every entity exists.
//! - [`Scene`]: the asset type itself, so a scene can be named by a handle and
//!   loaded by its `.scene` extension.
//!
//! # Design
//!
//! The field layer - the engine code that reads and writes a component's
//! fields by name - writes the document, not each component's own serde. A
//! handle field is saved as its guid and an entity field as its stable id. A
//! component that serializes a handle as a slot index and a generation would
//! write numbers that mean nothing in a later run. The field layer knows what
//! a reference is, so it is the writer.
//!
//! A field with no saved form is not written, and
//! [`SceneSave::skipped_fields`] names it, so a save that loses data says so
//! instead of looking complete. That is a float that is NaN or infinite, a
//! reference to an asset with no guid, and a list whose elements the field
//! layer cannot read.
//!
//! A field the layer can find but not interpret (a `struct:` with no known
//! layout) is saved as its raw bytes and written back unchanged. A whole
//! component it cannot reach - one it cannot resolve, one with no layout, or
//! a row it cannot read - is left out and named in
//! [`SceneSave::skipped_components`], which the caller has to report.
//!
//! Loading runs four passes in this order: create every entity, attach every
//! component, write every field, then resolve the entity references. A
//! component and its fields must exist before a reference is written into
//! them. An entity reference may also name an entity that comes later in the
//! file, so the last pass waits until every entity exists.
//!
//! A file states the version of its body ([`SCENE_VERSION`]), apart from the
//! header version every asset file shares. The version is checked before
//! anything else in the body is read, so a file from a newer engine is refused
//! as a whole. A document in memory has no version: it always has the current
//! shape.

// Standard library
use std::collections::{BTreeMap, HashSet};

// External crates
use pill_core::telemetry::telemetry_target;
use serde::{Deserialize, Serialize};
use trait_type_map::impl_trait_accessible;

// Current crate
use crate::asset::{Asset, AssetLoadResult, AssetManager};
use crate::asset_database::AssetDatabase;
use crate::asset_import_registry::ImportRegistry;
use crate::asset_standalone::StandaloneAsset;
use crate::commands::CommandError;
use crate::component_field::{build_cleared_references, FieldValue, ListElement};
use crate::engine::Engine;
use crate::entity::{Entity, EntityId};
use crate::saved_references::{restore_asset_reference, SavedAssetReference, SavedEntityLinks};
use crate::scene::field_encoding::{decode_field_value, encode_field_value, SavedReferenceReader};
use crate::world::{ChangeOrigin, World};

// =============================================================================
// The document
// =============================================================================

/// One entity in a scene document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneEntity {
    /// The entity's stable id. A reference to it in the same document names
    /// this id.
    pub id: EntityId,
    /// The entity's components, keyed by registered type name. Each entry maps
    /// a field name to the value the field layer reads.
    ///
    /// A key written before type names dropped their module path is read in
    /// its current form (`crate::type_names::crate_qualified_name`), so an
    /// older scene still finds its components.
    #[serde(default, deserialize_with = "deserialize_component_map")]
    pub components: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
}

/// One entity's components as a scene document stores them. The outer key is
/// the component name and the inner key is the field name.
type ComponentMap = BTreeMap<String, BTreeMap<String, serde_json::Value>>;

/// Reads an entity's component map with every component name in its current
/// form. When an older and a current spelling of one component both appear,
/// the first in name order is kept.
fn deserialize_component_map<'de, D>(deserializer: D) -> Result<ComponentMap, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let stored_components = ComponentMap::deserialize(deserializer)?;
    let mut components = ComponentMap::new();
    for (name, fields) in stored_components {
        let current_name = crate::type_names::crate_qualified_name(&name).into_owned();
        components.entry(current_name).or_insert(fields);
    }
    Ok(components)
}

/// The version of the scene body this engine writes, and the newest it reads.
///
/// Version 1 is every file that states no version. Version 2 states it. Raise
/// the number when an older engine would misread what a save writes.
pub const SCENE_VERSION: u32 = 2;

/// The version of a scene body that states none.
const UNVERSIONED_SCENE_VERSION: u32 = 1;

/// The body of a `.scene` file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SceneDocument {
    /// Every entity the scene holds.
    pub entities: Vec<SceneEntity>,
}

impl Serialize for SceneDocument {
    /// Writes the entities under the current [`SCENE_VERSION`].
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        /// The body as a file holds it.
        #[derive(Serialize)]
        struct StoredBody<'a> {
            scene_version: u32,
            entities: &'a [SceneEntity],
        }
        StoredBody {
            scene_version: SCENE_VERSION,
            entities: &self.entities,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SceneDocument {
    /// Reads a body of any version up to [`SCENE_VERSION`], and refuses a
    /// newer one with a message that names both versions.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;

        /// The body with its entities still unread. A newer version may store
        /// them in a shape this engine cannot read, and the version has to be
        /// checked before that fails.
        #[derive(Deserialize)]
        struct StoredBody {
            #[serde(default = "unversioned_scene_version")]
            scene_version: u32,
            #[serde(default)]
            entities: serde_json::Value,
        }
        /// The version a body without a `scene_version` key has.
        fn unversioned_scene_version() -> u32 {
            UNVERSIONED_SCENE_VERSION
        }

        let stored_body = StoredBody::deserialize(deserializer)?;
        if !(UNVERSIONED_SCENE_VERSION..=SCENE_VERSION).contains(&stored_body.scene_version) {
            return Err(D::Error::custom(format!(
                "scene version {} is not supported; this engine reads up to {SCENE_VERSION}",
                stored_body.scene_version
            )));
        }
        let entities = match stored_body.entities {
            serde_json::Value::Null => Vec::new(),
            stored_entities => serde_json::from_value(stored_entities).map_err(D::Error::custom)?,
        };
        Ok(Self { entities })
    }
}

/// A scene asset. It holds the document it was loaded from, and components
/// can name it with a `Handle<Scene>`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scene {
    /// The document the file held.
    document: SceneDocument,
}

impl Scene {
    /// The document this scene was loaded from.
    #[must_use]
    pub fn document(&self) -> &SceneDocument {
        &self.document
    }
}

/// The shared name of [`Scene`], written as a literal. The import registry
/// files the type under this key, and a `Handle<Scene>` field records it as
/// the asset type.
///
/// It follows the `<crate>::<Type>` rule with the public crate name. A file
/// written with the older `pill_engine::scene::Scene` still reads as this
/// type.
const SCENE_SHARED_NAME: &str = "pill_engine::Scene";

// Shared identity: each binary that compiles this type gets its own `TypeId`
// for it, and the shared name is what gives the copies one asset column
// instead of one each. Keep the name verbatim when moving the type.
impl Asset for Scene {
    fn shared_name() -> Option<&'static str> {
        Some(SCENE_SHARED_NAME)
    }
}

impl_trait_accessible!(dyn Asset; Scene);

impl StandaloneAsset for Scene {
    type Document = SceneDocument;

    const FILE_EXTENSION: &'static str = "scene";

    fn metadata_type_name() -> &'static str {
        SCENE_SHARED_NAME
    }

    fn from_document(
        _name: &str,
        document: SceneDocument,
        _assets: &AssetManager,
    ) -> AssetLoadResult<Self> {
        Ok(Self { document })
    }
}

// =============================================================================
// Saving
// =============================================================================

/// What [`save_scene`] wrote, and what it could not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SceneSave {
    /// One entry per field the field layer could not write, by
    /// `<entity>: <component>.<field>`.
    pub skipped_fields: Vec<String>,
    /// One entry per component the save left out, naming the entity, the
    /// component and the reason. The save writes components through the field
    /// layer, so a component with no field layout has nothing to write. The
    /// entity is then written without that component, which is a loss the
    /// caller has to see.
    pub skipped_components: Vec<String>,
    /// How many component entries the document holds.
    pub components: usize,
}

/// Writes a world's entities into a scene document.
///
/// `entities` names the entities to write, and `None` writes every live
/// entity. A component is written when the field layer can read it, which is
/// also what a load needs to write it back.
///
/// The type does not have to be registered for persistence. That registration
/// is what migrates a type's rows across a reload. It is not what writes a
/// scene, and a component holding an `Entity` - the very thing a scene exists
/// to carry - cannot go through serde at all.
pub fn save_scene(
    world: &World,
    assets: &AssetManager,
    registry: &ImportRegistry,
    entities: Option<&[Entity]>,
) -> (SceneDocument, SceneSave) {
    // Step 1: take the chosen entities, or every live entity.
    let entities_to_write: Vec<Entity> = match entities {
        Some(chosen) => chosen.to_vec(),
        None => world
            .entity_rows()
            .into_iter()
            .map(|row| row.entity)
            .collect(),
    };
    // Step 2: write each entity's components, field by field, and record what
    // the field layer could not write.
    let mut document = SceneDocument::default();
    let mut report = SceneSave::default();
    for entity in entities_to_write {
        let Some(id) = world.entity_id(entity) else {
            continue;
        };
        let mut components = BTreeMap::new();
        for component_name in world.entity_component_names(entity).unwrap_or_default() {
            let Some(component_id) = world.resolve_entity_component_id(entity, &component_name)
            else {
                report.skipped_components.push(format!(
                    "{id}: {component_name} is not registered on this entity"
                ));
                continue;
            };
            let Some(layout) = world.component_field_layout(component_id) else {
                report
                    .skipped_components
                    .push(format!("{id}: {component_name} has no field layout"));
                continue;
            };
            let field_values = match world.read_component_fields_in_full(entity, &component_name) {
                Ok(field_values) => field_values,
                Err(_) => {
                    report
                        .skipped_components
                        .push(format!("{id}: {component_name} cannot be read"));
                    continue;
                }
            };
            let mut fields = BTreeMap::new();
            for (descriptor, field_value) in layout.iter().zip(field_values.iter()) {
                match encode_field_value(world, assets, registry, field_value) {
                    Some(encoded_value) => {
                        fields.insert(descriptor.name.to_string(), encoded_value);
                    }
                    None => report
                        .skipped_fields
                        .push(format!("{id}: {component_name}.{}", descriptor.name)),
                }
            }
            report.components += 1;
            components.insert(component_name, fields);
        }
        document.entities.push(SceneEntity { id, components });
    }
    (document, report)
}

// =============================================================================
// Loading
// =============================================================================

/// One entity reference of a scene that a load could not restore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedReference {
    /// The id, in the scene, of the entity whose component holds the reference.
    pub entity_id: EntityId,
    /// The component's name, as the scene spells it.
    pub component: String,
    /// The component's field. For a reference inside a list or a nested value
    /// this is the field that holds the whole value.
    pub field: String,
    /// The id the reference names.
    pub referenced_id: EntityId,
}

impl std::fmt::Display for UnresolvedReference {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{}: {}.{} names {}",
            self.entity_id, self.component, self.field, self.referenced_id
        )
    }
}

/// What [`load_scene`] made of a document.
///
/// The counts say how much the load restored. The lists say what it lost,
/// one list per kind of loss, and they are empty when the load lost nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SceneLoad {
    /// Entities created.
    pub entities: usize,
    /// Components attached, or already present on the entity.
    pub components: usize,
    /// Component type names the world does not know.
    pub unknown_components: Vec<String>,
    /// Components that failed to attach although the type is registered, each
    /// entry naming the entity, the component and the reason.
    pub failed_components: Vec<String>,
    /// Entity references that were not written, because the id names no
    /// entity of the document or the field refused the write.
    pub unresolved_references: Vec<UnresolvedReference>,
    /// Document entries whose entity was not created, with the reason.
    pub skipped_entities: Vec<String>,
    /// Fields that could not be written, by `<entity>: <component>.<field>`.
    pub skipped_fields: Vec<String>,
    /// References that name one part of an asset file, by
    /// `<entity>: <component>.<field> names <part>`. No loader can pick a part,
    /// so the field got the whole asset.
    pub unsupported_sub_assets: Vec<String>,
}

impl SceneLoad {
    /// Logs one warning per kind of loss the load of `path` reported in detail.
    pub fn log_losses(&self, path: &str) {
        if !self.unresolved_references.is_empty() {
            let reference_descriptions: Vec<String> = self
                .unresolved_references
                .iter()
                .map(UnresolvedReference::to_string)
                .collect();
            pill_core::warn!(
                target: telemetry_target::ENGINE,
                path,
                count = self.unresolved_references.len(),
                references = reference_descriptions.join(", ").as_str(),
                "scene references name entities that could not be found; the fields are empty"
            );
        }
        if !self.unsupported_sub_assets.is_empty() {
            pill_core::warn!(
                target: telemetry_target::ENGINE,
                path,
                count = self.unsupported_sub_assets.len(),
                references = self.unsupported_sub_assets.join(", ").as_str(),
                "scene references name a part of an asset, which is not supported; the whole asset is used"
            );
        }
    }
}

/// Creates a scene document's entities and components in a world.
///
/// The entities are created under the ids the document carries, so a reference
/// between them resolves. A component the world does not know is reported and
/// skipped. A field the layout does not have, or a value the field layer
/// refuses, is reported the same way.
///
/// # Panics
///
/// Panics when the world of `engine` has no [`AssetManager`] resource and the
/// document holds an asset reference.
pub fn load_scene(
    engine: &mut Engine,
    database: &AssetDatabase,
    document: &SceneDocument,
) -> SceneLoad {
    // Every attachment a load makes records the scene load as its change
    // origin, whichever caller asked for it.
    engine.with_change_origin(ChangeOrigin::SceneLoad, |engine| {
        load_scene_in_current_origin(engine, database, document)
    })
}

/// [`load_scene`], with the caller's change origin already in place.
fn load_scene_in_current_origin(
    engine: &mut Engine,
    database: &AssetDatabase,
    document: &SceneDocument,
) -> SceneLoad {
    let mut report = SceneLoad::default();
    let registry = engine
        .world()
        .get_resource::<ImportRegistry>()
        .cloned()
        .unwrap_or_default();
    // Step 1: create every entity under the id the document carries, so a
    // reference can resolve to it later.
    let mut created_entities: Vec<(Entity, &SceneEntity)> =
        Vec::with_capacity(document.entities.len());
    let mut seen_ids = HashSet::with_capacity(document.entities.len());
    for scene_entity in &document.entities {
        if !seen_ids.insert(scene_entity.id) {
            report
                .skipped_entities
                .push(format!("{}: the id repeats in this scene", scene_entity.id));
            continue;
        }
        match engine
            .world_mut()
            .create_entity()
            .with_id(scene_entity.id)
            .build()
        {
            Ok(entity) => {
                report.entities += 1;
                created_entities.push((entity, scene_entity));
            }
            Err(_) => report
                .skipped_entities
                .push(format!("{}: the id is already taken", scene_entity.id)),
        }
    }

    // Step 2: attach every component, so its fields can be written into it.
    let mut freshly_attached: HashSet<(Entity, String)> = HashSet::new();
    for (entity, scene_entity) in &created_entities {
        for component_name in scene_entity.components.keys() {
            match attach_component(engine, *entity, component_name) {
                Ok(attached) => {
                    report.components += 1;
                    if attached {
                        freshly_attached.insert((*entity, component_name.clone()));
                    }
                }
                Err(AttachError::UnknownType) => {
                    report.unknown_components.push(component_name.clone());
                }
                Err(failure) => report.failed_components.push(format!(
                    "{entity}: {component_name} could not attach: {failure}"
                )),
            }
        }
    }

    // Step 3: write every field. Entity references wait for their entity.
    let mut links = SavedEntityLinks::default();
    for (entity, scene_entity) in &created_entities {
        for (component_name, fields) in &scene_entity.components {
            // The shapes are copied out first, because the field loop below
            // writes through `engine.world_mut()`, which cannot run while the
            // layout borrows the world.
            let shapes: BTreeMap<String, FieldShape> = {
                let world = engine.world();
                let Some(component_id) = world.resolve_entity_component_id(*entity, component_name)
                else {
                    continue;
                };
                let Some(layout) = world.component_field_layout(component_id) else {
                    continue;
                };
                layout
                    .iter()
                    .map(|row| {
                        let shape = FieldShape {
                            type_tag: row.type_tag,
                            element_count: row.element_count,
                            list_element: world.list_element(component_id, row.name).cloned(),
                        };
                        (row.name.to_string(), shape)
                    })
                    .collect()
            };
            // A freshly attached component is a zero-filled image, and a zeroed
            // reference points at slot 0, which can hold a real entity or
            // asset. So every reference the document does not name is cleared
            // explicitly.
            if freshly_attached.contains(&(*entity, component_name.clone())) {
                for (field_name, shape) in &shapes {
                    if fields.contains_key(field_name.as_str()) {
                        continue;
                    }
                    let Some(cleared_references) =
                        build_cleared_references(shape.type_tag, shape.element_count)
                    else {
                        continue;
                    };
                    if let Err(error) = engine.world_mut().write_component_field(
                        *entity,
                        component_name,
                        field_name,
                        cleared_references,
                    ) {
                        report.skipped_fields.push(format!(
                            "{entity}: {component_name}.{field_name} was refused: {error}"
                        ));
                    }
                }
            }
            for (field_name, encoded_value) in fields {
                let Some(shape) = shapes.get(field_name.as_str()) else {
                    report.skipped_fields.push(format!(
                        "{entity}: {component_name}.{field_name} is not in the layout"
                    ));
                    continue;
                };
                if shape.type_tag == "entity" {
                    if let Some(id) = encoded_value.as_str().and_then(EntityId::parse) {
                        links.push(*entity, component_name, field_name, id);
                        continue;
                    }
                }
                let decoded_value = decode_field_value(
                    shape.type_tag,
                    shape.list_element.as_ref(),
                    encoded_value,
                    &mut LoadedReferenceReader {
                        engine,
                        database,
                        registry: &registry,
                        report: &mut report,
                        entity: *entity,
                        entity_id: scene_entity.id,
                        component_name,
                        field_name,
                    },
                );
                let field_value = match decoded_value {
                    Ok(field_value) => field_value,
                    Err(reason) => {
                        report
                            .skipped_fields
                            .push(format!("{entity}: {component_name}.{field_name} {reason}"));
                        continue;
                    }
                };
                if let Err(error) = engine.world_mut().write_component_field(
                    *entity,
                    component_name,
                    field_name,
                    field_value,
                ) {
                    report.skipped_fields.push(format!(
                        "{entity}: {component_name}.{field_name} was refused: {error}"
                    ));
                }
            }
        }
    }

    // Step 4: write the entity references, once every entity of the document
    // exists.
    let (_, unresolved_links) = links.resolve(engine.world_mut());
    for link in unresolved_links {
        let holding_entity_id = created_entities
            .iter()
            .find(|(entity, _)| *entity == link.entity)
            .map(|(_, scene_entity)| scene_entity.id)
            .expect("a link's entity is one this load created");
        report.unresolved_references.push(UnresolvedReference {
            entity_id: holding_entity_id,
            component: link.component,
            field: link.field,
            referenced_id: link.id,
        });
    }
    report
}

/// What a load needs to know about one field to read its value.
struct FieldShape {
    /// The field's type tag.
    type_tag: &'static str,
    /// The length of a fixed array, zero for any other field.
    element_count: usize,
    /// The shape of a list field's elements.
    list_element: Option<ListElement>,
}

/// Resolves the references of one field while a scene loads.
struct LoadedReferenceReader<'a> {
    /// The engine the scene loads into. Its entities all exist already.
    engine: &'a mut Engine,
    /// The index saved guids are looked up in.
    database: &'a AssetDatabase,
    /// The asset types that can be loaded.
    registry: &'a ImportRegistry,
    /// Where losses are reported.
    report: &'a mut SceneLoad,
    /// The entity the field belongs to.
    entity: Entity,
    /// The id the document gives that entity.
    entity_id: EntityId,
    /// The component's name, as the document spells it.
    component_name: &'a str,
    /// The field's name.
    field_name: &'a str,
}

impl LoadedReferenceReader<'_> {
    /// The entity, component and field, as a report names them.
    fn describe_field(&self) -> String {
        format!(
            "{}: {}.{}",
            self.entity, self.component_name, self.field_name
        )
    }
}

impl SavedReferenceReader for LoadedReferenceReader<'_> {
    fn read_asset(&mut self, saved_asset_reference: &SavedAssetReference) -> FieldValue {
        if let Some(sub_asset) = &saved_asset_reference.sub_asset {
            self.report
                .unsupported_sub_assets
                .push(format!("{} names {sub_asset}", self.describe_field()));
        }
        let assets = self
            .engine
            .world_mut()
            .get_resource_mut::<AssetManager>()
            .expect("a world with an asset manager");
        restore_asset_reference(assets, self.database, self.registry, saved_asset_reference)
    }

    fn read_entity(&mut self, saved_id: EntityId) -> FieldValue {
        let referenced_entity = self.engine.world().entity_by_id(saved_id);
        if referenced_entity.is_none() {
            self.report.unresolved_references.push(UnresolvedReference {
                entity_id: self.entity_id,
                component: self.component_name.to_owned(),
                field: self.field_name.to_owned(),
                referenced_id: saved_id,
            });
        }
        let entity = referenced_entity.unwrap_or(Entity::NULL);
        FieldValue::Entity {
            id: entity.id(),
            generation: entity.generation(),
        }
    }

    fn report_partial_loss(&mut self, reason: String) {
        self.report
            .skipped_fields
            .push(format!("{} {reason}", self.describe_field()));
    }
}

/// Why a scene document's component could not be attached.
#[derive(Debug)]
enum AttachError {
    /// The world knows no component of that name.
    UnknownType,
    /// The world knows the type but could not attach it. The message is the
    /// field layer's or a command's own reason.
    Failed(String),
}

impl std::fmt::Display for AttachError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownType => formatter.write_str("the world knows no component of this name"),
            Self::Failed(reason) => formatter.write_str(reason),
        }
    }
}

/// Attaches `component_name` to `entity` with a zero-filled image, and reports
/// whether the component was newly attached.
///
/// # Errors
///
/// Returns [`AttachError::UnknownType`] when the world has no component of
/// that name, or when two registrations claim the name and there is no single
/// one to attach. Returns [`AttachError::Failed`] when the type is known but
/// its image cannot be built or the add command is refused, with that layer's
/// own reason attached.
fn attach_component(
    engine: &mut Engine,
    entity: Entity,
    component_name: &str,
) -> Result<bool, AttachError> {
    // Step 1: a component the entity already carries needs no add. Its fields
    // are written all the same, but its references are not the zero-filled
    // ones, so they are left alone.
    if engine
        .world()
        .resolve_entity_component_id(entity, component_name)
        .is_some()
    {
        return Ok(false);
    }
    // Step 2: resolve the type before building the image, so "unknown" and
    // "known but unbuildable" stay separate answers.
    let component_id = engine
        .world()
        .resolve_component_id_by_name_any(component_name)
        .map_err(|_| AttachError::UnknownType)?
        .ok_or(AttachError::UnknownType)?;
    let component_image = engine
        .world()
        .build_component_image(component_name, &[])
        .map_err(|error| AttachError::Failed(error.to_string()))?;
    // Step 3: queue the add and apply it now, so the field writes that follow
    // find the new row.
    engine.queue_deferred_commands(move |_world, queue| {
        if component_id.is_native_storage() {
            queue.add_component_adder_to_entity(entity, Box::new(component_image));
        } else {
            queue.add_descriptor_component_to_entity(
                entity,
                component_id,
                component_image.into_plain_bytes(),
            );
        }
    });
    engine
        .flush_deferred_commands()
        .map_err(|errors| AttachError::Failed(join_command_errors(errors)))?;
    Ok(true)
}

/// Renders a failed command batch as one reason string.
fn join_command_errors(errors: Vec<CommandError>) -> String {
    errors
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset::{AssetGuid, AssetLoadResult, Handle};
    use crate::asset_metadata::{ImportedAsset, MetadataPolicy};
    use crate::asset_store::{mount_directory, mounted_directory_test_lock};
    use crate::component::Component;
    use crate::component::ComponentRegistry;
    use crate::component_registry::ComponentFieldDescriptor;
    use std::borrow::Cow;
    use std::path::{Path, PathBuf};

    /// The test asset: a note's text.
    #[derive(Debug)]
    struct Note(String);
    impl Asset for Note {}
    impl_trait_accessible!(dyn Asset; Note);

    impl ImportedAsset for Note {
        type ImportSettings = ();
        const SOURCE_EXTENSIONS: &'static [&'static str] = &["note"];

        fn metadata_type_name() -> &'static str {
            "pill_engine::scene::tests::Note"
        }

        fn import(_name: &str, bytes: &[u8], _settings: &()) -> AssetLoadResult<Self> {
            Ok(Self(String::from_utf8_lossy(bytes).into_owned()))
        }
    }

    /// A component with a scalar, an asset reference and an entity reference,
    /// which is the shape a scene has to carry.
    #[repr(C)]
    #[derive(Debug, Clone, Copy)]
    struct Actor {
        speed: f32,
        note: Handle<Note>,
        target: Entity,
    }
    impl Component for Actor {}

    /// Its layout, tagged the way the derive tags the three fields.
    static ACTOR_FIELDS: &[ComponentFieldDescriptor] = &[
        ComponentFieldDescriptor {
            name: "speed",
            type_tag: "f32",
            offset: 0,
            size: 4,
            align: 4,
            element_count: 0,
            decorators: Cow::Borrowed(&[]),
        },
        ComponentFieldDescriptor {
            name: "note",
            type_tag: "struct:Handle<Note>",
            offset: 4,
            size: std::mem::size_of::<Handle<Note>>(),
            align: 4,
            element_count: 0,
            decorators: Cow::Borrowed(&[]),
        },
        ComponentFieldDescriptor {
            name: "target",
            type_tag: "entity",
            offset: 16,
            size: std::mem::size_of::<Entity>(),
            align: 8,
            element_count: 0,
            decorators: Cow::Borrowed(&[]),
        },
    ];

    const NOTE_GUID: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";

    /// A scratch `res` directory, mounted while the test holds the lock, and an
    /// engine with the note type and the actor component registered.
    struct Scratch {
        root_directory: PathBuf,
        engine: Engine,
        _mount_guard: std::sync::MutexGuard<'static, ()>,
    }

    impl Scratch {
        fn new(label: &str) -> Self {
            let mount_guard = mounted_directory_test_lock();
            let root_directory =
                std::env::temp_dir().join(format!("pill-scene-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root_directory);
            std::fs::create_dir_all(&root_directory).unwrap();
            mount_directory(&root_directory);
            let mut engine = Engine::new();
            let world = engine.world_mut();
            world.register_imported_asset::<Note>();
            world.register_standalone_asset::<Scene>();
            world.register_component_with_layout::<Actor>(ACTOR_FIELDS);
            world.record_asset_field_type(
                crate::component::ComponentId::of::<Actor>(),
                "note",
                Note::metadata_type_name(),
            );
            Self {
                root_directory,
                engine,
                _mount_guard: mount_guard,
            }
        }

        fn write(&self, relative_path: &str, text: &str) {
            let path = self.root_directory.join(relative_path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        /// A note at `relative_path` whose sidecar carries `guid`.
        fn note(&self, relative_path: &str, guid: &str) {
            self.write(relative_path, "a note");
            self.write(
                &format!("{relative_path}.meta"),
                &format!(
                    r#"{{"format_version": 1, "asset_type": "pill_engine::scene::tests::Note", "guid": "{guid}", "settings": null}}"#
                ),
            );
        }

        fn registry(&self) -> ImportRegistry {
            self.engine
                .world()
                .get_resource::<ImportRegistry>()
                .unwrap()
                .clone()
        }

        fn database(&self) -> AssetDatabase {
            AssetDatabase::from_directory(&self.root_directory, &self.registry())
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root_directory);
        }
    }

    fn actor_component_name() -> String {
        ComponentRegistry::registered_name::<Actor>()
    }

    /// A world saves to a `.scene` file with a fresh guid, and loading that file
    /// into an empty engine brings back the same components and references. The
    /// asset resolves by guid and the entity by stable id.
    #[test]
    fn a_scene_round_trips_through_a_file() {
        // Step 1: the world that saves.
        let (reference_guid, scene_file_bytes, target_id) = {
            let mut scratch = Scratch::new("round-trip");
            scratch.note("notes/a.note", NOTE_GUID);
            let registry = scratch.registry();
            let database = scratch.database();
            let world = scratch.engine.world_mut();
            let note_import = {
                let assets = world.get_resource_mut::<AssetManager>().unwrap();
                registry
                    .load_by_guid(
                        assets,
                        &database,
                        AssetGuid::parse(NOTE_GUID).unwrap(),
                        MetadataPolicy::ReadIfPresent,
                    )
                    .unwrap()
            };
            let target_id = EntityId::from_name("hero-target");
            let target = world.create_entity().with_id(target_id).build().unwrap();
            world
                .create_entity()
                .with_id(EntityId::from_name("hero"))
                .with(Actor {
                    speed: 2.5,
                    note: Handle::from_raw(note_import.index, note_import.generation),
                    target,
                })
                .build()
                .unwrap();

            let assets = world.get_resource::<AssetManager>().unwrap();
            let (document, report) = save_scene(world, assets, &registry, None);
            assert!(
                report.skipped_fields.is_empty(),
                "{:?}",
                report.skipped_fields
            );
            assert_eq!(report.components, 1, "only the actor's component");
            assert_eq!(document.entities.len(), 2);

            // The document itself: a scalar, an asset reference by guid and an
            // entity reference by stable id.
            let actor = document
                .entities
                .iter()
                .find(|entity| entity.components.contains_key(&actor_component_name()))
                .expect("the actor is in the document");
            let fields = &actor.components[&actor_component_name()];
            assert_eq!(fields["speed"], serde_json::json!(2.5));
            assert_eq!(
                fields["note"],
                serde_json::json!({ "guid": NOTE_GUID, "path": "notes/a.note" })
            );
            assert_eq!(fields["target"], serde_json::json!(target_id.to_string()));

            // Step 2: the file, written where a project keeps its scenes.
            let guid = AssetGuid::random().expect("a fresh guid");
            let scene_file_bytes =
                crate::asset_standalone::render_standalone::<Scene>(guid, &document)
                    .expect("the scene renders");
            assert!(!document.entities.is_empty());
            (guid, scene_file_bytes, target_id)
        };

        // Step 3: an empty engine with the same project reads the file back as
        // the scene type the project registered.
        let mut scratch = Scratch::new("load");
        scratch.note("notes/a.note", NOTE_GUID);
        scratch.write(
            "scenes/a.scene",
            &String::from_utf8(scene_file_bytes).unwrap(),
        );
        let database = scratch.database();
        // Relative, because an asset's name is its path below the project's
        // asset directory.
        let path = Path::new("scenes/a.scene");
        let scene = {
            let assets = scratch
                .engine
                .world_mut()
                .get_resource_mut::<AssetManager>()
                .unwrap();
            let scene_import = assets
                .import_standalone_asset::<Scene>(path)
                .expect("the scene file loads");
            assert_eq!(
                scene_import.guid,
                Some(reference_guid),
                "the file keeps the guid it was saved with"
            );
            assets
                .get(scene_import.handle)
                .expect("the scene asset is live")
                .clone()
        };
        let report = load_scene(&mut scratch.engine, &database, scene.document());
        assert_eq!(report.entities, 2);
        assert_eq!(report.components, 1);
        assert!(
            report.unknown_components.is_empty(),
            "{:?}",
            report.unknown_components
        );
        assert!(
            report.skipped_fields.is_empty(),
            "{:?}",
            report.skipped_fields
        );
        assert_eq!(report.unresolved_references, []);

        let world = scratch.engine.world_mut();
        let hero = world
            .entity_by_id(EntityId::from_name("hero"))
            .expect("the hero exists");
        let actor_component = *world
            .get_component::<Actor>(hero)
            .expect("the actor component");
        assert_eq!(actor_component.speed, 2.5);
        let assets = world.get_resource::<AssetManager>().unwrap();
        assert_eq!(
            assets.guid_of(actor_component.note),
            Some(AssetGuid::parse(NOTE_GUID).unwrap()),
            "the asset reference resolves to the same file"
        );
        assert_eq!(
            assets.get(actor_component.note).map(|note| note.0.as_str()),
            Some("a note"),
            "and the asset it names is the one that was loaded"
        );
        assert_eq!(world.entity_id(actor_component.target), Some(target_id));
    }

    /// A `.scene` file from before the body had a version: it states none, its
    /// component name carries a module path and its asset reference is a bare
    /// guid.
    const VERSION_1_SCENE: &str = include_str!("fixtures/scene_version_1.scene");

    /// Loads the scene file `text` into `scratch` through the entry point every
    /// loader shares.
    fn load_scene_text(scratch: &mut Scratch, text: &str) -> Result<SceneLoad, String> {
        scratch.write("scenes/a.scene", text);
        crate::asset_loading::load_scene_asset(&mut scratch.engine, "scenes/a.scene")
    }

    /// A file written before the body had a version still loads completely.
    #[test]
    fn a_scene_file_without_a_version_loads_as_version_1() {
        let mut scratch = Scratch::new("version-1");
        scratch.note("notes/a.note", NOTE_GUID);
        let scene_load = load_scene_text(&mut scratch, VERSION_1_SCENE).expect("the scene loads");
        assert_eq!(
            scene_load,
            SceneLoad {
                entities: 2,
                components: 1,
                ..SceneLoad::default()
            }
        );

        let world = scratch.engine.world();
        let hero_id = EntityId::parse("000000000000000000000000000000a1").unwrap();
        let hero = world.entity_by_id(hero_id).expect("the hero exists");
        let actor_component = world.get_component::<Actor>(hero).expect("its component");
        assert_eq!(actor_component.speed, 2.5);
        assert_eq!(
            world.entity_id(actor_component.target),
            EntityId::parse("000000000000000000000000000000b2")
        );
        let assets = world.get_resource::<AssetManager>().unwrap();
        assert_eq!(
            assets.guid_of(actor_component.note),
            AssetGuid::parse(NOTE_GUID)
        );
    }

    /// A save states the body's version, and reads back.
    #[test]
    fn a_saved_scene_states_its_version() {
        let guid = AssetGuid::parse(NOTE_GUID).unwrap();
        let scene_file_bytes =
            crate::asset_standalone::render_standalone::<Scene>(guid, &SceneDocument::default())
                .expect("the scene renders");
        let scene_text = String::from_utf8(scene_file_bytes).unwrap();
        assert!(
            scene_text.contains(&format!("scene_version: {SCENE_VERSION}")),
            "{scene_text}"
        );
        let mut scratch = Scratch::new("version-current");
        load_scene_text(&mut scratch, &scene_text).expect("the scene loads");
    }

    /// A newer body is refused as a whole, even when its entities have a shape
    /// this engine cannot read.
    #[test]
    fn a_newer_scene_is_refused_naming_both_versions() {
        let mut scratch = Scratch::new("version-newer");
        let newer_version = SCENE_VERSION + 1;
        let newer_scene = format!(
            "format_version: 1\nasset_type: pill_engine::Scene\nguid: {NOTE_GUID}\nasset:\n  scene_version: {newer_version}\n  entities: a shape of its own\n"
        );
        let refusal = load_scene_text(&mut scratch, &newer_scene).unwrap_err();
        assert!(
            refusal.contains(&format!("scene version {newer_version} is not supported"))
                && refusal.contains(&format!("reads up to {SCENE_VERSION}")),
            "{refusal}"
        );
        assert!(scratch.engine.world().entity_rows().is_empty());
    }

    /// A reference that names a part of an asset gets the whole asset, and the
    /// load says so.
    #[test]
    fn a_sub_asset_reference_is_reported_as_unsupported() {
        let mut scratch = Scratch::new("sub-asset");
        scratch.note("notes/a.note", NOTE_GUID);
        let scene_text = VERSION_1_SCENE.replace(
            &format!("note: {NOTE_GUID}"),
            &format!("note: {{ guid: {NOTE_GUID}, sub_asset: title }}"),
        );
        let scene_load = load_scene_text(&mut scratch, &scene_text).expect("the scene loads");
        assert_eq!(scene_load.unsupported_sub_assets.len(), 1);
        assert!(
            scene_load.unsupported_sub_assets[0].ends_with("Actor.note names title"),
            "{:?}",
            scene_load.unsupported_sub_assets
        );
        assert!(scene_load.skipped_fields.is_empty());
    }

    /// Whatever `save_scene` writes, `load_scene` restores, and what it cannot
    /// write it reports. A list whose registration recorded no way to reach its
    /// elements is such a field: only its length is known.
    #[test]
    fn a_saved_field_is_one_the_loader_accepts() {
        static LABELED_FIELDS: &[ComponentFieldDescriptor] = &[
            ComponentFieldDescriptor {
                name: "label",
                type_tag: "string",
                offset: 0,
                size: std::mem::size_of::<String>(),
                align: std::mem::align_of::<String>(),
                element_count: 0,
                decorators: Cow::Borrowed(&[]),
            },
            ComponentFieldDescriptor {
                name: "points",
                type_tag: "vec:u32",
                offset: std::mem::size_of::<String>(),
                size: std::mem::size_of::<Vec<u32>>(),
                align: std::mem::align_of::<Vec<u32>>(),
                element_count: 0,
                decorators: Cow::Borrowed(&[]),
            },
        ];

        #[repr(C)]
        #[derive(Debug)]
        struct Labeled {
            label: String,
            points: Vec<u32>,
        }
        impl Component for Labeled {}

        // Step 1: a world holding both heap kinds saves.
        let (document, save_report) = {
            let mut scratch = Scratch::new("heap-save");
            scratch
                .engine
                .world_mut()
                .register_component_with_layout::<Labeled>(LABELED_FIELDS);
            let registry = scratch.registry();
            let world = scratch.engine.world_mut();
            world
                .create_entity()
                .with(Labeled {
                    label: "a note's title".to_string(),
                    points: vec![1, 2, 3],
                })
                .build()
                .expect("entity builds");
            let assets = world.get_resource::<AssetManager>().unwrap();
            save_scene(world, assets, &registry, None)
        };

        // Step 2: the text is in the document and the list is reported.
        let component_fields =
            &document.entities[0].components[&ComponentRegistry::registered_name::<Labeled>()];
        assert_eq!(
            component_fields.iter().collect::<Vec<_>>(),
            [(
                &"label".to_owned(),
                &serde_json::Value::from("a note's title")
            )]
        );
        assert_eq!(save_report.skipped_fields.len(), 1);
        assert!(save_report.skipped_fields[0].ends_with(".points"));
    }

    /// A component the world knows but has no field layout for is not written,
    /// and the report says so instead of dropping it.
    ///
    /// The field layer writes the scene, so a component without a layout has no
    /// fields to write. Keeping quiet about it would silently leave gameplay
    /// state out of the file.
    #[test]
    fn a_component_without_a_layout_is_reported_as_not_written() {
        #[repr(C)]
        #[derive(Debug, Clone, Copy)]
        struct Plain {
            number: u32,
        }
        impl Component for Plain {}

        let mut scratch = Scratch::new("no-layout");
        let world = scratch.engine.world_mut();
        world.register_component::<Plain>();
        let entity = world
            .create_entity()
            .with(Actor {
                speed: 1.0,
                note: Handle::default(),
                target: Entity::NULL,
            })
            .with(Plain { number: 7 })
            .build()
            .expect("entity builds");
        assert_eq!(
            world.entity_component_names(entity).unwrap().len(),
            2,
            "the entity carries both components"
        );
        let id = world.entity_id(entity).expect("the entity has a stable id");
        let registry = scratch.registry();
        let (document, report) = {
            let world = scratch.engine.world();
            let assets = world.get_resource::<AssetManager>().unwrap();
            save_scene(world, assets, &registry, None)
        };

        // The document holds the component the field layer can write, and only
        // that one.
        let written_components = &document.entities[0].components;
        assert_eq!(report.components, 1, "one of the two is written");
        assert!(
            written_components.contains_key(&actor_component_name()),
            "{written_components:?}"
        );

        // The other one is reported, by entity and name, with the reason.
        let plain_component_name = ComponentRegistry::registered_name::<Plain>();
        assert_eq!(
            report.skipped_components,
            vec![format!("{id}: {plain_component_name} has no field layout")],
            "the component the save left out is named"
        );
    }

    /// A component the world does not know is reported, and the rest of the
    /// entity still loads.
    #[test]
    fn an_unknown_component_is_reported_and_the_rest_loads() {
        let mut scratch = Scratch::new("unknown");
        let id = EntityId::from_name("hero");
        let mut fields = BTreeMap::new();
        fields.insert("speed".to_string(), serde_json::json!(1.25));
        let mut components = BTreeMap::new();
        components.insert(actor_component_name(), fields);
        components.insert(
            "demo::Missing".to_string(),
            BTreeMap::from([("x".to_string(), serde_json::json!(1.0))]),
        );
        let document = SceneDocument {
            entities: vec![SceneEntity { id, components }],
        };

        let report = load_scene(&mut scratch.engine, &AssetDatabase::new(), &document);
        assert_eq!(report.entities, 1);
        assert_eq!(report.components, 1, "the known component attaches");
        assert_eq!(report.unknown_components, vec!["demo::Missing".to_string()]);

        let world = scratch.engine.world_mut();
        let hero = world.entity_by_id(id).expect("the entity exists");
        let actor = world
            .get_component::<Actor>(hero)
            .expect("the actor exists");
        assert_eq!(actor.speed, 1.25);
        assert_eq!(actor.target, Entity::NULL, "an absent reference is unset");
        assert_eq!(actor.note, Handle::default(), "and so is an absent handle");
    }

    /// A scene written while component names kept their module path still
    /// finds its components. The key is read in its current form.
    #[test]
    fn an_old_module_path_component_key_still_attaches() {
        let mut scratch = Scratch::new("old-key");
        let id = EntityId::from_name("hero");
        let current_name = actor_component_name();
        let type_name = current_name.rsplit("::").next().unwrap_or(&current_name);
        let module_path_name = format!("pill_engine::old_module::{type_name}");
        let mut components = BTreeMap::new();
        components.insert(
            module_path_name,
            BTreeMap::from([("speed".to_string(), serde_json::json!(1.5))]),
        );
        let document = SceneDocument {
            entities: vec![SceneEntity { id, components }],
        };

        // The document goes through JSON here, so the field's own reader turns
        // the key into its current form, which is the path a scene file takes.
        let document: SceneDocument =
            serde_json::from_str(&serde_json::to_string(&document).unwrap()).unwrap();
        let stored_name = document.entities[0]
            .components
            .keys()
            .next()
            .expect("the entity carries one component");
        assert_eq!(
            stored_name, &current_name,
            "the key reads in its current form"
        );

        let report = load_scene(&mut scratch.engine, &AssetDatabase::new(), &document);
        assert_eq!(report.components, 1, "the old key still attaches");
        assert!(
            report.unknown_components.is_empty(),
            "{:?}",
            report.unknown_components
        );
        let world = scratch.engine.world_mut();
        let hero = world.entity_by_id(id).expect("the entity exists");
        let actor = world
            .get_component::<Actor>(hero)
            .expect("the actor exists");
        assert_eq!(actor.speed, 1.5);
    }

    /// A scene written before a component was renamed names it by the old
    /// name. The load attaches it through the former name the type declares,
    /// and the next save writes the current one.
    #[test]
    fn a_component_key_written_under_a_former_name_attaches_and_saves_current() {
        static RENAMED_FIELDS: &[ComponentFieldDescriptor] = &[ComponentFieldDescriptor {
            name: "speed",
            type_tag: "f32",
            offset: 0,
            size: std::mem::size_of::<f32>(),
            align: std::mem::align_of::<f32>(),
            element_count: 0,
            decorators: Cow::Borrowed(&[]),
        }];

        #[repr(C)]
        #[derive(Debug, Clone, Copy)]
        struct RenamedActor {
            speed: f32,
        }
        impl Component for RenamedActor {
            fn shared_name() -> Option<&'static str> {
                Some("demo::RenamedActor")
            }

            fn former_shared_names() -> &'static [&'static str] {
                &["demo_legacy::RenamedActor"]
            }
        }

        let mut scratch = Scratch::new("former-key");
        scratch
            .engine
            .world_mut()
            .register_component_with_layout::<RenamedActor>(RENAMED_FIELDS);
        let id = EntityId::from_name("hero");
        let document = SceneDocument {
            entities: vec![SceneEntity {
                id,
                components: BTreeMap::from([(
                    "demo_legacy::RenamedActor".to_string(),
                    BTreeMap::from([("speed".to_string(), serde_json::json!(2.5))]),
                )]),
            }],
        };

        let report = load_scene(&mut scratch.engine, &AssetDatabase::new(), &document);
        assert_eq!(report.components, 1, "the old name still attaches");
        assert!(
            report.unknown_components.is_empty(),
            "{:?}",
            report.unknown_components
        );
        let hero = scratch
            .engine
            .world_mut()
            .entity_by_id(id)
            .expect("the entity exists");
        assert_eq!(
            scratch
                .engine
                .world()
                .get_component::<RenamedActor>(hero)
                .map(|component| component.speed),
            Some(2.5)
        );

        let registry = scratch.registry();
        let (saved, _) = {
            let world = scratch.engine.world();
            let assets = world.get_resource::<AssetManager>().unwrap();
            save_scene(world, assets, &registry, None)
        };
        assert!(
            saved.entities[0]
                .components
                .contains_key(&ComponentRegistry::registered_name::<RenamedActor>()),
            "the save writes the name the type registers under now: {:?}",
            saved.entities[0].components
        );
    }

    /// A component the world knows but cannot build an image for is reported
    /// in its own list with the reason, not as an unknown type.
    ///
    /// The two failures mean different things to whoever reads the report. An
    /// unknown name is a missing registration. An image that cannot be built is
    /// a registered type the field layer cannot build, which in practice means
    /// a component with no field layout.
    #[test]
    fn a_registered_component_that_cannot_be_attached_is_reported_with_its_reason() {
        #[repr(C)]
        #[derive(Debug, Clone, Copy)]
        struct Layoutless {
            number: u32,
        }
        impl Component for Layoutless {}

        let mut scratch = Scratch::new("unbuildable");
        scratch
            .engine
            .world_mut()
            .register_component::<Layoutless>();
        let id = EntityId::from_name("hero");
        let document = SceneDocument {
            entities: vec![SceneEntity {
                id,
                components: BTreeMap::from([(
                    ComponentRegistry::registered_name::<Layoutless>(),
                    BTreeMap::from([("value".to_string(), serde_json::json!(3))]),
                )]),
            }],
        };

        let report = load_scene(&mut scratch.engine, &AssetDatabase::new(), &document);

        assert!(
            report.unknown_components.is_empty(),
            "the type is registered, so it is not unknown: {:?}",
            report.unknown_components
        );
        assert_eq!(
            report.failed_components.len(),
            1,
            "one component failed to attach: {:?}",
            report.failed_components
        );
        let failure_message = &report.failed_components[0];
        assert!(
            failure_message.contains("could not attach")
                && failure_message.contains("no registered field layout"),
            "the entry carries the field layer's reason: {failure_message}"
        );
        assert_eq!(report.components, 0);
    }

    /// A reference to an entity the scene does not hold is reported with the
    /// entity, the component, the field and the id it names.
    #[test]
    fn a_reference_to_a_missing_entity_is_reported_in_full() {
        let mut scratch = Scratch::new("missing-target");
        let hero_id = EntityId::from_name("hero");
        let missing_id = EntityId::from_name("missing");
        let fields = BTreeMap::from([(
            "target".to_string(),
            serde_json::json!(missing_id.to_string()),
        )]);
        let document = SceneDocument {
            entities: vec![SceneEntity {
                id: hero_id,
                components: BTreeMap::from([(actor_component_name(), fields)]),
            }],
        };

        let report = load_scene(&mut scratch.engine, &AssetDatabase::new(), &document);

        let unresolved_reference = UnresolvedReference {
            entity_id: hero_id,
            component: actor_component_name(),
            field: "target".to_string(),
            referenced_id: missing_id,
        };
        assert_eq!(
            report.unresolved_references,
            std::slice::from_ref(&unresolved_reference)
        );
        assert_eq!(
            unresolved_reference.to_string(),
            format!(
                "{hero_id}: {}.target names {missing_id}",
                actor_component_name()
            )
        );
    }

    /// A document that repeats an entity id reports the dropped entry as an
    /// entity, not as a field.
    #[test]
    fn a_repeated_entity_id_is_reported_as_a_skipped_entity() {
        let mut scratch = Scratch::new("repeated-id");
        let id = EntityId::from_name("hero");
        let components = BTreeMap::from([(
            actor_component_name(),
            BTreeMap::from([("speed".to_string(), serde_json::json!(1.0))]),
        )]);
        let document = SceneDocument {
            entities: vec![
                SceneEntity {
                    id,
                    components: components.clone(),
                },
                SceneEntity { id, components },
            ],
        };

        let report = load_scene(&mut scratch.engine, &AssetDatabase::new(), &document);

        assert_eq!(report.entities, 1, "only the first entry creates an entity");
        assert_eq!(
            report.skipped_entities,
            vec![format!("{id}: the id repeats in this scene")]
        );
        assert!(
            report.skipped_fields.is_empty(),
            "nothing was lost at field level: {:?}",
            report.skipped_fields
        );
    }

    /// A document value that does not fit its field's type is refused and
    /// reported, instead of being narrowed into a different number.
    ///
    /// Casting would wrap `"amount": 300` to 44 and turn `1e40` into `inf` for
    /// an `f32`, leaving the world holding numbers the document never said.
    #[test]
    fn a_value_that_does_not_fit_its_field_is_reported() {
        #[repr(C)]
        #[derive(Debug, Clone, Copy, Default)]
        struct Damage {
            amount: u8,
            scale: f32,
        }
        impl Component for Damage {}

        static DAMAGE_FIELDS: &[ComponentFieldDescriptor] = &[
            ComponentFieldDescriptor {
                name: "amount",
                type_tag: "u8",
                offset: 0,
                size: 1,
                align: 1,
                element_count: 0,
                decorators: Cow::Borrowed(&[]),
            },
            ComponentFieldDescriptor {
                name: "scale",
                type_tag: "f32",
                offset: 4,
                size: 4,
                align: 4,
                element_count: 0,
                decorators: Cow::Borrowed(&[]),
            },
        ];

        let mut scratch = Scratch::new("narrow");
        scratch
            .engine
            .world_mut()
            .register_component_with_layout::<Damage>(DAMAGE_FIELDS);
        let id = EntityId::from_name("hero");
        let damage_component_name = ComponentRegistry::registered_name::<Damage>();
        let mut fields = BTreeMap::new();
        fields.insert("amount".to_string(), serde_json::json!(300));
        fields.insert("scale".to_string(), serde_json::json!(1.0e40));
        let document = SceneDocument {
            entities: vec![SceneEntity {
                id,
                components: BTreeMap::from([(damage_component_name.clone(), fields)]),
            }],
        };

        let report = load_scene(&mut scratch.engine, &AssetDatabase::new(), &document);
        assert_eq!(report.components, 1, "the component still attaches");
        assert_eq!(
            report.skipped_fields.len(),
            2,
            "both out-of-range values are reported: {:?}",
            report.skipped_fields
        );
        for (field, said) in [("amount", "300"), ("scale", "1e+40")] {
            let skipped_field_entry = report
                .skipped_fields
                .iter()
                .find(|skipped| skipped.contains(&format!("{damage_component_name}.{field} ")))
                .unwrap_or_else(|| panic!("{field} is reported: {:?}", report.skipped_fields));
            assert!(
                skipped_field_entry.contains(said) && skipped_field_entry.contains("does not fit"),
                "{field} is reported with the value and the reason: {skipped_field_entry}"
            );
        }

        // Refused, not narrowed: the component keeps the zero its image was
        // built with, so nothing invents a number the document never said.
        let world = scratch.engine.world_mut();
        let hero = world.entity_by_id(id).expect("the entity exists");
        let damage = world.get_component::<Damage>(hero).expect("it attached");
        assert_eq!(damage.amount, 0, "300 did not wrap to 44");
        assert_eq!(damage.scale, 0.0, "1e40 did not become inf");
    }
}
