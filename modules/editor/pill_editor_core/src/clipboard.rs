//! The JSON documents the editor puts on the clipboard for a copy to write
//! and a paste to read.
//!
//! # Responsibilities
//!
//! - One versioned document that names a component by its registered type
//!   name and a field by its field name. No pointer, registry id or
//!   `ComponentId` is written, so a payload still means the same thing after a
//!   reload and in another process.
//! - Encoding a payload from the live world, and naming every field it cannot
//!   carry ([`EncodedPayload`]).
//! - Turning a payload back into the commands a paste queues
//!   ([`build_paste_plan`]).
//!
//! # Design
//!
//! A field's value is stored exactly the way a scene file stores it
//! ([`pill_engine::encode_field_value`]), so a copy carries what a save would
//! keep. An asset reference travels as the asset's guid. An entity reference
//! travels as the entity's stable id, and each copied entity states its own
//! id. A paste compares the two: a reference to an entity that was copied too
//! points at its pasted copy, and any other reference keeps its target.
//!
//! A field the payload does not carry is one the paste does not touch. A new
//! component then has its default there, and an existing one keeps its value.
//!
//! Encoding needs the world, which the shell does not have. The shell queues a
//! [`ClipboardRequest`] and the executable encodes it at the frame boundary.
//!
//! The clipboard carries this text as plain text too, which is how another
//! editor instance, or a text editor, reads it. That is why the document is
//! JSON and not a binary blob.

// Standard library
use std::collections::HashMap;
use std::fmt::Write as _;

// External crates
use pill_core::telemetry::telemetry_target;
use pill_engine::{
    decode_field_value, encode_field_value, restore_asset_reference, AssetDatabase, AssetManager,
    Engine, Entity, EntityId, FieldValue, ImportRegistry, SavedAssetReference,
    SavedReferenceReader, World,
};
use serde_json::{json, Map, Value};

// Current crate
use crate::editor_state::{ComponentSeed, EditorCommand, EditorSelection, EditorSnapshot};

// =============================================================================
// Constants
// =============================================================================

/// The name of the clipboard format the structured payload is registered
/// under. The executable registers the name with `RegisterClipboardFormatW`
/// and writes the payload in that format beside the plain text.
pub const CLIPBOARD_FORMAT_NAME: &str = "PillEditor.Object";

/// The version of the payload document. A reader refuses any other version.
///
/// Version 1 held each value as a text token and could carry only numbers and
/// booleans.
pub const PAYLOAD_DOCUMENT_VERSION: u64 = 2;

// =============================================================================
// Payload
// =============================================================================

/// One decoded payload document.
///
/// The variant is the document's `kind` member: a copy of entities, of one
/// component, of one field value, or of one asset reference.
#[derive(Clone, Debug, PartialEq)]
pub enum Payload {
    /// One or more entities copied together.
    Entity {
        /// The entities, in the order they were selected.
        entities: Vec<CopiedEntity>,
    },
    /// One component, as the values a paste writes onto an entity.
    Component {
        /// The component's type name and its carried field values.
        component: CopiedComponent,
    },
    /// One field value.
    Field {
        /// Registered component type name.
        component: String,
        /// Field name.
        field: String,
        /// The value, in the form a scene file stores it.
        value: Value,
    },
    /// One asset reference, by project-relative path.
    Asset {
        /// Project-relative path, with forward slashes.
        path: String,
    },
}

impl Payload {
    /// Returns the document's kind tag, for messages.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Entity { .. } => "entity",
            Self::Component { .. } => "component",
            Self::Field { .. } => "field",
            Self::Asset { .. } => "asset",
        }
    }
}

/// One entity in a payload.
#[derive(Clone, Debug, PartialEq)]
pub struct CopiedEntity {
    /// The stable id of the entity the copy was taken from. References inside
    /// the payload name it by this id. The pasted entity gets an id of its own.
    pub id: Option<EntityId>,
    /// The components, each with the field values it carried.
    pub components: Vec<CopiedComponent>,
}

/// One component in a payload: its type name and the fields it carried.
#[derive(Clone, Debug, PartialEq)]
pub struct CopiedComponent {
    /// Registered component type name. This name, not a registry id, is the
    /// key that survives a reload.
    pub type_name: String,
    /// Each carried field's name and its value, in the form a scene file
    /// stores it.
    pub fields: Map<String, Value>,
}

/// A payload document ready for the clipboard, and what it had to leave out.
#[derive(Clone, Debug, PartialEq)]
pub struct EncodedPayload {
    /// The document's text.
    pub document_text: String,
    /// Each component (`type`) and field (`type.field`) that has a value the
    /// document cannot hold. The caller tells the person.
    pub uncarried_identifiers: Vec<String>,
}

// =============================================================================
// Clipboard requests
// =============================================================================

/// The three clipboard commands the Edit menu and the shortcuts run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardAction {
    /// Put the selection on the clipboard.
    Copy,
    /// Put the selection on the clipboard and delete it.
    Cut,
    /// Read the clipboard and apply what it carries.
    Paste,
}

/// What the executable should do with the OS clipboard.
///
/// The shell cannot reach the OS clipboard. It is a reloadable DLL, and the
/// Win32 half belongs to the executable, which is the only binary that names
/// the `windows` crate. The shell therefore queues one of these, and the
/// executable carries it out at the frame boundary, the same way
/// `PanelCommand` and `PendingEditorCommands` queue their work.
#[derive(Clone, Debug, PartialEq)]
pub enum ClipboardRequest {
    /// Write this text to the clipboard, in the registered format and as plain
    /// text.
    Write(String),
    /// Write what `selection` holds ([`encode_selection`]).
    CopySelection {
        /// The selection when the command was given.
        selection: EditorSelection,
        /// Whether to delete the copied entities once the clipboard holds them.
        is_cut: bool,
    },
    /// Read the clipboard and apply it as a paste.
    Read,
}

/// The shell's side of the clipboard: the request it queued and the text the
/// executable last read back.
#[derive(Default)]
pub struct EditorClipboard {
    /// The request waiting for the executable, which takes it at the frame
    /// boundary.
    pub request: Option<ClipboardRequest>,
    /// The last text the executable read from the clipboard, kept even when
    /// the text is not a payload.
    pub last_read_text: String,
}

impl pill_engine::Resource for EditorClipboard {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }
}

impl EditorClipboard {
    /// Takes the waiting request, if there is one.
    pub fn take_request(&mut self) -> Option<ClipboardRequest> {
        self.request.take()
    }
}

/// Reports whether the selection holds something a copy would write.
///
/// The Edit menu's Copy and Cut rows read it. An entity whose detail the
/// snapshot has not captured yet has no payload to offer, so the row stays
/// unavailable until the next capture.
pub fn can_copy(selection: &EditorSelection, snapshot: &EditorSnapshot) -> bool {
    snapshot.primary_entity_detail.is_some() || selection.asset_path().is_some()
}

/// Queues one clipboard command for the executable.
///
/// Returns a one-line summary of what was queued for the caller's log line:
/// what a copy or a cut takes, `read` for a paste, or `None` when a copy or a
/// cut found nothing to write.
pub fn queue_request(
    clipboard: &mut EditorClipboard,
    action: ClipboardAction,
    selection: &EditorSelection,
    snapshot: &EditorSnapshot,
) -> Option<String> {
    if action == ClipboardAction::Paste {
        clipboard.request = Some(ClipboardRequest::Read);
        return Some("read".to_string());
    }
    if !can_copy(selection, snapshot) {
        return None;
    }
    clipboard.request = Some(ClipboardRequest::CopySelection {
        selection: selection.clone(),
        is_cut: action == ClipboardAction::Cut,
    });
    Some(
        match (&snapshot.primary_entity_detail, selection.entities().len()) {
            (Some(_), entity_count) if entity_count > 1 => format!("{entity_count} entities"),
            (Some(detail), _) => {
                let mut selection_summary =
                    format!("entity with {} component(s)", detail.components.len());
                for component in &detail.components {
                    let _ = write!(selection_summary, ", {}", component.type_name);
                }
                selection_summary
            }
            (None, _) => format!("asset {}", selection.asset_path().unwrap_or_default()),
        },
    )
}

/// Builds the recorded step a cut queues: it clears the entity selection and
/// destroys every selected entity.
///
/// The clear comes first so that an undo, which runs backwards, restores the
/// entities before it selects them. `None` means no entity is selected, so
/// there is nothing to delete.
pub fn build_cut_commands(selection: &EditorSelection) -> Option<(Vec<EditorCommand>, String)> {
    let (first_entity, other_entities) = selection.entities().split_first()?;
    let (mut commands, mut label) = crate::entities::build_entity_delete_step(
        *first_entity,
        selection.asset_path().map(str::to_string),
    );
    commands.extend(
        other_entities
            .iter()
            .map(|entity| EditorCommand::DestroyEntity { entity: *entity }),
    );
    if !other_entities.is_empty() {
        label = format!("delete {} entities", selection.entities().len());
    }
    Some((commands, label))
}

// =============================================================================
// Encoding
// =============================================================================

/// Encodes what `selection` holds. Entities win over an asset when both are
/// selected, because a cut deletes the entities. `Ok(None)` means the
/// selection holds nothing a copy could write.
///
/// # Errors
///
/// As [`encode_entities`].
pub fn encode_selection(
    world: &World,
    selection: &EditorSelection,
) -> Result<Option<EncodedPayload>, String> {
    let live_entities: Vec<Entity> = selection
        .entities()
        .iter()
        .copied()
        .filter(|entity| world.is_entity_valid(*entity))
        .collect();
    if !live_entities.is_empty() {
        return encode_entities(world, &live_entities).map(Some);
    }
    Ok(selection.asset_path().map(|asset_path| EncodedPayload {
        document_text: encode_asset(asset_path),
        uncarried_identifiers: Vec::new(),
    }))
}

/// Encodes `entities` with every component that has a field layout.
///
/// # Errors
///
/// Returns a message when an entity is not alive, or when the world has no
/// asset store or no asset types to name references with.
pub fn encode_entities(world: &World, entities: &[Entity]) -> Result<EncodedPayload, String> {
    let mut uncarried_identifiers = Vec::new();
    let mut entity_documents = Vec::with_capacity(entities.len());
    for entity in entities {
        let component_names = world
            .entity_component_names(*entity)
            .ok_or_else(|| format!("entity {entity} is not alive"))?;
        let mut component_documents = Vec::with_capacity(component_names.len());
        for component_name in component_names {
            component_documents.extend(encode_component_document(
                world,
                *entity,
                &component_name,
                &mut uncarried_identifiers,
            )?);
        }
        entity_documents.push(json!({
            "id": world.entity_id(*entity).map(|id| id.to_string()),
            "components": component_documents,
        }));
    }
    Ok(EncodedPayload {
        document_text: build_document("entity", json!({ "entities": entity_documents })),
        uncarried_identifiers,
    })
}

/// Encodes the component `component_name` of `entity`.
///
/// # Errors
///
/// Returns a message when the entity has no such component with a field
/// layout, or when the world has no asset store or no asset types.
pub fn encode_component(
    world: &World,
    entity: Entity,
    component_name: &str,
) -> Result<EncodedPayload, String> {
    let mut uncarried_identifiers = Vec::new();
    let component_document =
        encode_component_document(world, entity, component_name, &mut uncarried_identifiers)?
            .ok_or_else(|| format!("`{component_name}` has no fields to copy"))?;
    Ok(EncodedPayload {
        document_text: build_document("component", json!({ "component": component_document })),
        uncarried_identifiers,
    })
}

/// Encodes the field `field_name` of the component `component_name`.
///
/// # Errors
///
/// Returns a message when the field cannot be read or its value has no saved
/// form, and when the world has no asset store or no asset types.
pub fn encode_field(
    world: &World,
    entity: Entity,
    component_name: &str,
    field_name: &str,
) -> Result<EncodedPayload, String> {
    let (assets, registry) = read_asset_resources(world)?;
    let field_value = world
        .read_component_field_in_full(entity, component_name, field_name)
        .map_err(|error| error.to_string())?;
    let encoded_value = encode_field_value(world, assets, registry, &field_value)
        .ok_or_else(|| format!("`{component_name}.{field_name}` cannot be copied"))?;
    Ok(EncodedPayload {
        document_text: build_document(
            "field",
            json!({
                "component": component_name,
                "field": field_name,
                "value": encoded_value,
            }),
        ),
        uncarried_identifiers: Vec::new(),
    })
}

/// Encodes one asset reference.
pub fn encode_asset(asset_path: &str) -> String {
    build_document("asset", json!({ "path": asset_path }))
}

/// Builds the JSON object for one component: its type name and its carried
/// fields. Returns `None` for a component without a field layout.
///
/// What cannot be carried is added to `uncarried_identifiers`.
///
/// # Errors
///
/// Returns a message when the fields cannot be read, or when the world has no
/// asset store or no asset types.
fn encode_component_document(
    world: &World,
    entity: Entity,
    component_name: &str,
    uncarried_identifiers: &mut Vec<String>,
) -> Result<Option<Value>, String> {
    let (assets, registry) = read_asset_resources(world)?;
    let layout = world
        .resolve_entity_component_id(entity, component_name)
        .and_then(|component_id| world.component_field_layout(component_id))
        .unwrap_or_default();
    if layout.is_empty() {
        uncarried_identifiers.push(component_name.to_owned());
        return Ok(None);
    }
    let field_values = world
        .read_component_fields_in_full(entity, component_name)
        .map_err(|error| error.to_string())?;
    let mut carried_fields = Map::new();
    for (descriptor, field_value) in layout.iter().zip(&field_values) {
        match encode_field_value(world, assets, registry, field_value) {
            Some(encoded_value) => {
                carried_fields.insert(descriptor.name.to_owned(), encoded_value);
            }
            None => uncarried_identifiers.push(format!("{component_name}.{}", descriptor.name)),
        }
    }
    Ok(Some(
        json!({ "type": component_name, "fields": carried_fields }),
    ))
}

/// The asset store and the asset types, which name an asset a field refers to.
///
/// # Errors
///
/// Returns a message naming the one the world does not have.
fn read_asset_resources(world: &World) -> Result<(&AssetManager, &ImportRegistry), String> {
    let assets = world
        .get_resource::<AssetManager>()
        .ok_or("the world has no asset store")?;
    let registry = world
        .get_resource::<ImportRegistry>()
        .ok_or("no asset types are registered")?;
    Ok((assets, registry))
}

/// Builds a document's text from its kind and the object of its own members.
fn build_document(kind: &str, mut members: Value) -> String {
    members["pill"] = json!(PAYLOAD_DOCUMENT_VERSION);
    members["kind"] = json!(kind);
    members.to_string()
}

// =============================================================================
// Decoding
// =============================================================================

/// Decodes a payload document.
///
/// # Errors
///
/// Returns a message when the text is not JSON, or when the document's
/// version is not [`PAYLOAD_DOCUMENT_VERSION`]. It also returns a message when
/// the `kind` member is missing or unknown, when a member the kind needs is
/// missing, and when a component entry is malformed: no type name, or fields
/// that are not an object.
pub fn decode(document_text: &str) -> Result<Payload, String> {
    // Step 1: read the document and refuse anything that is not this version.
    let document: Value = serde_json::from_str(document_text)
        .map_err(|error| format!("payload is not JSON: {error}"))?;
    let version = document.get("pill").and_then(Value::as_u64);
    if version != Some(PAYLOAD_DOCUMENT_VERSION) {
        return Err(format!(
            "payload version {} is not {PAYLOAD_DOCUMENT_VERSION}",
            version.map_or("missing".to_string(), |value| value.to_string())
        ));
    }
    // Step 2: decode the members the kind names.
    let kind = document
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| "payload has no kind".to_string())?;
    match kind {
        "entity" => Ok(Payload::Entity {
            entities: read_member_list(&document, "entities")?
                .iter()
                .map(|entity_document| {
                    Ok(CopiedEntity {
                        id: entity_document
                            .get("id")
                            .and_then(Value::as_str)
                            .and_then(EntityId::parse),
                        components: read_member_list(entity_document, "components")?
                            .iter()
                            .map(decode_component)
                            .collect::<Result<_, String>>()?,
                    })
                })
                .collect::<Result<_, String>>()?,
        }),
        "component" => Ok(Payload::Component {
            component: decode_component(
                document
                    .get("component")
                    .ok_or_else(|| "component payload has no component".to_string())?,
            )?,
        }),
        "field" => Ok(Payload::Field {
            component: read_string_member(&document, "component")?,
            field: read_string_member(&document, "field")?,
            value: document
                .get("value")
                .cloned()
                .ok_or_else(|| "payload has no `value`".to_string())?,
        }),
        "asset" => Ok(Payload::Asset {
            path: read_string_member(&document, "path")?,
        }),
        other => Err(format!("unknown payload kind `{other}`")),
    }
}

/// Decodes one component object. A component with no `fields` member decodes
/// with no fields.
///
/// # Errors
///
/// Returns a message when the object has no `type`, or when `fields` is not an
/// object that names each field.
fn decode_component(component_document: &Value) -> Result<CopiedComponent, String> {
    let type_name = component_document
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| "component has no type".to_string())?
        .to_string();
    let fields = match component_document.get("fields") {
        None => Map::new(),
        Some(Value::Object(fields)) => fields.clone(),
        Some(_) => return Err(format!("the fields of `{type_name}` are not an object")),
    };
    Ok(CopiedComponent { type_name, fields })
}

/// Reads one required list member of a document.
///
/// # Errors
///
/// Returns a message naming the member when it is missing or is not a list.
fn read_member_list<'a>(document: &'a Value, member_name: &str) -> Result<&'a Vec<Value>, String> {
    document
        .get(member_name)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("payload has no `{member_name}`"))
}

/// Reads one required string member of a document.
///
/// # Errors
///
/// Returns a message naming the member when it is missing or is not a string.
fn read_string_member(document: &Value, member_name: &str) -> Result<String, String> {
    document
        .get(member_name)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("payload has no `{member_name}`"))
}

// =============================================================================
// Pasting
// =============================================================================

/// The recorded step one paste produces, and what the paste could not carry.
#[derive(Clone, Debug, PartialEq)]
pub struct PastePlan {
    /// The commands, in the order the batch applies them.
    pub commands: Vec<EditorCommand>,
    /// The history label the step is recorded under.
    pub label: String,
    /// What the paste skipped: a component type (`type`) this build cannot
    /// create, or a field (`type.field`) whose value it cannot write or whose
    /// reference names nothing here. The caller reports them by name.
    pub skipped_component_and_field_identifiers: Vec<String>,
    /// A note for the caller, shown as a notice. An asset paste sets it to the
    /// asset it moved the selection to.
    pub note: String,
}

/// Builds the recorded step a paste applies.
///
/// An entity payload becomes one `CreateEntity` per copied entity. Each one
/// carries a placeholder handle, which the references between the copies name
/// until the entity exists. A component payload becomes an `AddComponent`
/// (only when the entity does not carry the component yet) plus one
/// `SetComponentField` per field. A field payload becomes one
/// `SetComponentField`. An asset payload queues no command, because it only
/// moves the selection.
///
/// A component or a field that cannot be pasted is left out and named in
/// [`PastePlan::skipped_component_and_field_identifiers`]. A field left out
/// keeps its current value, or the component's default when the component is
/// new. An asset the payload names is loaded here, because the field holds a
/// handle to a loaded asset.
///
/// # Errors
///
/// Returns a message when a component payload names a component this build
/// does not register or cannot add, when a component or field payload has no
/// selected entity, when a field payload's value cannot be written, or when
/// the world has no asset store or no asset types.
pub fn build_paste_plan(
    engine: &mut Engine,
    clipboard_payload: &Payload,
    selection: &EditorSelection,
    snapshot: &EditorSnapshot,
) -> Result<PastePlan, String> {
    let is_registered = |type_name: &str| {
        snapshot.components.iter().any(|registered_component| {
            registered_component.type_name == type_name && registered_component.addable
        })
    };
    let mut paste_reader = PasteReader::new(engine)?;
    let (commands, label, note) = match clipboard_payload {
        Payload::Entity { entities } => {
            // Every placeholder exists before the first value is read, so an
            // entity can name one that is pasted after it.
            for (index, copied_entity) in entities.iter().enumerate() {
                if let Some(id) = copied_entity.id {
                    paste_reader
                        .placeholders_by_id
                        .insert(id, build_placeholder(index));
                }
            }
            let mut commands = Vec::with_capacity(entities.len());
            for (index, copied_entity) in entities.iter().enumerate() {
                let mut component_seeds = Vec::with_capacity(copied_entity.components.len());
                for component in &copied_entity.components {
                    if !is_registered(&component.type_name)
                        || !paste_reader.can_build(&component.type_name)
                    {
                        paste_reader
                            .skipped_identifiers
                            .push(component.type_name.clone());
                        continue;
                    }
                    component_seeds.push(ComponentSeed {
                        type_name: component.type_name.clone(),
                        fields: paste_reader.read_component_fields(component),
                    });
                }
                commands.push(EditorCommand::CreateEntity {
                    components: component_seeds,
                    placeholder: Some(build_placeholder(index)),
                });
            }
            let label = match entities.len() {
                1 => "paste entity".to_string(),
                entity_count => format!("paste {entity_count} entities"),
            };
            (commands, label, String::new())
        }
        Payload::Component { component } => {
            if !is_registered(&component.type_name) {
                return Err(format!(
                    "no component named `{}` is loaded",
                    component.type_name
                ));
            }
            let Some(entity) = selection.primary_entity() else {
                return Err("paste a component onto a selected entity".to_string());
            };
            // An entity that already carries the component takes the payload's
            // values over it. `AddComponent` is only for an entity that does
            // not, because attaching a component twice fails. One failed
            // command stops the batch from being recorded, so the step could
            // not be undone.
            let already_carries_component = paste_reader
                .engine
                .world()
                .resolve_entity_component_id(entity, &component.type_name)
                .is_some();
            let mut commands = Vec::new();
            if !already_carries_component {
                commands.push(EditorCommand::AddComponent {
                    entity,
                    component: component.type_name.clone(),
                });
            }
            for (field, value) in paste_reader.read_component_fields(component) {
                commands.push(EditorCommand::SetComponentField {
                    entity,
                    component: component.type_name.clone(),
                    field,
                    value,
                });
            }
            (
                commands,
                format!("paste {}", component.type_name),
                String::new(),
            )
        }
        Payload::Field {
            component,
            field,
            value,
        } => {
            let Some(entity) = selection.primary_entity() else {
                return Err("paste a value onto a selected entity".to_string());
            };
            let field_value = paste_reader.read_field(component, field, value)?;
            (
                vec![EditorCommand::SetComponentField {
                    entity,
                    component: component.clone(),
                    field: field.clone(),
                    value: field_value,
                }],
                format!("paste {component}.{field}"),
                String::new(),
            )
        }
        Payload::Asset { path } => (
            Vec::new(),
            "paste asset".to_string(),
            format!("asset {path}"),
        ),
    };
    Ok(PastePlan {
        commands,
        label,
        skipped_component_and_field_identifiers: paste_reader.skipped_identifiers,
        note,
    })
}

/// The handle that stands for the copied entity at `index` until the paste has
/// created it. A world hands its slots out from zero, so no live entity has
/// one of these.
fn build_placeholder(index: usize) -> Entity {
    Entity::from_raw(Entity::NULL.id() - 1 - index as u64, 0)
}

/// Reads the values of one payload against a world.
struct PasteReader<'a> {
    /// The engine the payload is pasted into.
    engine: &'a mut Engine,
    /// The asset types that can be loaded.
    registry: ImportRegistry,
    /// The index guids are looked up in.
    database: AssetDatabase,
    /// The placeholder of each entity that was copied, by its id.
    placeholders_by_id: HashMap<EntityId, Entity>,
    /// The field being read, as `type.field`.
    field_identifier: String,
    /// What was left out so far.
    skipped_identifiers: Vec<String>,
}

impl<'a> PasteReader<'a> {
    /// A reader for `engine`'s world.
    ///
    /// # Errors
    ///
    /// Returns a message when the world has no asset store or no asset types.
    fn new(engine: &'a mut Engine) -> Result<Self, String> {
        let world = engine.world();
        let registry = read_asset_resources(world)?.1.clone();
        let database = world
            .get_resource::<AssetDatabase>()
            .cloned()
            .unwrap_or_default();
        Ok(Self {
            engine,
            registry,
            database,
            placeholders_by_id: HashMap::new(),
            field_identifier: String::new(),
            skipped_identifiers: Vec::new(),
        })
    }

    /// Whether a component of this type can be made from field values.
    fn can_build(&self, component_name: &str) -> bool {
        self.engine
            .world()
            .build_component_image(component_name, &[])
            .is_ok()
    }

    /// The values of a component's carried fields. One that cannot be written
    /// is left out and named.
    fn read_component_fields(&mut self, component: &CopiedComponent) -> Vec<(String, FieldValue)> {
        let mut field_values = Vec::with_capacity(component.fields.len());
        for (field_name, encoded_value) in &component.fields {
            match self.read_field(&component.type_name, field_name, encoded_value) {
                Ok(field_value) => field_values.push((field_name.clone(), field_value)),
                Err(message) => {
                    pill_core::debug!(
                        target: telemetry_target::EDITOR,
                        error = message.as_str(),
                        "pasted field skipped"
                    );
                    self.skipped_identifiers
                        .push(format!("{}.{field_name}", component.type_name));
                }
            }
        }
        field_values
    }

    /// The value one field takes from the payload.
    ///
    /// # Errors
    ///
    /// Returns a message naming the field when the component has no such field,
    /// or when the value does not have the field's shape.
    fn read_field(
        &mut self,
        component_name: &str,
        field_name: &str,
        encoded_value: &Value,
    ) -> Result<FieldValue, String> {
        let field_identifier = format!("{component_name}.{field_name}");
        // Step 1: look the field's shape up.
        let world = self.engine.world();
        let component_id = world
            .resolve_component_id_by_name_any(component_name)
            .ok()
            .flatten()
            .ok_or_else(|| format!("no component named `{component_name}` is loaded"))?;
        let type_tag = world
            .component_field_layout(component_id)
            .and_then(|layout| layout.iter().find(|field| field.name == field_name))
            .map(|field| field.type_tag)
            .ok_or_else(|| format!("there is no field `{field_identifier}`"))?;
        let list_element = world.list_element(component_id, field_name).cloned();
        // Step 2: read the value, resolving the references in it.
        self.field_identifier.clone_from(&field_identifier);
        let field_value = decode_field_value(type_tag, list_element.as_ref(), encoded_value, self)
            .map_err(|reason| format!("`{field_identifier}` {reason}"))?;
        // Step 3: let the field layer check it now. A value refused while the
        // step applies would fail the whole entity, not this field alone.
        if self.can_build(component_name) {
            self.engine
                .world()
                .build_component_image(
                    component_name,
                    &[(field_name.to_owned(), field_value.clone())],
                )
                .map_err(|error| error.to_string())?;
        }
        Ok(field_value)
    }

    /// Names the field being read as one that lost something, once.
    fn report_loss(&mut self) {
        if self.skipped_identifiers.last() != Some(&self.field_identifier) {
            self.skipped_identifiers.push(self.field_identifier.clone());
        }
    }
}

impl SavedReferenceReader for PasteReader<'_> {
    fn read_asset(&mut self, saved_asset_reference: &SavedAssetReference) -> FieldValue {
        let assets = self
            .engine
            .world_mut()
            .get_resource_mut::<AssetManager>()
            .expect("the asset store was found when the reader was made");
        // An asset built in code has a guid but no file, so only the store
        // knows it.
        if let Some((asset_type, _name, index, generation)) = self
            .registry
            .loaded_by_guid(assets, saved_asset_reference.guid)
        {
            return FieldValue::Asset {
                asset_type: Some(asset_type),
                index,
                generation,
            };
        }
        let field_value = restore_asset_reference(
            assets,
            &self.database,
            &self.registry,
            saved_asset_reference,
        );
        if field_value.references_nothing() {
            self.report_loss();
        }
        field_value
    }

    fn read_entity(&mut self, saved_id: EntityId) -> FieldValue {
        let referenced_entity = self
            .placeholders_by_id
            .get(&saved_id)
            .copied()
            .or_else(|| self.engine.world().entity_by_id(saved_id));
        if referenced_entity.is_none() {
            self.report_loss();
        }
        let entity = referenced_entity.unwrap_or(Entity::NULL);
        FieldValue::Entity {
            id: entity.id(),
            generation: entity.generation(),
        }
    }

    fn report_partial_loss(&mut self, _reason: String) {
        self.report_loss();
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod clipboard_tests;
