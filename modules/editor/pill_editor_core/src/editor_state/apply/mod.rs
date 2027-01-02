//! Applies a command batch, with one module per command family.
//!
//! # Responsibilities
//!
//! - Apply a batch at the frame boundary and collect one message per failure
//!   ([`EditorCommand::apply`], [`EditorCommand::apply_recorded`]).
//! - Route each command to the module that owns its family
//!   ([`EditorCommand::family`]).
//!
//! # Design
//!
//! `apply_one` only dispatches. The arms live in the `world`, `asset`,
//! `selection`, `engine` and `document` modules. Each of those has one `match`
//! over its own family and answers `unreachable!` for any other command, so a
//! family module never calls another one.

// External crates
use pill_engine::Engine;

// Current crate
use super::*;

mod asset;
mod document;
mod engine;
mod selection;
mod world;

impl EditorCommand {
    /// Applies a batch at the frame boundary.
    ///
    /// Returns one `(index, message)` pair for each failed command, in batch
    /// order. The drain logs each failure for the Console panel. A failure
    /// never stops the rest of the batch.
    ///
    /// Engine state is all-or-nothing per command, and the commands that change
    /// structure check their input before they commit. The asset-file commands
    /// are the exception: when a rollback cannot finish, the message lists the
    /// files it left on disk.
    pub fn apply(engine: &mut Engine, commands: &[EditorCommand]) -> Vec<(usize, String)> {
        Self::apply_recorded(engine, commands).failures
    }

    /// Applies a batch and records the inverse of every edit it performed.
    ///
    /// This is the single application path; [`Self::apply`] only discards the
    /// recording. A batch becomes one history step only when every command is
    /// an undoable edit that succeeded and produced an inverse.
    /// [`RecordedApplyOutcome::fully_invertible`] reports whether that held.
    ///
    /// The batch runs on its own copy of the command list, because a restore
    /// gives its entity a new handle mid-batch. The commands after it and the
    /// inverses already collected are moved to that handle, the same way the
    /// history entries are. Without that, undoing a delete would restore the
    /// entity under a new handle while the selection restore still named the
    /// destroyed one, and the selection would come back pointing at nothing.
    ///
    /// The caller owns the history, so nothing here can connect the batch to an
    /// undo step. A scene change is therefore settled as one no undo reverses.
    pub fn apply_recorded(engine: &mut Engine, commands: &[EditorCommand]) -> RecordedApplyOutcome {
        let revision_before = crate::scene_workflow::read_current_revision(engine.world());
        let recorded = Self::apply_recorded_observed(engine, commands, &mut NoopObserver);
        if recorded.scene_changed {
            if let Some(scene_revisions) =
                crate::scene_workflow::scene_revisions_mut(engine.world_mut())
            {
                scene_revisions.settle_unrecorded_change(revision_before);
            }
        }
        recorded
    }

    /// [`Self::apply_recorded`], reporting each applied command to `observer`.
    ///
    /// The drain passes the editor API's hook session, whose after-callbacks
    /// may queue follow-up commands. A follow-up runs right after the command
    /// that queued it, inside the same history step, and never reaches the
    /// observer again, so a callback cannot re-enter itself.
    ///
    /// Every command that changes the scene gives it a new revision. When
    /// [`RecordedApplyOutcome::scene_changed`] is set, the caller must settle
    /// that revision: as an undo step, as a replay, or as a change no undo
    /// reverses.
    pub(crate) fn apply_recorded_observed(
        engine: &mut Engine,
        commands: &[EditorCommand],
        observer: &mut dyn CommandObserver,
    ) -> RecordedApplyOutcome {
        let mut recorded = RecordedApplyOutcome {
            fully_invertible: true,
            ..RecordedApplyOutcome::default()
        };
        let mut working_commands = commands.to_vec();
        // Step 1: Apply each command in order and record what undoes it. A
        // restore gives its entity a new handle, so the commands after it and
        // the inverses already collected are moved to that handle.
        for index in 0..working_commands.len() {
            if !working_commands[index].recordable() {
                recorded.fully_invertible = false;
            }
            match Self::apply_one(engine, &working_commands[index]) {
                Ok(command_outcome) => {
                    Self::record_scene_change(
                        engine,
                        &working_commands[index],
                        &command_outcome,
                        &mut recorded,
                    );
                    let CommandOutcome {
                        inverse,
                        entity_remap: remap,
                        is_unchanged: _,
                    } = command_outcome;
                    if let Some(inverse) = &inverse {
                        recorded.inverses.push(inverse.clone());
                    } else {
                        recorded.fully_invertible = false;
                    }
                    if let Some((previous, assigned)) = remap {
                        for later_command in &mut working_commands[index + 1..] {
                            later_command.remap_entity(previous, assigned);
                        }
                        for recorded_inverse in &mut recorded.inverses {
                            recorded_inverse.remap_entity(previous, assigned);
                        }
                        recorded.entity_remaps.push((previous, assigned));
                    }
                    // Step 1a: report the command, then run the follow-ups its
                    // callback queued. They run inside this batch, so one undo
                    // reverts them with the command that caused them.
                    observer.after_command(
                        engine,
                        index,
                        &working_commands[index],
                        inverse.as_ref(),
                    );
                    for followup in observer.take_followup_commands() {
                        Self::apply_followup(engine, &followup, index, &mut recorded);
                    }
                }
                Err(message) => {
                    recorded.failures.push((index, message));
                    recorded.fully_invertible = false;
                }
            }
        }
        // Step 2: Undo runs the batch backwards, so hand the inverses back
        // reversed.
        recorded.inverses.reverse();
        recorded
    }

    /// Applies one command a callback queued and records its inverse in the
    /// same batch.
    ///
    /// A follow-up that re-creates an entity cannot be part of one step,
    /// because its new handle would have to move the command that queued it.
    /// In that case the batch reports itself as not fully invertible rather
    /// than keep a partial step.
    fn apply_followup(
        engine: &mut Engine,
        command: &EditorCommand,
        command_index: usize,
        recorded: &mut RecordedApplyOutcome,
    ) {
        if !command.recordable() {
            recorded.fully_invertible = false;
        }
        match Self::apply_one(engine, command) {
            Ok(outcome) => {
                Self::record_scene_change(engine, command, &outcome, recorded);
                match outcome.inverse {
                    Some(inverse) => recorded.inverses.push(inverse),
                    None => recorded.fully_invertible = false,
                }
                if outcome.entity_remap.is_some() {
                    recorded.fully_invertible = false;
                }
            }
            Err(message) => {
                recorded
                    .failures
                    .push((command_index, format!("follow-up {command:?}: {message}")));
                recorded.fully_invertible = false;
            }
        }
    }

    /// Gives the scene a new revision when an applied command changed it.
    fn record_scene_change(
        engine: &mut Engine,
        command: &EditorCommand,
        command_outcome: &CommandOutcome,
        recorded: &mut RecordedApplyOutcome,
    ) {
        if !command.edits_scene() || command_outcome.is_unchanged {
            return;
        }
        recorded.scene_changed = true;
        if let Some(scene_revisions) =
            crate::scene_workflow::scene_revisions_mut(engine.world_mut())
        {
            scene_revisions.record_edit();
        }
    }

    /// Captures a live entity's component values as seeds for a later restore.
    ///
    /// Only components with a field layout can be rebuilt; a component without
    /// one is skipped. Restoring an entity that carried one therefore brings
    /// back every component the editor can read and describe.
    ///
    /// # Errors
    ///
    /// Returns a message naming the entity when it no longer exists.
    fn capture_seeds(engine: &Engine, entity: Entity) -> Result<Vec<ComponentSeed>, String> {
        let entity_detail = EditorSnapshot::capture_detail(engine, entity)
            .ok_or_else(|| format!("entity {entity} is not alive"))?;
        let mut seeds = Vec::new();
        for view in entity_detail.components {
            if !view.editable {
                continue;
            }
            let fields = Self::capture_component_fields(engine, entity, &view.type_name)?;
            seeds.push(ComponentSeed {
                type_name: view.type_name,
                fields,
            });
        }
        Ok(seeds)
    }

    /// Captures every field value of one component, with lists in full, so a
    /// restore can write them back.
    ///
    /// A list whose elements the engine cannot read is left out with a
    /// warning. Writing its bare count back would fail the whole restore.
    ///
    /// # Errors
    ///
    /// Returns a message naming the component when its fields cannot be read.
    fn capture_component_fields(
        engine: &Engine,
        entity: Entity,
        component: &str,
    ) -> Result<Vec<(String, FieldValue)>, String> {
        let world = engine.world();
        let field_values = world
            .read_component_fields_in_full(entity, component)
            .map_err(|error| format!("`{component}` cannot be captured: {error}"))?;
        let layout = world
            .resolve_entity_component_id(entity, component)
            .and_then(|component_id| world.component_field_layout(component_id))
            .unwrap_or_default();
        let mut captured_fields = Vec::with_capacity(layout.len());
        for (descriptor, field_value) in layout.iter().zip(field_values) {
            if matches!(field_value, FieldValue::List { .. }) {
                pill_core::warn!(
                    target: telemetry_target::EDITOR,
                    component = component,
                    field = descriptor.name,
                    "undo will bring this list back empty: its elements cannot be read"
                );
                continue;
            }
            captured_fields.push((descriptor.name.to_string(), field_value));
        }
        Ok(captured_fields)
    }

    /// Applies one command and returns the outcome the recording layer keeps.
    ///
    /// The outcome holds the inverse that undoes the command, if there is one,
    /// and the `(previous, assigned)` handle pair when the command re-created
    /// an entity. Each family's arms live in the module that owns it.
    ///
    /// # Errors
    ///
    /// Returns the command's own failure message. For an asset-file command
    /// whose rollback could not finish, the message also names the paths still
    /// on disk.
    fn apply_one(engine: &mut Engine, command: &EditorCommand) -> Result<CommandOutcome, String> {
        match command.family() {
            CommandFamily::World => world::apply(engine, command),
            CommandFamily::Asset => asset::apply(engine, command),
            CommandFamily::Selection => selection::apply(engine, command),
            CommandFamily::Engine => engine::apply(engine, command),
            CommandFamily::Document => document::apply(engine, command),
        }
    }
}
