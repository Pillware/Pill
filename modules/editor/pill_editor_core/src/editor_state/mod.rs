//! The editor's own view of the engine's state, and the commands that edit it.
//!
//! This module uses `pill_engine` directly. `pill_development_host` only hands
//! the engine over, through `DevHost::engine()` and `DevHost::engine_mut()`.
//!
//! # Responsibilities
//!
//! - Own the tiered [`EditorSnapshot`] types rebuilt from a live `&Engine`.
//! - Own the [`EditorCommand`] types and the applier that runs one batch.
//! - Own the shared [`EditorSelection`] and the armed [`EntityPickRequest`],
//!   the two world resources the editor reads and writes.
//!
//! # Design
//!
//! - **Reads** are tiered snapshots ([`EditorSnapshot`]) rebuilt from a live
//!   `&Engine` at the frame boundary. A capture reads its entity and component
//!   rows from the live engine instead of keeping them in a cache, so a hot
//!   reload cannot leave stale rows behind. Components are addressed by name
//!   and looked up again on every capture.
//! - **Mutations** are queued [`EditorCommand`]s applied at the frame
//!   boundary, before the frame runs. Each command's engine change is all or
//!   nothing, and a failure comes back as an `(index, message)` pair for the
//!   Console panel. The asset-file commands are the exception, because a
//!   filesystem is not a transaction. They copy, write and remove files, try a
//!   rollback when a later step fails, and name every file the rollback could
//!   not take back.

// Standard library
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

// External crates
use pill_core::telemetry::telemetry_target;
use pill_engine::component_registry::ComponentFieldDescriptor;
use pill_engine::{Engine, Entity, FieldValue, RunPhase, SystemOwner};

// Current crate
use command::CommandOutcome;
pub use command::{CommandFamily, EditorCommand, RecordedApplyOutcome};

mod apply;
mod command;
mod systems_cache;
pub use systems_cache::SystemsCache;

// =============================================================================
// Batch observers
// =============================================================================

/// Receives each command a batch applied, for the editor API's callbacks.
///
/// The drain implements this with its hook session; every other caller uses
/// [`NoopObserver`], so it records no follow-ups.
pub(crate) trait CommandObserver {
    /// Called after one command applied successfully.
    fn after_command(
        &mut self,
        engine: &mut Engine,
        command_index: usize,
        command: &EditorCommand,
        inverse_command: Option<&EditorCommand>,
    );

    /// Takes the commands a callback queued for the command just reported.
    fn take_followup_commands(&mut self) -> Vec<EditorCommand>;
}

/// The observer that does nothing: the form [`EditorCommand::apply_recorded`]
/// uses.
pub(crate) struct NoopObserver;

impl CommandObserver for NoopObserver {
    fn after_command(
        &mut self,
        _engine: &mut Engine,
        _command_index: usize,
        _command: &EditorCommand,
        _inverse_command: Option<&EditorCommand>,
    ) {
    }

    fn take_followup_commands(&mut self) -> Vec<EditorCommand> {
        Vec::new()
    }
}

// =============================================================================
// Constants
// =============================================================================

/// How many selected entities the snapshot captures a detail for.
///
/// A larger selection still edits the primary entity and the entities it has
/// details for. The cap keeps a Ctrl+A over a large scene from rebuilding
/// hundreds of component views every frame.
pub const SELECTED_DETAILS_MAX: usize = 64;

/// The Assets panel's second root: the folder that holds every extension's
/// read-only resources. It sits beside the project's own tree, not inside it.
pub const EXTENSIONS_ROOT: &str = "extensions";

/// The listing label a folder row carries. Every other label is a file's type.
pub const FOLDER_KIND: &str = "folder";

// =============================================================================
// Types
// =============================================================================

/// One line of the Hierarchy list. It is cheap to build and is rebuilt on
/// every refresh.
#[derive(Clone, Debug, PartialEq)]
pub struct EntityListEntry {
    /// The generation-tagged handle, which is also how the selection names an
    /// entity.
    pub entity: Entity,
    /// `"{id}v{generation}"` display label.
    pub display_label: String,
    /// Number of components attached.
    pub component_count: usize,
    /// Joined component type names, for the list subtitle.
    pub archetype_label: String,
    /// One owned stored type name per attached component, in the order the
    /// entity's archetype holds them. The Entities row draws one icon per name.
    pub component_types: Vec<String>,
}

impl EntityListEntry {
    /// The label one entity is listed and referenced by.
    ///
    /// The Hierarchy list, an entity reference row and the picker all name an
    /// entity this way, so a reference reads the same wherever it is shown.
    pub fn display_label_of(entity: Entity) -> String {
        format!("{}v{}", entity.id(), entity.generation())
    }
}

/// One field of a component's layout, as the editor's own snapshot keeps it.
///
/// The registry's [`ComponentFieldDescriptor`] borrows the field's name and its
/// decorators from the module that declared them. A module can be unloaded
/// between two captures, for example when a project module is reloaded. This
/// type owns both, so nothing reachable from [`EditorSnapshot`] keeps an
/// unloaded module's data alive.
#[derive(Clone, Debug, PartialEq)]
pub struct ComponentFieldView {
    /// The field's registered name.
    pub name: String,
    /// The presentation decorators the field declared, in declaration order.
    pub decorators: Vec<pill_engine::component_registry::FieldDecorator>,
}

impl ComponentFieldView {
    /// Builds the editor's own copy of one registry descriptor.
    ///
    /// It copies the two things the editor reads from the descriptor, so the
    /// snapshot does not borrow from the registry.
    fn from_descriptor(descriptor: &ComponentFieldDescriptor) -> Self {
        Self {
            name: descriptor.name.to_string(),
            decorators: descriptor.decorators.to_vec(),
        }
    }
}

/// One attached component of the selected entity, with its current values.
#[derive(Clone, Debug, PartialEq)]
pub struct ComponentView {
    /// Registered component type name (the stable cross-reload key).
    pub type_name: String,
    /// Whether the component is persistable (schema-migrated across reloads).
    pub persistable: bool,
    /// Whether the component has a non-empty field layout and is editable.
    pub editable: bool,
    /// The field layout, owned by this view. The module that declared it may
    /// be unloaded before the next capture.
    pub fields: Vec<ComponentFieldView>,
    /// One current value per field, parallel to `fields`.
    pub field_values: Vec<FieldValue>,
    /// What each asset reference field names, parallel to `field_values`.
    ///
    /// It holds `None` for a field that is not an asset reference. The labels
    /// are resolved when the view is captured, because the shell cannot read
    /// the asset store.
    pub asset_labels: Vec<Option<AssetReferenceLabel>>,
    /// What each entity reference field names, parallel to `field_values`.
    ///
    /// It holds `None` for a field that is not an entity reference. The labels
    /// are resolved when the view is captured, for the same reason.
    pub entity_labels: Vec<Option<EntityReferenceLabel>>,
}

/// One component to place on a newly created entity.
#[derive(Clone, Debug, PartialEq)]
pub struct ComponentSeed {
    /// Registered component type name.
    pub type_name: String,
    /// Field values to write over the zero-initialised image. Fields left out
    /// stay zero.
    pub fields: Vec<(String, FieldValue)>,
}

/// One entry of the Inspector's "add component" picker.
#[derive(Clone, Debug, PartialEq)]
pub struct RegisteredComponent {
    /// Registered type name (the stable cross-reload key).
    pub type_name: String,
    /// True when some generation of this type has a non-empty field layout,
    /// so the editor can zero-initialise an image of it.
    pub addable: bool,
}

/// What an asset reference field currently names, as the Inspector shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssetReferenceLabel {
    /// The field is cleared and holds the invalid handle.
    Unset,
    /// The field addresses a live asset, named by its path (or the name its
    /// creator gave it).
    Named(String),
    /// The field addresses a live asset that has no name.
    Unnamed,
    /// The field addresses nothing live, because the asset was removed or the
    /// handle is stale.
    Missing,
}

impl AssetReferenceLabel {
    /// Returns the label of an asset value, read through the world's import
    /// registry.
    pub fn from_field_value(world: &pill_engine::World, field_value: &FieldValue) -> Option<Self> {
        let FieldValue::Asset {
            asset_type,
            index,
            generation,
        } = field_value
        else {
            return None;
        };
        if (*index, *generation) == (u32::MAX, u32::MAX) {
            return Some(Self::Unset);
        }
        let asset_identity = asset_type.as_deref().and_then(|asset_type| {
            let import_registry = world.get_resource::<pill_engine::ImportRegistry>()?;
            let asset_manager = world.get_resource::<pill_engine::AssetManager>()?;
            import_registry.asset_identity(asset_manager, asset_type, *index, *generation)
        });
        Some(match asset_identity {
            Some(identity) => match identity.name {
                Some(name) => Self::Named(name),
                None => Self::Unnamed,
            },
            None => Self::Missing,
        })
    }

    /// Returns the text the Inspector draws for this asset label.
    pub fn text(&self) -> &str {
        match self {
            Self::Unset => "None",
            Self::Named(name) => name,
            Self::Unnamed => "(unnamed)",
            Self::Missing => "(missing)",
        }
    }
}

/// What an entity reference field currently names, as the Inspector shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntityReferenceLabel {
    /// The field is cleared and holds the null handle.
    Unset,
    /// The field addresses a live entity, shown by its Hierarchy label.
    Live(String),
    /// The field addresses nothing live. The entity was destroyed, or the
    /// handle names a slot whose occupant has since been replaced.
    Missing,
}

impl EntityReferenceLabel {
    /// Returns the label of an entity value, checked against the world.
    pub fn from_field_value(world: &pill_engine::World, field_value: &FieldValue) -> Option<Self> {
        let FieldValue::Entity { id, generation } = field_value else {
            return None;
        };
        let entity = Entity::from_raw(*id, *generation);
        if entity.is_null() {
            return Some(Self::Unset);
        }
        Some(if world.is_entity_valid(entity) {
            Self::Live(EntityListEntry::display_label_of(entity))
        } else {
            Self::Missing
        })
    }

    /// The text the Inspector draws for this label.
    pub fn text(&self) -> &str {
        match self {
            Self::Unset => "None",
            Self::Live(display) => display,
            Self::Missing => "(missing)",
        }
    }
}

/// The field an armed entity reference row waits for a scene click to name,
/// together with the entity it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntityPickTarget {
    /// The entity the field belongs to.
    pub entity: Entity,
    /// Registered component type name.
    pub component_type_name: String,
    /// Field name.
    pub field_name: String,
}

/// The world resource that carries an armed entity pick.
///
/// The Inspector row arms it through [`EditorCommand::ArmEntityPick`], and the
/// executable that answers scene picks reads it. The shell draws the rows and
/// has no world, while the picking code lives in the executable, so a world
/// resource is the one place both can reach.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EntityPickRequest {
    /// The field the next scene click should name, if a row is waiting.
    pub target: Option<EntityPickTarget>,
}

impl EntityPickRequest {
    /// Takes the armed target and leaves the request clear.
    ///
    /// The click that answers the request is the only caller that consumes it.
    pub fn take(&mut self) -> Option<EntityPickTarget> {
        self.target.take()
    }
}

impl pill_engine::Resource for EntityPickRequest {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }
}

/// The expensive tier of the snapshot, built only for the selected entities.
#[derive(Clone, Debug, PartialEq)]
pub struct EntityDetail {
    /// The entity this detail describes.
    pub entity: Entity,
    /// Every attached component with its current field values.
    pub components: Vec<ComponentView>,
}

/// One row of the Systems tab.
#[derive(Clone, Debug, PartialEq)]
pub struct SystemSummary {
    /// Registration index, which is the unambiguous key for a toggle.
    pub index: usize,
    /// Registration name.
    pub name: String,
    /// Human label of the owning module: `"project"`, `"project editor"`,
    /// `"engine"`, `"renderer"` or the extension module's name.
    pub owner_label: String,
    /// What registered the system, which decides the section the tab lists it
    /// under.
    pub system_owner: SystemOwner,
    /// Whether the system participates in frame execution.
    pub enabled: bool,
    /// The phase of the frame the system runs in.
    pub phase: RunPhase,
    /// Sort key within the phase.
    pub order: i32,
    /// Whether the system also runs in edit mode, and while paused.
    pub run_in_edit_mode: bool,
    /// Whether the system uses commands, which needs exclusive world access.
    pub uses_commands: bool,
    /// The names of the components the system reads, sorted.
    pub component_reads: Arc<[String]>,
    /// The names of the components the system writes, sorted.
    pub component_writes: Arc<[String]>,
    /// The names of the resources the system reads, sorted.
    pub resource_reads: Arc<[String]>,
    /// The names of the resources the system writes, sorted.
    pub resource_writes: Arc<[String]>,
    /// Whether a hot-patch dispatch slot exists (host built with the engine's
    /// `development` feature).
    pub hot_patchable: bool,
    /// Whether another system shares this name.
    pub name_is_ambiguous: bool,
}

/// What a listing row is: a folder, or the type the host's listing reported
/// for the file.
///
/// The kind is parsed once, where the snapshot is built, and every branch that
/// cares asks this type. A misspelt label therefore cannot quietly reclassify
/// a row, which would let Rename and Delete queue a move against a directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssetKind {
    /// A directory: the tree expands it, the grid opens it, and no toolbar
    /// action writes to it.
    Folder,
    /// A file's type, as the host reported it: `Texture`, `file`, or a
    /// registered path like `pill_rendering::Material`.
    Type(String),
}

impl AssetKind {
    /// Parses a listing label into the kind it names.
    ///
    /// [`FOLDER_KIND`] is the folder; any other label spells a type path.
    pub fn parse(listing_label: &str) -> Self {
        if listing_label == FOLDER_KIND {
            Self::Folder
        } else {
            Self::Type(listing_label.to_string())
        }
    }

    /// Returns whether the row is a directory.
    pub fn is_folder(&self) -> bool {
        matches!(self, Self::Folder)
    }

    /// Returns the label a dump, a scripted channel or a panel row prints:
    /// [`FOLDER_KIND`] or the type path.
    pub fn text(&self) -> &str {
        match self {
            Self::Folder => FOLDER_KIND,
            Self::Type(path) => path,
        }
    }

    /// Returns the type name's last `::` segment, which is what a preview and
    /// a picker compare. It is `None` for a folder, which has no type.
    pub fn type_leaf(&self) -> Option<&str> {
        match self {
            Self::Folder => None,
            Self::Type(path) => Some(path.rsplit("::").next().unwrap_or(path)),
        }
    }
}

/// One row of the Assets panel: a file or folder the browser knows about.
#[derive(Clone, Debug, PartialEq)]
pub struct AssetListing {
    /// The root the row came from. It is empty for the project's own `res`,
    /// and otherwise the name of the module whose read-only resources the row
    /// belongs to. A root's own row has an empty [`Self::path`].
    pub root: String,
    /// The path within its root, forward slashes.
    pub path: String,
    /// Whether the row is one of a module's resources: listed and inspected,
    /// never written.
    pub read_only: bool,
    /// What the row is: a folder, or the file's type.
    pub kind: AssetKind,
    /// Whether the entry is a standalone asset (it holds its own header).
    pub standalone: bool,
    /// Whether a `.meta` sidecar, or a standalone header, carries a guid.
    /// A sourced file without one can get a written sidecar.
    pub has_meta: bool,
    /// The asset's guid when the file names one, in its sidecar or its own
    /// header. A settings document's reference writes this value, and it is
    /// the key that names the asset behind such a reference.
    pub guid: Option<String>,
    /// The path of the asset that holds this file's guid, when the file was
    /// refused because it claims a guid another file already has. A reference
    /// by that guid finds the other file.
    pub guid_owner: Option<String>,
}

impl AssetListing {
    /// Returns the row as the tree and the grid name it.
    ///
    /// A project row is its [`Self::path`]. An extension's row is
    /// `extensions/<root>/<path>`, or just `extensions/<root>` for the root's
    /// own row.
    ///
    /// Project rows keep their plain path, so a selection, a command and a
    /// scripted verb name a project asset by the path it carries. Extension
    /// rows sit under [`EXTENSIONS_ROOT`], which is a root of the panel in its
    /// own right and never a folder inside the project's tree.
    pub fn key(&self) -> String {
        if self.root.is_empty() {
            self.path.clone()
        } else if self.path.is_empty() {
            format!("{EXTENSIONS_ROOT}/{}", self.root)
        } else {
            format!("{EXTENSIONS_ROOT}/{}/{}", self.root, self.path)
        }
    }
}

/// An asset the store holds that has no file of the project's behind it.
/// Examples are a rendering chain's built-in passes, the renderer's default material, and
/// a pass a module builds in code.
///
/// A picker offers these beside the listing's rows and badges them as the
/// engine's. No directory walk can find them, and a document that references
/// one names its guid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineAsset {
    /// The registered type name a picker matches on, as a listing row's
    /// [`AssetListing::kind`].
    pub type_name: String,
    /// The name the store holds it under (`pill.pbr.opaque`).
    pub name: String,
    /// Its guid: what a picker writes, because no path names it.
    pub guid: Option<String>,
}

/// One standalone asset type that a new file can be created for. It is a row
/// of the create dialog, built straight from the loaded modules'
/// registrations.
#[derive(Clone, Debug, PartialEq)]
pub struct StandaloneAssetType {
    /// The registered type name, written to the file's `asset_type`.
    pub type_name: String,
    /// The last `::` segment of the type name, for the dialog row.
    pub display_name: String,
    /// The file extension, without the dot.
    pub extension: String,
}

/// The selected asset's detail for the Inspector: its row data
/// and the import settings document the editable rows build on.
#[derive(Clone, Debug, PartialEq)]
pub struct AssetDetail {
    /// The listing row the detail was captured from. Its
    /// [`AssetListing::key`] is the selection identity the Inspector matches
    /// on, so the detail carries the row itself rather than copies of its
    /// fields.
    pub listing_row: AssetListing,
    /// The import settings document: a standalone asset's body, or the
    /// sidecar's `settings`. It is `None` for folders and unknown extensions.
    pub import_settings_document: Option<serde_json::Value>,
    /// The reference fields the asset's type declares, expanded: one entry per
    /// picker the Inspector draws, whether or not the document binds it yet.
    pub references: Vec<AssetReferenceField>,
    /// How the asset's document fields draw, as the type declared them: a range
    /// draws as a slider, a tooltip as the label's hover text. Empty for a
    /// type that declares none.
    pub decorators: Vec<AssetFieldDecorator>,
}

/// One field decorator an asset type declares, as the Inspector reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct AssetFieldDecorator {
    /// The document key the decorator applies to.
    pub key: String,
    /// How the row draws.
    pub decorator: pill_engine::FieldDecorator,
}

impl AssetFieldDecorator {
    /// The decorator declared for `key`, if the type declared one.
    pub fn find<'a>(
        decorators: &'a [Self],
        document_key: &str,
    ) -> Option<&'a pill_engine::FieldDecorator> {
        decorators.iter().find_map(|asset_field_decorator| {
            (asset_field_decorator.key == document_key).then_some(&asset_field_decorator.decorator)
        })
    }
}

/// One reference field of an asset's settings, as the Inspector draws it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetReferenceField {
    /// The settings key the edit writes: a field name such as `shader`,
    /// `textures.<slot>`, or `passes[<index>]`.
    pub key: String,
    /// The registered type name its picker offers, as a listing row's kind.
    pub target_type_name: String,
    /// The guid the document holds now, when it holds one.
    pub guid: Option<String>,
    /// Whether the document writes `{ "guid": … }` (a named reference) rather
    /// than a bare guid string (a texture slot).
    pub nested: bool,
    /// What the row reads for the asset the guid names: its path when the
    /// listing holds it. Otherwise it is the name the store loaded the asset
    /// under, because a rendering chain's built-in passes have no file of their own. It
    /// is `None` when neither knows the guid.
    pub label: Option<String>,
}

impl AssetDetail {
    /// Returns the asset as the tree, the grid and the selection name it: the
    /// row's own key, so a detail and the row it came from cannot disagree.
    pub fn key(&self) -> String {
        self.listing_row.key()
    }
}

/// Why an element click could not become a selection.
///
/// Both variants are refusals the editor logs by name: the click changes
/// nothing, and the person is told which kinds or entities it would have
/// mixed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ElementClickRefusal {
    /// An extend or range click named a kind the selection does not hold.
    KindMismatch {
        /// The kind the selection holds.
        selected: String,
        /// The kind the clicked element belongs to.
        clicked: String,
    },
    /// The click would have put two entities in one element selection.
    OtherEntity,
}

impl fmt::Display for ElementClickRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ElementClickRefusal::KindMismatch { selected, clicked } => write!(
                formatter,
                "the selection holds {selected}s; a click cannot extend it with a {clicked}"
            ),
            ElementClickRefusal::OtherEntity => {
                write!(formatter, "an element selection belongs to one entity")
            }
        }
    }
}

/// What a click on an entity row means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionClick {
    /// Replace the selection with the clicked entity.
    Reset,
    /// Add the clicked entity to the selection (Ctrl).
    Add,
    /// Select every row between the primary and the clicked one (Shift).
    Range,
}

impl SelectionClick {
    /// What a click means with these modifiers held: Shift selects a range,
    /// Control adds to the selection, and a plain click resets it.
    ///
    /// Shift wins over Control because a range needs an anchor, and a set that
    /// both extends and ranges has no meaning. The scene's element presses and
    /// the shell's row clicks take their meaning from this one rule.
    pub fn from_modifiers(shift_held: bool, control_held: bool) -> SelectionClick {
        if shift_held {
            SelectionClick::Range
        } else if control_held {
            SelectionClick::Add
        } else {
            SelectionClick::Reset
        }
    }
}

/// The one subject the Inspector draws, derived from [`EditorSelection`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InspectorState {
    /// Nothing is selected.
    None,
    /// The primary of the selected entity set.
    Entity(Entity),
    /// The selected asset's project-relative path.
    Asset(String),
    /// The selected world resource's stable name.
    Resource(String),
}

/// The editor's shared selection, read by every data panel and by the scene.
///
/// It holds at most one subject: an entity set, an asset or a resource.
/// Selecting one subject clears the others, through [`Self::set_entities`]
/// with a non-empty set, [`Self::select_only`], [`Self::add_entity`],
/// [`Self::select_asset`] and [`Self::select_resource`]. The Hierarchy and the
/// viewports select entities, the Assets panel selects files, and the
/// Inspector draws the one subject [`Self::inspector_state`] names.
///
/// The entity slot is a **set**. The last entity in it is the primary: the
/// one the gizmo acts on, the one the scene outlines most brightly and the one
/// the Inspector edits first. Ctrl extends the set, Shift extends it over the
/// Entities list's range, and a plain click replaces it.
///
/// The element slot is the sub-entity counterpart a tool fills, and it stands
/// apart from the three subjects: it names one entity's elements of one kind
/// (see [`ElementSelection`]), and an entity, asset or resource pick clears it
/// because a new subject means a new set of elements.
///
/// The slots are written through the methods that enforce the rule; they stay
/// readable through [`Self::asset_path`] and [`Self::resource_name`]. A stored
/// state may
/// name more than one subject, which [`Self::restore`] recreates and
/// [`Self::inspector_state`] resolves in a fixed order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditorSelection {
    /// The selected entities, in the order they were selected. The last one is
    /// the primary.
    entities: Vec<Entity>,
    /// The selected asset's project-relative path, when one is selected.
    asset_path: Option<String>,
    /// The selected world resource's stable name, when one is selected.
    resource_name: Option<String>,
    /// The selected elements of one entity, when a tool has them selected.
    elements: ElementSelection,
}

/// One element of one entity: what a tool reports and the selection stores.
///
/// The id is the tool's own and stays valid while the component it belongs to
/// is unchanged; the entity is part of the key because element ids are only
/// unique within one entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ElementRef {
    /// The entity the element belongs to.
    pub entity: Entity,
    /// The tool's own id for the element.
    pub id: u64,
}

/// The editor's element slot: the selected elements of one entity, all of one
/// kind.
///
/// The kind lives beside the elements rather than inside each one, so "one kind
/// per selection" is a property of the value. A set that names more than one
/// entity is refused by [`ElementSelection::set`], which the editor's own
/// writes to the slot go through.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ElementSelection {
    /// The kind every element in [`Self::elements`] belongs to. Empty when
    /// nothing is selected.
    kind: String,
    /// The selected elements, in the order they were selected.
    elements: Vec<ElementRef>,
}

impl ElementSelection {
    /// The kind the selection is limited to, or `""` when nothing is selected.
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// The selected elements, in the order they were selected.
    pub fn elements(&self) -> &[ElementRef] {
        &self.elements
    }

    /// The selected elements, so a restore can follow them to a fresh entity
    /// handle.
    pub fn elements_mut(&mut self) -> &mut [ElementRef] {
        &mut self.elements
    }

    /// Whether no element is selected.
    pub fn is_empty(&self) -> bool {
        self.elements.is_empty()
    }

    /// The entity every selected element belongs to, when anything is selected.
    pub fn element_owner(&self) -> Option<Entity> {
        self.elements.first().map(|element| element.entity)
    }

    /// Whether `id` on `entity` is selected.
    pub fn contains(&self, entity: Entity, id: u64) -> bool {
        self.elements
            .iter()
            .any(|element| element.entity == entity && element.id == id)
    }

    /// Replaces the slot with `elements` of one kind.
    ///
    /// Returns `false` and changes nothing when the elements name more than one
    /// entity: element ids are only unique within one entity, so a mixed set
    /// could not be read back. The caller reports the refusal.
    pub fn set(&mut self, element_kind: String, elements: Vec<ElementRef>) -> bool {
        let mut element_owners = elements.iter().map(|element| element.entity);
        if let Some(first) = element_owners.next() {
            if element_owners.any(|entity| entity != first) {
                return false;
            }
        }
        self.kind = element_kind;
        self.elements = elements;
        true
    }

    /// Drops every selected element and the kind with them.
    pub fn clear(&mut self) {
        self.kind.clear();
        self.elements.clear();
    }
}

impl EditorSelection {
    /// Returns the entity set a click produces, given the list's own row
    /// order.
    ///
    /// The function is pure, so the shell (which reads the modifiers) and the
    /// scripted channel (which names the mode) share one rule for what a click
    /// means. A range click needs the primary as its anchor and both rows
    /// present in `hierarchy_rows`. Without them it behaves like a plain click.
    pub fn entities_for_click(
        &self,
        click: SelectionClick,
        clicked_entity: Entity,
        hierarchy_rows: &[Entity],
    ) -> Vec<Entity> {
        match click {
            SelectionClick::Reset => vec![clicked_entity],
            SelectionClick::Add => {
                let mut entities: Vec<Entity> = self
                    .entities
                    .iter()
                    .copied()
                    .filter(|selected| *selected != clicked_entity)
                    .collect();
                entities.push(clicked_entity);
                entities
            }
            SelectionClick::Range => {
                let anchor = self.primary_entity();
                let indices = anchor
                    .and_then(|anchor| hierarchy_rows.iter().position(|row| *row == anchor))
                    .zip(hierarchy_rows.iter().position(|row| *row == clicked_entity));
                match indices {
                    Some((anchor_index, entity_index)) => {
                        let (first_index, last_index) = if anchor_index <= entity_index {
                            (anchor_index, entity_index)
                        } else {
                            (entity_index, anchor_index)
                        };
                        hierarchy_rows[first_index..=last_index].to_vec()
                    }
                    // A range needs an anchor that the list shows. Without one
                    // the click is a plain one.
                    None => vec![clicked_entity],
                }
            }
        }
    }

    /// Returns the entity the gizmo acts on and the Inspector edits first,
    /// which is the one selected last.
    pub fn primary_entity(&self) -> Option<Entity> {
        self.entities.last().copied()
    }

    /// Returns the element set a click produces, given the tool's report
    /// order.
    ///
    /// This follows the entity click's rule, with one extra condition: an
    /// element selection holds a single kind. A plain click replaces the
    /// selection whatever kind it held. An extend or a range click only works
    /// inside the selection's kind, and that refusal is what stops control
    /// points and tangents from being selected together. A range needs the last
    /// selected element and the clicked one in `reported_elements`, and falls
    /// back to a plain click without them, exactly as
    /// [`Self::entities_for_click`] does for rows.
    ///
    /// # Errors
    ///
    /// Returns [`ElementClickRefusal::KindMismatch`] when an extend or range
    /// click names a kind the selection does not hold, and
    /// [`ElementClickRefusal::OtherEntity`] when it would mix two entities.
    pub fn elements_for_click(
        &self,
        click: SelectionClick,
        clicked_element: ElementRef,
        element_kind: &str,
        reported_elements: &[ElementRef],
    ) -> Result<ElementSelection, ElementClickRefusal> {
        let current_element_selection = self.elements();
        if click != SelectionClick::Reset && !current_element_selection.kind().is_empty() {
            if current_element_selection.kind() != element_kind {
                return Err(ElementClickRefusal::KindMismatch {
                    selected: current_element_selection.kind().to_string(),
                    clicked: element_kind.to_string(),
                });
            }
            if current_element_selection
                .elements()
                .iter()
                .any(|element| element.entity != clicked_element.entity)
            {
                return Err(ElementClickRefusal::OtherEntity);
            }
        }
        let mut next_element_selection = ElementSelection::default();
        let elements = match click {
            SelectionClick::Reset => vec![clicked_element],
            SelectionClick::Add => {
                let mut elements: Vec<ElementRef> = current_element_selection
                    .elements()
                    .iter()
                    .filter(|element| element.id != clicked_element.id)
                    .copied()
                    .collect();
                elements.push(clicked_element);
                elements
            }
            SelectionClick::Range => {
                let anchor_element_id = current_element_selection
                    .elements()
                    .last()
                    .map(|element| element.id);
                let range_elements = anchor_element_id
                    .and_then(|anchor_element_id| {
                        reported_elements
                            .iter()
                            .position(|element| element.id == anchor_element_id)
                            .zip(
                                reported_elements
                                    .iter()
                                    .position(|element| element.id == clicked_element.id),
                            )
                    })
                    .map(|(anchor_index, target_index)| {
                        let (first_index, last_index) = if anchor_index <= target_index {
                            (anchor_index, target_index)
                        } else {
                            (target_index, anchor_index)
                        };
                        reported_elements[first_index..=last_index].to_vec()
                    });
                range_elements.unwrap_or_else(|| vec![clicked_element])
            }
        };
        if !next_element_selection.set(element_kind.to_string(), elements) {
            return Err(ElementClickRefusal::OtherEntity);
        }
        Ok(next_element_selection)
    }

    /// Returns every selected entity, in selection order.
    pub fn entities(&self) -> &[Entity] {
        &self.entities
    }

    /// Returns the selected asset's project-relative path, when one is
    /// selected.
    pub fn asset_path(&self) -> Option<&str> {
        self.asset_path.as_deref()
    }

    /// Returns the selected world resource's stable name, when one is
    /// selected.
    pub fn resource_name(&self) -> Option<&str> {
        self.resource_name.as_deref()
    }

    /// Returns whether `entity` is selected.
    pub fn contains(&self, entity: Entity) -> bool {
        self.entities.contains(&entity)
    }

    /// Returns the one subject the Inspector draws from this selection.
    ///
    /// A selection normally holds one subject; a stored document may name
    /// more than one, and this picks one in a fixed order: resource, entity,
    /// asset, then none.
    pub fn inspector_state(&self) -> InspectorState {
        if let Some(resource) = self.resource_name.as_ref() {
            return InspectorState::Resource(resource.clone());
        }
        if let Some(entity) = self.primary_entity() {
            return InspectorState::Entity(entity);
        }
        if let Some(asset) = self.asset_path.as_ref() {
            return InspectorState::Asset(asset.clone());
        }
        InspectorState::None
    }

    /// Replaces the whole entity selection.
    ///
    /// A non-empty set makes the entity set the one subject: the asset,
    /// resource and element selections are dropped. An empty set clears only
    /// the entity slot, so a clear can leave the asset or resource subject as
    /// it was.
    pub fn set_entities(&mut self, entities: Vec<Entity>) {
        if !entities.is_empty() {
            self.asset_path = None;
            self.resource_name = None;
            self.elements.clear();
        }
        self.entities = entities;
    }

    /// Selects exactly one entity and drops the other subjects and elements.
    pub fn select_only(&mut self, entity: Entity) {
        self.set_entities(vec![entity]);
    }

    /// Adds one entity to the selection and makes it the primary, dropping the
    /// other subjects and elements.
    ///
    /// Adding an entity that is already selected only makes it primary, so a
    /// Ctrl-click on a selected row does not lose the rest of the set.
    pub fn add_entity(&mut self, entity: Entity) {
        self.asset_path = None;
        self.resource_name = None;
        self.elements.clear();
        self.entities.retain(|selected| *selected != entity);
        self.entities.push(entity);
    }

    /// Selects the asset at `path` as the one subject, dropping the entity,
    /// resource and element selections.
    pub fn select_asset(&mut self, asset_path: String) {
        self.entities.clear();
        self.resource_name = None;
        self.elements.clear();
        self.asset_path = Some(asset_path);
    }

    /// Selects the world resource `name` as the one subject, dropping the
    /// entity, asset and element selections.
    pub fn select_resource(&mut self, resource_name: String) {
        self.entities.clear();
        self.asset_path = None;
        self.elements.clear();
        self.resource_name = Some(resource_name);
    }

    /// Deselects one entity without disturbing the others.
    pub fn remove_entity(&mut self, entity: Entity) {
        self.entities.retain(|selected| *selected != entity);
    }

    /// Drops the entity selection.
    pub fn clear_entities(&mut self) {
        self.entities.clear();
    }

    /// Clears the picked slots and leaves a resource selection alone: a
    /// resource is the subject only while the entity and asset slots are
    /// empty.
    pub fn clear_picked(&mut self) {
        self.clear_entities();
        self.asset_path = None;
        self.clear_elements();
    }

    /// Clears every slot.
    pub fn clear_all(&mut self) {
        self.clear_entities();
        self.asset_path = None;
        self.resource_name = None;
        self.clear_elements();
    }

    /// Clears the asset slot, as deleting the selected file does.
    pub fn clear_asset(&mut self) {
        self.asset_path = None;
    }

    /// Clears the resource slot, leaving the other slots alone.
    pub fn clear_resource(&mut self) {
        self.resource_name = None;
    }

    /// Restores all four slots as one step.
    ///
    /// Setting a non-empty entity set drops the other subjects, so the asset
    /// and resource slots are written after it; a stored state naming more
    /// than one subject comes back as it was. Returns `false` and changes
    /// nothing when the element set names more than one entity, the refusal
    /// [`Self::set_elements`] gives.
    pub fn restore(
        &mut self,
        entities: Vec<Entity>,
        asset_path: Option<String>,
        resource_name: Option<String>,
        elements: ElementSelection,
    ) -> bool {
        let mut restored_elements = ElementSelection::default();
        if !restored_elements.set(elements.kind().to_string(), elements.elements().to_vec()) {
            return false;
        }
        self.set_entities(entities);
        self.asset_path = asset_path;
        self.resource_name = resource_name;
        self.elements = restored_elements;
        true
    }

    /// The selected elements of one entity, when a tool has them selected.
    pub fn elements(&self) -> &ElementSelection {
        &self.elements
    }

    /// Replaces the element slot, refusing a set that names more than one
    /// entity.
    ///
    /// Returns `false` and leaves the slot alone on a refusal, which the caller
    /// reports: a tool that reports elements of two entities at once is a tool
    /// bug, not a selection the editor can store.
    pub fn set_elements(&mut self, element_kind: String, elements: Vec<ElementRef>) -> bool {
        self.elements.set(element_kind, elements)
    }

    /// Drops the element selection. The entity slot is left alone: the elements
    /// belong to an entity that is usually still selected.
    pub fn clear_elements(&mut self) {
        self.elements.clear();
    }
}

impl pill_engine::Resource for EditorSelection {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }
}

/// The complete per-refresh view the editor renders.
///
/// It is captured from a live engine on every frame and published as a world
/// resource. The shell and the executable's dumps read the captured copy.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EditorSnapshot {
    /// The editor's frame index at capture time.
    pub frame_index: u64,
    /// One row per live entity. This is the tier whose cost grows with the
    /// world.
    pub entities: Vec<EntityListEntry>,
    /// Detail of the selected entity, if the selection is still alive.
    pub primary_entity_detail: Option<EntityDetail>,
    /// The detail of every selected entity, in selection order. The Inspector
    /// draws the primary's rows and reads this to find which other selected
    /// entities a component edit can reach, and which rows the selection
    /// disagrees on. Bounded by [`SELECTED_DETAILS_MAX`].
    pub selected_details: Vec<EntityDetail>,
    /// Registered systems with owner labels.
    pub systems: Vec<SystemSummary>,
    /// Every registered component type, and whether the add picker can offer
    /// it.
    pub components: Vec<RegisteredComponent>,
    /// The asset browser's rows (the Assets panel).
    pub assets: Vec<AssetListing>,
    /// The store's own assets that no file backs. A picker offers them beside
    /// [`Self::assets`], badged as the engine's.
    pub engine_assets: Vec<EngineAsset>,
    /// The live standalone asset types: what a create dialog may
    /// offer.
    pub standalone_types: Vec<StandaloneAssetType>,
    /// The selected asset's detail: the Inspector's asset
    /// section.
    pub asset_detail: Option<AssetDetail>,
    /// Whether the engine's system phase is paused.
    pub paused: bool,
    /// Whether Play brings the Game tab forward, from the editor setting
    /// `editor.focus_game_on_play`. The executable fills it in; a snapshot
    /// captured without one assumes the switch is on.
    pub focus_game_on_play: bool,
    /// Whether the frame is edited or played. While playing, the menu bar and
    /// the dock's frame are tinted and Play has become Stop.
    pub run_mode: pill_engine::RunMode,
    /// The gizmo tool's settings: mode, space and snapping. The Scene tab's
    /// context menu checks its items against them.
    pub gizmo: crate::gizmo::GizmoSettings,
    /// One camera per scene view, in view order: what a viewport's navigation
    /// gizmo draws its axes from. A view the executable has not published yet
    /// carries the default camera.
    pub scene_view_cameras: Vec<crate::navigation::SceneCameraView>,
    /// The name of the tool frame the gizmo is in, when the space row has
    /// reached one of the active tool's frames. The viewport toolbar's space
    /// cell shows the name.
    pub gizmo_frame: Option<String>,
    /// The rows the active tool adds to the element context menu for the
    /// current selection, in the tool's own order. The Scene tab's context
    /// menu draws them and a click queues the row's `RunElementMenu`.
    pub element_menu: Vec<crate::tools::ElementMenuEntry>,
    /// The scene viewport's settings: the camera's field of view, the
    /// background colour and the grid's line colour. The Scene tab's
    /// menu and the viewport toolbar read them.
    pub viewport: crate::commands::ViewportSettings,
    /// Whether the engine's component gizmos draw. The viewport toolbar's
    /// popup checks it against the registry's switch.
    pub gizmos_enabled: bool,
    /// One row per component tool the primary selection's entity is offered,
    /// in registration order. The viewport toolbar's editor-tool-mode toggle
    /// offers them, one button per row.
    pub component_tools: Vec<ComponentToolRow>,
    /// The active tool's registered name, when one is active. A name that is
    /// not a built-in's is a component tool, which the viewport toolbar's
    /// editor-tool-mode toggle shows as on.
    pub active_tool: Option<String>,
    /// The gizmo mode of the built-in tool that was active last: where leaving
    /// a component tool goes back to. `None` when the world carries no tool
    /// registry.
    pub last_builtin_mode: Option<crate::gizmo::GizmoMode>,
    /// One row per registered component gizmo: the type, the package that
    /// declared it and whether an editor hid it. The Editor Settings tab draws a
    /// switch for each of them.
    pub gizmo_types: Vec<GizmoTypeView>,
    /// The editor settings file's values and the current project's remembered
    /// entry. The Editor Settings tab's rows read them.
    pub editor_settings: crate::editor_settings::EditorSettingsView,
    /// Every declared setting of the project, its modules, the engine and the
    /// host, with where each value comes from. The Project Settings
    /// tab draws them.
    pub project_settings: crate::project_settings::ProjectSettingsView,
    /// The theme the editor's UI paints with: the code
    /// default merged with the user's theme file.
    pub theme: pill_ui_theme::Theme,
    /// The generation the executable last resolved the theme at. It moves
    /// whenever a layer, an override or a font changes. The shell installs
    /// [`Self::theme`] when this differs from the generation it applied.
    pub theme_generation: u64,
    /// The layers [`Self::theme`] was merged from, in apply order. The code
    /// default is always first.
    pub theme_layers: Vec<crate::style::ThemeLayerSource>,
    /// The font bytes the theme's layers resolved, installed
    /// with the theme.
    pub theme_fonts: crate::kit::style::ThemeFonts,
    /// How many steps the undo history holds. The menu bar's Undo row greys
    /// out at zero.
    pub undo_depth: usize,
    /// How many steps the redo history holds.
    pub redo_depth: usize,
    /// What the title bar shows for the open scene: the file name, or
    /// `untitled`, with a trailing `*` while it has unsaved edits.
    pub scene_title: String,
    /// The open scene's name without its extension, or `None` when no scene
    /// file is open.
    pub scene_name: Option<String>,
    /// Whether the scene has edits that were not saved. The title bar draws an
    /// asterisk after the scene's name while it has.
    pub is_scene_unsaved: bool,
    /// The question about the open scene's file that waits for an answer.
    pub scene_file_question: Option<crate::scene_file::SceneFileQuestion>,
    /// The unsaved scene a previous run left, until the person answers.
    pub scene_recovery_offer: Option<crate::scene_recovery::SceneRecoveryOffer>,
    /// Whether a scene file is open. Save greys out when nothing is.
    pub scene_open: bool,
    /// Where Save As writes by default: the open scene's path, or
    /// `scenes/untitled.scene` when no scene file is open.
    pub scene_save_path: String,
    /// Every registered command in registration order. The menu bar draws a
    /// row per command whose menu path names the menu, and a spec that is not
    /// here has no row.
    pub commands: Vec<crate::commands::CommandView>,
    /// The Console tab's filters and the rows they leave.
    pub console: crate::console::ConsoleView,
    /// Build errors and warnings, one row per diagnostic with the module that
    /// reported it.
    pub problems: Vec<crate::notices::ProblemRow>,
    /// The editable world resources and their field values.
    pub resources: Vec<ResourceView>,
    /// The icons the loaded editor modules declared, in declaration order. It
    /// is empty until one declares an icon, and every place that draws a type's
    /// icon asks this first.
    pub icons: crate::editor_icons::IconRegistry,
}

/// One editable resource, as the Inspector's resource section shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResourceView {
    /// The resource's stable name, the key a write addresses.
    pub name: String,
    /// The section's label.
    pub label: String,
    /// The editable fields, in row order.
    pub fields: Vec<ResourceFieldView>,
}

/// One component tool the selection's entity is offered, as the viewport
/// toolbar offers it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComponentToolRow {
    /// The tool's registered name, which is what a click names and what the
    /// row is logged under.
    pub name: String,
    /// The label the row shows.
    pub label: String,
    /// Whether this tool is the active one.
    pub active: bool,
}

/// One registered component gizmo, as the Editor Settings tab lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GizmoTypeView {
    /// The component's registered type name, the key a visibility write
    /// addresses.
    pub type_name: String,
    /// The package that declared the component.
    pub declaring_package: String,
    /// Whether the type's gizmo draws.
    pub visible: bool,
}

/// One editable field of a resource.
#[derive(Clone, Debug, PartialEq)]
pub struct ResourceFieldView {
    /// The field's name, the key a write addresses.
    pub field_name: String,
    /// The row's label.
    pub label: String,
    /// The value, as the row's widget shows it.
    pub field_value: FieldValue,
}

impl pill_engine::Resource for EditorSnapshot {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }
}

impl EditorSnapshot {
    /// Builds the tiers this crate can read from a live engine. It never
    /// mutates the world.
    ///
    /// It fills the tiers the model crate can read for itself: `entities`,
    /// `systems`, `components`, the command registry, the console, the
    /// problems, the resources, the scene's document state, the paused,
    /// run-mode, gizmo and grid settings, the active gizmo frame, the element
    /// menu, the component tool rows and the gizmo type rows. It leaves the
    /// rest for the frame's caller to supply before publishing:
    ///
    /// - `assets`, `engine_assets`, `standalone_types` and `asset_detail` (the
    ///   listing the executable builds),
    /// - `primary_entity_detail` and `selected_details` (the selected
    ///   entities' rows),
    /// - `editor_settings` (the reader's view of the editor settings document),
    /// - the four theme fields (the executable resolves the layers),
    /// - `undo_depth` and `redo_depth` (the executable owns the history).
    ///
    /// The shell only ever reads the published value, so a tier added here
    /// still has to be filled, or published, by the executable.
    pub fn capture_engine_tiers(engine: &Engine, frame_index: u64) -> Self {
        let systems = Self::capture_systems(engine);
        Self::capture_engine_tiers_with_systems(engine, frame_index, systems)
    }

    /// [`Self::capture_engine_tiers`] with the system tier supplied by the
    /// caller: a caller that keeps a [`SystemsCache`] hands the tier it
    /// already holds, so the access names resolve only when the system list
    /// changes.
    pub fn capture_engine_tiers_with_systems(
        engine: &Engine,
        frame_index: u64,
        systems: Vec<SystemSummary>,
    ) -> Self {
        Self {
            frame_index,
            entities: Self::capture_entities(engine),
            primary_entity_detail: None,
            selected_details: Vec::new(),
            systems,
            components: Self::capture_components(engine),
            assets: Vec::new(),
            engine_assets: Vec::new(),
            standalone_types: Vec::new(),
            asset_detail: None,
            paused: engine.systems_paused(),
            focus_game_on_play: true,
            run_mode: engine.run_mode(),
            gizmo: engine
                .world()
                .get_resource::<crate::gizmo::GizmoState>()
                .map(|gizmo_state| gizmo_state.settings)
                .unwrap_or_default(),
            // The scene cameras are the executable's own state; a capture made
            // without one leaves the views on their default camera.
            scene_view_cameras: Vec::new(),
            gizmo_frame: Self::capture_gizmo_frame(engine),
            element_menu: Self::capture_element_menu(engine),
            viewport: crate::commands::ViewportSettings::default(),
            gizmos_enabled: engine
                .world()
                .get_resource::<pill_renderer_api::gizmos::GizmoRegistry>()
                .map(pill_renderer_api::gizmos::GizmoRegistry::is_enabled)
                .unwrap_or(false),
            component_tools: Self::capture_component_tools(engine),
            active_tool: engine
                .world()
                .get_resource::<crate::tools::ToolRegistry>()
                .and_then(|registry| registry.active_tool_name().map(str::to_string)),
            last_builtin_mode: engine
                .world()
                .get_resource::<crate::tools::ToolRegistry>()
                .map(|registry| registry.last_builtin_tool().gizmo_mode()),
            gizmo_types: engine
                .world()
                .get_resource::<pill_renderer_api::gizmos::GizmoRegistry>()
                .map(|registry| {
                    registry
                        .entries()
                        .iter()
                        .map(|entry| GizmoTypeView {
                            type_name: entry.type_name.clone(),
                            declaring_package: entry.owner.clone(),
                            visible: registry.is_type_visible(&entry.type_name),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            editor_settings: crate::editor_settings::EditorSettingsView::default(),
            project_settings: crate::project_settings::ProjectSettingsView::default(),
            // The code default, until the executable resolves its layers. This
            // way every posture's first frame paints the editor's own look
            // rather than the crate's neutral fallback.
            theme: crate::style::default_theme(),
            theme_generation: 1,
            theme_layers: vec![crate::style::ThemeLayerSource::code_default()],
            theme_fonts: crate::kit::style::ThemeFonts::default(),
            undo_depth: 0,
            redo_depth: 0,
            scene_title: engine
                .world()
                .get_resource::<crate::scene_workflow::SceneSession>()
                .map(crate::scene_workflow::SceneSession::scene_title)
                .unwrap_or_else(|| "untitled".to_string()),
            scene_name: engine
                .world()
                .get_resource::<crate::scene_workflow::SceneSession>()
                .and_then(crate::scene_workflow::SceneSession::scene_name),
            is_scene_unsaved: engine
                .world()
                .get_resource::<crate::scene_workflow::SceneSession>()
                .is_some_and(crate::scene_workflow::SceneSession::is_unsaved),
            scene_file_question: engine
                .world()
                .get_resource::<crate::scene_workflow::SceneSession>()
                .and_then(|session| session.file_watch.question()),
            scene_recovery_offer: engine
                .world()
                .get_resource::<crate::scene_recovery::SceneRecovery>()
                .and_then(|scene_recovery| scene_recovery.offer().cloned()),
            scene_open: engine
                .world()
                .get_resource::<crate::scene_workflow::SceneSession>()
                .is_some_and(|session| session.open_scene.is_some()),
            scene_save_path: engine
                .world()
                .get_resource::<crate::scene_workflow::SceneSession>()
                .map(crate::scene_workflow::compute_default_save_path)
                .unwrap_or_else(|| "scenes/untitled.scene".to_string()),
            commands: engine
                .world()
                .get_resource::<crate::commands::CommandRegistry>()
                .map(crate::commands::CommandRegistry::views)
                .unwrap_or_default(),
            console: engine
                .world()
                .get_resource::<crate::console::ConsoleState>()
                .map(crate::console::ConsoleState::view)
                .unwrap_or_default(),
            problems: engine
                .world()
                .get_resource::<crate::notices::EditorNotices>()
                .map(|notices| notices.problems.clone())
                .unwrap_or_default(),
            resources: Self::capture_resources(engine),
            icons: crate::editor_icons::icon_registry(engine.world())
                .cloned()
                .unwrap_or_default(),
        }
    }

    /// The name of the tool frame the gizmo is in, when the space row has
    /// reached one of the active tool's frames.
    ///
    /// The frames belong to the element selection's own entity, so this looks
    /// the frame index up in the tool's report for that selection instead of
    /// trusting it. A tool whose frames changed under it, through a reload or a
    /// new selection, simply stops naming one, and the settings' own space
    /// applies.
    fn capture_gizmo_frame(engine: &Engine) -> Option<String> {
        let world = engine.world();
        let tool_frame_index = world
            .get_resource::<crate::gizmo::GizmoState>()?
            .tool_frame? as usize;
        crate::tools::collect_selection_frames(world)
            .into_iter()
            .nth(tool_frame_index)
            .map(|frame| frame.name)
    }

    /// The menu rows the active tool adds for the current element selection.
    ///
    /// Empty when no tool is active or the tool adds none, so an editor with no
    /// component tool keeps its plain context menu.
    fn capture_element_menu(engine: &Engine) -> Vec<crate::tools::ElementMenuEntry> {
        let world = engine.world();
        let Some((entity, element_kind, selected_element_ids)) =
            crate::tools::find_element_selection_subject(world)
        else {
            return Vec::new();
        };
        let Some(tool_registry) = world.get_resource::<crate::tools::ToolRegistry>() else {
            return Vec::new();
        };
        tool_registry.collect_element_menu_entries(
            entity,
            &element_kind,
            &selected_element_ids,
            world,
        )
    }

    /// The component tools the Inspector's entity is offered, in registration
    /// order.
    ///
    /// The subject is the selection's primary entity, which is what the
    /// Inspector shows. An empty selection, or an entity that carries no tool's
    /// component, offers nothing.
    fn capture_component_tools(engine: &Engine) -> Vec<ComponentToolRow> {
        let world = engine.world();
        let Some(entity) = world
            .get_resource::<EditorSelection>()
            .and_then(EditorSelection::primary_entity)
        else {
            return Vec::new();
        };
        let Some(tool_registry) = world.get_resource::<crate::tools::ToolRegistry>() else {
            return Vec::new();
        };
        let active_tool_name = tool_registry.active_tool_name();
        tool_registry
            .collect_offered_component_tools(entity, world)
            .into_iter()
            .map(|tool| ComponentToolRow {
                name: tool.name.clone(),
                label: tool.label.clone(),
                active: active_tool_name == Some(tool.name.as_str()),
            })
            .collect()
    }

    /// Returns the snapshot fields that differ from `previous`, comma-joined.
    ///
    /// The redraw cadence treats any change as a reason to draw, so this
    /// answers the question that follows: which fields moved. A field that
    /// changes on its own, such as a timer, a counter or an unordered
    /// collection, would keep the editor drawing forever. Naming it in the log
    /// is how that is caught rather than suspected.
    ///
    /// This is also the change test itself, so an empty answer means the two
    /// captures draw the same data. Several fields are deliberately not
    /// compared: the frame index, `theme_fonts` (a font change always moves
    /// the theme generation, which is compared), `theme` (resolved from that
    /// generation), the tiers only the executable fills (`focus_game_on_play`,
    /// `project_settings`, `scene_view_cameras`, `icons`), and the two tiers
    /// the frame updates itself, the console and the problems. A capture that
    /// only added console output is therefore not a reason to draw. The test
    /// lives here, beside the fields it compares, so a new field is one line
    /// away from the decision that has to include it.
    #[must_use]
    pub fn changed_fields(&self, current: &Self) -> String {
        macro_rules! compare_fields {
            ($previous:expr, $current:expr, $changed:expr, $($field:ident),+ $(,)?) => {
                $(
                    if $previous.$field != $current.$field {
                        $changed.push(stringify!($field));
                    }
                )+
            };
        }
        let previous = self;
        let mut changed_field_names: Vec<&str> = Vec::new();
        compare_fields!(
            previous,
            current,
            changed_field_names,
            entities,
            primary_entity_detail,
            selected_details,
            systems,
            components,
            assets,
            engine_assets,
            standalone_types,
            asset_detail,
            paused,
            run_mode,
            gizmo,
            gizmo_frame,
            element_menu,
            viewport,
            gizmos_enabled,
            component_tools,
            active_tool,
            last_builtin_mode,
            gizmo_types,
            editor_settings,
        );
        if previous.theme_generation != current.theme_generation
            || previous.theme_layers != current.theme_layers
        {
            changed_field_names.push("theme");
        }
        if previous.undo_depth != current.undo_depth || previous.redo_depth != current.redo_depth {
            changed_field_names.push("history");
        }
        if previous.scene_title != current.scene_title
            || previous.scene_name != current.scene_name
            || previous.is_scene_unsaved != current.is_scene_unsaved
            || previous.scene_open != current.scene_open
            || previous.scene_file_question != current.scene_file_question
            || previous.scene_recovery_offer != current.scene_recovery_offer
            || previous.scene_save_path != current.scene_save_path
        {
            changed_field_names.push("scene");
        }
        compare_fields!(previous, current, changed_field_names, commands, resources);
        changed_field_names.join(",")
    }

    /// Reads the editable resources' values through their curated tables.
    ///
    /// The engine keeps no reflection for resources, so a resource that is not
    /// in [`crate::resources::EDITABLE_RESOURCES`] is not captured at all: there
    /// is nothing to read it through. The table is the same one the write path
    /// uses, so a value that draws can always be written.
    fn capture_resources(engine: &Engine) -> Vec<ResourceView> {
        let world = engine.world();
        let Some(gizmo_settings) = world
            .get_resource::<crate::gizmo::GizmoState>()
            .map(|gizmo_state| gizmo_state.settings)
        else {
            return Vec::new();
        };
        crate::resources::EDITABLE_RESOURCES
            .iter()
            .map(|resource_entry| ResourceView {
                name: resource_entry.name.to_string(),
                label: resource_entry.label.to_string(),
                fields: resource_entry
                    .fields
                    .iter()
                    .map(|field| ResourceFieldView {
                        field_name: field.name.to_string(),
                        label: field.label.to_string(),
                        field_value: (field.read)(&gizmo_settings),
                    })
                    .collect(),
            })
            .collect()
    }

    /// Builds the entity tier: one row per live entity, each with owned label
    /// strings. This is the tier whose cost grows with the world, and a
    /// 200k-entity world spends real time here in debug builds.
    ///
    /// The editor captures it every frame because the rows must follow a
    /// system that spawns, despawns or recomposes an entity. Caching would need
    /// a change signal the world does not expose: `entity_count` alone misses
    /// a spawn and a despawn in the same frame.
    pub fn capture_entities(engine: &Engine) -> Vec<EntityListEntry> {
        engine
            .world()
            .entity_rows()
            .into_iter()
            .map(|row| {
                let display_label = EntityListEntry::display_label_of(row.entity);
                let archetype_label = row.components.join(", ");
                let component_count = row.components.len();
                EntityListEntry {
                    entity: row.entity,
                    display_label,
                    component_count,
                    archetype_label,
                    component_types: row.components,
                }
            })
            .collect()
    }

    /// Builds the system tier: one summary per registered system, with each
    /// system's run options and access names resolved by the engine.
    pub fn capture_systems(engine: &Engine) -> Vec<SystemSummary> {
        build_system_summaries(engine, &engine.system_snapshots())
    }

    /// Builds the component tier: every registered component type and whether
    /// it can be added. It is cheap.
    pub fn capture_components(engine: &Engine) -> Vec<RegisteredComponent> {
        registered_components(engine.world())
    }

    /// Rebuilds the expensive detail tier for one selected entity.
    pub fn capture_detail(engine: &Engine, entity: Entity) -> Option<EntityDetail> {
        let world = engine.world();
        if !world.is_entity_valid(entity) {
            return None;
        }
        let component_names = world.entity_component_names(entity)?;
        let components = component_names
            .into_iter()
            .filter_map(|type_name| {
                let component_id = world.resolve_entity_component_id(entity, &type_name)?;
                let persistable = world.component_is_persistable(component_id);
                let (fields, editable) = match world.component_field_layout(component_id) {
                    // The registry's descriptors borrow from the module that
                    // declared them. The snapshot keeps its own copy, so
                    // nothing the shell reads points into a module that a
                    // reload unloaded.
                    Some(layout) if !layout.is_empty() => (
                        layout
                            .iter()
                            .map(ComponentFieldView::from_descriptor)
                            .collect(),
                        true,
                    ),
                    _ => (Vec::new(), false),
                };
                // Values can only be decoded when a layout exists. A component
                // with no layout still appears, read-only.
                let field_values = if editable {
                    world
                        .read_component_fields(entity, &type_name)
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let asset_labels = field_values
                    .iter()
                    .map(|field_value| AssetReferenceLabel::from_field_value(world, field_value))
                    .collect();
                let entity_labels = field_values
                    .iter()
                    .map(|field_value| EntityReferenceLabel::from_field_value(world, field_value))
                    .collect();
                Some(ComponentView {
                    type_name,
                    persistable,
                    editable,
                    fields,
                    field_values,
                    asset_labels,
                    entity_labels,
                })
            })
            .collect();
        Some(EntityDetail { entity, components })
    }

    /// Captures the detail rows for `selection`: the primary entity's detail
    /// and the detail of each selected entity, capped at
    /// [`SELECTED_DETAILS_MAX`].
    pub fn capture_selection_details(
        engine: &Engine,
        selection: &EditorSelection,
    ) -> (Option<EntityDetail>, Vec<EntityDetail>) {
        let primary_entity_detail = selection
            .primary_entity()
            .and_then(|entity| Self::capture_detail(engine, entity));
        let selected_details = selection
            .entities()
            .iter()
            .take(SELECTED_DETAILS_MAX)
            .filter_map(|entity| Self::capture_detail(engine, *entity))
            .collect();
        (primary_entity_detail, selected_details)
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Resolves the asset value `asset_reference` names, and loads the asset when
/// it is not loaded yet.
///
/// The reference is a path relative to `res`, a guid the project's files
/// carry, or a name the store already holds. The returned value names the type
/// the asset loaded as, so the field write that follows can refuse an asset
/// whose type does not match the field.
fn resolve_asset_reference(
    engine: &mut Engine,
    asset_reference: &str,
) -> Result<FieldValue, String> {
    // Step 1: work out what the reference names - a path to load, or an asset
    // the store already holds.
    let world = engine.world_mut();
    let import_registry = world
        .get_resource::<pill_engine::ImportRegistry>()
        .cloned()
        .ok_or("no asset types are registered")?;
    let asset_path = match pill_engine::AssetGuid::parse(asset_reference) {
        Some(guid) => match world
            .get_resource::<pill_engine::AssetDatabase>()
            .and_then(|database| database.by_guid(guid))
            .map(|record| record.path.clone())
        {
            Some(path) => path,
            None => {
                // No file names the guid, so the asset was built in code and
                // the store already holds it. Its handle is the whole answer.
                let asset_manager = world
                    .get_resource::<pill_engine::AssetManager>()
                    .ok_or("the world has no asset store")?;
                let (asset_type, _name, index, generation) = import_registry
                    .loaded_by_guid(asset_manager, guid)
                    .ok_or_else(|| format!("no asset in the project has the guid {guid}"))?;
                return Ok(FieldValue::Asset {
                    asset_type: Some(asset_type),
                    index,
                    generation,
                });
            }
        },
        None => {
            // A name the store holds is an asset with no file to load, such as
            // a rendering chain's built-in pass or the renderer's default material. It is
            // addressed by the name it was added under.
            let held_asset =
                world
                    .get_resource::<pill_engine::AssetManager>()
                    .and_then(|asset_manager| {
                        import_registry.loaded_by_name(asset_manager, asset_reference)
                    });
            if let Some((asset_type, index, generation)) = held_asset {
                return Ok(FieldValue::Asset {
                    asset_type: Some(asset_type),
                    index,
                    generation,
                });
            }
            asset_reference.to_owned()
        }
    };
    // Step 2: load the file the reference names, and hand back the handle it
    // loaded as.
    let asset_manager = world
        .get_resource_mut::<pill_engine::AssetManager>()
        .ok_or("the world has no asset store")?;
    let import_outcome = import_registry
        .load_by_path(
            asset_manager,
            std::path::Path::new(&asset_path),
            pill_engine::MetadataPolicy::CreateIfMissing,
        )
        .map_err(|error| error.to_string())?;
    Ok(FieldValue::Asset {
        asset_type: Some(import_outcome.type_name),
        index: import_outcome.index,
        generation: import_outcome.generation,
    })
}

/// Joins the engine's system snapshots with its system details into the
/// Systems tab's rows.
///
/// Both lists are in registration order, so the two read position for
/// position; a detail beyond the snapshots is dropped rather than listed under
/// a made-up name.
fn build_system_summaries(
    engine: &Engine,
    system_snapshots: &[pill_engine::SystemSnapshot],
) -> Vec<SystemSummary> {
    system_snapshots
        .iter()
        .zip(&engine.system_details())
        .map(|(snapshot, detail)| SystemSummary {
            index: snapshot.index,
            name: snapshot.name.clone(),
            owner_label: engine.describe_system_owner(snapshot.owner),
            system_owner: snapshot.owner,
            enabled: snapshot.enabled,
            phase: detail.phase,
            order: detail.order,
            run_in_edit_mode: detail.run_in_edit_mode,
            uses_commands: detail.uses_commands,
            component_reads: Arc::from(detail.component_reads.as_slice()),
            component_writes: Arc::from(detail.component_writes.as_slice()),
            resource_reads: Arc::from(detail.resource_reads.as_slice()),
            resource_writes: Arc::from(detail.resource_writes.as_slice()),
            hot_patchable: snapshot.hot_patchable,
            name_is_ambiguous: snapshot.name_is_ambiguous,
        })
        .collect()
}

/// Returns the registered component types for the add picker, one entry per
/// type name.
///
/// The registry keeps one entry per reload generation of a type name, which is
/// expected. A type is offered once and counts as addable when any of its
/// generations carries a field layout.
pub fn registered_components(world: &pill_engine::World) -> Vec<RegisteredComponent> {
    use std::collections::HashMap;
    let mut addable_by_type_name: HashMap<String, bool> = HashMap::new();
    for (type_name, component_id) in world.registered_components() {
        let addable = world
            .component_field_layout(component_id)
            .is_some_and(|layout| !layout.is_empty());
        addable_by_type_name
            .entry(type_name)
            .and_modify(|is_addable| *is_addable |= addable)
            .or_insert(addable);
    }
    let mut addable_components = addable_by_type_name
        .into_iter()
        .map(|(type_name, addable)| RegisteredComponent { type_name, addable })
        .collect::<Vec<_>>();
    addable_components.sort_by(|left, right| left.type_name.cmp(&right.type_name));
    addable_components
}

/// Returns the mounted asset directory that the asset commands resolve their
/// relative paths against.
fn asset_authoring_directory() -> Result<PathBuf, String> {
    pill_engine::asset_store::mounted_directory().ok_or("no asset directory is mounted".to_owned())
}

/// Returns an error when `relative_path` names one of a module's resources.
///
/// A module's resources are listed and inspected, never written. The check sits
/// in every mutation arm, so the widget, the context menu and the scripted
/// channel all reach it. The [`EXTENSIONS_ROOT`] itself is refused too: no
/// asset of the project's lives there, so a command carrying a key that deep is
/// a bug rather than an edit.
fn refuse_module_resource(command: &EditorCommand, relative_path: &Path) -> Result<(), String> {
    let under_extensions_root = relative_path
        .components()
        .next()
        .is_some_and(|first| first.as_os_str() == EXTENSIONS_ROOT);
    if under_extensions_root || pill_engine::asset_store::is_module_asset(relative_path) {
        return Err(format!(
            "{command:?}: `{}` is a module's resource and cannot be modified",
            to_asset_command_path(relative_path)
        ));
    }
    Ok(())
}

/// Returns `path` as a `/`-separated string, the form asset commands carry.
pub(crate) fn to_asset_command_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Resolves the path a standalone create writes, relative to the asset
/// directory.
///
/// The type's registered extension decides the file's name, and `folder` is
/// the `/`-separated folder below the asset directory, empty for its root.
/// The apply places the file by this path and the drain selects what was
/// created by it, so the two cannot disagree about what a create is called.
pub(crate) fn standalone_destination(
    import_registry: &pill_engine::ImportRegistry,
    type_name: &str,
    asset_folder: &str,
    asset_name: &str,
) -> Result<PathBuf, String> {
    let file_extension = import_registry
        .standalone_types()
        .into_iter()
        .find(|(registered, _)| registered == type_name)
        .map(|(_, extension)| extension)
        .ok_or_else(|| format!("`{type_name}` is not a standalone asset type"))?;
    let asset_folder = asset_folder.trim().trim_matches('/');
    let relative_folder = if asset_folder.is_empty() {
        PathBuf::new()
    } else {
        pill_engine::asset_metadata::checked_relative(asset_folder)?
    };
    let file_name = pill_engine::asset_metadata::standalone_file_name(asset_name, &file_extension)?;
    Ok(relative_folder.join(&file_name))
}

/// Returns the guid a standalone asset's own header holds, when its bytes are a
/// document and the guid parses.
fn document_guid(document_bytes: &[u8]) -> Option<pill_engine::AssetGuid> {
    let document = pill_engine::asset_document::parse(document_bytes).ok()?;
    pill_engine::AssetGuid::parse(document.get("guid")?.as_str()?)
}

/// Writes `bytes` to `file_path`, creating its parent folder first. The
/// temporary sibling, its rename into place and its cleanup on failure are
/// the engine's asset-write rule.
fn write_asset_bytes(file_path: &Path, asset_bytes: &[u8]) -> Result<(), String> {
    create_asset_parent_directory(file_path)?;
    pill_engine::asset_store::write_replacing(file_path, asset_bytes)
        .map_err(|error| error.to_string())
}

/// Writes `bytes` as a new asset file, refusing a destination that already
/// exists. The parent folder is created first.
fn write_new_asset_bytes(file_path: &Path, asset_bytes: &[u8]) -> Result<(), String> {
    create_asset_parent_directory(file_path)?;
    pill_engine::asset_store::write_new(file_path, asset_bytes).map_err(|error| error.to_string())
}

/// Creates the folder `file_path` lives in when it is missing.
fn create_asset_parent_directory(file_path: &Path) -> Result<(), String> {
    if let Some(parent_directory) = file_path.parent() {
        std::fs::create_dir_all(parent_directory)
            .map_err(|error| format!("cannot create `{}`: {error}", parent_directory.display()))?;
    }
    Ok(())
}

/// Removes the files a command created and returns the ones it could not
/// remove.
///
/// A failed asset-file command takes its own work back, so a half-applied
/// change is not left for the asset watcher to import as an unrecorded edit.
/// The removal can fail as well, from a locked file, a permission or a disk
/// error, and those cases are what this reports: the paths still on disk.
fn roll_back_files(file_paths: &[String]) -> Vec<String> {
    roll_back_files_with(file_paths, &mut |path| std::fs::remove_file(path))
}

/// Same as [`roll_back_files`] with a file remover the caller supplies, so the
/// failing branch can be tested without a permission change.
fn roll_back_files_with(
    file_paths: &[String],
    remove_file: &mut dyn FnMut(&str) -> std::io::Result<()>,
) -> Vec<String> {
    let mut left_behind_paths = Vec::new();
    for path in file_paths {
        if remove_file(path).is_err() && Path::new(path).exists() {
            left_behind_paths.push(path.clone());
        }
    }
    left_behind_paths
}

/// Logs the files a command meant to take back and could not.
fn warn_left_behind_paths(left_behind_paths: &[String]) {
    if left_behind_paths.is_empty() {
        return;
    }
    pill_core::warn!(
        target: telemetry_target::EDITOR,
        paths = left_behind_paths.join(","),
        "rollback left files behind"
    );
}

/// Extends a failed command's message with the paths its rollback left on
/// disk. The Console has to say what is still there, not only what failed.
fn with_rollback_paths(failure_message: String, left_behind_paths: &[String]) -> String {
    if left_behind_paths.is_empty() {
        return failure_message;
    }
    warn_left_behind_paths(left_behind_paths);
    format!(
        "{failure_message} (rollback incomplete: {})",
        left_behind_paths.join(", ")
    )
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A settings edit is one undo step: it keeps the text the file held, and
    /// running that inverse puts every byte back without touching the scene's
    /// unsaved marker.
    #[test]
    fn a_settings_edit_records_the_file_text_it_replaced() {
        let test_directory = std::env::temp_dir().join("pill-editor-settings-undo-test");
        let _ = std::fs::remove_dir_all(&test_directory);
        std::fs::create_dir_all(&test_directory).unwrap();
        let project_settings_path = test_directory.join("project_settings.yaml");
        let original_file_text = "name: \"Probe\"\n\nengine:\n  debug_draw: false\n";
        std::fs::write(&project_settings_path, original_file_text).unwrap();

        let mut engine = Engine::new();
        crate::scene_workflow::SceneSession::ensure(engine.world_mut());
        let edit = EditorCommand::SetProjectSetting {
            directory: test_directory.display().to_string(),
            write_path: "engine.debug_draw".to_string(),
            value: "true".to_string(),
            local: false,
        };
        let recorded = EditorCommand::apply_recorded(&mut engine, std::slice::from_ref(&edit));
        assert!(recorded.failures.is_empty(), "{:?}", recorded.failures);
        assert!(recorded.fully_invertible, "a settings edit is a step");
        assert!(
            std::fs::read_to_string(&project_settings_path)
                .unwrap()
                .contains("debug_draw: true"),
            "the edit lands"
        );
        assert!(
            !engine
                .world()
                .get_resource::<crate::scene_workflow::SceneSession>()
                .unwrap()
                .is_unsaved(),
            "a settings edit is not the scene's to own"
        );

        let undone = EditorCommand::apply_recorded(&mut engine, &recorded.inverses);
        assert!(undone.failures.is_empty(), "{:?}", undone.failures);
        assert_eq!(
            std::fs::read_to_string(&project_settings_path).unwrap(),
            original_file_text,
            "the undo restores every byte"
        );

        let _ = std::fs::remove_dir_all(&test_directory);
    }

    /// A reset that names no file clears both, and its one inverse puts both
    /// back; a target that was added leaves no trace once undone.
    #[test]
    fn a_two_file_reset_and_a_target_add_undo_to_the_same_bytes() {
        let test_directory = std::env::temp_dir().join("pill-editor-settings-undo-both-test");
        let _ = std::fs::remove_dir_all(&test_directory);
        std::fs::create_dir_all(&test_directory).unwrap();
        let project_settings_path = test_directory.join("project_settings.yaml");
        let local_settings_path = test_directory.join("project_settings.local.yaml");
        let project_text = "name: \"Probe\"\nengine:\n  debug_draw: true\n";
        let local_text = "engine:\n  debug_draw: false\n";
        std::fs::write(&project_settings_path, project_text).unwrap();
        std::fs::write(&local_settings_path, local_text).unwrap();

        let mut engine = Engine::new();
        let reset = EditorCommand::ResetProjectSetting {
            directory: test_directory.display().to_string(),
            write_path: "engine.debug_draw".to_string(),
            local: None,
        };
        let recorded = EditorCommand::apply_recorded(&mut engine, std::slice::from_ref(&reset));
        assert!(recorded.failures.is_empty(), "{:?}", recorded.failures);
        assert!(recorded.fully_invertible);
        assert!(!std::fs::read_to_string(&project_settings_path)
            .unwrap()
            .contains("debug_draw"));
        assert!(!std::fs::read_to_string(&local_settings_path)
            .unwrap()
            .contains("debug_draw"));

        let undone = EditorCommand::apply_recorded(&mut engine, &recorded.inverses);
        assert!(undone.failures.is_empty(), "{:?}", undone.failures);
        assert_eq!(
            std::fs::read_to_string(&project_settings_path).unwrap(),
            project_text
        );
        assert_eq!(
            std::fs::read_to_string(&local_settings_path).unwrap(),
            local_text
        );

        let add = EditorCommand::AddBuildTarget {
            directory: test_directory.display().to_string(),
            local: true,
            frontend: "embedded_device".to_string(),
            name: "esp32_c6".to_string(),
        };
        let add_recorded = EditorCommand::apply_recorded(&mut engine, std::slice::from_ref(&add));
        assert!(
            add_recorded.failures.is_empty(),
            "{:?}",
            add_recorded.failures
        );
        assert!(std::fs::read_to_string(&local_settings_path)
            .unwrap()
            .contains("esp32_c6"));
        let add_undone = EditorCommand::apply_recorded(&mut engine, &add_recorded.inverses);
        assert!(add_undone.failures.is_empty(), "{:?}", add_undone.failures);
        assert_eq!(
            std::fs::read_to_string(&local_settings_path).unwrap(),
            local_text,
            "the added target leaves no trace"
        );

        let _ = std::fs::remove_dir_all(&test_directory);
    }

    /// A click replaces the selection, Ctrl adds to it, and Shift covers the
    /// rows between the anchor and the clicked row.
    #[test]
    fn selection_clicks_reset_add_and_range() {
        let rows: Vec<Entity> = (1..=4).map(|id| Entity::from_raw(id, 0)).collect();
        let (first, second, third, fourth) = (rows[0], rows[1], rows[2], rows[3]);

        let selection = EditorSelection::default();
        assert_eq!(
            selection.entities_for_click(SelectionClick::Reset, second, &rows),
            vec![second]
        );

        // Ctrl adds, and re-adding an entity already selected only makes it
        // primary rather than duplicating it.
        let mut add_selection = EditorSelection::default();
        add_selection.set_entities(vec![first]);
        let added = add_selection.entities_for_click(SelectionClick::Add, third, &rows);
        assert_eq!(added, vec![first, third]);
        add_selection.set_entities(added);
        assert_eq!(
            add_selection.entities_for_click(SelectionClick::Add, first, &rows),
            vec![third, first]
        );

        // Shift selects over the list's own order, in either direction.
        let mut range_selection = EditorSelection::default();
        range_selection.set_entities(vec![first, second]);
        assert_eq!(
            range_selection.entities_for_click(SelectionClick::Range, fourth, &rows),
            vec![second, third, fourth]
        );
        assert_eq!(
            range_selection.entities_for_click(SelectionClick::Range, second, &rows),
            vec![second]
        );

        // A range with no anchor the list shows is a plain click.
        let empty = EditorSelection::default();
        assert_eq!(
            empty.entities_for_click(SelectionClick::Range, third, &rows),
            vec![third]
        );
    }

    /// A held key means one thing everywhere: Shift ranges, Control adds, and
    /// Shift wins when both are held.
    #[test]
    fn click_modifiers_map_to_one_rule() {
        assert_eq!(
            SelectionClick::from_modifiers(false, false),
            SelectionClick::Reset
        );
        assert_eq!(
            SelectionClick::from_modifiers(false, true),
            SelectionClick::Add
        );
        assert_eq!(
            SelectionClick::from_modifiers(true, false),
            SelectionClick::Range
        );
        assert_eq!(
            SelectionClick::from_modifiers(true, true),
            SelectionClick::Range
        );
    }

    /// The selection holds at most one subject: selecting an entity set, an
    /// asset or a resource drops the other subjects and the element selection,
    /// and an empty entity set clears only the entity slot.
    #[test]
    fn selecting_a_subject_drops_the_other_subjects_and_the_elements() {
        let first = Entity::from_raw(1, 0);
        let second = Entity::from_raw(2, 0);
        let element_ref = ElementRef {
            entity: first,
            id: 0,
        };
        let selection_with_every_slot = || {
            let mut selection = EditorSelection::default();
            let mut elements = ElementSelection::default();
            assert!(elements.set("point".to_string(), vec![element_ref]));
            assert!(selection.restore(
                vec![first],
                Some("textures/rock.png".to_string()),
                Some("lighting".to_string()),
                elements,
            ));
            selection
        };

        let mut replaced_entities = selection_with_every_slot();
        replaced_entities.set_entities(vec![second]);
        assert_eq!(
            replaced_entities.inspector_state(),
            InspectorState::Entity(second)
        );
        assert_eq!(replaced_entities.asset_path(), None);
        assert_eq!(replaced_entities.resource_name(), None);
        assert!(replaced_entities.elements().is_empty());

        let mut single_entity = selection_with_every_slot();
        single_entity.select_only(second);
        assert_eq!(
            single_entity.inspector_state(),
            InspectorState::Entity(second)
        );
        assert_eq!(single_entity.entities(), &[second]);
        assert_eq!(single_entity.asset_path(), None);
        assert_eq!(single_entity.resource_name(), None);
        assert!(single_entity.elements().is_empty());

        let mut added_entity = selection_with_every_slot();
        added_entity.add_entity(second);
        assert_eq!(added_entity.entities(), &[first, second]);
        assert_eq!(added_entity.asset_path(), None);
        assert_eq!(added_entity.resource_name(), None);
        assert!(added_entity.elements().is_empty());

        let mut with_asset = selection_with_every_slot();
        with_asset.select_asset("models/cube.obj".to_string());
        assert_eq!(
            with_asset.inspector_state(),
            InspectorState::Asset("models/cube.obj".to_string())
        );
        assert!(with_asset.entities().is_empty());
        assert_eq!(with_asset.resource_name(), None);
        assert!(with_asset.elements().is_empty());

        let mut with_resource = selection_with_every_slot();
        with_resource.select_resource("lighting".to_string());
        assert_eq!(
            with_resource.inspector_state(),
            InspectorState::Resource("lighting".to_string())
        );
        assert!(with_resource.entities().is_empty());
        assert_eq!(with_resource.asset_path(), None);
        assert!(with_resource.elements().is_empty());

        // An empty entity set clears only the entity slot, so a clear leaves
        // the asset and resource slots as they were.
        let mut cleared_entities = selection_with_every_slot();
        cleared_entities.set_entities(Vec::new());
        assert!(cleared_entities.entities().is_empty());
        assert_eq!(cleared_entities.asset_path(), Some("textures/rock.png"));
        assert_eq!(cleared_entities.resource_name(), Some("lighting"));
    }

    /// Each clear method drops only the slots it names.
    #[test]
    fn the_selection_clear_methods_drop_only_their_own_slots() {
        let first = Entity::from_raw(1, 0);
        let element_ref = ElementRef {
            entity: first,
            id: 0,
        };
        let selection_with_every_slot = || {
            let mut selection = EditorSelection::default();
            let mut elements = ElementSelection::default();
            assert!(elements.set("point".to_string(), vec![element_ref]));
            assert!(selection.restore(
                vec![first],
                Some("models/cube.obj".to_string()),
                Some("lighting".to_string()),
                elements,
            ));
            selection
        };

        let mut picked = selection_with_every_slot();
        picked.clear_picked();
        assert!(picked.entities().is_empty());
        assert_eq!(picked.asset_path(), None);
        assert_eq!(picked.resource_name(), Some("lighting"));
        assert!(picked.elements().is_empty());

        let mut all = selection_with_every_slot();
        all.clear_all();
        assert!(all.entities().is_empty());
        assert_eq!(all.asset_path(), None);
        assert_eq!(all.resource_name(), None);
        assert!(all.elements().is_empty());

        let mut asset = selection_with_every_slot();
        asset.clear_asset();
        assert_eq!(asset.entities(), &[first]);
        assert_eq!(asset.asset_path(), None);
        assert_eq!(asset.resource_name(), Some("lighting"));
        assert!(!asset.elements().is_empty());

        let mut resource = selection_with_every_slot();
        resource.clear_resource();
        assert_eq!(resource.entities(), &[first]);
        assert_eq!(resource.asset_path(), Some("models/cube.obj"));
        assert_eq!(resource.resource_name(), None);
        assert!(!resource.elements().is_empty());
    }

    /// Restoring every slot accepts a stored state naming more than one
    /// subject, and refuses a mixed-entity element set without changing the
    /// selection.
    #[test]
    fn restoring_all_four_slots_refuses_a_mixed_element_set() {
        let first = Entity::from_raw(1, 0);
        let second = Entity::from_raw(2, 0);
        let mut selection = EditorSelection::default();
        selection.select_only(first);
        let mut elements = ElementSelection::default();
        assert!(elements.set(
            "point".to_string(),
            vec![
                ElementRef {
                    entity: first,
                    id: 0,
                },
                ElementRef {
                    entity: first,
                    id: 1,
                },
            ],
        ));
        elements.elements_mut()[1].entity = second;

        assert!(!selection.restore(
            vec![first],
            Some("models/cube.obj".to_string()),
            Some("lighting".to_string()),
            elements,
        ));
        assert_eq!(selection.entities(), &[first]);
        assert_eq!(selection.asset_path(), None);
        assert_eq!(selection.resource_name(), None);
        assert!(selection.elements().is_empty());
    }

    /// `inspector_state` names the one subject, and a stored selection naming
    /// more than one resolves in a fixed order: resource, entity, asset, none.
    #[test]
    fn inspector_state_resolves_a_stored_selection_by_fixed_order() {
        let entity = Entity::from_raw(1, 0);
        let mut selection = EditorSelection::default();
        assert_eq!(selection.inspector_state(), InspectorState::None);

        selection.select_asset("models/cube.obj".to_string());
        assert_eq!(
            selection.inspector_state(),
            InspectorState::Asset("models/cube.obj".to_string())
        );

        assert!(selection.restore(
            vec![entity],
            Some("models/cube.obj".to_string()),
            None,
            ElementSelection::default(),
        ));
        assert_eq!(selection.inspector_state(), InspectorState::Entity(entity));

        assert!(selection.restore(
            vec![entity],
            Some("models/cube.obj".to_string()),
            Some("lighting".to_string()),
            ElementSelection::default(),
        ));
        assert_eq!(
            selection.inspector_state(),
            InspectorState::Resource("lighting".to_string())
        );
    }

    /// A selection command names one subject: a command naming an entity and
    /// an asset is refused, a pick drops the previous subject, and undo puts
    /// the previous subject back.
    #[test]
    fn selection_commands_keep_one_subject_and_undo_the_previous_subject() {
        let mut engine = demo_engine();
        let entity = engine
            .world_mut()
            .create_entity()
            .build()
            .expect("entity builds");
        let inspector_state = |engine: &Engine| {
            engine
                .world()
                .get_resource::<EditorSelection>()
                .map(EditorSelection::inspector_state)
                .unwrap_or(InspectorState::None)
        };
        let select_entity = EditorCommand::SetSelection {
            entities: vec![entity],
            asset: None,
        };
        let select_asset = EditorCommand::SetSelection {
            entities: Vec::new(),
            asset: Some("models/cube.obj".to_string()),
        };

        let entity_pick =
            EditorCommand::apply_recorded(&mut engine, std::slice::from_ref(&select_entity));
        assert!(
            entity_pick.failures.is_empty(),
            "{:?}",
            entity_pick.failures
        );
        assert_eq!(inspector_state(&engine), InspectorState::Entity(entity));

        // An asset pick replaces the entity subject, and its undo brings the
        // entity back.
        let asset_pick = EditorCommand::apply_recorded(&mut engine, &[select_asset]);
        assert!(asset_pick.failures.is_empty(), "{:?}", asset_pick.failures);
        assert_eq!(
            inspector_state(&engine),
            InspectorState::Asset("models/cube.obj".to_string())
        );
        let asset_undo = EditorCommand::apply_recorded(&mut engine, &asset_pick.inverses);
        assert!(asset_undo.failures.is_empty(), "{:?}", asset_undo.failures);
        assert_eq!(inspector_state(&engine), InspectorState::Entity(entity));

        // A resource pick replaces the entity subject, and its undo brings
        // the entity back.
        let resource_pick = EditorCommand::apply_recorded(
            &mut engine,
            &[EditorCommand::SelectResource {
                resource: Some("lighting".to_string()),
            }],
        );
        assert!(
            resource_pick.failures.is_empty(),
            "{:?}",
            resource_pick.failures
        );
        assert_eq!(
            inspector_state(&engine),
            InspectorState::Resource("lighting".to_string())
        );
        let resource_undo = EditorCommand::apply_recorded(&mut engine, &resource_pick.inverses);
        assert!(
            resource_undo.failures.is_empty(),
            "{:?}",
            resource_undo.failures
        );
        assert_eq!(inspector_state(&engine), InspectorState::Entity(entity));

        // An entity pick clears a selected resource.
        let second_resource_pick = EditorCommand::apply_recorded(
            &mut engine,
            &[EditorCommand::SelectResource {
                resource: Some("lighting".to_string()),
            }],
        );
        assert!(
            second_resource_pick.failures.is_empty(),
            "{:?}",
            second_resource_pick.failures
        );
        let second_entity_pick = EditorCommand::apply_recorded(&mut engine, &[select_entity]);
        assert!(
            second_entity_pick.failures.is_empty(),
            "{:?}",
            second_entity_pick.failures
        );
        let after_entity_pick = engine
            .world()
            .get_resource::<EditorSelection>()
            .expect("the pick wrote the selection");
        assert_eq!(after_entity_pick.resource_name(), None);
        assert_eq!(inspector_state(&engine), InspectorState::Entity(entity));

        // A clear leaves a resource subject alone, because a resource is only
        // selected while the entity and asset slots are empty.
        let clear_resource_pick = EditorCommand::apply_recorded(
            &mut engine,
            &[EditorCommand::SelectResource {
                resource: Some("lighting".to_string()),
            }],
        );
        assert!(
            clear_resource_pick.failures.is_empty(),
            "{:?}",
            clear_resource_pick.failures
        );
        let clear_pick = EditorCommand::apply_recorded(
            &mut engine,
            &[EditorCommand::SetSelection {
                entities: Vec::new(),
                asset: None,
            }],
        );
        assert!(clear_pick.failures.is_empty(), "{:?}", clear_pick.failures);
        assert_eq!(
            inspector_state(&engine),
            InspectorState::Resource("lighting".to_string())
        );

        // A command naming an entity and an asset together is refused and
        // leaves the selection alone.
        let failures = EditorCommand::apply(
            &mut engine,
            &[EditorCommand::SetSelection {
                entities: vec![entity],
                asset: Some("models/cube.obj".to_string()),
            }],
        );
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert!(
            failures[0].1.contains("entity and an asset"),
            "the refusal names both slots: {}",
            failures[0].1
        );
        assert_eq!(
            inspector_state(&engine),
            InspectorState::Resource("lighting".to_string())
        );
    }

    /// A `RestoreSelection` command whose element set names two entities is
    /// refused and leaves the selection as it was.
    #[test]
    fn restoring_a_mixed_element_set_reports_the_refusal() {
        let mut engine = demo_engine();
        let first = engine
            .world_mut()
            .create_entity()
            .build()
            .expect("entity builds");
        let second = engine
            .world_mut()
            .create_entity()
            .build()
            .expect("entity builds");
        EditorCommand::apply(
            &mut engine,
            &[EditorCommand::SetSelection {
                entities: vec![first],
                asset: None,
            }],
        );
        let mut elements = ElementSelection::default();
        assert!(elements.set(
            "point".to_string(),
            vec![
                ElementRef {
                    entity: first,
                    id: 0,
                },
                ElementRef {
                    entity: first,
                    id: 1,
                },
            ],
        ));
        elements.elements_mut()[1].entity = second;
        let failures = EditorCommand::apply(
            &mut engine,
            &[EditorCommand::RestoreSelection {
                entities: vec![first],
                asset: None,
                resource: None,
                elements,
            }],
        );
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert!(
            failures[0]
                .1
                .contains("mix elements of more than one entity"),
            "the refusal names the element set: {}",
            failures[0].1
        );
        let selection = engine
            .world()
            .get_resource::<EditorSelection>()
            .expect("the selection resource");
        assert_eq!(selection.entities(), &[first]);
    }

    /// An element click replaces across kinds, extends only within the
    /// selection's kind (refusing and naming both kinds otherwise), and takes
    /// a range over the tool's report order.
    #[test]
    fn element_clicks_replace_extend_and_range_within_one_kind() {
        let element_owner = Entity::from_raw(1, 0);
        let other_entity = Entity::from_raw(2, 0);
        let reported_elements: Vec<ElementRef> = (0..4)
            .map(|id| ElementRef {
                entity: element_owner,
                id,
            })
            .collect();
        let clicked_element = reported_elements[2];

        // A plain click replaces whatever kind the selection held.
        let mut selection = EditorSelection::default();
        assert!(selection.set_elements(
            "tangent".to_string(),
            vec![ElementRef {
                entity: element_owner,
                id: 9
            }]
        ));
        let reset_clicked_selection = selection
            .elements_for_click(
                SelectionClick::Reset,
                clicked_element,
                "point",
                &reported_elements,
            )
            .expect("a plain click always applies");
        assert_eq!(reset_clicked_selection.kind(), "point");
        assert_eq!(reset_clicked_selection.elements(), &[clicked_element]);

        // Ctrl-clicking the same kind extends, and re-clicking an element
        // already selected only makes it last.
        selection.set_elements("point".to_string(), vec![reported_elements[0]]);
        let add_clicked_selection = selection
            .elements_for_click(
                SelectionClick::Add,
                clicked_element,
                "point",
                &reported_elements,
            )
            .expect("the kinds agree");
        assert_eq!(
            add_clicked_selection.elements(),
            &[reported_elements[0], clicked_element]
        );
        selection.set_elements(
            "point".to_string(),
            vec![reported_elements[0], clicked_element],
        );
        let reclicked_element_selection = selection
            .elements_for_click(
                SelectionClick::Add,
                reported_elements[0],
                "point",
                &reported_elements,
            )
            .expect("the kinds agree");
        assert_eq!(
            reclicked_element_selection.elements(),
            &[clicked_element, reported_elements[0]],
            "an element already selected moves to the end, it is not duplicated"
        );

        // A Ctrl-click naming another kind is refused, and the refusal names
        // both kinds.
        let refusal = selection
            .elements_for_click(
                SelectionClick::Add,
                clicked_element,
                "tangent",
                &reported_elements,
            )
            .expect_err("a tangent cannot extend a point selection");
        assert_eq!(
            refusal,
            ElementClickRefusal::KindMismatch {
                selected: "point".to_string(),
                clicked: "tangent".to_string(),
            }
        );
        assert!(refusal.to_string().contains("points"), "{refusal}");
        assert!(selection
            .elements_for_click(
                SelectionClick::Range,
                clicked_element,
                "tangent",
                &reported_elements
            )
            .is_err());

        // Shift covers the report order between the anchor and the click.
        selection.set_elements("point".to_string(), vec![reported_elements[0]]);
        let range_clicked_selection = selection
            .elements_for_click(
                SelectionClick::Range,
                clicked_element,
                "point",
                &reported_elements,
            )
            .expect("the kinds agree");
        assert_eq!(
            range_clicked_selection.elements(),
            &reported_elements[0..=2]
        );

        // A range whose anchor the report no longer holds is a plain click.
        selection.set_elements(
            "point".to_string(),
            vec![ElementRef {
                entity: element_owner,
                id: 77,
            }],
        );
        let unanchored_range_clicked_selection = selection
            .elements_for_click(
                SelectionClick::Range,
                clicked_element,
                "point",
                &reported_elements,
            )
            .expect("the kinds agree");
        assert_eq!(
            unanchored_range_clicked_selection.elements(),
            &[clicked_element]
        );

        // An extend that would mix two entities is refused by name.
        selection.set_elements(
            "point".to_string(),
            vec![ElementRef {
                entity: other_entity,
                id: 0,
            }],
        );
        assert_eq!(
            selection
                .elements_for_click(
                    SelectionClick::Add,
                    clicked_element,
                    "point",
                    &reported_elements
                )
                .expect_err("two entities cannot share one element selection"),
            ElementClickRefusal::OtherEntity
        );
    }

    /// A plain component with a field layout, so entity create and field
    /// writes have something to target.
    #[repr(C)]
    #[derive(Debug, Clone, Copy, PartialEq)]
    struct DemoComponent {
        strength: f32,
        enabled: bool,
    }
    impl pill_engine::Component for DemoComponent {}

    /// Hand-written layout mirroring what `#[derive(PillComponent)]` emits.
    static DEMO_COMPONENT_FIELDS: &[ComponentFieldDescriptor] = &[
        ComponentFieldDescriptor {
            name: "strength",
            type_tag: "f32",
            offset: 0,
            size: 4,
            align: 4,
            element_count: 0,
            decorators: std::borrow::Cow::Borrowed(&[]),
        },
        ComponentFieldDescriptor {
            name: "enabled",
            type_tag: "bool",
            offset: 4,
            size: 1,
            align: 1,
            element_count: 0,
            decorators: std::borrow::Cow::Borrowed(&[]),
        },
    ];

    fn demo_component_name() -> String {
        pill_engine::component::ComponentRegistry::registered_name::<DemoComponent>()
    }

    fn demo_engine() -> Engine {
        let mut engine = Engine::new();
        engine
            .world_mut()
            .register_component_with_layout::<DemoComponent>(DEMO_COMPONENT_FIELDS);
        engine
    }

    #[test]
    fn snapshot_list_reflects_live_entities() {
        let mut engine = demo_engine();
        let entity = engine
            .world_mut()
            .create_entity()
            .with(DemoComponent {
                strength: 2.0,
                enabled: true,
            })
            .build()
            .expect("entity builds");

        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        assert_eq!(snapshot.entities.len(), 1);
        assert_eq!(snapshot.entities[0].entity, entity);
        assert_eq!(snapshot.entities[0].component_count, 1);

        // Detail capture reads the component values.
        let detail = EditorSnapshot::capture_detail(&engine, entity).expect("detail");
        assert_eq!(detail.components.len(), 1);
        assert!(detail.components[0].type_name.contains("DemoComponent"));
        assert_eq!(
            detail.components[0].field_values,
            vec![FieldValue::F32(2.0), FieldValue::Bool(true)]
        );
    }

    #[test]
    fn selection_details_capture_the_primary_and_every_selected_entity() {
        let mut engine = demo_engine();
        let carrier = engine
            .world_mut()
            .create_entity()
            .with(DemoComponent {
                strength: 2.0,
                enabled: true,
            })
            .build()
            .expect("the carrier builds");
        let plain = engine
            .world_mut()
            .create_entity()
            .build()
            .expect("the plain entity builds");
        let mut selection = EditorSelection::default();
        selection.set_entities(vec![carrier, plain]);

        let (primary_entity_detail, selected_details) =
            EditorSnapshot::capture_selection_details(&engine, &selection);

        assert_eq!(
            primary_entity_detail.map(|detail| detail.entity),
            Some(plain)
        );
        assert_eq!(selected_details.len(), 2);
        assert_eq!(selected_details[0].entity, carrier);
        assert_eq!(selected_details[0].components.len(), 1);
        assert_eq!(selected_details[1].entity, plain);
        assert!(selected_details[1].components.is_empty());
    }

    /// A component tool over the test module's own component.
    struct DemoComponentTool;

    impl crate::tools::EditorTool for DemoComponentTool {
        fn name(&self) -> &'static str {
            "demo component"
        }

        fn label(&self) -> &'static str {
            "Demo Component"
        }

        fn is_global(&self) -> bool {
            false
        }

        fn required_component_name(&self) -> Option<&'static str> {
            Some("DemoComponent")
        }
    }

    #[test]
    fn the_snapshot_carries_the_component_tools_the_selection_is_offered() {
        let mut engine = demo_engine();
        let carrier = engine
            .world_mut()
            .create_entity()
            .with(DemoComponent {
                strength: 1.0,
                enabled: true,
            })
            .build()
            .expect("the carrier builds");
        let plain = engine
            .world_mut()
            .create_entity()
            .build()
            .expect("the plain entity builds");
        crate::tools::tool_registry_mut(engine.world_mut()).register_tool(&DemoComponentTool);

        // Nothing selected: no row.
        let empty = EditorSnapshot::capture_engine_tiers(&engine, 0);
        assert!(empty.component_tools.is_empty());

        // The carrier offers its row, inactive until the tool is chosen.
        let mut selection = EditorSelection::default();
        selection.select_only(carrier);
        engine.world_mut().insert_resource(selection);
        let offered = EditorSnapshot::capture_engine_tiers(&engine, 1);
        assert_eq!(
            offered.component_tools,
            vec![ComponentToolRow {
                name: "demo component".to_string(),
                label: "Demo Component".to_string(),
                active: false,
            }]
        );
        let changed_fields = empty.changed_fields(&offered);
        assert!(
            changed_fields
                .split(',')
                .any(|field| field == "component_tools"),
            "a row appearing is a change the frame has to draw: {changed_fields}"
        );

        // Choosing the tool turns its row active.
        crate::tools::activate_tool(engine.world_mut(), Some("demo component"))
            .expect("the demo tool is registered");
        let chosen = EditorSnapshot::capture_engine_tiers(&engine, 2);
        assert_eq!(chosen.component_tools.len(), 1);
        assert!(chosen.component_tools[0].active);

        // An entity that carries nothing is offered nothing.
        let mut plain_selection = EditorSelection::default();
        plain_selection.select_only(plain);
        engine.world_mut().insert_resource(plain_selection);
        let nothing_offered = EditorSnapshot::capture_engine_tiers(&engine, 3);
        assert!(nothing_offered.component_tools.is_empty());
    }

    #[test]
    fn apply_changes_real_state_and_reports_failures() {
        let mut engine = demo_engine();
        let entity = engine
            .world_mut()
            .create_entity()
            .with(DemoComponent {
                strength: 1.0,
                enabled: false,
            })
            .build()
            .expect("entity builds");
        let component_type_name = demo_component_name();

        let failures = EditorCommand::apply(
            &mut engine,
            &[
                EditorCommand::SetComponentField {
                    entity,
                    component: component_type_name.clone(),
                    field: "strength".to_string(),
                    value: FieldValue::F32(5.0),
                },
                EditorCommand::SetComponentField {
                    entity,
                    component: component_type_name.clone(),
                    field: "strength".to_string(),
                    value: FieldValue::U32(3),
                },
            ],
        );
        // One bad value type; the good write still applied.
        assert_eq!(failures.len(), 1);
        let field_value = engine
            .world()
            .read_component_field(entity, &component_type_name, "strength")
            .expect("read");
        assert_eq!(field_value, FieldValue::F32(5.0));
    }

    /// A component with a fixed-size scalar array, for element writes.
    #[repr(C)]
    #[derive(Debug, Clone, Copy, PartialEq)]
    struct ArrayComponent {
        samples: [i16; 3],
    }
    impl pill_engine::Component for ArrayComponent {}

    static ARRAY_COMPONENT_FIELDS: &[ComponentFieldDescriptor] = &[ComponentFieldDescriptor {
        name: "values",
        type_tag: "array:i16",
        offset: 0,
        size: 6,
        align: 2,
        element_count: 3,
        decorators: std::borrow::Cow::Borrowed(&[]),
    }];

    fn array_component_name() -> String {
        pill_engine::component::ComponentRegistry::registered_name::<ArrayComponent>()
    }

    #[test]
    fn create_entity_command_builds_seeded_components() {
        let mut engine = demo_engine();
        let component_type_name = demo_component_name();
        let failures = EditorCommand::apply(
            &mut engine,
            &[EditorCommand::CreateEntity {
                placeholder: None,
                components: vec![ComponentSeed {
                    type_name: component_type_name.clone(),
                    fields: vec![
                        ("strength".to_string(), FieldValue::F32(9.0)),
                        ("enabled".to_string(), FieldValue::Bool(true)),
                    ],
                }],
            }],
        );
        assert!(failures.is_empty(), "create failed: {failures:?}");

        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        assert_eq!(snapshot.entities.len(), 1);
        let entity = snapshot.entities[0].entity;
        let entity_detail = EditorSnapshot::capture_detail(&engine, entity).expect("detail");
        assert_eq!(
            entity_detail.components[0].field_values,
            vec![FieldValue::F32(9.0), FieldValue::Bool(true)]
        );
    }

    #[test]
    fn destroy_entity_command_removes_row_and_queued_edits_error() {
        let mut engine = demo_engine();
        let component_type_name = demo_component_name();
        let entity = engine
            .world_mut()
            .create_entity()
            .with(DemoComponent {
                strength: 1.0,
                enabled: true,
            })
            .build()
            .expect("entity builds");

        let failures =
            EditorCommand::apply(&mut engine, &[EditorCommand::DestroyEntity { entity }]);
        assert!(failures.is_empty(), "destroy failed: {failures:?}");
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        assert!(snapshot.entities.is_empty());

        // Editing a dead entity surfaces an error instead of panicking.
        let failures = EditorCommand::apply(
            &mut engine,
            &[EditorCommand::SetComponentField {
                entity,
                component: component_type_name.clone(),
                field: "strength".to_string(),
                value: FieldValue::F32(2.0),
            }],
        );
        assert_eq!(failures.len(), 1);
        assert!(failures[0].1.contains("is not alive"));
    }

    /// The editor's generic field write reaches a component's registered
    /// field layout, which is the path the Inspector uses to edit values live.
    #[test]
    fn set_field_updates_a_registered_layout() {
        let mut engine = demo_engine();
        let entity = engine
            .world_mut()
            .create_entity()
            .with(DemoComponent {
                strength: 1.0,
                enabled: true,
            })
            .build()
            .unwrap();
        let component_type_name = demo_component_name();
        let failures = EditorCommand::apply(
            &mut engine,
            &[EditorCommand::SetComponentField {
                entity,
                component: component_type_name.clone(),
                field: "strength".into(),
                value: FieldValue::F32(0.8),
            }],
        );
        assert!(failures.is_empty(), "{failures:?}");
        assert!(engine
            .world()
            .read_component_fields(entity, &component_type_name)
            .unwrap()
            .contains(&FieldValue::F32(0.8)));
    }

    #[test]
    fn add_and_remove_component_commands_round_trip() {
        let mut engine = demo_engine();
        let array_component_type_name = array_component_name();
        engine
            .world_mut()
            .register_component_with_layout::<ArrayComponent>(ARRAY_COMPONENT_FIELDS);
        let entity = engine
            .world_mut()
            .create_entity()
            .with(DemoComponent {
                strength: 0.0,
                enabled: false,
            })
            .build()
            .expect("entity builds");

        // AddComponent zero-initialises a component with a field layout.
        let failures = EditorCommand::apply(
            &mut engine,
            &[EditorCommand::AddComponent {
                entity,
                component: array_component_type_name.clone(),
            }],
        );
        assert!(failures.is_empty(), "add failed: {failures:?}");
        let entity_detail = EditorSnapshot::capture_detail(&engine, entity).expect("detail");
        assert_eq!(entity_detail.components.len(), 2);
        let added = entity_detail
            .components
            .iter()
            .find(|view| view.type_name == array_component_type_name)
            .expect("added component visible");
        assert_eq!(
            added.field_values,
            vec![FieldValue::Array(vec![
                FieldValue::I16(0),
                FieldValue::I16(0),
                FieldValue::I16(0),
            ])]
        );

        // Adding the same component twice is refused.
        let duplicate_add_failures = EditorCommand::apply(
            &mut engine,
            &[EditorCommand::AddComponent {
                entity,
                component: array_component_type_name.clone(),
            }],
        );
        assert_eq!(duplicate_add_failures.len(), 1);

        // RemoveComponent detaches it again, leaving the other component.
        let remove_failures = EditorCommand::apply(
            &mut engine,
            &[EditorCommand::RemoveComponent {
                entity,
                component: array_component_type_name.clone(),
            }],
        );
        assert!(
            remove_failures.is_empty(),
            "remove failed: {remove_failures:?}"
        );
        let entity_detail_after_remove =
            EditorSnapshot::capture_detail(&engine, entity).expect("detail");
        assert_eq!(entity_detail_after_remove.components.len(), 1);
        assert!(entity_detail_after_remove.components[0]
            .type_name
            .contains("DemoComponent"));
    }

    #[test]
    fn set_array_element_command_writes_one_element() {
        let mut engine = demo_engine();
        let array_component_type_name = array_component_name();
        engine
            .world_mut()
            .register_component_with_layout::<ArrayComponent>(ARRAY_COMPONENT_FIELDS);
        let entity = engine
            .world_mut()
            .create_entity()
            .with(ArrayComponent { samples: [1, 2, 3] })
            .build()
            .expect("entity builds");

        let failures = EditorCommand::apply(
            &mut engine,
            &[EditorCommand::SetArrayElement {
                entity,
                component: array_component_type_name.clone(),
                field: "values".to_string(),
                index: 1,
                value: FieldValue::I16(9),
            }],
        );
        assert!(failures.is_empty(), "array write failed: {failures:?}");
        let field_value = engine
            .world()
            .read_component_field(entity, &array_component_type_name, "values")
            .expect("read");
        assert_eq!(
            field_value,
            FieldValue::Array(vec![
                FieldValue::I16(1),
                FieldValue::I16(9),
                FieldValue::I16(3)
            ])
        );
    }

    /// The system tier carries each system's owner, run options and access
    /// names, so the Systems tab can group and expand its rows without the
    /// engine.
    #[test]
    fn the_system_tier_carries_the_run_options_and_access_names() {
        struct Budget;
        impl pill_engine::Resource for Budget {}

        let mut engine = Engine::new();
        engine.set_ecs_diagnostics_interval(None);
        engine.world_mut().register_resource::<Budget>();
        engine.register_system_with_options(
            "move",
            pill_engine::SystemOptions::new(RunPhase::PreProject, 30).with_run_in_edit_mode(true),
            |_budget: pill_engine::Res<Budget>, _commands: pill_engine::Commands| {},
        );

        let systems = EditorSnapshot::capture_systems(&engine);
        assert_eq!(systems.len(), 1);
        let system = &systems[0];
        assert_eq!(system.system_owner, SystemOwner::PROJECT);
        assert_eq!(system.owner_label, "project");
        assert_eq!(system.phase, RunPhase::PreProject);
        assert_eq!(system.order, 30);
        assert!(system.run_in_edit_mode);
        assert!(system.uses_commands);
        assert!(system.component_reads.is_empty());
        assert_eq!(system.resource_reads.len(), 1);
        assert_eq!(system.resource_reads[0], std::any::type_name::<Budget>());
    }

    /// An extension's system names the module that registered it, not the
    /// module's place in the load order.
    #[test]
    fn an_extensions_system_is_labelled_with_its_module_name() {
        let mut engine = Engine::new();
        engine.set_ecs_diagnostics_interval(None);
        let extension_owner = SystemOwner::extension(2);
        engine.set_system_owner_name(extension_owner, "sample_module");
        engine.begin_module_registration(extension_owner);
        engine.register_system("step", || {});
        engine.end_module_registration();

        let systems = EditorSnapshot::capture_systems(&engine);
        assert_eq!(systems[0].owner_label, "sample_module");
    }

    #[test]
    fn pause_step_and_system_toggle_commands_drive_the_engine() {
        let run_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter_in_system = std::sync::Arc::clone(&run_count);
        let mut engine = Engine::new();
        engine.register_system("duplicate", move || {
            counter_in_system.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        engine.begin_module_registration(SystemOwner::extension(0));
        engine.register_system("duplicate", || {});
        engine.end_module_registration();

        // Pause via command; frames stop running systems.
        let failures =
            EditorCommand::apply(&mut engine, &[EditorCommand::SetPaused { paused: true }]);
        assert!(failures.is_empty());
        engine.process_frame().unwrap();
        assert_eq!(run_count.load(std::sync::atomic::Ordering::SeqCst), 0);

        // One step command runs exactly one phase.
        let step_failures = EditorCommand::apply(&mut engine, &[EditorCommand::StepOnce]);
        assert!(step_failures.is_empty());
        engine.process_frame().unwrap();
        assert_eq!(run_count.load(std::sync::atomic::Ordering::SeqCst), 1);
        engine.process_frame().unwrap();
        assert_eq!(run_count.load(std::sync::atomic::Ordering::SeqCst), 1);

        // Index-based toggle disables exactly one of the two same-named
        // systems.
        let toggle_failures = EditorCommand::apply(
            &mut engine,
            &[EditorCommand::SetSystemEnabled {
                index: 0,
                enabled: false,
            }],
        );
        assert!(toggle_failures.is_empty());
        let system_snapshots_after_toggle = engine.system_snapshots();
        assert!(!system_snapshots_after_toggle[0].enabled);
        assert!(system_snapshots_after_toggle[1].enabled);
    }

    /// Applies a recorded batch, undoes it, and checks a field's value.
    fn assert_field_round_trip(
        engine: &mut Engine,
        entity: Entity,
        component_type_name: &str,
        new_value: FieldValue,
    ) {
        let previous_value = engine
            .world()
            .read_component_field(entity, component_type_name, "strength")
            .expect("read before");
        let command = EditorCommand::SetComponentField {
            entity,
            component: component_type_name.to_string(),
            field: "strength".to_string(),
            value: new_value.clone(),
        };
        let recorded = EditorCommand::apply_recorded(engine, std::slice::from_ref(&command));
        assert!(recorded.failures.is_empty());
        assert!(recorded.fully_invertible);
        assert_eq!(recorded.inverses.len(), 1);

        // Undo restores the previous value; redo applies the edit again.
        let undo = EditorCommand::apply_recorded(engine, &recorded.inverses);
        assert!(undo.failures.is_empty());
        let restored_value = engine
            .world()
            .read_component_field(entity, component_type_name, "strength")
            .expect("read restored");
        assert_eq!(restored_value, previous_value);
        let redo = EditorCommand::apply_recorded(engine, std::slice::from_ref(&command));
        assert!(redo.failures.is_empty());
        let reapplied_value = engine
            .world()
            .read_component_field(entity, component_type_name, "strength")
            .expect("read reapplied");
        assert_eq!(reapplied_value, new_value);
    }

    #[test]
    fn recorded_apply_inverts_field_edits() {
        let mut engine = demo_engine();
        let entity = engine
            .world_mut()
            .create_entity()
            .with(DemoComponent {
                strength: 2.0,
                enabled: true,
            })
            .build()
            .expect("entity builds");
        let component_type_name = demo_component_name();
        assert_field_round_trip(
            &mut engine,
            entity,
            &component_type_name,
            FieldValue::F32(7.5),
        );
    }

    #[test]
    fn recorded_apply_inverts_array_element_edits() {
        let mut engine = demo_engine();
        engine
            .world_mut()
            .register_component_with_layout::<ArrayComponent>(ARRAY_COMPONENT_FIELDS);
        let entity = engine
            .world_mut()
            .create_entity()
            .with(ArrayComponent {
                samples: [10, 20, 30],
            })
            .build()
            .expect("entity builds");
        let component_type_name = array_component_name();

        let edit = EditorCommand::SetArrayElement {
            entity,
            component: component_type_name.clone(),
            field: "values".to_string(),
            index: 1,
            value: FieldValue::I16(99),
        };
        let recorded = EditorCommand::apply_recorded(&mut engine, std::slice::from_ref(&edit));
        assert!(recorded.failures.is_empty(), "{:?}", recorded.failures);
        assert!(recorded.fully_invertible);

        let undo = EditorCommand::apply_recorded(&mut engine, &recorded.inverses);
        assert!(undo.failures.is_empty());
        let field_value = engine
            .world()
            .read_component_field(entity, &component_type_name, "values")
            .expect("read array");
        assert_eq!(
            field_value,
            FieldValue::Array(vec![
                FieldValue::I16(10),
                FieldValue::I16(20),
                FieldValue::I16(30)
            ])
        );

        // An element outside the array is never applied, so it is never
        // recorded either.
        let out_of_range_edit = EditorCommand::SetArrayElement {
            entity,
            component: component_type_name,
            field: "values".to_string(),
            index: 9,
            value: FieldValue::I16(1),
        };
        let out_of_range_recorded =
            EditorCommand::apply_recorded(&mut engine, std::slice::from_ref(&out_of_range_edit));
        assert_eq!(out_of_range_recorded.failures.len(), 1);
        assert!(!out_of_range_recorded.fully_invertible);
        assert!(out_of_range_recorded.inverses.is_empty());
    }

    #[test]
    fn recorded_apply_inverts_create_and_destroy_with_restore() {
        let mut engine = demo_engine();
        let component_type_name = demo_component_name();

        // Create: the inverse destroys the very handle the creation took.
        let create = EditorCommand::CreateEntity {
            placeholder: None,
            components: vec![ComponentSeed {
                type_name: component_type_name.clone(),
                fields: vec![
                    ("strength".to_string(), FieldValue::F32(4.5)),
                    ("enabled".to_string(), FieldValue::Bool(true)),
                ],
            }],
        };
        let recorded = EditorCommand::apply_recorded(&mut engine, std::slice::from_ref(&create));
        assert!(recorded.failures.is_empty(), "{:?}", recorded.failures);
        let [EditorCommand::DestroyEntity {
            entity: created_entity,
        }] = recorded.inverses.as_slice()
        else {
            panic!(
                "create must invert to a destroy, got {:?}",
                recorded.inverses
            );
        };
        let created_entity = *created_entity;
        let undo = EditorCommand::apply_recorded(&mut engine, &recorded.inverses);
        assert!(undo.failures.is_empty());
        assert!(!engine.world().is_entity_valid(created_entity));

        // Destroy: the inverse restores the entity, with its values, under a
        // fresh handle reported as a remap.
        let entity = engine
            .world_mut()
            .create_entity()
            .with(DemoComponent {
                strength: 6.5,
                enabled: false,
            })
            .build()
            .expect("entity builds");
        let destroy = EditorCommand::DestroyEntity { entity };
        let destroy_recorded =
            EditorCommand::apply_recorded(&mut engine, std::slice::from_ref(&destroy));
        assert!(
            destroy_recorded.failures.is_empty(),
            "{:?}",
            destroy_recorded.failures
        );
        let [EditorCommand::RestoreEntity { previous, .. }] = destroy_recorded.inverses.as_slice()
        else {
            panic!(
                "destroy must invert to a restore, got {:?}",
                destroy_recorded.inverses
            );
        };
        assert_eq!(*previous, entity);
        let destroy_undo = EditorCommand::apply_recorded(&mut engine, &destroy_recorded.inverses);
        assert!(
            destroy_undo.failures.is_empty(),
            "{:?}",
            destroy_undo.failures
        );
        let [(dead_handle, restored_handle)] = destroy_undo.entity_remaps.as_slice() else {
            panic!(
                "restore must report the remap, got {:?}",
                destroy_undo.entity_remaps
            );
        };
        assert_eq!(*dead_handle, entity);
        let strength = engine
            .world()
            .read_component_field(*restored_handle, &component_type_name, "strength")
            .expect("restored value");
        assert_eq!(strength, FieldValue::F32(6.5));

        // The remap rewrites a command naming the dead handle.
        let mut queued_after_destroy = destroy.clone();
        queued_after_destroy.remap_entity(entity, *restored_handle);
        assert_eq!(
            queued_after_destroy,
            EditorCommand::DestroyEntity {
                entity: *restored_handle
            }
        );
    }

    #[test]
    fn recorded_apply_inverts_component_add_and_remove_with_values() {
        let mut engine = demo_engine();
        engine
            .world_mut()
            .register_component_with_layout::<ArrayComponent>(ARRAY_COMPONENT_FIELDS);
        let entity = engine
            .world_mut()
            .create_entity()
            .with(DemoComponent {
                strength: 3.0,
                enabled: true,
            })
            .build()
            .expect("entity builds");
        let array_component_type_name = array_component_name();

        // Add inverts to remove.
        let add = EditorCommand::AddComponent {
            entity,
            component: array_component_type_name.clone(),
        };
        let recorded = EditorCommand::apply_recorded(&mut engine, std::slice::from_ref(&add));
        assert!(recorded.failures.is_empty(), "{:?}", recorded.failures);
        assert!(matches!(
            recorded.inverses.as_slice(),
            [EditorCommand::RemoveComponent { .. }]
        ));
        let undo = EditorCommand::apply_recorded(&mut engine, &recorded.inverses);
        assert!(undo.failures.is_empty());

        // Remove inverts to a restore that brings the values back.
        let failures = EditorCommand::apply(
            &mut engine,
            &[EditorCommand::AddComponent {
                entity,
                component: array_component_type_name.clone(),
            }],
        );
        assert!(failures.is_empty());
        let element_write_failures = EditorCommand::apply(
            &mut engine,
            &[EditorCommand::SetArrayElement {
                entity,
                component: array_component_type_name.clone(),
                field: "values".to_string(),
                index: 2,
                value: FieldValue::I16(42),
            }],
        );
        assert!(element_write_failures.is_empty());

        let remove = EditorCommand::RemoveComponent {
            entity,
            component: array_component_type_name.clone(),
        };
        let remove_recorded =
            EditorCommand::apply_recorded(&mut engine, std::slice::from_ref(&remove));
        assert!(
            remove_recorded.failures.is_empty(),
            "{:?}",
            remove_recorded.failures
        );
        let remove_undo = EditorCommand::apply_recorded(&mut engine, &remove_recorded.inverses);
        assert!(
            remove_undo.failures.is_empty(),
            "{:?}",
            remove_undo.failures
        );
        let field_value = engine
            .world()
            .read_component_field(entity, &array_component_type_name, "values")
            .expect("values restored");
        assert_eq!(
            field_value,
            FieldValue::Array(vec![
                FieldValue::I16(0),
                FieldValue::I16(0),
                FieldValue::I16(42)
            ])
        );
    }

    #[test]
    fn recorded_apply_marks_engine_controls_unrecordable() {
        let mut engine = demo_engine();
        let recorded = EditorCommand::apply_recorded(
            &mut engine,
            &[
                EditorCommand::SetPaused { paused: true },
                EditorCommand::StepOnce,
            ],
        );
        assert!(recorded.failures.is_empty());
        // Controls never enter the history as steps.
        assert!(!recorded.fully_invertible);
        assert!(recorded.inverses.is_empty());
    }

    /// Choosing a tool is a control: the registry's active name moves and no
    /// undo step is recorded.
    #[test]
    fn choosing_a_tool_activates_it_without_recording_a_step() {
        let mut engine = demo_engine();
        let recorded = EditorCommand::apply_recorded(
            &mut engine,
            &[EditorCommand::SetTool {
                tool: Some("rotate".to_string()),
            }],
        );
        assert!(recorded.failures.is_empty(), "{:?}", recorded.failures);
        assert!(!recorded.fully_invertible);
        assert!(recorded.inverses.is_empty());
        let active_tool_name = crate::tools::find_active_tool_name(&engine);
        assert_eq!(active_tool_name.as_deref(), Some("rotate"));
    }

    /// A name nobody registered fails the command with the registry's list of
    /// the tools that exist, so a stale row says what is wrong.
    #[test]
    fn choosing_an_unknown_tool_reports_the_registered_names() {
        let mut engine = demo_engine();
        let recorded = EditorCommand::apply_recorded(
            &mut engine,
            &[EditorCommand::SetTool {
                tool: Some("spline".to_string()),
            }],
        );
        assert_eq!(recorded.failures.len(), 1, "one command, one failure");
        let (_, reason) = &recorded.failures[0];
        assert!(
            reason.contains("spline") && reason.contains("translate"),
            "the failure names the missing tool and the ones that exist: {reason}"
        );
        assert_eq!(crate::tools::find_active_tool_name(&engine), None);
    }

    #[test]
    fn an_element_selection_holds_one_entity_and_one_kind() {
        let mut selection = EditorSelection::default();
        let first = Entity::from_raw(1, 0);
        let second = Entity::from_raw(2, 0);

        // Two elements of one entity are a legal selection.
        assert!(selection.set_elements(
            "control point".to_string(),
            vec![
                ElementRef {
                    entity: first,
                    id: 0,
                },
                ElementRef {
                    entity: first,
                    id: 2,
                },
            ],
        ));
        assert_eq!(selection.elements().kind(), "control point");
        assert_eq!(selection.elements().element_owner(), Some(first));
        assert!(selection.elements().contains(first, 2));

        // A set that names two entities is refused and changes nothing.
        let previous_element_selection = selection.elements().clone();
        assert!(!selection.set_elements(
            "control point".to_string(),
            vec![
                ElementRef {
                    entity: first,
                    id: 0,
                },
                ElementRef {
                    entity: second,
                    id: 0,
                },
            ],
        ));
        assert_eq!(
            selection.elements(),
            &previous_element_selection,
            "a refused set leaves the selection as it was"
        );

        selection.clear_elements();
        assert!(selection.elements().is_empty());
        assert_eq!(selection.elements().kind(), "");
    }

    #[test]
    fn an_entity_pick_clears_the_elements_and_its_undo_brings_them_back() {
        let mut engine = demo_engine();
        let entity = engine
            .world_mut()
            .create_entity()
            .with(DemoComponent {
                strength: 1.0,
                enabled: true,
            })
            .build()
            .expect("entity builds");

        // A tool had two elements of that entity selected.
        let recorded = EditorCommand::apply_recorded(
            &mut engine,
            &[EditorCommand::SetElementSelection {
                kind: "control point".to_string(),
                elements: vec![ElementRef { entity, id: 0 }, ElementRef { entity, id: 1 }],
            }],
        );
        assert!(recorded.failures.is_empty(), "{:?}", recorded.failures);
        assert!(
            recorded.fully_invertible,
            "an element pick is one undo step"
        );

        // Picking the entity again replaces the entity slot and drops the
        // elements, which belonged to the selection it replaced.
        let pick = EditorCommand::apply_recorded(
            &mut engine,
            &[EditorCommand::SetSelection {
                entities: vec![entity],
                asset: None,
            }],
        );
        assert!(pick.failures.is_empty(), "{:?}", pick.failures);
        let selection = engine
            .world()
            .get_resource::<EditorSelection>()
            .expect("the pick wrote the selection");
        assert!(
            selection.elements().is_empty(),
            "an entity pick clears the element slot"
        );

        // Its undo puts the elements back, and leaves the entity slot as the
        // pick found it: nothing was selected there before the pick.
        let undo = EditorCommand::apply_recorded(&mut engine, &pick.inverses);
        assert!(undo.failures.is_empty(), "{:?}", undo.failures);
        let undone_selection = engine
            .world()
            .get_resource::<EditorSelection>()
            .expect("the undo wrote the selection");
        assert_eq!(undone_selection.elements().elements().len(), 2);
        assert_eq!(undone_selection.elements().kind(), "control point");
        assert_eq!(
            undone_selection.primary_entity(),
            None,
            "the entity slot held nothing before the pick, so the undo clears it"
        );
    }

    #[test]
    fn recorded_delete_group_restores_the_entity_and_the_selection() {
        let mut engine = demo_engine();
        let entity = engine
            .world_mut()
            .create_entity()
            .with(DemoComponent {
                strength: 6.5,
                enabled: true,
            })
            .build()
            .expect("entity builds");
        // The user had this entity selected.
        let failures = EditorCommand::apply(
            &mut engine,
            &[EditorCommand::SetSelection {
                entities: vec![entity],
                asset: None,
            }],
        );
        assert!(failures.is_empty(), "{failures:?}");

        // The delete the menu records clears the selection, then destroys.
        let (commands, label) = crate::entities::build_entity_delete_step(entity, None);
        assert_eq!(label, "delete entity");
        let recorded = EditorCommand::apply_recorded(&mut engine, &commands);
        assert!(recorded.failures.is_empty(), "{:?}", recorded.failures);
        assert!(recorded.fully_invertible);
        assert!(!engine.world().is_entity_valid(entity));
        let selection = engine
            .world()
            .get_resource::<EditorSelection>()
            .expect("the delete wrote the selection resource");
        assert_eq!(
            selection.primary_entity(),
            None,
            "the delete clears the selection"
        );

        // The undo restores the entity under a fresh handle, and the batch's
        // own selection command follows it there.
        let undo = EditorCommand::apply_recorded(&mut engine, &recorded.inverses);
        assert!(undo.failures.is_empty(), "{:?}", undo.failures);
        let [(previous, restored_handle)] = undo.entity_remaps.as_slice() else {
            panic!(
                "the delete's undo must report the restore's remap, got {:?}",
                undo.entity_remaps
            );
        };
        assert_eq!(*previous, entity);
        let restored_selection = engine
            .world()
            .get_resource::<EditorSelection>()
            .expect("selection resource");
        assert_eq!(
            restored_selection.primary_entity(),
            Some(*restored_handle),
            "the selection must follow the restored entity to its fresh handle"
        );
        assert_eq!(
            restored_selection.asset_path(),
            None,
            "the delete was of an entity-only selection, so no asset comes back"
        );
        let strength = engine
            .world()
            .read_component_field(*restored_handle, &demo_component_name(), "strength")
            .expect("restored value");
        assert_eq!(strength, FieldValue::F32(6.5));
    }

    /// A note file as an asset, for the asset reference tests.
    #[derive(Debug)]
    struct Note;
    impl pill_engine::asset::Asset for Note {}
    trait_type_map::impl_trait_accessible!(dyn pill_engine::asset::Asset; Note);

    impl pill_engine::asset_metadata::ImportedAsset for Note {
        type ImportSettings = NoteSettings;
        const SOURCE_EXTENSIONS: &'static [&'static str] = &["note"];

        fn metadata_type_name() -> &'static str {
            "pill_editor_core::tests::Note"
        }

        fn import(
            _name: &str,
            _bytes: &[u8],
            _settings: &NoteSettings,
        ) -> pill_engine::AssetLoadResult<Self> {
            Ok(Self)
        }
    }

    /// Another imported type, so a wrong-type pick has something to name.
    #[derive(Debug)]
    struct Card;
    impl pill_engine::asset::Asset for Card {}
    trait_type_map::impl_trait_accessible!(dyn pill_engine::asset::Asset; Card);

    impl pill_engine::asset_metadata::ImportedAsset for Card {
        type ImportSettings = NoteSettings;
        const SOURCE_EXTENSIONS: &'static [&'static str] = &["card"];

        fn metadata_type_name() -> &'static str {
            "pill_editor_core::tests::Card"
        }

        fn import(
            _name: &str,
            _bytes: &[u8],
            _settings: &NoteSettings,
        ) -> pill_engine::AssetLoadResult<Self> {
            Ok(Self)
        }
    }

    /// The test assets' (empty) import settings.
    #[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
    struct NoteSettings {}

    /// A component with one note reference, laid out as the derive does.
    #[repr(C)]
    #[derive(Debug, Clone, Copy)]
    struct NoteHolder {
        note: pill_engine::Handle<Note>,
    }
    impl pill_engine::Component for NoteHolder {}

    static NOTE_HOLDER_FIELDS: &[ComponentFieldDescriptor] = &[ComponentFieldDescriptor {
        name: "note",
        type_tag: "struct:Handle<Note>",
        offset: 0,
        size: 8,
        align: 4,
        element_count: 0,
        decorators: std::borrow::Cow::Borrowed(&[]),
    }];

    /// One `.meta` sidecar's text: the header naming `asset_type` and `guid`.
    fn build_sidecar_text(asset_type: &str, guid: &str) -> String {
        let document = serde_json::json!({
            "format_version": 1,
            "asset_type": asset_type,
            "guid": guid,
            "settings": {},
        });
        String::from_utf8(
            pill_engine::asset_document::render(&document).expect("the sidecar renders"),
        )
        .expect("the sidecar is UTF-8")
    }

    /// Builds an engine with both test asset types registered and a mounted
    /// scratch `res` that holds `a.note`, `b.note` and `c.card`, each with a
    /// `.meta`. The asset database is built over that folder, and one entity's
    /// note field references nothing.
    fn build_reference_engine(scenario_name: &str) -> (Engine, Entity, String, std::path::PathBuf) {
        let test_directory = std::env::temp_dir().join(format!(
            "pill-editor-asset-reference-{scenario_name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&test_directory);
        std::fs::create_dir_all(&test_directory).unwrap();
        for (file, guid, asset_type) in [
            (
                "a.note",
                "000000000000000000000000000000a1",
                "pill_editor_core::tests::Note",
            ),
            (
                "b.note",
                "000000000000000000000000000000b1",
                "pill_editor_core::tests::Note",
            ),
            (
                "c.card",
                "000000000000000000000000000000c1",
                "pill_editor_core::tests::Card",
            ),
        ] {
            std::fs::write(test_directory.join(file), "x").unwrap();
            std::fs::write(
                test_directory.join(format!("{file}.meta")),
                build_sidecar_text(asset_type, guid),
            )
            .unwrap();
        }
        pill_engine::asset_store::mount_directory(&test_directory);
        let mut engine = Engine::new();
        let world = engine.world_mut();
        world.register_imported_asset::<Note>();
        world.register_imported_asset::<Card>();
        world.register_component_with_layout::<NoteHolder>(NOTE_HOLDER_FIELDS);
        world.record_asset_field_type(
            pill_engine::ComponentId::of::<NoteHolder>(),
            "note",
            "pill_editor_core::tests::Note",
        );
        let import_registry = world
            .get_resource::<pill_engine::ImportRegistry>()
            .unwrap()
            .clone();
        world.insert_resource(pill_engine::AssetDatabase::from_directory(
            &test_directory,
            &import_registry,
        ));
        let entity = world
            .create_entity()
            .with(NoteHolder {
                note: pill_engine::Handle::INVALID,
            })
            .build()
            .unwrap();
        let component_type_name =
            pill_engine::component::ComponentRegistry::registered_name::<NoteHolder>();
        (engine, entity, component_type_name, test_directory)
    }

    /// Returns the note field's label as the Inspector would show it.
    fn read_note_field_label(engine: &Engine, entity: Entity) -> AssetReferenceLabel {
        let entity_detail = EditorSnapshot::capture_detail(engine, entity).unwrap();
        let component_view = entity_detail
            .components
            .iter()
            .find(|view| view.type_name.contains("NoteHolder"))
            .unwrap();
        component_view.asset_labels[0]
            .clone()
            .expect("an asset field has a label")
    }

    /// One `SetFieldAsset` for the note field.
    fn pick_asset_reference(
        entity: Entity,
        component_type_name: &str,
        reference: Option<&str>,
    ) -> EditorCommand {
        EditorCommand::SetFieldAsset {
            entity,
            component: component_type_name.to_owned(),
            field: "note".to_owned(),
            reference: reference.map(str::to_owned),
        }
    }

    /// Queues `commands` as one recorded step and applies it.
    fn apply_recorded_step(engine: &mut Engine, commands: Vec<EditorCommand>) {
        let world = engine.world_mut();
        crate::commands::ensure_command_resources(world);
        world
            .get_resource_mut::<crate::commands::PendingEditorCommands>()
            .expect("the command queue exists")
            .push_recorded(commands, "test edit", None);
        crate::drain::apply_pending_batches(engine, 0);
    }

    /// The command that deletes the note the reference tests point at.
    fn build_note_delete() -> EditorCommand {
        EditorCommand::DeleteAssetFile {
            path: "a.note".to_owned(),
        }
    }

    /// Undoing the delete of an asset brings its handle back, so the field that
    /// names it resolves without being picked again. That holds after a redo
    /// too, and while another asset was loaded in between.
    #[test]
    fn undoing_an_asset_delete_restores_the_references_to_it() {
        let _mount = crate::test_support::lock_asset_mount();
        let (mut engine, entity, component_type_name, test_directory) =
            build_reference_engine("delete-undo");
        apply_recorded_step(
            &mut engine,
            vec![pick_asset_reference(
                entity,
                &component_type_name,
                Some("a.note"),
            )],
        );
        let note_label = AssetReferenceLabel::Named("a.note".to_owned());
        assert_eq!(read_note_field_label(&engine, entity), note_label);

        apply_recorded_step(&mut engine, vec![build_note_delete()]);
        assert!(!test_directory.join("a.note").exists());
        assert_ne!(read_note_field_label(&engine, entity), note_label);
        let failures = EditorCommand::apply(
            &mut engine,
            &[pick_asset_reference(
                entity,
                &component_type_name,
                Some("b.note"),
            )],
        );
        assert!(failures.is_empty(), "{failures:?}");

        // The unrecorded pick above moved the field to the other note; put the
        // deleted note's handle back the way the history does.
        crate::drain::step_history(&mut engine, crate::drain::HistoryDirection::Undo);
        crate::drain::apply_pending_batches(&mut engine, 0);
        assert!(test_directory.join("a.note").exists());
        crate::drain::step_history(&mut engine, crate::drain::HistoryDirection::Undo);
        crate::drain::step_history(&mut engine, crate::drain::HistoryDirection::Redo);
        crate::drain::apply_pending_batches(&mut engine, 0);
        assert_eq!(read_note_field_label(&engine, entity), note_label);

        // The field keeps the handle through a redo and a second undo.
        crate::drain::step_history(&mut engine, crate::drain::HistoryDirection::Redo);
        crate::drain::apply_pending_batches(&mut engine, 0);
        assert_ne!(read_note_field_label(&engine, entity), note_label);
        crate::drain::step_history(&mut engine, crate::drain::HistoryDirection::Undo);
        crate::drain::apply_pending_batches(&mut engine, 0);
        assert_eq!(read_note_field_label(&engine, entity), note_label);

        let _ = std::fs::remove_dir_all(&test_directory);
    }

    /// A file deleted while the game runs stays deleted at Stop, and its undo
    /// step moves to the document's history. A play-time entity edit does not.
    #[test]
    fn an_asset_deleted_during_play_can_be_undone_after_stop() {
        let _mount = crate::test_support::lock_asset_mount();
        let (mut engine, entity, component_type_name, test_directory) =
            build_reference_engine("play-delete");
        apply_recorded_step(
            &mut engine,
            vec![pick_asset_reference(
                entity,
                &component_type_name,
                Some("a.note"),
            )],
        );
        let note_label = AssetReferenceLabel::Named("a.note".to_owned());

        engine.set_run_mode(pill_engine::RunMode::Editing);
        let failures = EditorCommand::apply(&mut engine, &[EditorCommand::EnterPlay]);
        assert!(failures.is_empty(), "{failures:?}");
        apply_recorded_step(
            &mut engine,
            vec![pick_asset_reference(entity, &component_type_name, None)],
        );
        apply_recorded_step(&mut engine, vec![build_note_delete()]);
        let failures = EditorCommand::apply(&mut engine, &[EditorCommand::ExitPlay]);
        assert!(failures.is_empty(), "{failures:?}");

        assert!(!test_directory.join("a.note").exists());
        let undo_depth = engine
            .world()
            .get_resource::<crate::history::CommandHistory>()
            .expect("the history exists")
            .undo_depth();
        assert_eq!(undo_depth, 2, "the pick before Play, and the delete");
        crate::drain::step_history(&mut engine, crate::drain::HistoryDirection::Undo);
        crate::drain::apply_pending_batches(&mut engine, 0);
        assert!(test_directory.join("a.note").exists());
        assert_eq!(read_note_field_label(&engine, entity), note_label);

        let _ = std::fs::remove_dir_all(&test_directory);
    }

    /// Picking an unloaded asset by path loads it and points the field at it.
    /// A guid names an asset just as well as its path, the recorded inverse
    /// restores the previous reference, and `None` clears the field.
    #[test]
    fn asset_picks_load_assign_undo_clear_and_refuse() {
        let _mount = crate::test_support::lock_asset_mount();
        let (mut engine, entity, component_type_name, test_directory) =
            build_reference_engine("pick");
        assert_eq!(
            read_note_field_label(&engine, entity),
            AssetReferenceLabel::Unset
        );

        let applied = EditorCommand::apply_recorded(
            &mut engine,
            &[pick_asset_reference(
                entity,
                &component_type_name,
                Some("a.note"),
            )],
        );
        assert!(applied.failures.is_empty(), "{:?}", applied.failures);
        assert_eq!(
            read_note_field_label(&engine, entity),
            AssetReferenceLabel::Named("a.note".to_owned())
        );

        let by_guid = EditorCommand::apply_recorded(
            &mut engine,
            &[pick_asset_reference(
                entity,
                &component_type_name,
                Some("000000000000000000000000000000b1"),
            )],
        );
        assert!(by_guid.failures.is_empty(), "{:?}", by_guid.failures);
        assert_eq!(
            read_note_field_label(&engine, entity),
            AssetReferenceLabel::Named("b.note".to_owned())
        );

        // Undo: the inverse is a plain field write of the previous handle.
        let undo = EditorCommand::apply_recorded(&mut engine, &by_guid.inverses);
        assert!(undo.failures.is_empty(), "{:?}", undo.failures);
        assert_eq!(
            read_note_field_label(&engine, entity),
            AssetReferenceLabel::Named("a.note".to_owned())
        );

        // Another asset type, a path the project lacks and an unknown guid
        // are refused, and the field keeps what it had.
        for reference in ["c.card", "missing.note", "000000000000000000000000000000ff"] {
            let refused = EditorCommand::apply_recorded(
                &mut engine,
                &[pick_asset_reference(
                    entity,
                    &component_type_name,
                    Some(reference),
                )],
            );
            assert_eq!(refused.failures.len(), 1, "{reference} is refused");
            assert_eq!(
                read_note_field_label(&engine, entity),
                AssetReferenceLabel::Named("a.note".to_owned())
            );
        }

        let cleared = EditorCommand::apply_recorded(
            &mut engine,
            &[pick_asset_reference(entity, &component_type_name, None)],
        );
        assert!(cleared.failures.is_empty(), "{:?}", cleared.failures);
        assert_eq!(
            read_note_field_label(&engine, entity),
            AssetReferenceLabel::Unset
        );
        std::fs::remove_dir_all(&test_directory).unwrap();
    }

    /// A pick may name a guid the store holds with no file behind it: an asset
    /// built in code then resolves to its own handle instead of failing as an
    /// unknown project guid. A guid nothing holds is still refused by name.
    #[test]
    fn a_pick_takes_a_guid_the_store_holds_without_a_file() {
        let mut engine = Engine::new();
        pill_ui_theme::register(engine.world_mut());
        let guid = pill_engine::AssetGuid::random().expect("a fresh guid");
        {
            let world = engine.world_mut();
            let asset_manager = world
                .get_resource_mut::<pill_engine::AssetManager>()
                .expect("the engine owns an asset store");
            asset_manager
                .add_named_with_guid(
                    "built.theme",
                    guid,
                    pill_ui_theme::ThemeOverrides::default(),
                )
                .expect("the name is free");
        }
        let field_value = resolve_asset_reference(&mut engine, &guid.to_string())
            .expect("a stored guid resolves");
        match field_value {
            FieldValue::Asset {
                asset_type,
                index,
                generation,
            } => {
                assert_eq!(asset_type.as_deref(), Some("pill_ui_theme::ThemeOverrides"));
                let theme_handle = engine
                    .world()
                    .get_resource::<pill_engine::AssetManager>()
                    .and_then(|asset_manager| {
                        asset_manager.handle_by_name::<pill_ui_theme::ThemeOverrides>("built.theme")
                    })
                    .expect("the asset stayed loaded");
                assert_eq!(
                    (index, generation),
                    (theme_handle.index(), theme_handle.generation())
                );
            }
            other => panic!("expected an asset value, got {other:?}"),
        }

        let unknown_guid = pill_engine::AssetGuid::random().expect("a fresh guid");
        let error = resolve_asset_reference(&mut engine, &unknown_guid.to_string()).unwrap_err();
        assert!(error.contains(&unknown_guid.to_string()), "{error}");
    }

    /// A pick may name a store asset by the name it was added under, which is
    /// the only identity an asset built in code without a guid has.
    #[test]
    fn a_pick_takes_the_name_the_store_holds_an_asset_under() {
        let mut engine = Engine::new();
        pill_ui_theme::register(engine.world_mut());
        {
            let world = engine.world_mut();
            let asset_manager = world
                .get_resource_mut::<pill_engine::AssetManager>()
                .expect("the engine owns an asset store");
            asset_manager
                .add_named(
                    "pill.theme.default",
                    pill_ui_theme::ThemeOverrides::default(),
                )
                .expect("the name is free");
        }
        let field_value = resolve_asset_reference(&mut engine, "pill.theme.default")
            .expect("a stored name resolves");
        match field_value {
            FieldValue::Asset {
                asset_type,
                index,
                generation,
            } => {
                assert_eq!(asset_type.as_deref(), Some("pill_ui_theme::ThemeOverrides"));
                let theme_handle = engine
                    .world()
                    .get_resource::<pill_engine::AssetManager>()
                    .and_then(|asset_manager| {
                        asset_manager
                            .handle_by_name::<pill_ui_theme::ThemeOverrides>("pill.theme.default")
                    })
                    .expect("the asset stayed loaded");
                assert_eq!(
                    (index, generation),
                    (theme_handle.index(), theme_handle.generation())
                );
            }
            other => panic!("expected an asset value, got {other:?}"),
        }
    }

    /// A component holding a reference to another entity, as the derive lays
    /// one out.
    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default)]
    struct TargetHolder {
        target: Entity,
        weight: f32,
    }
    impl pill_engine::Component for TargetHolder {}

    static TARGET_HOLDER_FIELDS: &[ComponentFieldDescriptor] = &[
        ComponentFieldDescriptor {
            name: "target",
            type_tag: "entity",
            offset: 0,
            size: std::mem::size_of::<Entity>(),
            align: 8,
            element_count: 0,
            decorators: std::borrow::Cow::Borrowed(&[]),
        },
        ComponentFieldDescriptor {
            name: "weight",
            type_tag: "f32",
            offset: 16,
            size: 4,
            align: 4,
            element_count: 0,
            decorators: std::borrow::Cow::Borrowed(&[]),
        },
    ];

    /// An engine with the holder registered, one holder (referencing nothing)
    /// and two entities it can be pointed at.
    fn holder_engine() -> (Engine, Entity, Entity, Entity) {
        let mut engine = Engine::new();
        let world = engine.world_mut();
        world.register_component_with_layout::<TargetHolder>(TARGET_HOLDER_FIELDS);
        let first = world.create_entity().build().unwrap();
        let second = world.create_entity().build().unwrap();
        let holder = world
            .create_entity()
            .with(TargetHolder {
                target: Entity::NULL,
                weight: 0.5,
            })
            .build()
            .unwrap();
        (engine, holder, first, second)
    }

    /// Returns the holder's reference label as the Inspector would show it.
    fn read_target_field_label(engine: &Engine, entity: Entity) -> EntityReferenceLabel {
        let entity_detail = EditorSnapshot::capture_detail(engine, entity).unwrap();
        let component_view = entity_detail
            .components
            .iter()
            .find(|view| view.type_name.contains("TargetHolder"))
            .unwrap();
        component_view.entity_labels[0]
            .clone()
            .expect("an entity field has a label")
    }

    /// One `SetFieldEntity` for the target field.
    fn retarget_entity_reference(
        entity: Entity,
        component_type_name: &str,
        reference: Option<Entity>,
    ) -> EditorCommand {
        EditorCommand::SetFieldEntity {
            entity,
            component: component_type_name.to_owned(),
            field: "target".to_owned(),
            reference,
        }
    }

    /// Arming a row records the field a scene click will name. The runner takes
    /// that request and turns the click into one recorded step, using the same
    /// `build_entity_reference_edit` the row's own picker and drop use.
    #[test]
    fn an_armed_row_answers_the_scene_press_with_one_recorded_step() {
        let (mut engine, holder, first, second) = holder_engine();
        crate::commands::ensure_command_resources(engine.world_mut());
        let component_type_name =
            pill_engine::component::ComponentRegistry::registered_name::<TargetHolder>();
        let armed = EditorCommand::ArmEntityPick {
            entity: holder,
            component: component_type_name.clone(),
            field: "target".to_owned(),
        };
        // Arming is not an edit, so it neither records a step nor dirties the
        // document. Clicking a reference row's target button therefore does not
        // make the title claim unsaved changes.
        assert!(!armed.recordable(), "arming an entity pick is not an edit");
        let arm_recorded = EditorCommand::apply_recorded(&mut engine, &[armed]);
        assert!(
            arm_recorded.failures.is_empty(),
            "{:?}",
            arm_recorded.failures
        );
        assert!(
            !engine
                .world_mut()
                .get_resource_mut::<crate::scene_workflow::SceneSession>()
                .map(|session| session.is_unsaved())
                .unwrap_or(false),
            "arming an entity pick marked the scene dirty"
        );
        let armed_request = engine
            .world_mut()
            .get_resource_mut::<EntityPickRequest>()
            .and_then(|request| request.take())
            .expect("the arm left a target for the press");
        assert_eq!(armed_request.entity, holder);
        assert_eq!(armed_request.field_name, "target");
        assert!(
            engine
                .world_mut()
                .get_resource_mut::<EntityPickRequest>()
                .and_then(|request| request.take())
                .is_none(),
            "the press takes the request once"
        );

        // The runner turns the answer into one recorded step, which undoes back
        // to the reference the field held.
        let (edit, label) = crate::inspector::build_entity_reference_edit(
            armed_request.entity,
            &armed_request.component_type_name,
            &armed_request.field_name,
            Some(second),
        );
        assert_eq!(label, "set TargetHolder.target");
        let applied = EditorCommand::apply_recorded(&mut engine, &[edit]);
        assert!(applied.failures.is_empty(), "{:?}", applied.failures);
        assert_eq!(
            read_target_field_label(&engine, holder),
            EntityReferenceLabel::Live(EntityListEntry::display_label_of(second))
        );
        let undone = EditorCommand::apply_recorded(&mut engine, &applied.inverses);
        assert!(undone.failures.is_empty(), "{:?}", undone.failures);
        assert_eq!(
            read_target_field_label(&engine, holder),
            EntityReferenceLabel::Unset
        );
        assert_ne!(first, second);
    }

    /// A reference reads as unset, names its entity by the Hierarchy label,
    /// writes, undoes and clears. A dangling reference reads as missing, and a
    /// reference to an entity that is gone is refused rather than written.
    #[test]
    fn entity_references_read_write_undo_clear_and_go_missing() {
        let (mut engine, holder, first, second) = holder_engine();
        let component_type_name =
            pill_engine::component::ComponentRegistry::registered_name::<TargetHolder>();
        assert_eq!(
            read_target_field_label(&engine, holder),
            EntityReferenceLabel::Unset
        );

        let applied = EditorCommand::apply_recorded(
            &mut engine,
            &[retarget_entity_reference(
                holder,
                &component_type_name,
                Some(first),
            )],
        );
        assert!(applied.failures.is_empty(), "{:?}", applied.failures);
        assert_eq!(
            read_target_field_label(&engine, holder),
            EntityReferenceLabel::Live(EntityListEntry::display_label_of(first))
        );
        assert_eq!(
            engine
                .world()
                .get_component::<TargetHolder>(holder)
                .unwrap()
                .target,
            first
        );

        let rewritten = EditorCommand::apply_recorded(
            &mut engine,
            &[retarget_entity_reference(
                holder,
                &component_type_name,
                Some(second),
            )],
        );
        assert!(rewritten.failures.is_empty(), "{:?}", rewritten.failures);
        assert_eq!(
            read_target_field_label(&engine, holder),
            EntityReferenceLabel::Live(EntityListEntry::display_label_of(second))
        );

        // Undo: the inverse is a plain field write of the previous handle.
        let undo = EditorCommand::apply_recorded(&mut engine, &rewritten.inverses);
        assert!(undo.failures.is_empty(), "{:?}", undo.failures);
        assert_eq!(
            read_target_field_label(&engine, holder),
            EntityReferenceLabel::Live(EntityListEntry::display_label_of(first))
        );

        // The target dies: the row shows the reference as missing, because the
        // field still holds the handle it was given.
        let _ = engine.world_mut().destroy_entity(second);
        let pointed_at_dead = EditorCommand::apply_recorded(
            &mut engine,
            &[retarget_entity_reference(
                holder,
                &component_type_name,
                Some(second),
            )],
        );
        assert_eq!(
            pointed_at_dead.failures.len(),
            1,
            "a dead handle is refused"
        );

        let _ = engine.world_mut().destroy_entity(first);
        assert_eq!(
            read_target_field_label(&engine, holder),
            EntityReferenceLabel::Missing
        );

        let cleared = EditorCommand::apply_recorded(
            &mut engine,
            &[retarget_entity_reference(
                holder,
                &component_type_name,
                None,
            )],
        );
        assert!(cleared.failures.is_empty(), "{:?}", cleared.failures);
        assert_eq!(
            read_target_field_label(&engine, holder),
            EntityReferenceLabel::Unset
        );
    }

    /// A standalone type that refuses every document, so a create writes its
    /// file and then fails to import it.
    #[derive(Debug)]
    struct Refused;
    impl pill_engine::asset::Asset for Refused {}
    trait_type_map::impl_trait_accessible!(dyn pill_engine::asset::Asset; Refused);

    impl pill_engine::asset_standalone::StandaloneAsset for Refused {
        type Document = RefusedDocument;
        const FILE_EXTENSION: &'static str = "refused";

        fn metadata_type_name() -> &'static str {
            "pill_editor_core::tests::Refused"
        }

        fn from_document(
            _name: &str,
            _document: RefusedDocument,
            _assets: &pill_engine::AssetManager,
        ) -> pill_engine::AssetLoadResult<Self> {
            Err(pill_engine::AssetLoadError::Decode {
                label: "refused".to_owned(),
                detail: "the test type refuses every document".to_owned(),
            })
        }
    }

    /// The refusing type's (empty) document.
    #[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
    struct RefusedDocument {}

    /// A standalone type whose document names a shader, as a material's does.
    #[derive(Debug)]
    struct ShaderCarrier;
    impl pill_engine::asset::Asset for ShaderCarrier {}
    trait_type_map::impl_trait_accessible!(dyn pill_engine::asset::Asset; ShaderCarrier);

    impl pill_engine::asset_standalone::StandaloneAsset for ShaderCarrier {
        type Document = ShaderCarrierDocument;
        const FILE_EXTENSION: &'static str = "shadercarrier";

        fn metadata_type_name() -> &'static str {
            "pill_editor_core::tests::ShaderCarrier"
        }

        fn from_document(
            _name: &str,
            _document: ShaderCarrierDocument,
            _assets: &pill_engine::AssetManager,
        ) -> pill_engine::AssetLoadResult<Self> {
            Ok(Self)
        }
    }

    /// The carrier's document: one shader reference, left unset by default.
    #[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
    struct ShaderCarrierDocument {
        shader: Option<String>,
    }

    /// A material created from the dialog carries the shader it draws through
    /// instead of an empty field: the renderer names that shader, and the create
    /// writes it into the file.
    #[test]
    fn a_created_file_names_the_default_shader() {
        let _mount = crate::test_support::lock_asset_mount();
        let test_directory =
            std::env::temp_dir().join(format!("pill-editor-default-shader-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&test_directory);
        std::fs::create_dir_all(&test_directory).unwrap();
        pill_engine::asset_store::mount_directory(&test_directory);

        let mut engine = Engine::new();
        engine
            .world_mut()
            .register_standalone_asset::<ShaderCarrier>();
        let shader_guid = pill_engine::AssetGuid::from_name("a test shader");
        engine
            .world_mut()
            .insert_resource(pill_renderer_api::editor::DefaultShader::with(shader_guid));

        let failures = EditorCommand::apply(
            &mut engine,
            &[EditorCommand::CreateStandaloneAsset {
                type_name: "pill_editor_core::tests::ShaderCarrier".to_owned(),
                folder: String::new(),
                name: "named".to_owned(),
                overwrite: None,
            }],
        );
        assert!(failures.is_empty(), "{failures:?}");

        let document_bytes = std::fs::read(test_directory.join("named.shadercarrier")).unwrap();
        let document = pill_engine::asset_document::parse(&document_bytes).unwrap();
        assert_eq!(
            document["asset"]["shader"],
            serde_json::json!(shader_guid.to_string()),
            "the file names the renderer's shader"
        );
    }

    /// A world whose renderer named no shader writes the document its type
    /// defaulted, so a create with no renderer still writes a usable file.
    #[test]
    fn a_created_file_without_a_renderer_answer_names_no_shader() {
        let _mount = crate::test_support::lock_asset_mount();
        let test_directory = std::env::temp_dir().join(format!(
            "pill-editor-no-default-shader-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&test_directory);
        std::fs::create_dir_all(&test_directory).unwrap();
        pill_engine::asset_store::mount_directory(&test_directory);

        let mut engine = Engine::new();
        engine
            .world_mut()
            .register_standalone_asset::<ShaderCarrier>();

        let failures = EditorCommand::apply(
            &mut engine,
            &[EditorCommand::CreateStandaloneAsset {
                type_name: "pill_editor_core::tests::ShaderCarrier".to_owned(),
                folder: String::new(),
                name: "bare".to_owned(),
                overwrite: None,
            }],
        );
        assert!(failures.is_empty(), "{failures:?}");

        let document_bytes = std::fs::read(test_directory.join("bare.shadercarrier")).unwrap();
        let document = pill_engine::asset_document::parse(&document_bytes).unwrap();
        assert_eq!(
            document["asset"]["shader"],
            serde_json::Value::Null,
            "nothing names a shader, so the file leaves the field unset"
        );
    }

    /// A rollback that cannot take a file back names it, in the command's
    /// message and in the log. A failure that changed the disk has to say so.
    #[test]
    fn a_rollback_that_cannot_finish_names_the_file_it_left() {
        let left_behind_file_path = std::env::temp_dir().join(format!(
            "pill-editor-rollback-left-{}.tmp",
            std::process::id()
        ));
        std::fs::write(&left_behind_file_path, b"kept").unwrap();
        let left_behind_path_text = left_behind_file_path.display().to_string();

        let left_behind_paths =
            roll_back_files_with(std::slice::from_ref(&left_behind_path_text), &mut |_| {
                Err(std::io::Error::other("a handle holds it"))
            });
        assert_eq!(
            left_behind_paths,
            vec![left_behind_path_text.clone()],
            "the file is still there"
        );
        let message = with_rollback_paths("import failed".to_string(), &left_behind_paths);
        assert!(message.starts_with("import failed"), "{message}");
        assert!(
            message.contains(&left_behind_path_text),
            "the message must name what the rollback left: {message}"
        );

        // A rollback that finishes adds nothing to the message and leaves no
        // file behind.
        let leftover_paths = roll_back_files(std::slice::from_ref(&left_behind_path_text));
        assert!(leftover_paths.is_empty());
        assert!(!left_behind_file_path.exists());
        assert_eq!(
            with_rollback_paths("import failed".to_string(), &leftover_paths),
            "import failed"
        );
    }

    /// The editor's asset write creates the folder a file in a new folder
    /// needs, replaces an existing file, refuses a new write over one and
    /// leaves no temporary sibling behind.
    #[test]
    fn an_asset_write_creates_its_parent_folder_and_leaves_no_temporary_sibling() {
        let test_directory =
            std::env::temp_dir().join(format!("pill-editor-asset-write-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&test_directory);
        let file_path = test_directory.join("nested/folder/asset.txt");
        write_asset_bytes(&file_path, b"first").unwrap();
        assert_eq!(std::fs::read(&file_path).unwrap(), b"first");
        write_asset_bytes(&file_path, b"second").unwrap();
        assert_eq!(std::fs::read(&file_path).unwrap(), b"second");
        assert!(write_new_asset_bytes(&file_path, b"third").is_err());
        assert_eq!(std::fs::read(&file_path).unwrap(), b"second");
        let temporary_siblings: Vec<_> = std::fs::read_dir(file_path.parent().unwrap())
            .unwrap()
            .filter_map(|directory_entry| directory_entry.ok())
            .filter(|directory_entry| {
                directory_entry
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".tmp")
            })
            .collect();
        assert!(
            temporary_siblings.is_empty(),
            "a completed write leaves no temporary sibling"
        );
        let _ = std::fs::remove_dir_all(&test_directory);
    }

    /// A create whose import refuses the file it just wrote leaves no file,
    /// and a delete that cannot remove the sidecar puts the asset back.
    #[test]
    fn a_failed_create_or_delete_leaves_the_directory_as_it_found_it() {
        let _mount = crate::test_support::lock_asset_mount();
        let test_directory =
            std::env::temp_dir().join(format!("pill-editor-asset-rollback-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&test_directory);
        std::fs::create_dir_all(&test_directory).unwrap();
        pill_engine::asset_store::mount_directory(&test_directory);

        let mut engine = Engine::new();
        engine.world_mut().register_standalone_asset::<Refused>();

        let failures = EditorCommand::apply(
            &mut engine,
            &[EditorCommand::CreateStandaloneAsset {
                type_name: "pill_editor_core::tests::Refused".to_owned(),
                folder: String::new(),
                name: "broken".to_owned(),
                overwrite: None,
            }],
        );
        assert_eq!(failures.len(), 1, "the refusing import fails the create");
        assert!(
            failures[0].1.contains("refuses every document"),
            "{:?}",
            failures[0].1
        );
        assert!(
            !test_directory.join("broken.refused").exists(),
            "a create whose import refused the file must not leave it behind"
        );

        // A delete removes the asset file and then its sidecar. The one state
        // where the second step fails after the first one succeeded is a sidecar
        // that another handle holds open without delete sharing. A platform that
        // cannot set that up has no way to reach the rollback.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;

            const FILE_SHARE_READ: u32 = 0x0000_0001;
            let asset_path = test_directory.join("kept.refused");
            std::fs::write(&asset_path, "{\"asset_type\": \"refused\"}").unwrap();
            let sidecar_path = test_directory.join("kept.refused.meta");
            std::fs::write(
                &sidecar_path,
                build_sidecar_text(
                    "pill_editor_core::tests::Refused",
                    "000000000000000000000000000000d1",
                ),
            )
            .unwrap();
            let held_sidecar = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(&sidecar_path)
                .unwrap();
            assert!(
                std::fs::remove_file(&sidecar_path).is_err(),
                "the sidecar must be unremovable for this test"
            );

            let delete_failures = EditorCommand::apply(
                &mut engine,
                &[EditorCommand::DeleteAssetFile {
                    path: "kept.refused".to_owned(),
                }],
            );
            assert_eq!(
                delete_failures.len(),
                1,
                "the unremovable sidecar fails the delete"
            );
            assert!(
                asset_path.exists(),
                "a delete that could not finish must put the asset back: {}",
                delete_failures[0].1
            );
            drop(held_sidecar);
        }

        let _ = std::fs::remove_dir_all(&test_directory);
    }

    /// A created asset that an undo deleted comes back when the step is redone.
    /// The delete unloads the asset together with its file, so the redo's create
    /// can import the fresh file instead of colliding with a guid the store
    /// still holds.
    #[test]
    fn a_redone_create_writes_the_file_again() {
        let _mount = crate::test_support::lock_asset_mount();
        let test_directory =
            std::env::temp_dir().join(format!("pill-editor-asset-redo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&test_directory);
        std::fs::create_dir_all(&test_directory).unwrap();
        pill_engine::asset_store::mount_directory(&test_directory);

        let mut engine = Engine::new();
        pill_ui_theme::register(engine.world_mut());
        engine
            .world_mut()
            .insert_resource(crate::history::CommandHistory::default());
        engine
            .world_mut()
            .insert_resource(crate::commands::PendingEditorCommands::default());

        // What the store holds for a path: whether it is loaded, and under
        // which guid.
        let asset_path = std::path::Path::new("probe.theme");
        let store_state = |engine: &Engine| {
            let import_registry = engine
                .world()
                .get_resource::<pill_engine::ImportRegistry>()
                .cloned()
                .expect("the theme registration registers its types");
            let asset_manager = engine
                .world()
                .get_resource::<pill_engine::AssetManager>()
                .expect("the engine has an AssetManager");
            (
                import_registry.is_loaded(asset_manager, asset_path),
                import_registry.guid_by_path(asset_manager, asset_path),
            )
        };

        let create = EditorCommand::CreateStandaloneAsset {
            type_name: "pill_ui_theme::ThemeOverrides".to_owned(),
            folder: String::new(),
            name: "probe".to_owned(),
            overwrite: None,
        };
        let recorded = EditorCommand::apply_recorded(&mut engine, std::slice::from_ref(&create));
        assert!(recorded.failures.is_empty(), "{:?}", recorded.failures);
        let asset_file_path = test_directory.join("probe.theme");
        assert!(asset_file_path.exists(), "the create writes the file");
        {
            let world = engine.world_mut();
            let history = world
                .get_resource_mut::<crate::history::CommandHistory>()
                .unwrap();
            history.push(
                crate::history::HistoryEntry::new(
                    "create asset probe".to_owned(),
                    vec![create],
                    recorded.inverses,
                ),
                0,
                crate::history::CommandHistory::DEFAULT_COALESCE_WINDOW,
            );
        }

        let undo = crate::drain::step_history(&mut engine, crate::drain::HistoryDirection::Undo);
        assert!(
            matches!(undo, crate::drain::HistoryOutcome::Queued { .. }),
            "{undo:?}"
        );
        crate::drain::apply_pending_batches(&mut engine, 1);
        assert!(!asset_file_path.exists(), "the undo deletes the file");
        assert_eq!(
            store_state(&engine),
            (false, None),
            "the undo's delete unloads the asset with its file"
        );

        let redo = crate::drain::step_history(&mut engine, crate::drain::HistoryDirection::Redo);
        assert!(
            matches!(redo, crate::drain::HistoryOutcome::Queued { .. }),
            "{redo:?}"
        );
        let replay_batches = {
            let world = engine.world_mut();
            let pending_commands = world
                .get_resource_mut::<crate::commands::PendingEditorCommands>()
                .unwrap();
            std::mem::take(&mut pending_commands.batches)
        };
        assert_eq!(replay_batches.len(), 1, "the redo queues one batch");
        let replay_recorded =
            EditorCommand::apply_recorded(&mut engine, &replay_batches[0].commands);
        assert!(
            replay_recorded.failures.is_empty(),
            "{:?}",
            replay_recorded.failures
        );
        assert!(asset_file_path.exists(), "the redo writes the file again");
        assert!(
            store_state(&engine).0,
            "the redo's create loads the asset again"
        );

        let _ = std::fs::remove_dir_all(&test_directory);
    }

    /// A replace keeps the identity the store already holds at the path, even
    /// when the file's own header disagrees with it. The value reloads, because
    /// the handle stays what it was.
    #[test]
    fn a_replace_keeps_the_guid_the_store_holds_and_reloads_the_value() {
        let _mount = crate::test_support::lock_asset_mount();
        let test_directory =
            std::env::temp_dir().join(format!("pill-editor-asset-replace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&test_directory);
        std::fs::create_dir_all(&test_directory).unwrap();
        pill_engine::asset_store::mount_directory(&test_directory);

        let mut engine = Engine::new();
        pill_ui_theme::register(engine.world_mut());

        let create = |overwrite: Option<bool>| EditorCommand::CreateStandaloneAsset {
            type_name: "pill_ui_theme::ThemeOverrides".to_owned(),
            folder: String::new(),
            name: "probe".to_owned(),
            overwrite,
        };
        let asset_file_path = test_directory.join("probe.theme");
        let failures = EditorCommand::apply(&mut engine, &[create(None)]);
        assert!(failures.is_empty(), "{:?}", failures);

        // The store's identity, and the version of the value it holds.
        let (loaded_guid, loaded_version) = {
            let world = engine.world();
            let import_registry = world
                .get_resource::<pill_engine::ImportRegistry>()
                .cloned()
                .unwrap();
            let asset_manager = world.get_resource::<pill_engine::AssetManager>().unwrap();
            let guid = import_registry
                .guid_by_path(asset_manager, std::path::Path::new("probe.theme"))
                .expect("the create loaded the file");
            let version = asset_manager
                .handle_by_name::<pill_ui_theme::ThemeOverrides>("probe.theme")
                .and_then(|theme_handle| asset_manager.content_version(theme_handle));
            (guid, version)
        };

        // A file whose header carries another guid. The store cannot import it
        // at that path, so the replace has to keep the guid the store knows
        // instead of the one the file claims.
        let other_guid = pill_engine::AssetGuid::random().unwrap();
        std::fs::write(&asset_file_path, build_theme_document(other_guid)).unwrap();

        let replace_failures = EditorCommand::apply(&mut engine, &[create(Some(true))]);
        assert!(replace_failures.is_empty(), "{:?}", replace_failures);
        assert_eq!(
            document_guid(&std::fs::read(&asset_file_path).unwrap()),
            Some(loaded_guid),
            "the replace keeps the guid the store holds"
        );
        let (after_guid, after_version) = {
            let world = engine.world();
            let import_registry = world
                .get_resource::<pill_engine::ImportRegistry>()
                .cloned()
                .unwrap();
            let asset_manager = world.get_resource::<pill_engine::AssetManager>().unwrap();
            let guid =
                import_registry.guid_by_path(asset_manager, std::path::Path::new("probe.theme"));
            let version = asset_manager
                .handle_by_name::<pill_ui_theme::ThemeOverrides>("probe.theme")
                .and_then(|theme_handle| asset_manager.content_version(theme_handle));
            (guid, version)
        };
        assert_eq!(after_guid, Some(loaded_guid), "the identity survives");
        assert_ne!(after_version, loaded_version, "the value reloaded");

        let _ = std::fs::remove_dir_all(&test_directory);
    }

    /// A path the store still holds with no file behind it binds the fresh guid
    /// a create writes. The stale entry goes instead of refusing the write the
    /// person asked for.
    #[test]
    fn a_create_over_a_stale_loaded_path_binds_the_fresh_guid() {
        let _mount = crate::test_support::lock_asset_mount();
        let test_directory =
            std::env::temp_dir().join(format!("pill-editor-asset-stale-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&test_directory);
        std::fs::create_dir_all(&test_directory).unwrap();
        pill_engine::asset_store::mount_directory(&test_directory);

        let mut engine = Engine::new();
        pill_ui_theme::register(engine.world_mut());
        let create = |overwrite: Option<bool>| EditorCommand::CreateStandaloneAsset {
            type_name: "pill_ui_theme::ThemeOverrides".to_owned(),
            folder: String::new(),
            name: "ghost".to_owned(),
            overwrite,
        };
        let asset_file_path = test_directory.join("ghost.theme");
        let failures = EditorCommand::apply(&mut engine, &[create(None)]);
        assert!(failures.is_empty(), "{:?}", failures);
        let stale_guid = document_guid(&std::fs::read(&asset_file_path).unwrap()).unwrap();

        // The file is gone while the store keeps the path loaded, because
        // nothing tells the editor the asset left.
        std::fs::remove_file(&asset_file_path).unwrap();

        let stale_path_create_failures = EditorCommand::apply(&mut engine, &[create(None)]);
        assert!(
            stale_path_create_failures.is_empty(),
            "{:?}",
            stale_path_create_failures
        );
        let fresh_guid = document_guid(&std::fs::read(&asset_file_path).unwrap()).unwrap();
        assert_ne!(fresh_guid, stale_guid, "the create binds a fresh guid");
        let bound_guid = {
            let world = engine.world();
            let import_registry = world
                .get_resource::<pill_engine::ImportRegistry>()
                .cloned()
                .unwrap();
            let asset_manager = world.get_resource::<pill_engine::AssetManager>().unwrap();
            import_registry.guid_by_path(asset_manager, std::path::Path::new("ghost.theme"))
        };
        assert_eq!(
            bound_guid,
            Some(fresh_guid),
            "the store holds the new identity"
        );

        let _ = std::fs::remove_dir_all(&test_directory);
    }

    /// A replace whose import refuses the file puts the bytes it replaced
    /// back, rather than deleting what was there.
    #[test]
    fn a_refused_replace_restores_the_previous_file() {
        let _mount = crate::test_support::lock_asset_mount();
        let test_directory =
            std::env::temp_dir().join(format!("pill-editor-asset-restore-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&test_directory);
        std::fs::create_dir_all(&test_directory).unwrap();
        pill_engine::asset_store::mount_directory(&test_directory);

        let mut engine = Engine::new();
        engine.world_mut().register_standalone_asset::<Refused>();
        let asset_file_path = test_directory.join("kept.refused");
        let previous_document = serde_json::json!({
            "format_version": 1,
            "asset_type": "pill_editor_core::tests::Refused",
            "guid": "000000000000000000000000000000e1",
            "asset": {},
        });
        let previous_bytes =
            pill_engine::asset_document::render(&previous_document).expect("the document renders");
        std::fs::write(&asset_file_path, &previous_bytes).unwrap();

        let failures = EditorCommand::apply(
            &mut engine,
            &[EditorCommand::CreateStandaloneAsset {
                type_name: "pill_editor_core::tests::Refused".to_owned(),
                folder: String::new(),
                name: "kept".to_owned(),
                overwrite: Some(true),
            }],
        );
        assert_eq!(failures.len(), 1, "the refusing import fails the replace");
        assert_eq!(
            std::fs::read(&asset_file_path).unwrap(),
            previous_bytes,
            "a replace that could not load leaves the file it replaced"
        );

        let _ = std::fs::remove_dir_all(&test_directory);
    }

    /// A theme overrides document with `guid` in its header, which is what a
    /// standalone asset's own file holds.
    fn build_theme_document(asset_guid: pill_engine::AssetGuid) -> Vec<u8> {
        let theme_overrides_document = serde_json::json!({
            "format_version": pill_engine::asset_metadata::METADATA_FORMAT_VERSION,
            "asset_type": "pill_ui_theme::ThemeOverrides",
            "guid": asset_guid.to_string(),
            "asset": {},
        });
        pill_engine::asset_document::render(&theme_overrides_document)
            .expect("the document renders")
    }

    /// The comparison names every moved field in table order, with the grouped
    /// fields reported under their shared label.
    #[test]
    fn changed_fields_names_moved_fields_in_table_order() {
        let snapshot = EditorSnapshot::default();
        let moved_snapshot = EditorSnapshot {
            component_tools: vec![ComponentToolRow::default()],
            paused: true,
            theme_generation: 2,
            undo_depth: 1,
            scene_open: true,
            resources: vec![ResourceView::default()],
            ..Default::default()
        };
        assert_eq!(
            snapshot.changed_fields(&moved_snapshot),
            "paused,component_tools,theme,history,scene,resources"
        );
    }
}
