//! Undo and redo history for editor edits.
//!
//! # Responsibilities
//!
//! - Own the undo entries, the cursor that says which of them are applied,
//!   and the redo tail (the entries past the cursor).
//! - Merge continuous edits of one control, such as a slider drag, into a
//!   single step while they keep arriving close together.
//! - Keep the history within the step cap and the memory budget the
//!   editor settings set, dropping the oldest entries first and reporting which
//!   limit caused the drop.
//! - Drop entries that name a component type or field a reload removed.
//!
//! # Design
//!
//! The history is a world resource, so it survives reloads of the editor
//! modules that write into it. An entry keeps two batches: the commands that
//! made the edit and the commands that reverse it. Undo pops an entry and
//! queues its inverse batch through the same frame-boundary application every
//! edit uses, so an undo reaches the world the same way the edit did. A
//! restore of a destroyed entity assigns a fresh handle; after it runs, the
//! remaining entries are moved to that handle with
//! [`CommandHistory::remap_entity`].

// Standard library
use std::time::Duration;

// External crates
use pill_engine::{Entity, EntityId, FieldValue};

// Current crate
use crate::editor_state::EditorCommand;
use crate::scene_revision::SceneRevisionStep;

// =============================================================================
// Types
// =============================================================================

/// One undoable step.
#[derive(Clone, Debug)]
pub struct HistoryEntry {
    /// What the step is called in the history's log lines
    /// ("set PhysicsState.position_x").
    pub history_label: String,
    /// The commands the edit applied.
    pub forward_commands: Vec<EditorCommand>,
    /// The commands that reverse it, in undo order.
    pub inverse_commands: Vec<EditorCommand>,
    /// Component and field identifiers the entry addresses.
    pub touched_identifiers: Vec<String>,
    /// Approximate size the entry keeps alive, including the bytes of a file
    /// a restore has to write back.
    pub memory_bytes: usize,
    /// Continuous edits sharing a key merge while they arrive back to back.
    pub coalesce_key: Option<String>,
    /// Arrival time of the newest coalesced edit, in milliseconds.
    pub coalesced_at_millis: u64,
    /// The scene states the step moves between, or `None` when it changes
    /// nothing a scene file holds.
    pub scene_revision_step: Option<SceneRevisionStep>,
    /// Tells the step apart from every other step of its history. The history
    /// assigns it when the step is pushed.
    pub step_number: u64,
}

impl HistoryEntry {
    /// Builds an entry from the commands an edit applied and the commands that
    /// reverse it.
    pub fn new(
        history_label: impl Into<String>,
        forward_commands: Vec<EditorCommand>,
        inverse_commands: Vec<EditorCommand>,
    ) -> Self {
        let memory_bytes = estimate_bytes(&forward_commands) + estimate_bytes(&inverse_commands);
        let touched_identifiers = forward_commands
            .iter()
            .flat_map(EditorCommand::touched_identifiers)
            .collect();
        Self {
            history_label: history_label.into(),
            forward_commands,
            inverse_commands,
            touched_identifiers,
            memory_bytes,
            coalesce_key: None,
            coalesced_at_millis: 0,
            scene_revision_step: None,
            step_number: 0,
        }
    }

    /// Records which scene states the entry moves between.
    #[must_use]
    pub fn with_scene_revision_step(
        mut self,
        scene_revision_step: Option<SceneRevisionStep>,
    ) -> Self {
        self.scene_revision_step = scene_revision_step;
        self
    }

    /// Marks the entry as one of a continuous edit sequence.
    ///
    /// `coalesce_key` names the control being edited and `coalesced_at_millis`
    /// is when the edit arrived. A later push with the same key merges into
    /// this entry while it arrives within the coalesce window.
    pub fn with_coalescing(
        mut self,
        coalesce_key: impl Into<String>,
        coalesced_at_millis: u64,
    ) -> Self {
        self.coalesce_key = Some(coalesce_key.into());
        self.coalesced_at_millis = coalesced_at_millis;
        self
    }

    /// Replaces `previous_entity` with `assigned_entity` wherever this entry
    /// names an entity.
    pub fn remap_entity(&mut self, previous_entity: Entity, assigned_entity: Entity) {
        for command in self
            .forward_commands
            .iter_mut()
            .chain(self.inverse_commands.iter_mut())
        {
            command.remap_entity(previous_entity, assigned_entity);
        }
    }
}

/// Why the history dropped its oldest entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrimReason {
    /// The step cap was reached.
    StepCap,
    /// The memory budget was reached.
    MemoryBudget,
}

/// What a push or a limit change did to the history.
#[derive(Clone, Copy, Debug, Default)]
pub struct PushOutcome {
    /// Entries still in the history afterwards.
    pub step_count: usize,
    /// How many of the oldest entries the change dropped.
    pub dropped_step_count: usize,
    /// The limit that caused the drop, when one did.
    pub trim_reason: Option<TrimReason>,
    /// True when a push merged into the entry before it.
    pub coalesced: bool,
}

/// The editor's undo stack.
#[derive(Debug)]
pub struct CommandHistory {
    /// Oldest first; `history_entries[applied_entry_count]` is the next redo.
    history_entries: Vec<HistoryEntry>,
    /// Number of entries currently applied.
    applied_entry_count: usize,
    /// Maximum number of entries.
    step_cap: usize,
    /// Maximum retained bytes.
    memory_budget_bytes: usize,
    /// Sum of the entries' `memory_bytes`.
    memory_used_bytes: usize,
    /// The registry stamp (a hash of the registered components and their
    /// fields) that the last prune ran against. It starts at zero, so the first
    /// prune that gets a real stamp checks every entry.
    registry_stamp: u64,
    /// The number the last pushed step got.
    last_step_number: u64,
}

impl CommandHistory {
    /// Steps kept when the editor settings do not say otherwise.
    pub const DEFAULT_STEP_CAP: usize = 500;
    /// Bytes kept when the editor settings do not say otherwise.
    pub const DEFAULT_MEMORY_BUDGET_BYTES: usize = 256 * 1024 * 1024;
    /// Continuous edits within this window merge into one step.
    pub const DEFAULT_COALESCE_WINDOW: Duration = Duration::from_millis(400);

    /// Creates a history that enforces `step_cap` entries and
    /// `memory_budget_bytes` bytes.
    pub fn new(step_cap: usize, memory_budget_bytes: usize) -> Self {
        Self {
            history_entries: Vec::new(),
            applied_entry_count: 0,
            step_cap,
            memory_budget_bytes,
            memory_used_bytes: 0,
            registry_stamp: 0,
            last_step_number: 0,
        }
    }

    /// Registers the history resource, inserting a default only when the world
    /// has none, so a reload keeps the live history.
    pub fn ensure(world: &mut pill_engine::World) {
        crate::commands::ensure_resource::<Self>(world);
    }

    /// Drops every recorded step but keeps the configured limits.
    ///
    /// Starting a new scene or opening a file clears the history this way. The
    /// entries name entities the previous document owned, and undoing one
    /// would edit a world those entities never belonged to.
    pub fn clear(&mut self) {
        self.history_entries.clear();
        self.applied_entry_count = 0;
        self.memory_used_bytes = 0;
    }

    /// Pushes the applied steps of `finished_history` that only changed files,
    /// in the order they ran, and drops its other steps.
    ///
    /// The end of a play session calls this with the steps recorded while the
    /// game ran. The world those steps changed is gone, but the files are not.
    pub fn adopt_file_steps(&mut self, finished_history: CommandHistory) {
        let applied_entry_count = finished_history.applied_entry_count;
        for mut history_entry in finished_history
            .history_entries
            .into_iter()
            .take(applied_entry_count)
        {
            let edits_only_files = history_entry
                .forward_commands
                .iter()
                .chain(&history_entry.inverse_commands)
                .all(EditorCommand::edits_only_files);
            if !edits_only_files || history_entry.forward_commands.is_empty() {
                continue;
            }
            // The step is finished, so no later edit may merge into it.
            history_entry.coalesce_key = None;
            self.push(history_entry, 0, Duration::ZERO);
        }
    }

    /// Applies the limits the editor settings set and drops the oldest entries
    /// until the history is within both of them.
    ///
    /// The returned outcome says how many entries this dropped and which limit
    /// caused it, so the caller can log it.
    pub fn set_limits(&mut self, step_cap: usize, memory_budget_bytes: usize) -> PushOutcome {
        self.step_cap = step_cap.max(1);
        self.memory_budget_bytes = memory_budget_bytes;
        let (dropped_step_count, trim_reason) = self.trim();
        PushOutcome {
            step_count: self.history_entries.len(),
            dropped_step_count,
            trim_reason,
            coalesced: false,
        }
    }

    /// Pushes one step, merging it into the entry before it when the two
    /// coalesce.
    ///
    /// `now_millis` is when the step arrived, and `coalesce_window` is how
    /// close two coalescing edits must be to merge. A push after an undo drops
    /// the redo tail, because the user has started a new branch.
    pub fn push(
        &mut self,
        mut incoming_entry: HistoryEntry,
        now_millis: u64,
        coalesce_window: Duration,
    ) -> PushOutcome {
        let mut outcome = PushOutcome::default();
        // Step 1: Decide whether this step merges into the newest applied
        // entry. Only a push at the end of the applied list merges; anything
        // after an undo starts a new branch.
        let merge_index = if self.applied_entry_count > 0
            && self.applied_entry_count == self.history_entries.len()
        {
            Some(self.applied_entry_count - 1)
        } else {
            None
        };
        if let (Some(index), Some(key)) = (merge_index, incoming_entry.coalesce_key.as_deref()) {
            let newest_entry = &mut self.history_entries[index];
            let is_within_window = now_millis.saturating_sub(newest_entry.coalesced_at_millis)
                <= coalesce_window.as_millis() as u64;
            if newest_entry.coalesce_key.as_deref() == Some(key) && is_within_window {
                // Keep the original inverse, which restores the value the drag
                // started from, and take the newest forward commands.
                let merged_bytes = estimate_bytes(&incoming_entry.forward_commands)
                    + estimate_bytes(&incoming_entry.inverse_commands);
                self.memory_used_bytes = self
                    .memory_used_bytes
                    .saturating_sub(newest_entry.memory_bytes)
                    .saturating_add(merged_bytes);
                newest_entry.memory_bytes = merged_bytes;
                newest_entry.forward_commands =
                    std::mem::take(&mut incoming_entry.forward_commands);
                for identifier in &incoming_entry.touched_identifiers {
                    if !newest_entry.touched_identifiers.contains(identifier) {
                        newest_entry.touched_identifiers.push(identifier.clone());
                    }
                }
                newest_entry.coalesced_at_millis = now_millis;
                // The merged step undoes to where the first edit started, and
                // the state between the two edits is out of reach.
                if let Some(incoming_step) = incoming_entry.scene_revision_step {
                    newest_entry.scene_revision_step = Some(SceneRevisionStep {
                        before: newest_entry
                            .scene_revision_step
                            .map_or(incoming_step.before, |newest_step| newest_step.before),
                        after: incoming_step.after,
                    });
                }
                outcome.coalesced = true;
                outcome.step_count = self.history_entries.len();
                return outcome;
            }
        }
        // Step 2: A new edit discards the redo tail the last undo left behind.
        if self.applied_entry_count < self.history_entries.len() {
            let dropped_entries: Vec<HistoryEntry> =
                self.history_entries.split_off(self.applied_entry_count);
            for entry in &dropped_entries {
                self.memory_used_bytes = self.memory_used_bytes.saturating_sub(entry.memory_bytes);
            }
        }
        // Step 3: Record the step, then enforce the limits, dropping the oldest
        // entries first.
        self.memory_used_bytes = self
            .memory_used_bytes
            .saturating_add(incoming_entry.memory_bytes);
        self.last_step_number += 1;
        incoming_entry.step_number = self.last_step_number;
        self.history_entries.push(incoming_entry);
        self.applied_entry_count = self.history_entries.len();
        let (dropped_step_count, trim_reason) = self.trim();
        outcome.dropped_step_count = dropped_step_count;
        outcome.trim_reason = trim_reason;
        outcome.step_count = self.history_entries.len();
        outcome
    }

    /// Drops the oldest entries until both limits hold.
    fn trim(&mut self) -> (usize, Option<TrimReason>) {
        let mut dropped_step_count = 0;
        let mut trim_reason = None;
        while self.history_entries.len() > self.step_cap
            || self.memory_used_bytes > self.memory_budget_bytes
        {
            let history_entry = self.history_entries.remove(0);
            self.memory_used_bytes = self
                .memory_used_bytes
                .saturating_sub(history_entry.memory_bytes);
            self.applied_entry_count = self.applied_entry_count.saturating_sub(1);
            dropped_step_count += 1;
            // Name the step cap first while both limits are still broken:
            // dropping for the count is the common case, so it must not be
            // reported as a memory trim.
            if self.history_entries.len() >= self.step_cap {
                trim_reason = Some(TrimReason::StepCap);
            } else if trim_reason.is_none() {
                trim_reason = Some(TrimReason::MemoryBudget);
            }
        }
        (dropped_step_count, trim_reason)
    }

    /// Pops the newest applied step for undoing.
    pub fn pop_undo(&mut self) -> Option<HistoryEntry> {
        if self.applied_entry_count == 0 {
            return None;
        }
        self.applied_entry_count -= 1;
        Some(self.history_entries[self.applied_entry_count].clone())
    }

    /// Pops the next unapplied step for redoing.
    pub fn pop_redo(&mut self) -> Option<HistoryEntry> {
        if self.applied_entry_count >= self.history_entries.len() {
            return None;
        }
        let history_entry = self.history_entries[self.applied_entry_count].clone();
        self.applied_entry_count += 1;
        Some(history_entry)
    }

    /// Puts the cursor back after an undo whose commands failed.
    ///
    /// The step is popped before its commands run. When one of them fails, the
    /// world still shows the edit, so the step must be undoable again rather
    /// than offered as redoable.
    pub fn undo_rollback(&mut self) {
        if self.applied_entry_count < self.history_entries.len() {
            self.applied_entry_count += 1;
        }
    }

    /// Puts the cursor back after a redo whose commands failed.
    pub fn redo_rollback(&mut self) {
        if self.applied_entry_count > 0 {
            self.applied_entry_count -= 1;
        }
    }

    /// Entries currently held (applied plus redoable).
    pub fn step_count(&self) -> usize {
        self.history_entries.len()
    }

    /// Steps available to undo.
    pub fn undo_depth(&self) -> usize {
        self.applied_entry_count
    }

    /// Steps available to redo.
    pub fn redo_depth(&self) -> usize {
        self.history_entries.len() - self.applied_entry_count
    }

    /// Retained size in bytes.
    pub fn memory_bytes(&self) -> usize {
        self.memory_used_bytes
    }

    /// Follows an entity to the fresh handle a restore assigned it.
    pub fn remap_entity(&mut self, previous_entity: Entity, assigned_entity: Entity) {
        for entry in &mut self.history_entries {
            entry.remap_entity(previous_entity, assigned_entity);
        }
    }

    /// Makes the redo of an undone step bring back the entities it created,
    /// instead of creating new ones.
    ///
    /// `undone_restores` are the commands that would reverse the undo, in the
    /// order the step ran. Each one that restores an entity belongs to one
    /// create of the step. The create becomes a restore under the entity's own
    /// handle and id, with the components the step gave it. Every later step
    /// then still finds the entity once it is redone.
    ///
    /// A step whose creates and restores do not pair up is left as it was,
    /// which happens when a callback of the editor API created or destroyed
    /// entities of its own.
    pub fn keep_undone_entities(&mut self, step_number: u64, undone_restores: &[EditorCommand]) {
        let Some(undone_entry) = self
            .history_entries
            .iter_mut()
            .find(|undone_entry| undone_entry.step_number == step_number)
        else {
            return;
        };
        let entity_creates: Vec<&mut EditorCommand> = undone_entry
            .forward_commands
            .iter_mut()
            .filter(|command| {
                matches!(
                    command,
                    EditorCommand::CreateEntity { .. } | EditorCommand::RestoreEntity { .. }
                )
            })
            .collect();
        let undone_identities: Vec<(Entity, EntityId)> = undone_restores
            .iter()
            .filter_map(|command| match command {
                EditorCommand::RestoreEntity {
                    previous,
                    entity_id,
                    ..
                } => Some((*previous, *entity_id)),
                _ => None,
            })
            .collect();
        if entity_creates.len() != undone_identities.len() {
            return;
        }
        for (entity_create, (previous, entity_id)) in
            entity_creates.into_iter().zip(undone_identities)
        {
            if let EditorCommand::CreateEntity { components, .. }
            | EditorCommand::RestoreEntity { components, .. } = entity_create
            {
                *entity_create = EditorCommand::RestoreEntity {
                    previous,
                    entity_id,
                    components: std::mem::take(components),
                };
            }
        }
    }

    /// Returns whether the entries need checking against `registry_stamp`.
    ///
    /// The stamp identifies the registry the check runs against. An unchanged
    /// stamp means no component or field was removed since the last check, so
    /// the caller can skip building the identifier set.
    pub fn needs_prune(&self, registry_stamp: u64) -> bool {
        self.registry_stamp != registry_stamp
    }

    /// Drops every entry that names an identifier `is_valid` rejects.
    ///
    /// `is_valid` is asked about `"component"` and `"component.field"`
    /// strings. One rejected identifier is enough to drop the whole entry,
    /// because undoing it would target storage that no longer exists.
    ///
    /// `registry_stamp` identifies the registry the check runs against, and
    /// the caller computes it by hashing the registered component names and
    /// their fields. A stamp that matches the last one returns without
    /// checking the entries, so a caller can call this every frame.
    ///
    /// Returns how many entries were dropped.
    pub fn drop_stale_entries(
        &mut self,
        is_valid: impl Fn(&str) -> bool,
        registry_stamp: u64,
    ) -> usize {
        if !self.needs_prune(registry_stamp) {
            return 0;
        }
        self.registry_stamp = registry_stamp;
        let applied_count_before = self.applied_entry_count;
        let mut dropped_entry_count = 0;
        let mut kept_entries: Vec<HistoryEntry> = Vec::with_capacity(self.history_entries.len());
        let mut applied_count_kept = 0;
        for (index, entry) in std::mem::take(&mut self.history_entries)
            .into_iter()
            .enumerate()
        {
            if entry
                .touched_identifiers
                .iter()
                .any(|identifier| !is_valid(identifier))
            {
                dropped_entry_count += 1;
                self.memory_used_bytes = self.memory_used_bytes.saturating_sub(entry.memory_bytes);
                continue;
            }
            if index < applied_count_before {
                applied_count_kept += 1;
            }
            kept_entries.push(entry);
        }
        self.history_entries = kept_entries;
        self.applied_entry_count = applied_count_kept;
        if dropped_entry_count > 0 {
            self.reconnect_scene_revisions();
        }
        dropped_entry_count
    }

    /// Makes each step start at the revision the step before it ends at, which
    /// a dropped entry between the two broke.
    fn reconnect_scene_revisions(&mut self) {
        let mut previous_revision = None;
        for scene_revision_step in self
            .history_entries
            .iter_mut()
            .filter_map(|history_entry| history_entry.scene_revision_step.as_mut())
        {
            if let Some(revision) = previous_revision {
                scene_revision_step.before = revision;
            }
            previous_revision = Some(scene_revision_step.after);
        }
    }

    /// The scene revision the applied steps lead to, or `None` when no entry
    /// changes the scene.
    #[must_use]
    pub fn applied_scene_revision(&self) -> Option<u64> {
        let (applied_entries, redo_entries) =
            self.history_entries.split_at(self.applied_entry_count);
        let last_applied_revision = applied_entries
            .iter()
            .rev()
            .find_map(|history_entry| history_entry.scene_revision_step.map(|step| step.after));
        last_applied_revision.or_else(|| {
            redo_entries
                .iter()
                .find_map(|history_entry| history_entry.scene_revision_step.map(|step| step.before))
        })
    }
}

impl Default for CommandHistory {
    fn default() -> Self {
        Self::new(Self::DEFAULT_STEP_CAP, Self::DEFAULT_MEMORY_BUDGET_BYTES)
    }
}

impl pill_engine::Resource for CommandHistory {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Estimates how many bytes a batch keeps alive.
///
/// The number only decides when the memory budget drops the oldest entries,
/// so it does not have to be exact. A fixed cost per command plus the bytes
/// its strings and arrays hold is close enough for that decision.
pub fn estimate_bytes(commands: &[EditorCommand]) -> usize {
    const PER_COMMAND_BYTES: usize = 96;
    let mut estimated_bytes = commands.len() * PER_COMMAND_BYTES;
    for command in commands {
        let command_content_bytes = match command {
            EditorCommand::SetComponentField {
                component,
                field,
                value,
                ..
            }
            | EditorCommand::SetArrayElement {
                component,
                field,
                value,
                ..
            } => component.len() + field.len() + count_field_value_bytes(value),
            EditorCommand::SetFieldAsset {
                component,
                field,
                reference,
                ..
            } => component.len() + field.len() + reference.as_ref().map_or(0, String::len),
            EditorCommand::SetFieldEntity {
                component, field, ..
            } => component.len() + field.len(),
            EditorCommand::ArmEntityPick {
                component, field, ..
            } => component.len() + field.len(),
            EditorCommand::AddComponent { component, .. }
            | EditorCommand::RemoveComponent { component, .. }
            | EditorCommand::RestoreComponent { component, .. } => component.len(),
            EditorCommand::CreateEntity { components, .. }
            | EditorCommand::RestoreEntity { components, .. } => components
                .iter()
                .map(|seed| {
                    seed.type_name.len()
                        + seed
                            .fields
                            .iter()
                            .map(|(name, field_value)| {
                                name.len() + count_field_value_bytes(field_value)
                            })
                            .sum::<usize>()
                })
                .sum(),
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
            | EditorCommand::StepOnce => 0,
            // An element move carries one id and one transform per element.
            // The transform is ten floats, and the arm also counts the kind's
            // name.
            EditorCommand::SetElementTransforms { kind, moves, .. } => {
                kind.len() + moves.len() * std::mem::size_of::<crate::tools::ElementMove>()
            }
            // An insert stores one move per element; a remove stores only the
            // element ids.
            EditorCommand::InsertElements { kind, elements, .. } => {
                kind.len() + elements.len() * std::mem::size_of::<crate::tools::ElementMove>()
            }
            EditorCommand::RemoveElements { kind, elements, .. } => {
                kind.len() + elements.len() * std::mem::size_of::<u64>()
            }
            EditorCommand::RunElementMenu { item } => item.len(),
            EditorCommand::SetEditorSettings { values } => values
                .iter()
                .map(|(key, text)| key.len() + text.len())
                .sum(),
            EditorCommand::ImportFiles {
                sources,
                destination,
            } => sources.iter().map(String::len).sum::<usize>() + destination.len(),
            EditorCommand::RemoveFiles {
                paths,
                sources,
                destination,
            } => {
                paths.iter().map(String::len).sum::<usize>()
                    + sources.iter().map(String::len).sum::<usize>()
                    + destination.len()
            }
            // Asset commands cost what their paths and names hold. The
            // restore is the exception: it carries the bytes of the deleted
            // file, which is the bulk of what the memory budget counts.
            EditorCommand::CreateStandaloneAsset {
                type_name,
                folder,
                name,
                ..
            } => type_name.len() + folder.len() + name.len(),
            EditorCommand::DeleteAssetFile { path } | EditorCommand::WriteAssetMeta { path } => {
                path.len()
            }
            EditorCommand::RestoreAssetFile {
                path, bytes, meta, ..
            } => path.len() + bytes.len() + meta.as_ref().map(Vec::len).unwrap_or(0),
            EditorCommand::MoveAssetFile { from, to } => from.len() + to.len(),
            EditorCommand::SetAssetSettings { path, settings } => {
                path.len() + settings.to_string().len()
            }
            EditorCommand::SetResourceField {
                resource,
                field,
                value,
            } => resource.len() + field.len() + count_field_value_bytes(value),
            EditorCommand::SetSelection { entities, asset } => {
                entities.len() * 16 + asset.as_ref().map(String::len).unwrap_or(0)
            }
            EditorCommand::SetElementSelection { kind, elements } => {
                kind.len() + elements.len() * 24
            }
            EditorCommand::SelectResource { resource } => {
                resource.as_ref().map(String::len).unwrap_or(0)
            }
            EditorCommand::RestoreSelection {
                entities,
                asset,
                resource,
                elements,
            } => {
                entities.len() * 16
                    + asset.as_ref().map(String::len).unwrap_or(0)
                    + resource.as_ref().map(String::len).unwrap_or(0)
                    + elements.kind().len()
                    + elements.elements().len() * 24
            }
            // New and save are never recorded, so they cost nothing; the arm
            // only keeps the match exhaustive.
            EditorCommand::SceneNew
            | EditorCommand::SceneSave
            | EditorCommand::SceneReplaceFile
            | EditorCommand::SceneKeepOpen
            | EditorCommand::SceneRecover
            | EditorCommand::SceneDiscardRecovery => 0,
            EditorCommand::SceneOpen { path } | EditorCommand::SceneSaveAs { path } => path.len(),
            // A settings write costs the directory, the path it writes and the
            // text of the value.
            EditorCommand::SetProjectSetting {
                directory,
                write_path,
                value,
                ..
            } => directory.len() + write_path.len() + value.len(),
            EditorCommand::ResetProjectSetting {
                directory,
                write_path,
                ..
            } => directory.len() + write_path.len(),
            EditorCommand::AddBuildTarget {
                directory,
                frontend,
                name,
                ..
            }
            | EditorCommand::DeleteBuildTarget {
                directory,
                frontend,
                name,
                ..
            } => directory.len() + frontend.len() + name.len(),
            EditorCommand::RenameBuildTarget {
                directory,
                frontend,
                from,
                to,
                ..
            } => directory.len() + frontend.len() + from.len() + to.len(),
            EditorCommand::SetBuildTargetEmbeddedDeviceConfig {
                directory,
                frontend,
                name,
                embedded_device,
                ..
            } => {
                directory.len()
                    + frontend.len()
                    + name.len()
                    + embedded_device.as_ref().map(String::len).unwrap_or(0)
            }
            EditorCommand::RestoreSettingsFiles { directory, texts } => {
                directory.len()
                    + texts
                        .iter()
                        .map(|(_, text)| text.as_ref().map(String::len).unwrap_or(0))
                        .sum::<usize>()
            }
        };
        estimated_bytes += command_content_bytes;
    }
    estimated_bytes
}

/// Returns the bytes one field value holds: a string's length, the elements
/// of an array or a list and the fields of a struct added up, or a fixed eight for any other value.
fn count_field_value_bytes(field_value: &FieldValue) -> usize {
    match field_value {
        FieldValue::Text(text) => text.len(),
        FieldValue::Array(elements) | FieldValue::Elements(elements) => {
            elements.iter().map(count_field_value_bytes).sum()
        }
        FieldValue::Struct(leaf_values) => leaf_values
            .iter()
            .map(|(leaf_name, leaf_value)| leaf_name.len() + count_field_value_bytes(leaf_value))
            .sum(),
        _ => 8,
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor_state::EditorCommand;

    /// A field edit entry over a named component, for history-only tests.
    fn build_field_entry(history_label: &str, field_value: f32) -> HistoryEntry {
        let command = EditorCommand::SetComponentField {
            entity: Entity::default(),
            component: "Demo".to_string(),
            field: "strength".to_string(),
            value: FieldValue::F32(field_value),
        };
        HistoryEntry::new(history_label, vec![command.clone()], vec![command])
    }

    /// The coalesce window these tests use.
    const COALESCE_WINDOW: Duration = Duration::from_millis(400);

    #[test]
    fn the_memory_budget_counts_asset_pre_images() {
        // Undoing an asset delete needs the whole file back, so that copy
        // is the memory the budget must count.
        let deleted_file_bytes = vec![0u8; 64 * 1024];
        let forward_command = EditorCommand::DeleteAssetFile {
            path: "textures/helmet.png".to_string(),
        };
        let inverse_command = EditorCommand::RestoreAssetFile {
            path: "textures/helmet.png".to_string(),
            bytes: deleted_file_bytes.clone(),
            meta: Some(b"{\"guid\":\"abc\"}".to_vec()),
            was_loaded: true,
        };
        let history_entry =
            HistoryEntry::new("delete asset", vec![forward_command], vec![inverse_command]);
        assert!(
            history_entry.memory_bytes >= deleted_file_bytes.len(),
            "the pre-image must land in memory_bytes ({} < {})",
            history_entry.memory_bytes,
            deleted_file_bytes.len()
        );

        let mut history = CommandHistory::new(10, 32 * 1024);
        history.push(history_entry.clone(), 0, COALESCE_WINDOW);
        assert_eq!(
            history.step_count(),
            0,
            "an entry whose pre-image exceeds the budget is dropped"
        );
        // The same entry fits a larger budget: the drop above was the byte
        // count, not the recording.
        let mut roomy_history = CommandHistory::new(10, usize::MAX);
        roomy_history.push(history_entry, 0, COALESCE_WINDOW);
        assert_eq!(roomy_history.step_count(), 1);
        assert!(roomy_history.memory_bytes() >= deleted_file_bytes.len());
    }

    #[test]
    fn push_undo_redo_round_trip() {
        let mut history = CommandHistory::new(10, usize::MAX);
        history.push(build_field_entry("one", 1.0), 0, COALESCE_WINDOW);
        history.push(build_field_entry("two", 2.0), 1000, COALESCE_WINDOW);
        assert_eq!(history.step_count(), 2);
        assert_eq!(history.undo_depth(), 2);

        let undone_entry = history.pop_undo().expect("second step");
        assert_eq!(undone_entry.history_label, "two");
        assert_eq!(history.undo_depth(), 1);
        assert_eq!(history.redo_depth(), 1);

        let redone_entry = history.pop_redo().expect("redo");
        assert_eq!(redone_entry.history_label, "two");
        assert_eq!(history.redo_depth(), 0);
        assert!(history.pop_redo().is_none());
    }

    #[test]
    fn push_after_undo_drops_the_redo_tail() {
        let mut history = CommandHistory::new(10, usize::MAX);
        history.push(build_field_entry("one", 1.0), 0, COALESCE_WINDOW);
        history.push(build_field_entry("two", 2.0), 1000, COALESCE_WINDOW);
        history.pop_undo();
        history.push(build_field_entry("three", 3.0), 2000, COALESCE_WINDOW);
        assert_eq!(history.step_count(), 2);
        assert_eq!(history.redo_depth(), 0);
        assert_eq!(history.undo_depth(), 2);
    }

    #[test]
    fn continuous_edits_coalesce_into_one_step() {
        let mut history = CommandHistory::new(10, usize::MAX);
        // A slider drag: the same key on every edit, with the edits close
        // together in time.
        for step_index in 0..5 {
            let history_entry = build_field_entry("drag", step_index as f32)
                .with_coalescing("slider", step_index * 50);
            history.push(history_entry, step_index * 50, COALESCE_WINDOW);
        }
        // One step; the inverse still restores the drag's starting value.
        assert_eq!(history.step_count(), 1);
        let popped_entry = history.pop_undo().expect("drag step");
        let HistoryEntry {
            forward_commands: forward,
            inverse_commands: inverse,
            ..
        } = popped_entry;
        assert_eq!(
            forward,
            vec![EditorCommand::SetComponentField {
                entity: Entity::default(),
                component: "Demo".to_string(),
                field: "strength".to_string(),
                value: FieldValue::F32(4.0),
            }]
        );
        assert_eq!(
            inverse,
            vec![EditorCommand::SetComponentField {
                entity: Entity::default(),
                component: "Demo".to_string(),
                field: "strength".to_string(),
                value: FieldValue::F32(0.0),
            }]
        );

        // The undo left the drag step redoable; this push discards that redo
        // entry and records the new step, so one step remains.
        history.push(
            build_field_entry("drag", 9.0).with_coalescing("slider", 5000),
            5000,
            COALESCE_WINDOW,
        );
        assert_eq!(history.step_count(), 1);
    }

    #[test]
    fn step_cap_trims_oldest_first() {
        let mut history = CommandHistory::new(3, usize::MAX);
        for step_index in 0..5 {
            history.push(
                build_field_entry("step", step_index as f32),
                step_index as u64 * 1000,
                COALESCE_WINDOW,
            );
        }
        assert_eq!(history.step_count(), 3);
        let outcome = history.push(build_field_entry("more", 9.0), 6000, COALESCE_WINDOW);
        assert_eq!(outcome.dropped_step_count, 1);
        assert_eq!(outcome.trim_reason, Some(TrimReason::StepCap));
    }

    #[test]
    fn memory_budget_trims_with_its_own_reason() {
        let mut history = CommandHistory::new(100, 2048);
        for step_index in 0..8 {
            let command = EditorCommand::SetComponentField {
                entity: Entity::default(),
                component: "Demo".to_string(),
                field: "name".to_string(),
                value: FieldValue::Text("x".repeat(400)),
            };
            let history_entry = HistoryEntry::new("big", vec![command.clone()], vec![command]);
            history.push(history_entry, step_index as u64 * 1000, COALESCE_WINDOW);
        }
        assert!(history.memory_bytes() <= 2048);
        assert!(history.step_count() < 8);
    }

    #[test]
    fn drop_stale_removes_invalid_entries_and_keeps_the_cursor() {
        let mut history = CommandHistory::new(10, usize::MAX);
        history.push(build_field_entry("keep one", 1.0), 0, COALESCE_WINDOW);
        history.push(
            HistoryEntry::new(
                "stale",
                vec![EditorCommand::SetComponentField {
                    entity: Entity::default(),
                    component: "Gone".to_string(),
                    field: "value".to_string(),
                    value: FieldValue::F32(2.0),
                }],
                Vec::new(),
            ),
            1000,
            COALESCE_WINDOW,
        );
        history.push(build_field_entry("keep two", 3.0), 2000, COALESCE_WINDOW);
        history.pop_undo(); // "keep two" is now unapplied.
        assert!(history.needs_prune(1));
        let dropped_entry_count =
            history.drop_stale_entries(|identifier| !identifier.starts_with("Gone"), 1);
        assert_eq!(dropped_entry_count, 1);
        assert!(!history.needs_prune(1));
        assert_eq!(history.step_count(), 2);
        assert_eq!(history.undo_depth(), 1);
        assert_eq!(history.redo_depth(), 1);
        // The same registry stamp reports nothing the second time, so the
        // prune runs once per registry change rather than once per call.
        assert_eq!(history.drop_stale_entries(|_| false, 1), 0);
        assert_eq!(history.drop_stale_entries(|_| false, 2), 2);
    }

    #[test]
    fn remap_follows_a_restored_entity() {
        let previous_entity = Entity::default();
        let assigned_entity = Entity::default();
        let mut history = CommandHistory::new(10, usize::MAX);
        history.push(
            HistoryEntry::new(
                "on the restored entity",
                vec![EditorCommand::SetComponentField {
                    entity: previous_entity,
                    component: "Demo".to_string(),
                    field: "strength".to_string(),
                    value: FieldValue::F32(1.0),
                }],
                vec![EditorCommand::SetComponentField {
                    entity: previous_entity,
                    component: "Demo".to_string(),
                    field: "strength".to_string(),
                    value: FieldValue::F32(0.0),
                }],
            ),
            0,
            COALESCE_WINDOW,
        );
        history.remap_entity(previous_entity, assigned_entity);
        let history_entry = history.pop_undo().expect("entry");
        let HistoryEntry {
            forward_commands: forward,
            inverse_commands: inverse,
            ..
        } = history_entry;
        for command in forward.iter().chain(inverse.iter()) {
            let EditorCommand::SetComponentField { entity, .. } = command else {
                panic!("set field expected");
            };
            assert_eq!(*entity, assigned_entity);
        }
    }

    #[test]
    fn limits_shrink_trims_existing_entries() {
        let mut history = CommandHistory::new(10, usize::MAX);
        for step_index in 0..6 {
            history.push(
                build_field_entry("step", step_index as f32),
                step_index as u64 * 1000,
                COALESCE_WINDOW,
            );
        }
        let outcome = history.set_limits(2, usize::MAX);
        assert_eq!(history.step_count(), 2);
        assert_eq!(outcome.dropped_step_count, 4);
    }
}
