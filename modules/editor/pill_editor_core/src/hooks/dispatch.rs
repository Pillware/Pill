//! Runs the registered callbacks at the frame boundary.
//!
//! # Responsibilities
//!
//! - Snapshot the live callbacks before a drain touches the world
//!   ([`HookSession::new`]).
//! - Run the before-callbacks over a whole batch
//!   ([`HookSession::prepare_field_batch`]), applying their replacements and
//!   dropping the batch on a refusal.
//! - Run the after-callbacks per applied command
//!   ([`HookSession::after_field_command`]) and hold the commands they queue.
//! - Turn what a callback queued outside a command into the batches it needs
//!   ([`HookSession::take_queued_batches`]).
//! - Publish the notices the callbacks posted ([`HookNotices`]).
//!
//! # Design
//!
//! The session copies the live callbacks out of the registry up front, so the
//! world can be borrowed mutably for a callback without borrowing the registry
//! it came from. Before-callbacks run over the entire batch first, which is
//! what makes a refusal drop the whole batch instead of leaving part of a
//! multi-selection edit applied and unrecorded. Follow-ups are applied by
//! `apply_recorded_observed`, never through the session, so a follow-up cannot
//! re-enter a callback.

// External crates
use pill_core::telemetry::telemetry_target;
use pill_engine::{Engine, Entity, World};

// Current crate
use crate::commands::PendingCommandBatch;
use crate::editor_state::{CommandObserver, EditorCommand, EditorSelection};
use crate::hooks::context::{HookCommandQueue, HookContext, HookNotices};
use crate::hooks::events::{
    AssetEdit, AssetEditKind, ComponentEdit, EntityEdit, FieldEditCause, FieldEditPhase,
    FieldEditView, HistoryEdit, HookVerdict, PlayEdit, SceneEdit,
};
use crate::hooks::registry::{EditorHookRegistry, HookCallback, HookEvent, LiveHook};
use crate::hooks::watch::{self, HookWatch};
use crate::notices::Notification;

/// Calls every live callback of one event with one payload.
///
/// This is the one place a plain callback is pulled out of its erased
/// registry entry, so the pattern and the payload stay next to each other.
/// Each callback gets its own context, which holds the drain's queue and
/// notices and names the callback that is running.
macro_rules! call_callbacks {
    ($session:ident, $engine:ident, $event:expr, $kind:ident, $payload:expr) => {{
        let hook_selection = copy_selection($engine.world());
        for hook in $session
            .live_hooks
            .iter()
            .filter(|hook| hook.event == $event)
        {
            let HookCallback::$kind(callback) = hook.callback else {
                continue;
            };
            let mut hook_context = HookContext::new(
                $engine.world_mut(),
                &hook_selection,
                &mut $session.queue,
                &mut $session.notices,
                $session.field_edit_cause,
                hook.callback_source.as_str(),
            );
            callback(&mut hook_context, $payload);
        }
    }};
}

// =============================================================================
// The session
// =============================================================================

/// One drain's callbacks, notices and follow-ups.
pub struct HookSession {
    /// Every live callback, copied out of the registry.
    live_hooks: Vec<LiveHook>,
    /// The notices the callbacks posted this drain.
    notices: Vec<Notification>,
    /// The commands the callbacks queued.
    queue: HookCommandQueue,
    /// What made the current batch happen.
    field_edit_cause: FieldEditCause,
    /// The interaction phase of the current batch.
    field_edit_phase: FieldEditPhase,
}

impl HookSession {
    /// Builds a session from the world's live registrations.
    pub(crate) fn new(world: &World) -> Self {
        let live_hooks = match world.get_resource::<EditorHookRegistry>() {
            Some(registry) => registry.live_hooks(),
            None => Vec::new(),
        };
        Self {
            live_hooks,
            notices: Vec::new(),
            queue: HookCommandQueue::default(),
            field_edit_cause: FieldEditCause::Authored,
            field_edit_phase: FieldEditPhase::Committed,
        }
    }

    /// Whether any live callback answers `event`.
    fn has_callback_for_event(&self, event: HookEvent) -> bool {
        self.live_hooks.iter().any(|hook| hook.event == event)
    }

    /// Runs the before-callbacks over one batch.
    ///
    /// Returns `false` when a callback refused the batch: nothing may apply, no
    /// history step may be recorded, and the refusal is already a notice and a
    /// log line.
    pub(crate) fn prepare_field_batch(
        &mut self,
        engine: &mut Engine,
        commands: &mut [EditorCommand],
        field_edit_cause: FieldEditCause,
        field_edit_phase: FieldEditPhase,
    ) -> bool {
        self.field_edit_cause = field_edit_cause;
        self.field_edit_phase = field_edit_phase;
        if !self.has_callback_for_event(HookEvent::FieldEditBefore) {
            return true;
        }
        for command in commands.iter_mut() {
            let Some(entity) = resolve_field_command_entity(command) else {
                continue;
            };
            let selection = copy_selection(engine.world());
            let is_primary = is_primary(&selection, entity);
            let Some(mut field_edit_view) = build_before_field_edit_view(
                engine.world(),
                command,
                field_edit_cause,
                field_edit_phase,
                is_primary,
            ) else {
                continue;
            };
            let mut replacement: Option<pill_engine::component_field::FieldValue> = None;
            for hook in self
                .live_hooks
                .iter()
                .filter(|hook| hook.event == HookEvent::FieldEditBefore)
            {
                let hook_selection = copy_selection(engine.world());
                let mut hook_context = HookContext::new(
                    engine.world_mut(),
                    &hook_selection,
                    &mut self.queue,
                    &mut self.notices,
                    field_edit_cause,
                    hook.callback_source.as_str(),
                );
                // SAFETY: the request constructors store a callback and its
                // applier as one pair, and the registry copies both together.
                let verdict = unsafe {
                    hook.callback
                        .call_field_edit(&mut hook_context, &field_edit_view)
                };
                match verdict {
                    Some(HookVerdict::Keep) | None => {}
                    Some(HookVerdict::Replace(value)) => {
                        // A replay must reproduce the recorded step, so a
                        // replacement is ignored there: the step already holds
                        // the result.
                        if field_edit_cause != FieldEditCause::HistoryRestored {
                            field_edit_view.current_value = value.clone();
                            replacement = Some(value);
                        }
                    }
                    Some(HookVerdict::Refuse(reason)) => {
                        // A callback may not veto the history it is watching;
                        // the remaining callbacks still see the edit.
                        if field_edit_cause == FieldEditCause::HistoryRestored {
                            continue;
                        }
                        self.notices.push(Notification::warning(format!(
                            "{} refused the edit: {reason}",
                            hook.callback_source
                        )));
                        pill_core::warn!(
                            target: telemetry_target::EDITOR,
                            source = hook.callback_source.as_str(),
                            event = HookEvent::FieldEditBefore.wire_name(),
                            entity = %entity,
                            field = field_edit_view.field_name,
                            reason = reason.as_str(),
                            "hook refused"
                        );
                        return false;
                    }
                }
            }
            if let Some(value) = replacement {
                write_replacement(command, value);
            }
        }
        true
    }

    /// Runs the after-callbacks for one command that applied successfully.
    pub(crate) fn after_field_command(
        &mut self,
        engine: &mut Engine,
        command: &EditorCommand,
        inverse_command: Option<&EditorCommand>,
    ) {
        if !self.has_callback_for_event(HookEvent::FieldEditAfter) {
            return;
        }
        let Some(entity) = resolve_field_command_entity(command) else {
            return;
        };
        let selection = copy_selection(engine.world());
        let is_primary = is_primary(&selection, entity);
        let Some(field_edit_view) = build_after_field_edit_view(
            engine.world(),
            command,
            inverse_command,
            self.field_edit_cause,
            self.field_edit_phase,
            is_primary,
        ) else {
            return;
        };
        for hook in self
            .live_hooks
            .iter()
            .filter(|hook| hook.event == HookEvent::FieldEditAfter)
        {
            // A context per callback, so a queued command is attributed to the
            // callback that queued it.
            let hook_selection = copy_selection(engine.world());
            let mut hook_context = HookContext::new(
                engine.world_mut(),
                &hook_selection,
                &mut self.queue,
                &mut self.notices,
                self.field_edit_cause,
                hook.callback_source.as_str(),
            );
            // SAFETY: the request constructors store a callback and its
            // applier as one pair, and the registry copies both together.
            unsafe {
                hook.callback
                    .call_field_edit(&mut hook_context, &field_edit_view);
            }
        }
    }

    /// Fires the event one applied command means, when it has one.
    fn fire_command_events(
        &mut self,
        engine: &mut Engine,
        command: &EditorCommand,
        inverse_command: Option<&EditorCommand>,
    ) {
        if self.live_hooks.is_empty() {
            return;
        }
        match command {
            EditorCommand::AddComponent { entity, component } => call_callbacks!(
                self,
                engine,
                HookEvent::ComponentEdit,
                ComponentEdit,
                &ComponentEdit {
                    entity: *entity,
                    component_type_name: component,
                    added: true,
                }
            ),
            EditorCommand::RemoveComponent { entity, component } => call_callbacks!(
                self,
                engine,
                HookEvent::ComponentEdit,
                ComponentEdit,
                &ComponentEdit {
                    entity: *entity,
                    component_type_name: component,
                    added: false,
                }
            ),
            EditorCommand::RestoreComponent {
                entity, component, ..
            } => call_callbacks!(
                self,
                engine,
                HookEvent::ComponentEdit,
                ComponentEdit,
                &ComponentEdit {
                    entity: *entity,
                    component_type_name: component,
                    added: true,
                }
            ),
            // A create command carries no handle; the inverse it produced
            // names the entity the world assigned.
            EditorCommand::CreateEntity { .. } => {
                if let Some(EditorCommand::DestroyEntity { entity }) = inverse_command {
                    call_callbacks!(
                        self,
                        engine,
                        HookEvent::EntityEdit,
                        EntityEdit,
                        &EntityEdit {
                            entity: *entity,
                            created: true,
                        }
                    );
                }
            }
            EditorCommand::DestroyEntity { entity } => call_callbacks!(
                self,
                engine,
                HookEvent::EntityEdit,
                EntityEdit,
                &EntityEdit {
                    entity: *entity,
                    created: false,
                }
            ),
            EditorCommand::CreateStandaloneAsset { .. } => {
                if let Some(EditorCommand::DeleteAssetFile { path }) = inverse_command {
                    self.fire_asset_edit(engine, AssetEditKind::Created, path);
                }
            }
            EditorCommand::DeleteAssetFile { path } => {
                self.fire_asset_edit(engine, AssetEditKind::Deleted, path);
            }
            EditorCommand::MoveAssetFile { to, .. } => {
                self.fire_asset_edit(engine, AssetEditKind::Moved, to);
            }
            EditorCommand::WriteAssetMeta { path } => {
                self.fire_asset_edit(engine, AssetEditKind::MetaWritten, path);
            }
            EditorCommand::SetAssetSettings { path, .. } => {
                self.fire_asset_edit(engine, AssetEditKind::SettingsWritten, path);
            }
            EditorCommand::ImportFiles { destination, .. } => {
                self.fire_asset_edit(engine, AssetEditKind::Imported, destination);
            }
            EditorCommand::SceneOpen { path } => call_callbacks!(
                self,
                engine,
                HookEvent::SceneEdit,
                SceneEdit,
                &SceneEdit {
                    loaded: true,
                    scene_path: Some(path),
                }
            ),
            EditorCommand::SceneNew => call_callbacks!(
                self,
                engine,
                HookEvent::SceneEdit,
                SceneEdit,
                &SceneEdit {
                    loaded: false,
                    scene_path: None,
                }
            ),
            // Fire the play event only when the run mode is the one the
            // command asked for: `Playing` after a start, `Editing` after a
            // stop. A refused start returns an error, so it never reaches this
            // observer.
            EditorCommand::EnterPlay if engine.run_mode() == pill_engine::RunMode::Playing => {
                call_callbacks!(
                    self,
                    engine,
                    HookEvent::PlayEdit,
                    PlayEdit,
                    &PlayEdit { playing: true }
                );
            }
            EditorCommand::ExitPlay if engine.run_mode() == pill_engine::RunMode::Editing => {
                call_callbacks!(
                    self,
                    engine,
                    HookEvent::PlayEdit,
                    PlayEdit,
                    &PlayEdit { playing: false }
                );
            }
            _ => {}
        }
    }

    /// Fires one asset edit at the callbacks that answer it.
    fn fire_asset_edit(&mut self, engine: &mut Engine, edit_kind: AssetEditKind, asset_path: &str) {
        call_callbacks!(
            self,
            engine,
            HookEvent::AssetEdit,
            AssetEdit,
            &AssetEdit {
                edit_kind,
                asset_path
            }
        );
    }

    /// Fires the history event for one replay batch.
    pub(crate) fn fire_history(
        &mut self,
        engine: &mut Engine,
        history_direction: &str,
        step_label: &str,
    ) {
        if !self.has_callback_for_event(HookEvent::HistoryEdit) {
            return;
        }
        call_callbacks!(
            self,
            engine,
            HookEvent::HistoryEdit,
            HistoryEdit,
            &HistoryEdit {
                history_direction,
                step_label
            }
        );
    }

    /// Compares the live selection and tool state with the last reported one
    /// and fires what changed.
    pub(crate) fn fire_watch_diffs(&mut self, engine: &mut Engine) {
        let (selection, active_tool) = {
            let world = engine.world();
            let live_selection = copy_selection(world);
            (
                watch::snapshot(&live_selection),
                watch::active_tool_name(world),
            )
        };
        HookWatch::ensure(engine.world_mut());
        let Some(changes) = engine
            .world_mut()
            .get_resource_mut::<HookWatch>()
            .map(|watch| watch.record_and_diff(selection, active_tool))
        else {
            return;
        };
        if self.live_hooks.is_empty() {
            return;
        }
        if let Some(edit) = changes.selection {
            call_callbacks!(
                self,
                engine,
                HookEvent::SelectionChanged,
                SelectionChanged,
                &edit
            );
        }
        if let Some(edit) = changes.tool {
            call_callbacks!(self, engine, HookEvent::ToolActivated, ToolActivated, &edit);
        }
        if let Some(edit) = changes.element_selection {
            call_callbacks!(
                self,
                engine,
                HookEvent::ElementSelectionChanged,
                ElementSelectionChanged,
                &edit
            );
        }
    }

    /// Turns the commands the callbacks queued into pending batches for the
    /// drain to apply.
    ///
    /// A callback that answers a change of selection, tool or element
    /// selection runs after the batches of its round, so its edits have no
    /// batch to join. They become one recorded step labelled `hook {source}`,
    /// where `source` is the crate that registered the callback that queued
    /// the first of them. The gizmo controls (a tool, a space, snapping) never
    /// record, so they become one unrecorded batch of their own, the same
    /// shape the viewport toolbar's rows queue.
    pub(crate) fn take_queued_batches(&mut self) -> Vec<PendingCommandBatch> {
        let mut batches = Vec::new();
        let controls = self.queue.take_controls();
        if !controls.is_empty() {
            batches.push(PendingCommandBatch {
                commands: controls,
                is_recorded: false,
                history_label: String::new(),
                coalesce_key: None,
                replay_direction: None,
                replay_label: None,
                replay_revision_step: None,
                replay_step_number: None,
                field_edit_phase: FieldEditPhase::Committed,
            });
        }
        let (commands, source) = self.queue.take_edits();
        if !commands.is_empty() {
            let label = match source {
                Some(source) => format!("hook {source}"),
                None => "hook".to_string(),
            };
            batches.push(PendingCommandBatch {
                commands,
                is_recorded: true,
                history_label: label,
                coalesce_key: None,
                replay_direction: None,
                replay_label: None,
                replay_revision_step: None,
                replay_step_number: None,
                field_edit_phase: FieldEditPhase::Committed,
            });
        }
        batches
    }

    /// Moves this drain's notices into the world's [`HookNotices`] queue,
    /// which the executable reads.
    pub(crate) fn publish_notices(&mut self, world: &mut World) {
        if self.notices.is_empty() {
            return;
        }
        HookNotices::ensure(world);
        if let Some(queue) = world.get_resource_mut::<HookNotices>() {
            for notice in self.notices.drain(..) {
                queue.push(notice);
            }
        }
    }
}

impl CommandObserver for HookSession {
    fn after_command(
        &mut self,
        engine: &mut Engine,
        _index: usize,
        command: &EditorCommand,
        inverse_command: Option<&EditorCommand>,
    ) {
        self.fire_command_events(engine, command, inverse_command);
        self.after_field_command(engine, command, inverse_command);
    }

    fn take_followup_commands(&mut self) -> Vec<EditorCommand> {
        self.queue.take_edits().0
    }
}

// =============================================================================
// Field command views
// =============================================================================

/// The entity one field command targets, or `None` for every other command.
fn resolve_field_command_entity(command: &EditorCommand) -> Option<Entity> {
    match command {
        EditorCommand::SetComponentField { entity, .. }
        | EditorCommand::SetArrayElement { entity, .. }
        | EditorCommand::SetFieldAsset { entity, .. }
        | EditorCommand::SetFieldEntity { entity, .. } => Some(*entity),
        _ => None,
    }
}

/// The shared selection, or a default one when the world has none.
fn copy_selection(world: &World) -> EditorSelection {
    world
        .get_resource::<EditorSelection>()
        .cloned()
        .unwrap_or_default()
}

/// Whether `entity` is the selection's primary.
fn is_primary(selection: &EditorSelection, entity: Entity) -> bool {
    selection.primary_entity() == Some(entity)
}

/// Builds the view a before-callback sees for one command, or `None` when the
/// command is not a value edit or its previous value cannot be read.
///
/// A value edit (`SetComponentField`, `SetArrayElement`) carries the proposed
/// value, so a callback can replace it. A reference edit (`SetFieldAsset`,
/// `SetFieldEntity`) is not offered to the before-callbacks: its command holds
/// a reference, not a value, and resolving it here would repeat the asset
/// loading the command's own applier does. Reference edits reach the
/// after-callbacks with the value the world holds.
fn build_before_field_edit_view<'a>(
    world: &World,
    command: &'a EditorCommand,
    field_edit_cause: FieldEditCause,
    field_edit_phase: FieldEditPhase,
    is_primary: bool,
) -> Option<FieldEditView<'a>> {
    match command {
        EditorCommand::SetComponentField {
            entity,
            component,
            field,
            value,
        } => Some(FieldEditView {
            entity: *entity,
            component_type_name: component,
            field_name: field,
            element_index: None,
            previous_value: world
                .read_component_field_in_full(*entity, component, field)
                .ok()?,
            current_value: value.clone(),
            field_edit_cause,
            field_edit_phase,
            is_primary,
        }),
        EditorCommand::SetArrayElement {
            entity,
            component,
            field,
            index,
            value,
        } => {
            let previous_value = crate::inspector::read_array_element(
                &world.read_component_field(*entity, component, field).ok()?,
                *index,
            )?;
            Some(FieldEditView {
                entity: *entity,
                component_type_name: component,
                field_name: field,
                element_index: Some(*index),
                previous_value,
                current_value: value.clone(),
                field_edit_cause,
                field_edit_phase,
                is_primary,
            })
        }
        _ => None,
    }
}

/// Builds the view an after-callback sees: the applied value and the value the
/// command's inverse restores.
fn build_after_field_edit_view<'a>(
    world: &World,
    command: &'a EditorCommand,
    inverse_command: Option<&EditorCommand>,
    field_edit_cause: FieldEditCause,
    field_edit_phase: FieldEditPhase,
    is_primary: bool,
) -> Option<FieldEditView<'a>> {
    match command {
        EditorCommand::SetComponentField {
            entity,
            component,
            field,
            value,
        } => Some(FieldEditView {
            entity: *entity,
            component_type_name: component,
            field_name: field,
            element_index: None,
            previous_value: read_previous_value_from_inverse(inverse_command)?,
            current_value: value.clone(),
            field_edit_cause,
            field_edit_phase,
            is_primary,
        }),
        EditorCommand::SetArrayElement {
            entity,
            component,
            field,
            index,
            value,
        } => Some(FieldEditView {
            entity: *entity,
            component_type_name: component,
            field_name: field,
            element_index: Some(*index),
            previous_value: read_previous_value_from_inverse(inverse_command)?,
            current_value: value.clone(),
            field_edit_cause,
            field_edit_phase,
            is_primary,
        }),
        // A reference edit's applied value is what the world now holds.
        EditorCommand::SetFieldAsset {
            entity,
            component,
            field,
            ..
        }
        | EditorCommand::SetFieldEntity {
            entity,
            component,
            field,
            ..
        } => Some(FieldEditView {
            entity: *entity,
            component_type_name: component,
            field_name: field,
            element_index: None,
            previous_value: read_previous_value_from_inverse(inverse_command)?,
            current_value: world
                .read_component_field_in_full(*entity, component, field)
                .ok()?,
            field_edit_cause,
            field_edit_phase,
            is_primary,
        }),
        _ => None,
    }
}

/// The value one command's inverse puts back.
fn read_previous_value_from_inverse(
    inverse_command: Option<&EditorCommand>,
) -> Option<pill_engine::component_field::FieldValue> {
    match inverse_command? {
        EditorCommand::SetComponentField { value, .. }
        | EditorCommand::SetArrayElement { value, .. } => Some(value.clone()),
        _ => None,
    }
}

/// Writes a before-callback's replacement into its command.
fn write_replacement(
    command: &mut EditorCommand,
    replacement: pill_engine::component_field::FieldValue,
) {
    match command {
        EditorCommand::SetComponentField { value: current, .. }
        | EditorCommand::SetArrayElement { value: current, .. } => *current = replacement,
        _ => {}
    }
}
