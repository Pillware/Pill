//! The editor's command vocabulary and the metadata the history reads.
//!
//! # Responsibilities
//!
//! - List every mutation the editor can queue ([`EditorCommand`]). This is the
//!   one owned type the shell queues and the frame boundary applies.
//! - Answer what the history asks of a command: whether it records, which
//!   component and field identifiers it addresses, and which entity handle it
//!   names ([`EditorCommand::recordable`],
//!   [`EditorCommand::touched_identifiers`], [`EditorCommand::remap_entity`]).
//! - Sort each command into the family whose applier module applies it
//!   ([`CommandFamily`], [`EditorCommand::family`]).
//!
//! # Design
//!
//! The command enum stays in one piece because it is the format of the queue
//! the shell fills and the executable drains, so its values cross the reload
//! boundary between the two. Only the applier is split, one module per
//! [`CommandFamily`].

// External crates
use pill_engine::{Entity, EntityId};

// Current crate
use super::*;

// =============================================================================
// Types
// =============================================================================

/// One mutation the editor can queue, applied at the frame boundary.
///
/// The values are plain data: the shell queues them into a world resource and
/// the executable applies them. The methods below answer what the recording
/// layer and the applier ask of a command.
#[derive(Clone, Debug, PartialEq)]
pub enum EditorCommand {
    /// Create an entity with the given components.
    ///
    /// An empty `components` list creates an entity with no components.
    CreateEntity {
        /// Components to attach; each must have a registered field layout.
        components: Vec<ComponentSeed>,
        /// The handle the other commands of the batch, and the components'
        /// own fields, name this entity by before it exists. The apply moves
        /// every such reference to the handle the world assigns.
        placeholder: Option<Entity>,
    },
    /// Destroy one entity.
    DestroyEntity {
        /// The entity to destroy.
        entity: Entity,
    },
    /// Add a zero-initialised component to a live entity.
    AddComponent {
        /// The target entity.
        entity: Entity,
        /// Registered component type name.
        component: String,
    },
    /// Remove a component from a live entity. Removing the entity's last
    /// component destroys the entity.
    RemoveComponent {
        /// The target entity.
        entity: Entity,
        /// Registered component type name.
        component: String,
    },
    /// Re-create a destroyed entity from the component values captured when
    /// it was destroyed.
    ///
    /// The world assigns a fresh handle, and every component field that named
    /// the destroyed entity is moved to it. The recording layer reports the
    /// `(previous, assigned)` pair so the history can move its older entries
    /// to the new handle. A component without a field layout cannot be
    /// rebuilt, so it is left out and the entity comes back without it.
    RestoreEntity {
        /// The handle the entity had before it was destroyed.
        previous: Entity,
        /// The id a saved scene knows the entity by, which it gets back.
        entity_id: EntityId,
        /// The components to put back, with their type names and values.
        components: Vec<ComponentSeed>,
    },
    /// Re-attach one component with captured field values, the inverse of
    /// removing it.
    RestoreComponent {
        /// The target entity.
        entity: Entity,
        /// Registered component type name.
        component: String,
        /// Field values to write over the zero-initialised component.
        fields: Vec<(String, FieldValue)>,
    },
    /// Write one field of a component.
    SetComponentField {
        /// The target entity.
        entity: Entity,
        /// Registered component type name.
        component: String,
        /// Field name.
        field: String,
        /// New value.
        value: FieldValue,
    },
    /// Point an asset reference field at the asset `reference` names, or clear
    /// the field with `None`.
    ///
    /// `reference` is a path relative to the project's `res` folder, a 32-digit
    /// guid, or the name an asset was added to the store under. The apply
    /// resolves it at the frame boundary and loads the asset first when it is
    /// not loaded yet. The write then behaves like [`Self::SetComponentField`]
    /// and records the same kind of inverse.
    SetFieldAsset {
        /// The target entity.
        entity: Entity,
        /// Registered component type name.
        component: String,
        /// Field name.
        field: String,
        /// The asset's path, guid or store name, or `None` to clear the
        /// reference.
        reference: Option<String>,
    },
    /// Point an entity reference field at `reference`, or clear the field with
    /// `None`.
    ///
    /// The handle is checked against the world when the command is applied,
    /// so a reference to an entity that is gone by then is refused instead of
    /// written. A write records the [`Self::SetComponentField`] that puts back
    /// what the field held.
    SetFieldEntity {
        /// The target entity.
        entity: Entity,
        /// Registered component type name.
        component: String,
        /// Field name.
        field: String,
        /// The entity to reference, or `None` to clear the reference.
        reference: Option<Entity>,
    },
    /// Wait for the next scene click to name an entity reference field.
    ///
    /// The Inspector row's target button arms it, and the scene click answers
    /// it. Neither step is an edit, so nothing is recorded until the click
    /// names an entity.
    ArmEntityPick {
        /// The entity the field belongs to.
        entity: Entity,
        /// Registered component type name.
        component: String,
        /// Field name.
        field: String,
    },
    /// Write one element of a fixed-size array field.
    SetArrayElement {
        /// The target entity.
        entity: Entity,
        /// Registered component type name.
        component: String,
        /// Array field name.
        field: String,
        /// Element index.
        index: usize,
        /// New element value.
        value: FieldValue,
    },
    /// Enable or disable a system by registration index.
    SetSystemEnabled {
        /// Registration index from the systems snapshot.
        index: usize,
        /// The state the system should be in.
        enabled: bool,
    },
    /// Pause or resume the engine's system phase.
    SetPaused {
        /// `true` pauses the system phase and `false` resumes it.
        paused: bool,
    },
    /// Set the transform gizmo's tool, its space or its snapping. A field left
    /// as `None` keeps its current value.
    SetGizmoSettings {
        /// The mode to select.
        mode: Option<crate::gizmo::GizmoMode>,
        /// The space to select.
        space: Option<crate::gizmo::GizmoSpace>,
        /// The translation and scale snapping toggle's new state, which the translate and
        /// scale tools follow.
        snap_translation_and_scale: Option<bool>,
        /// The angle snapping toggle's new state, which the rotate tool
        /// follows.
        snap_angle: Option<bool>,
    },
    /// Select one G-buffer channel for the editor's scene views, or `None` to
    /// return them to the normal picture.
    SetGBufferDebugView {
        /// The channel to show, or `None` for the normal picture.
        view: Option<pill_renderer_api::editor::GBufferDebugView>,
    },
    /// Turn the engine's component gizmos on or off. Every component that
    /// declares a gizmo stops drawing while this is off, which is the visibility
    /// popup's switch.
    SetGizmos {
        /// The gizmos' new state.
        enabled: bool,
    },
    /// Make one registered tool the active one, or clear the active tool with
    /// `None`.
    ///
    /// This is how a component tool is entered from the UI: the viewport
    /// toolbar's tool mode toggle and picker queue this command. The built-in
    /// tool rows reach the registry through `SetGizmoSettings`, which also
    /// owns the gizmo's mode. A component tool has no mode of its own, so this
    /// command alone activates it.
    SetTool {
        /// The tool's registered name, as a command and the scripted channel
        /// spell it.
        tool: Option<String>,
    },
    /// Show or hide one component type's gizmo, which is a row in the
    /// Editor Settings tab. The choice is written to the editor settings file, so it
    /// survives a reload.
    SetGizmoTypeVisible {
        /// The component's registered type name, as the gizmo registry holds
        /// it.
        type_name: String,
        /// Whether its gizmo draws.
        visible: bool,
    },
    /// Switch the gizmo's space to the next one available to it.
    ///
    /// The cycle is World, Local, then each frame the active tool offers, then
    /// World again. The applier owns the cycle rather than the rows that queue
    /// it, so the viewport toolbar and the shortcut share one order. A tool
    /// with no frames cycles through the two spaces and back.
    CycleGizmoSpace,
    /// Move elements through the active tool. The payload is the world
    /// transforms a gizmo drag produced.
    ///
    /// The tool writes its own component, so this command is the undo step.
    /// Applying it first captures the transforms the tool reports, then hands
    /// the moves to the tool's write-back. The inverse is the same command
    /// carrying those captured transforms, which is what makes a whole drag
    /// one step.
    SetElementTransforms {
        /// The entity whose elements moved.
        entity: Entity,
        /// The kind the moved elements belong to.
        kind: String,
        /// The moved elements, each with the world transform it takes.
        moves: Vec<crate::tools::ElementMove>,
    },
    /// Insert elements through the active tool.
    ///
    /// Each element names the id it asks for and the transform it starts with;
    /// the tool answers the id the element ended up under, which is what the
    /// inverse removes. An insert a tool refuses puts back the ones this
    /// command already added, so a refused edit changes nothing.
    InsertElements {
        /// The entity whose elements grow.
        entity: Entity,
        /// The kind the new elements belong to.
        kind: String,
        /// The elements to add, with the transform each takes.
        elements: Vec<crate::tools::ElementMove>,
    },
    /// Remove elements through the active tool.
    ///
    /// Applying it first reads the transforms the tool reports for those
    /// elements, so the inverse is an insert that puts the same elements back
    /// where they were, under the same ids.
    RemoveElements {
        /// The entity whose elements shrink.
        entity: Entity,
        /// The kind the removed elements belong to.
        kind: String,
        /// The tool's own ids for the elements to remove.
        elements: Vec<u64>,
    },
    /// Run one row of the active tool's element context menu.
    ///
    /// The tool decides what the row does, so this command is only a request.
    /// The frame boundary asks the tool for the commands it means and applies
    /// those in the batch's place, so a menu row is one undo step.
    RunElementMenu {
        /// The row's id, as the tool reported it.
        item: String,
    },
    /// Run exactly one system phase on the next frame, then pause again.
    StepOnce,
    /// Start a play session: the edit world is copied aside and the game runs.
    ///
    /// Nothing is recorded, and Stop is the only way back. A session that cannot
    /// start reports every type it could not copy.
    EnterPlay,
    /// Stop the session, restore the edit world and put the editor's own state
    /// back.
    ExitPlay,
    /// Copy files from outside the project into the assets directory, which is
    /// what a drag-and-drop import queues. Undo removes the copies. A file with
    /// the same name is overwritten.
    ImportFiles {
        /// Absolute source paths, as the OS reported them.
        sources: Vec<String>,
        /// The destination directory (the project's asset root).
        destination: String,
    },
    /// Delete the copies an import created. This is the import's inverse and a
    /// redoable step of its own; it also carries the source paths, so a redo
    /// can copy the files again.
    RemoveFiles {
        /// The created copies, absolute paths.
        paths: Vec<String>,
        /// The original source paths, the redo's sources.
        sources: Vec<String>,
        /// Where the copies live (the redo's destination).
        destination: String,
    },
    /// Create a standalone asset of `type_name` called `name` in `folder`,
    /// where `folder` is relative to the asset directory.
    ///
    /// The file holds the type's default document. An existing file is never
    /// replaced unless the dialog asked for that. The new file is imported at
    /// once, and the inverse deletes it.
    CreateStandaloneAsset {
        /// The registered standalone type's name.
        type_name: String,
        /// The destination folder, `/`-separated and relative; empty for the
        /// asset directory's own root.
        folder: String,
        /// The name the user typed; the type's naming rules add the
        /// extension.
        name: String,
        /// What to do when the file is already there. `None` refuses the
        /// create, which is what the dialog sends before it has asked.
        /// `Some(true)` replaces the file and keeps its guid when the store or
        /// the old file holds one. `Some(false)` replaces it with a fresh guid.
        overwrite: Option<bool>,
    },
    /// Delete the asset file at `path`, which is relative to the asset
    /// directory, together with its `.meta` sidecar.
    ///
    /// The apply reads both files' bytes before it deletes them. The inverse is
    /// the restore that puts them back, the sidecar's guid included, so the
    /// asset keeps its identity through an undo.
    DeleteAssetFile {
        /// The asset's path relative to the asset directory.
        path: String,
    },
    /// Restore the asset files that a delete captured: the file's bytes and,
    /// when it had one, the sidecar's. The inverse is the delete, so the pair
    /// round-trips. Like the other restore commands, it never records as an
    /// edit of its own.
    RestoreAssetFile {
        /// The asset's path relative to the asset directory.
        path: String,
        /// The file's bytes, exactly as they were.
        bytes: Vec<u8>,
        /// The `.meta` sidecar's bytes, when one existed.
        meta: Option<Vec<u8>>,
        /// Whether the asset was loaded, so the restore loads it again.
        was_loaded: bool,
    },
    /// Move or rename the asset at `from` to `to`, both relative to the
    /// asset directory.
    ///
    /// The `.meta` sidecar travels with the file and the asset watcher
    /// follows the move, so the loaded asset keeps its handle and guid; the
    /// inverse moves it back.
    MoveAssetFile {
        /// The asset's current path relative to the asset directory.
        from: String,
        /// Where it goes, relative to the asset directory.
        to: String,
    },
    /// Write the `.meta` sidecar that the sourced asset at `path` is missing,
    /// with the type's defaults and a fresh guid. A sidecar that already
    /// carries a guid is left alone, so nothing is recorded for it. A sidecar
    /// that is empty or unreadable counts as missing and is replaced. The
    /// inverse deletes the sidecar that was written.
    WriteAssetMeta {
        /// The asset's path relative to the asset directory.
        path: String,
    },
    /// Replace the import settings of the asset at `path` - or a standalone
    /// asset's own document - with `settings`. The inverse
    /// carries the previous value, which the apply reads before writing.
    SetAssetSettings {
        /// The asset's path relative to the asset directory.
        path: String,
        /// The new settings (or document) body.
        settings: serde_json::Value,
    },
    /// Set one field of one editor-editable resource.
    ///
    /// The engine keeps no resource reflection, so the resources this can name
    /// are listed by hand in [`crate::resources::EDITABLE_RESOURCES`]. Their
    /// fields are read and written one at a time through [`crate::gizmo`]. The
    /// inverse carries the previous value.
    SetResourceField {
        /// The resource's stable name (its type path).
        resource: String,
        /// The field's name within the resource.
        field: String,
        /// The new value.
        value: FieldValue,
    },
    /// Set the shared selection. Selection changes that arrive back to back
    /// merge into one history step through a coalesce key.
    ///
    /// The entity and asset slots are exclusive: a command that names an
    /// entity and an asset together is refused. An empty entity list with no
    /// asset clears the entity, asset and element slots and leaves a resource
    /// selection alone.
    ///
    /// The inverse is [`Self::RestoreSelection`], which puts every slot back,
    /// so undo goes back one selection at a time.
    SetSelection {
        /// The selected entities, in selection order (the last is primary);
        /// empty selects none.
        entities: Vec<Entity>,
        /// The selected asset's path, when an asset is selected; `None` when
        /// entities are selected.
        asset: Option<String>,
    },
    /// Select the elements of one entity, all of one kind.
    ///
    /// The editor's tool layer records this; the ids are the tool's own and
    /// mean nothing to the core. The entity slot is left alone, because the
    /// elements belong to whichever entity is selected. The inverse puts the
    /// previous elements back.
    SetElementSelection {
        /// The kind every element belongs to, as the tool named it.
        kind: String,
        /// The elements to select, in selection order; empty clears the slot.
        elements: Vec<ElementRef>,
    },
    /// Select one world resource for the Inspector.
    ///
    /// This is its own command rather than a third field of
    /// [`EditorCommand::SetSelection`], because picking a resource also clears
    /// the entity, asset and element slots. Undoing the pick has to bring them
    /// all back ([`Self::RestoreSelection`]).
    SelectResource {
        /// The resource's stable name, `None` to clear the selection.
        resource: Option<String>,
    },
    /// Restore all four selection slots as one recorded step.
    ///
    /// This is the inverse that undoing a resource pick applies: picking a
    /// resource clears the entity, asset and element slots, so the undo has to
    /// bring them back instead of leaving the Inspector pointing at nothing.
    RestoreSelection {
        /// The entity slots to restore.
        entities: Vec<Entity>,
        /// The asset slot to restore.
        asset: Option<String>,
        /// The resource slot to restore.
        resource: Option<String>,
        /// The element slot to restore.
        elements: ElementSelection,
    },
    /// Write values to the editor settings file: one `(key, text)` pair per edited
    /// row. The apply reads the document, changes only those keys and writes it
    /// back, so keys other writers own survive. A pair whose text is blank
    /// removes its key, so the key's default applies again. The live reader
    /// picks the new values up (history limits, snapping steps) the next time
    /// it looks.
    SetEditorSettings {
        /// `(key, text)` pairs. The keys are the file's own, and dots nest.
        values: Vec<(String, String)>,
    },
    /// Write one setting into a project's settings file.
    ///
    /// The write goes to `project_settings.yaml` unless `local` asks for the
    /// local override, and it keeps every comment and the key order of the file
    /// it touches (see [`crate::project_settings_file`]). The host's watcher
    /// then re-applies whatever the setting governs.
    SetProjectSetting {
        /// The project root the settings files live in.
        directory: String,
        /// The path inside the file, entry first, as the file spells it:
        /// `modules.pill_audio.audio.ambient_sinks`, `host.logging.level`, or
        /// the same two shapes inside a `build_target_overrides:` block.
        write_path: String,
        /// The text the row holds. It is read as YAML, so a number stays a
        /// number and anything else is stored as text.
        value: String,
        /// Whether the write goes to `project_settings.local.yaml`.
        local: bool,
    },
    /// Remove one setting from a settings file.
    ///
    /// A reset removes the key and takes the groups the removal empties with
    /// it. The file to touch is `local`; naming no file clears the key from
    /// both, which is what a reset of a row with no layer picked does.
    ResetProjectSetting {
        /// The project root the settings files live in.
        directory: String,
        /// The path inside the file, entry first.
        write_path: String,
        /// The file to clear: `false` for the project file, `true` for the
        /// local override, and `None` for both.
        local: Option<bool>,
    },
    /// Add a named build target to one of the project's settings files.
    ///
    /// The target is written with nothing in it, which a build resolves to the
    /// frontend's shared settings; the rows then write what the person picks
    /// into it. Adding a target the file already names changes nothing.
    AddBuildTarget {
        /// The project root the settings files live in.
        directory: String,
        /// Whether the edit goes to `project_settings.local.yaml`.
        local: bool,
        /// The frontend the target belongs to: `standalone`, `web` or
        /// `embedded_device`.
        frontend: String,
        /// The target's name, which is the key the file writes.
        name: String,
    },
    /// Rename a named build target, keeping everything inside it.
    RenameBuildTarget {
        /// The project root the settings files live in.
        directory: String,
        /// Whether the edit goes to `project_settings.local.yaml`.
        local: bool,
        /// The frontend the target belongs to.
        frontend: String,
        /// The name the file holds.
        from: String,
        /// The name the file should hold.
        to: String,
    },
    /// Delete a named build target, with the comment above it.
    DeleteBuildTarget {
        /// The project root the settings files live in.
        directory: String,
        /// Whether the edit goes to `project_settings.local.yaml`.
        local: bool,
        /// The frontend the target belongs to.
        frontend: String,
        /// The name the file holds.
        name: String,
    },
    /// Point a named build target at an embedded device config, or clear that
    /// choice when `embedded_device` is `None`.
    SetBuildTargetEmbeddedDeviceConfig {
        /// The project root the settings files live in.
        directory: String,
        /// Whether the edit goes to `project_settings.local.yaml`.
        local: bool,
        /// The frontend the target belongs to.
        frontend: String,
        /// The target whose embedded device this sets.
        name: String,
        /// The embedded device config's own name, as the folders under
        /// `modules/frontends/pill_embedded/res/embedded_device_configs/`
        /// spell it; `None` clears the choice.
        embedded_device: Option<String>,
    },
    /// Put the settings files back to the text an earlier edit replaced.
    ///
    /// This is the inverse a settings edit carries, so undoing a write, a reset
    /// or a target edit restores the files byte for byte, comments and layout
    /// included. One pair per file the edit touched. `false` is
    /// `project_settings.yaml` and `true` is the local override; its text is
    /// `None` when the edit created it, so the undo removes it again.
    RestoreSettingsFiles {
        /// The project root the settings files live in.
        directory: String,
        /// The text each touched file held, project file first.
        texts: Vec<(bool, Option<String>)>,
    },
    /// Start an empty scene: every entity is removed, no file is open, and the
    /// selection and history are cleared.
    ///
    /// This is a document action rather than an edit, so it is not recorded.
    /// The history it replaces named entities that the old document owned, and
    /// those handles mean nothing in the new world.
    SceneNew,
    /// Open the scene at `path`, replacing the world's entities.
    SceneOpen {
        /// The scene's path below the asset directory.
        path: String,
    },
    /// Write the world to the open scene, keeping its guid.
    SceneSave,
    /// Write the world to the open scene even though its file changed outside
    /// the editor. The person's answer to a save that was held back.
    SceneReplaceFile,
    /// Keep the scene that is open although its file changed outside the
    /// editor, and close the question about it.
    SceneKeepOpen,
    /// Open the unsaved scene a previous run left, in place of the world.
    SceneRecover,
    /// Decline the unsaved scene a previous run left, and delete its copy.
    SceneDiscardRecovery,
    /// Write the world to `path`, taking over that file's guid when it exists
    /// and a fresh one otherwise.
    SceneSaveAs {
        /// The scene's path below the asset directory.
        path: String,
    },
}

impl EditorCommand {
    /// Whether this command is an undoable edit.
    ///
    /// Most engine controls are not edits: pause, a single step, the gizmo tool
    /// and the grid never enter the history, while a system toggle does. Arming
    /// an entity pick is not an edit either. It waits for the next scene click,
    /// and the click queues the recorded field write. Restoring an entity, a
    /// component or an asset file replays an earlier step instead of being one,
    /// so it does not record. The selection restore does record, and is a step
    /// of its own.
    ///
    /// [`Self::apply_recorded`] relies on this answer: a batch becomes one
    /// history step only when every command records. Whether a command makes
    /// the open scene unsaved is a separate question, which
    /// [`Self::edits_scene`] answers.
    pub fn recordable(&self) -> bool {
        matches!(
            self,
            EditorCommand::CreateEntity { .. }
                | EditorCommand::DestroyEntity { .. }
                | EditorCommand::AddComponent { .. }
                | EditorCommand::RemoveComponent { .. }
                | EditorCommand::SetComponentField { .. }
                | EditorCommand::SetFieldAsset { .. }
                | EditorCommand::SetFieldEntity { .. }
                | EditorCommand::SetArrayElement { .. }
                | EditorCommand::SetSystemEnabled { .. }
                | EditorCommand::ImportFiles { .. }
                | EditorCommand::RemoveFiles { .. }
                | EditorCommand::CreateStandaloneAsset { .. }
                | EditorCommand::DeleteAssetFile { .. }
                | EditorCommand::MoveAssetFile { .. }
                | EditorCommand::WriteAssetMeta { .. }
                | EditorCommand::SetAssetSettings { .. }
                | EditorCommand::SetResourceField { .. }
                | EditorCommand::SetElementTransforms { .. }
                | EditorCommand::InsertElements { .. }
                | EditorCommand::RemoveElements { .. }
                | EditorCommand::SetSelection { .. }
                | EditorCommand::SetElementSelection { .. }
                | EditorCommand::SelectResource { .. }
                | EditorCommand::RestoreSelection { .. }
                | EditorCommand::SetProjectSetting { .. }
                | EditorCommand::ResetProjectSetting { .. }
                | EditorCommand::AddBuildTarget { .. }
                | EditorCommand::RenameBuildTarget { .. }
                | EditorCommand::DeleteBuildTarget { .. }
                | EditorCommand::SetBuildTargetEmbeddedDeviceConfig { .. }
        )
    }

    /// Whether this command changes what the open scene's file would hold.
    ///
    /// A `.scene` file stores entities and their components and nothing else,
    /// so only the commands that write those count. Selections, system toggles,
    /// editor resources, asset files and settings files are undoable too, but
    /// they live outside the scene and leave its unsaved marker alone. The
    /// restores count although they are not undoable edits, because replaying
    /// one changes the world.
    pub fn edits_scene(&self) -> bool {
        matches!(
            self,
            EditorCommand::CreateEntity { .. }
                | EditorCommand::DestroyEntity { .. }
                | EditorCommand::RestoreEntity { .. }
                | EditorCommand::AddComponent { .. }
                | EditorCommand::RemoveComponent { .. }
                | EditorCommand::RestoreComponent { .. }
                | EditorCommand::SetComponentField { .. }
                | EditorCommand::SetFieldAsset { .. }
                | EditorCommand::SetFieldEntity { .. }
                | EditorCommand::SetArrayElement { .. }
                | EditorCommand::SetElementTransforms { .. }
                | EditorCommand::InsertElements { .. }
                | EditorCommand::RemoveElements { .. }
        )
    }

    /// The component and field identifiers this command addresses.
    ///
    /// A field identifier is written `component.field`. The history keeps the
    /// identifiers with each entry, so a reload can drop the entries whose
    /// component or field is gone.
    pub fn touched_identifiers(&self) -> Vec<String> {
        let mut identifiers = Vec::new();
        match self {
            EditorCommand::SetComponentField {
                component, field, ..
            }
            | EditorCommand::SetFieldAsset {
                component, field, ..
            }
            | EditorCommand::SetFieldEntity {
                component, field, ..
            }
            | EditorCommand::ArmEntityPick {
                component, field, ..
            }
            | EditorCommand::SetArrayElement {
                component, field, ..
            } => {
                identifiers.push(component.clone());
                identifiers.push(format!("{component}.{field}"));
            }
            EditorCommand::AddComponent { component, .. }
            | EditorCommand::RemoveComponent { component, .. }
            | EditorCommand::RestoreComponent { component, .. } => {
                identifiers.push(component.clone());
            }
            EditorCommand::CreateEntity { components, .. }
            | EditorCommand::RestoreEntity { components, .. } => {
                for seed in components {
                    identifiers.push(seed.type_name.clone());
                    for (field, _) in &seed.fields {
                        identifiers.push(format!("{}.{}", seed.type_name, field));
                    }
                }
            }
            EditorCommand::DestroyEntity { .. }
            | EditorCommand::SetSystemEnabled { .. }
            | EditorCommand::SetPaused { .. }
            | EditorCommand::EnterPlay
            | EditorCommand::ExitPlay
            | EditorCommand::SetGizmoSettings { .. }
            | EditorCommand::SetGBufferDebugView { .. }
            | EditorCommand::SetGizmos { .. }
            | EditorCommand::SetTool { .. }
            | EditorCommand::SetGizmoTypeVisible { .. }
            | EditorCommand::CycleGizmoSpace
            | EditorCommand::StepOnce
            | EditorCommand::SetEditorSettings { .. }
            | EditorCommand::SetProjectSetting { .. }
            | EditorCommand::ResetProjectSetting { .. }
            | EditorCommand::AddBuildTarget { .. }
            | EditorCommand::RenameBuildTarget { .. }
            | EditorCommand::DeleteBuildTarget { .. }
            | EditorCommand::SetBuildTargetEmbeddedDeviceConfig { .. }
            | EditorCommand::RestoreSettingsFiles { .. }
            | EditorCommand::ImportFiles { .. }
            | EditorCommand::RemoveFiles { .. }
            | EditorCommand::CreateStandaloneAsset { .. }
            | EditorCommand::DeleteAssetFile { .. }
            | EditorCommand::RestoreAssetFile { .. }
            | EditorCommand::MoveAssetFile { .. }
            | EditorCommand::WriteAssetMeta { .. }
            | EditorCommand::SetAssetSettings { .. }
            | EditorCommand::SetResourceField { .. }
            | EditorCommand::SetSelection { .. }
            | EditorCommand::SetElementSelection { .. }
            | EditorCommand::SelectResource { .. }
            | EditorCommand::RestoreSelection { .. }
            | EditorCommand::SetElementTransforms { .. }
            | EditorCommand::InsertElements { .. }
            | EditorCommand::RemoveElements { .. }
            | EditorCommand::RunElementMenu { .. }
            | EditorCommand::SceneNew
            | EditorCommand::SceneOpen { .. }
            | EditorCommand::SceneSave
            | EditorCommand::SceneReplaceFile
            | EditorCommand::SceneKeepOpen
            | EditorCommand::SceneRecover
            | EditorCommand::SceneDiscardRecovery
            | EditorCommand::SceneSaveAs { .. } => {}
        }
        identifiers
    }

    /// Replaces one entity handle with another wherever this command names it.
    ///
    /// The drain calls this after a restore re-created a destroyed entity under
    /// a fresh handle: every remaining history entry has to follow the entity
    /// to its new handle, or a later undo would target the dead one.
    pub fn remap_entity(&mut self, previous: Entity, assigned: Entity) {
        match self {
            EditorCommand::SetComponentField { entity, value, .. }
            | EditorCommand::SetArrayElement { entity, value, .. } => {
                if *entity == previous {
                    *entity = assigned;
                }
                remap_field_value(value, previous, assigned);
            }
            EditorCommand::SetResourceField { value, .. } => {
                remap_field_value(value, previous, assigned);
            }
            EditorCommand::RestoreComponent { entity, fields, .. } => {
                if *entity == previous {
                    *entity = assigned;
                }
                for (_, field_value) in fields {
                    remap_field_value(field_value, previous, assigned);
                }
            }
            EditorCommand::SetFieldEntity {
                entity, reference, ..
            } => {
                if *entity == previous {
                    *entity = assigned;
                }
                if *reference == Some(previous) {
                    *reference = Some(assigned);
                }
            }
            EditorCommand::DestroyEntity { entity }
            | EditorCommand::AddComponent { entity, .. }
            | EditorCommand::RemoveComponent { entity, .. }
            | EditorCommand::SetFieldAsset { entity, .. }
            | EditorCommand::ArmEntityPick { entity, .. }
            | EditorCommand::SetElementTransforms { entity, .. }
            | EditorCommand::InsertElements { entity, .. }
            | EditorCommand::RemoveElements { entity, .. } => {
                if *entity == previous {
                    *entity = assigned;
                }
            }
            EditorCommand::RestoreEntity {
                previous: carried_previous,
                components,
                ..
            } => {
                if *carried_previous == previous {
                    *carried_previous = assigned;
                }
                remap_component_seeds(components, previous, assigned);
            }
            EditorCommand::CreateEntity {
                components,
                placeholder,
            } => {
                // The entity exists once its placeholder is moved, so nothing
                // may be moved for it again.
                if *placeholder == Some(previous) {
                    *placeholder = None;
                }
                remap_component_seeds(components, previous, assigned);
            }
            EditorCommand::SetSelection { entities, .. } => {
                for entity in entities.iter_mut() {
                    if *entity == previous {
                        *entity = assigned;
                    }
                }
            }
            EditorCommand::SetElementSelection { elements, .. } => {
                for element in elements.iter_mut() {
                    if element.entity == previous {
                        element.entity = assigned;
                    }
                }
            }
            EditorCommand::RestoreSelection {
                elements, entities, ..
            } => {
                // Both slots of a restore follow the entity: a re-created
                // entity carries its elements with it.
                for entity in entities.iter_mut() {
                    if *entity == previous {
                        *entity = assigned;
                    }
                }
                for element in elements.elements_mut() {
                    if element.entity == previous {
                        element.entity = assigned;
                    }
                }
            }
            EditorCommand::SetSystemEnabled { .. }
            | EditorCommand::SetPaused { .. }
            | EditorCommand::EnterPlay
            | EditorCommand::ExitPlay
            | EditorCommand::SetGizmoSettings { .. }
            | EditorCommand::SetGBufferDebugView { .. }
            | EditorCommand::SetGizmos { .. }
            | EditorCommand::SetTool { .. }
            | EditorCommand::SetGizmoTypeVisible { .. }
            | EditorCommand::CycleGizmoSpace
            | EditorCommand::RunElementMenu { .. }
            | EditorCommand::StepOnce
            | EditorCommand::SetEditorSettings { .. }
            | EditorCommand::SetProjectSetting { .. }
            | EditorCommand::ResetProjectSetting { .. }
            | EditorCommand::AddBuildTarget { .. }
            | EditorCommand::RenameBuildTarget { .. }
            | EditorCommand::DeleteBuildTarget { .. }
            | EditorCommand::SetBuildTargetEmbeddedDeviceConfig { .. }
            | EditorCommand::RestoreSettingsFiles { .. }
            | EditorCommand::ImportFiles { .. }
            | EditorCommand::RemoveFiles { .. }
            | EditorCommand::CreateStandaloneAsset { .. }
            | EditorCommand::DeleteAssetFile { .. }
            | EditorCommand::RestoreAssetFile { .. }
            | EditorCommand::MoveAssetFile { .. }
            | EditorCommand::WriteAssetMeta { .. }
            | EditorCommand::SetAssetSettings { .. }
            | EditorCommand::SelectResource { .. }
            | EditorCommand::SceneNew
            | EditorCommand::SceneOpen { .. }
            | EditorCommand::SceneSave
            | EditorCommand::SceneReplaceFile
            | EditorCommand::SceneKeepOpen
            | EditorCommand::SceneRecover
            | EditorCommand::SceneDiscardRecovery
            | EditorCommand::SceneSaveAs { .. } => {}
        }
    }

    /// Whether the command changes files of the project and nothing in the
    /// world.
    ///
    /// Such a change stays when a play session ends, because Stop restores the
    /// world and not the disk, so its undo step has to stay as well.
    pub fn edits_only_files(&self) -> bool {
        self.family() == CommandFamily::Asset
            || matches!(
                self,
                EditorCommand::SetEditorSettings { .. }
                    | EditorCommand::SetProjectSetting { .. }
                    | EditorCommand::ResetProjectSetting { .. }
                    | EditorCommand::AddBuildTarget { .. }
                    | EditorCommand::RenameBuildTarget { .. }
                    | EditorCommand::DeleteBuildTarget { .. }
                    | EditorCommand::SetBuildTargetEmbeddedDeviceConfig { .. }
                    | EditorCommand::RestoreSettingsFiles { .. }
            )
    }

    /// The applier module that applies this command.
    ///
    /// The applier sends each command to the module this names, so a new
    /// variant is classified here once instead of gaining an arm in every
    /// family. This is deliberately not the source of [`Self::recordable`] or
    /// [`Self::touched_identifiers`]. Those answer per variant, because one
    /// family can disagree with itself: a system toggle records while pause
    /// and step do not.
    pub fn family(&self) -> CommandFamily {
        match self {
            EditorCommand::CreateEntity { .. }
            | EditorCommand::DestroyEntity { .. }
            | EditorCommand::AddComponent { .. }
            | EditorCommand::RemoveComponent { .. }
            | EditorCommand::RestoreEntity { .. }
            | EditorCommand::RestoreComponent { .. }
            | EditorCommand::SetComponentField { .. }
            | EditorCommand::SetFieldAsset { .. }
            | EditorCommand::SetFieldEntity { .. }
            | EditorCommand::SetArrayElement { .. }
            | EditorCommand::SetResourceField { .. }
            | EditorCommand::SetElementTransforms { .. }
            | EditorCommand::InsertElements { .. }
            | EditorCommand::RemoveElements { .. } => CommandFamily::World,
            EditorCommand::SetSystemEnabled { .. }
            | EditorCommand::SetPaused { .. }
            | EditorCommand::SetGizmoSettings { .. }
            | EditorCommand::SetGBufferDebugView { .. }
            | EditorCommand::SetGizmos { .. }
            | EditorCommand::SetTool { .. }
            | EditorCommand::SetGizmoTypeVisible { .. }
            | EditorCommand::CycleGizmoSpace
            | EditorCommand::RunElementMenu { .. }
            | EditorCommand::StepOnce
            | EditorCommand::EnterPlay
            | EditorCommand::ExitPlay => CommandFamily::Engine,
            EditorCommand::SetSelection { .. }
            | EditorCommand::SetElementSelection { .. }
            | EditorCommand::SelectResource { .. }
            | EditorCommand::RestoreSelection { .. }
            | EditorCommand::ArmEntityPick { .. } => CommandFamily::Selection,
            EditorCommand::SetEditorSettings { .. }
            | EditorCommand::SetProjectSetting { .. }
            | EditorCommand::ResetProjectSetting { .. }
            | EditorCommand::AddBuildTarget { .. }
            | EditorCommand::RenameBuildTarget { .. }
            | EditorCommand::DeleteBuildTarget { .. }
            | EditorCommand::SetBuildTargetEmbeddedDeviceConfig { .. }
            | EditorCommand::RestoreSettingsFiles { .. }
            | EditorCommand::SceneNew
            | EditorCommand::SceneOpen { .. }
            | EditorCommand::SceneSave
            | EditorCommand::SceneReplaceFile
            | EditorCommand::SceneKeepOpen
            | EditorCommand::SceneRecover
            | EditorCommand::SceneDiscardRecovery
            | EditorCommand::SceneSaveAs { .. } => CommandFamily::Document,
            EditorCommand::ImportFiles { .. }
            | EditorCommand::RemoveFiles { .. }
            | EditorCommand::CreateStandaloneAsset { .. }
            | EditorCommand::DeleteAssetFile { .. }
            | EditorCommand::RestoreAssetFile { .. }
            | EditorCommand::MoveAssetFile { .. }
            | EditorCommand::WriteAssetMeta { .. }
            | EditorCommand::SetAssetSettings { .. } => CommandFamily::Asset,
        }
    }
}

/// Replaces `previous` with `assigned` in the values of `component_seeds`.
fn remap_component_seeds(
    component_seeds: &mut [ComponentSeed],
    previous: Entity,
    assigned: Entity,
) {
    for (_, field_value) in component_seeds.iter_mut().flat_map(|seed| &mut seed.fields) {
        remap_field_value(field_value, previous, assigned);
    }
}

/// Replaces `previous` with `assigned` when `field_value` is a reference to it,
/// or an array, a list or a struct that holds one.
fn remap_field_value(field_value: &mut FieldValue, previous: Entity, assigned: Entity) {
    match field_value {
        FieldValue::Entity { id, generation } if Entity::from_raw(*id, *generation) == previous => {
            *id = assigned.id();
            *generation = assigned.generation();
        }
        FieldValue::Array(elements) | FieldValue::Elements(elements) => {
            for element in elements {
                remap_field_value(element, previous, assigned);
            }
        }
        FieldValue::Struct(leaf_values) => {
            for (_, leaf_value) in leaf_values {
                remap_field_value(leaf_value, previous, assigned);
            }
        }
        _ => {}
    }
}

/// What one applied command hands back to the recording layer.
pub(super) struct CommandOutcome {
    /// The command that reverses this one, when one exists.
    pub(super) inverse: Option<EditorCommand>,
    /// A `(previous, assigned)` handle pair, when the command re-created an
    /// entity or created one that had a placeholder. The rest of the batch and
    /// the history's older entries move to the new handle.
    pub(super) entity_remap: Option<(Entity, Entity)>,
    /// Whether the command left everything as it was, such as a write of the
    /// value a field already holds.
    pub(super) is_unchanged: bool,
}

impl CommandOutcome {
    /// A successful command that produced an inverse.
    pub(super) fn with_inverse(inverse: EditorCommand) -> Self {
        Self {
            inverse: Some(inverse),
            entity_remap: None,
            is_unchanged: false,
        }
    }

    /// The same outcome, marked as having changed nothing when `is_unchanged`.
    pub(super) fn with_unchanged(mut self, is_unchanged: bool) -> Self {
        self.is_unchanged = is_unchanged;
        self
    }

    /// A successful command that has no inverse, such as an engine control or
    /// a restore.
    pub(super) fn plain() -> Self {
        Self {
            inverse: None,
            entity_remap: None,
            is_unchanged: false,
        }
    }
}

/// The result of [`EditorCommand::apply_recorded`].
#[derive(Debug, Default)]
pub struct RecordedApplyOutcome {
    /// One `(index, message)` per failed command, where `index` is the
    /// command's position in the batch.
    pub failures: Vec<(usize, String)>,
    /// The inverse of every successful edit, in the order undo applies them
    /// (the reverse of the order they ran in).
    pub inverses: Vec<EditorCommand>,
    /// True when every command is a recorded edit that succeeded and produced
    /// an inverse. Only then may the batch become one undo step.
    pub fully_invertible: bool,
    /// The `(previous, assigned)` handle pairs that entity restores produced.
    pub entity_remaps: Vec<(Entity, Entity)>,
    /// Whether an applied command changed the open scene.
    pub scene_changed: bool,
}

/// The family a command belongs to, which is also the applier module that
/// applies it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandFamily {
    /// World edits: component fields, array elements, the entity and component
    /// lifecycle, and resource fields.
    World,
    /// Engine controls: pause, step, the gizmo tool, the grid, a system toggle.
    Engine,
    /// Selection changes and the request that arms the next scene click.
    Selection,
    /// Scene documents, editor settings and the project's settings files.
    Document,
    /// Asset-file reads and writes, and their rollbacks.
    Asset,
}
