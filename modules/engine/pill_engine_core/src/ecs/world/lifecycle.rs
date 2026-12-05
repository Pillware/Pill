//! The passes that tell a script component it started existing, and that tell a
//! script it started running.
//!
//! # Responsibilities
//!
//! - Holds the queue of script components that have started existing but have
//!   not been told yet, with the cause each lifecycle method receives.
//! - Runs the `on_create` pass and then the `on_start` pass, each ordered by its
//!   own `#[order(n)]`, then by type name, then by entity.
//! - Records an attachment at the two places a component can start existing:
//!   the entity insert and the component-add migration.
//!
//! # Design
//!
//! The queue holds handles, never pointers or borrows: an entity, the
//! registered type's name, and the cause. An entry is checked again when it is
//! called - the entity must still exist and must still carry the type - so a
//! script removed before its first start is skipped instead of being brought
//! back. A type name is looked up in the registration table at call time, which
//! is what lets the name outlive a reload: the retired image's lifecycle method
//! bodies are gone, and the arriving image's registration replaces them.
//!
//! Both passes run at one point in the frame, before `on_update`, and the
//! frame's flush follows them. A command a lifecycle method queues therefore
//! waits in the queue that flush drains. The one exception is a lifecycle
//! method that runs inside a removal: the frame's own flush drives that
//! removal, so the command waits for the next flush point.
//!
//! A play session fills the queue itself: every script the edit world holds is
//! told it started existing when Play is pressed, which is what makes the first
//! frames of a session look like a scene load.

// Standard library

// External crates

// Current crate
use super::scripting::{
    ScriptCreateAdapter, ScriptDestroyAdapter, ScriptStartAdapter, ScriptStopAdapter,
};
use super::*;
use crate::engine::RunMode;
use crate::scripting::{
    CreateCause, CreateInfo, DestroyCause, DestroyInfo, StartCause, StartInfo, StopCause, StopInfo,
};

// =============================================================================
// Pending Script Event
// =============================================================================

/// One script component waiting for its `on_create` pass, and for its
/// `on_start` pass when the entry carries a start cause.
pub(super) struct PendingScriptEvent {
    /// The entity carrying the component.
    pub(super) entity: Entity,
    /// The registered type's key, as `register_script_component` recorded it.
    pub(super) script_type_name: String,
    /// Why the component started existing.
    pub(super) create_cause: CreateCause,
    /// The entity the copy was made from, when a duplicate named one.
    pub(super) duplicated_from: Option<Entity>,
    /// Why the script starts running, or `None` when this entry only reports
    /// that a component started existing. A restored edit world has not
    /// started running, and a play session queues its own entries that say so.
    pub(super) start_cause: Option<StartCause>,
}

// =============================================================================
// Recording
// =============================================================================

impl World {
    /// Records that `component_id` just started existing on `entity`.
    ///
    /// Does nothing for a component that is not a registered script, which is
    /// every component type that does not carry a `#[script]` declaration. The
    /// event is dropped later if the entity loses the component before the
    /// passes run.
    pub(super) fn record_script_attachment(&mut self, entity: Entity, component_id: ComponentId) {
        let Some(script_type_name) = self
            .script_registrations
            .iter()
            .find(|(_, registration)| registration.component_id == component_id)
            .map(|(type_name, _)| type_name.clone())
        else {
            return;
        };
        self.pending_script_events.push(PendingScriptEvent {
            entity,
            script_type_name,
            create_cause: self.change_origin.create_cause(),
            duplicated_from: self.change_origin.duplicated_from(),
            start_cause: Some(StartCause::SpawnedDuringPlay),
        });
    }

    /// Queues every script the world holds, as Play does.
    pub(crate) fn queue_scripts_for_play_start(&mut self) {
        self.queue_every_script(CreateCause::PlayStarted, Some(StartCause::PlayEntered));
    }

    /// Queues every script the restored edit world holds, as Stop does.
    ///
    /// Nothing starts running here: the edit world is back in the editor and
    /// no script has begun a session.
    pub(crate) fn queue_scripts_for_play_stop_restore(&mut self) {
        self.queue_every_script(CreateCause::PlayStopRestored, None);
    }

    /// Queues every script the world holds, with the causes a session boundary
    /// reports.
    ///
    /// The queue is emptied first. An event still waiting from the other side
    /// of the boundary is covered by the entries this call adds, and running
    /// both would tell a script it was created twice.
    fn queue_every_script(&mut self, create_cause: CreateCause, start_cause: Option<StartCause>) {
        self.pending_script_events.clear();
        for (type_name, registration) in &self.script_registrations {
            let Some(script_bit) = self.component_registry.get_bit(&registration.component_id)
            else {
                continue;
            };
            for archetype in self.storage.archetypes.values() {
                if !archetype.has_component_bit(script_bit) {
                    continue;
                }
                for &entity in &archetype.entities {
                    self.pending_script_events.push(PendingScriptEvent {
                        entity,
                        script_type_name: type_name.clone(),
                        create_cause,
                        duplicated_from: None,
                        start_cause,
                    });
                }
            }
        }
    }
}

// =============================================================================
// The Passes
// =============================================================================

impl World {
    /// Runs the `on_create` pass, then the `on_start` pass, for every script
    /// that started existing since the last frame.
    ///
    /// Both passes run only where scripts run. While the editor edits, a script
    /// takes part only when its declaration opted in to edit mode, and no
    /// script starts running, because `on_start` belongs to a play session.
    pub(crate) fn run_script_lifecycle_passes(
        &mut self,
        commands: &mut CommandQueue,
        run_mode: RunMode,
    ) {
        if self.pending_script_events.is_empty() {
            return;
        }
        let pending_script_events = std::mem::take(&mut self.pending_script_events);
        self.run_create_pass(&pending_script_events, commands, run_mode);
        if run_mode == RunMode::Playing {
            self.run_start_pass(&pending_script_events, commands);
        }
    }

    /// Calls `on_create` on each pending entry, lowest order first.
    fn run_create_pass(
        &mut self,
        pending_script_events: &[PendingScriptEvent],
        commands: &mut CommandQueue,
        run_mode: RunMode,
    ) {
        let mut create_events_in_order: Vec<(i32, &PendingScriptEvent)> = Vec::new();
        for event in pending_script_events {
            let Some(registration) = self.script_registrations.get(&event.script_type_name) else {
                continue;
            };
            if registration.on_create.is_none() {
                continue;
            }
            if run_mode == RunMode::Editing && !registration.run_in_edit_mode {
                continue;
            }
            create_events_in_order.push((registration.on_create_order, event));
        }
        sort_pending_events(&mut create_events_in_order);
        for (_, event) in create_events_in_order {
            let create_info = CreateInfo {
                cause: event.create_cause,
                mode: run_mode,
                duplicated_from: event.duplicated_from,
            };
            self.call_on_create(commands, event, &create_info);
        }
    }

    /// Calls `on_start` on each pending entry, lowest order first.
    fn run_start_pass(
        &mut self,
        pending_script_events: &[PendingScriptEvent],
        commands: &mut CommandQueue,
    ) {
        let mut start_events_in_order: Vec<(i32, &PendingScriptEvent)> = Vec::new();
        for event in pending_script_events {
            let Some(registration) = self.script_registrations.get(&event.script_type_name) else {
                continue;
            };
            if registration.on_start.is_none() || event.start_cause.is_none() {
                continue;
            }
            start_events_in_order.push((registration.on_start_order, event));
        }
        sort_pending_events(&mut start_events_in_order);
        for (_, event) in start_events_in_order {
            let Some(start_cause) = event.start_cause else {
                continue;
            };
            let start_info = StartInfo { cause: start_cause };
            self.call_on_start(commands, event, &start_info);
        }
    }

    /// Calls one entry's `on_create`, if the entity still carries the type.
    fn call_on_create(
        &mut self,
        commands: &mut CommandQueue,
        event: &PendingScriptEvent,
        create_info: &CreateInfo,
    ) {
        // The two pointers are taken before the row borrow below. The adapter
        // receives the world and the queue as raw pointers because the row
        // borrow already covers the storage. Both stay valid for this whole
        // call, and the adapter is a plain `fn` with no closure environment, so
        // it cannot keep them.
        let world_pointer = self as *mut World;
        let commands_pointer = commands as *mut CommandQueue;
        let Some((adapter, component_id)) = self.create_adapter_of(&event.script_type_name) else {
            return;
        };
        let Some((component_columns, row_index)) = self.script_row(event.entity, component_id)
        else {
            return;
        };
        adapter(
            component_columns,
            row_index,
            event.entity,
            world_pointer,
            commands_pointer,
            create_info,
        );
    }

    /// Calls one entry's `on_start`, if the entity still carries the type.
    fn call_on_start(
        &mut self,
        commands: &mut CommandQueue,
        event: &PendingScriptEvent,
        start_info: &StartInfo,
    ) {
        // As in `call_on_create`, the pointers are taken before the row borrow.
        // Both stay valid for this whole call.
        let world_pointer = self as *mut World;
        let commands_pointer = commands as *mut CommandQueue;
        let Some((adapter, component_id)) = self.start_adapter_of(&event.script_type_name) else {
            return;
        };
        let Some((component_columns, row_index)) = self.script_row(event.entity, component_id)
        else {
            return;
        };
        adapter(
            component_columns,
            row_index,
            event.entity,
            world_pointer,
            commands_pointer,
            start_info,
        );
    }

    /// The `on_create` adapter and component id of a registered script type.
    fn create_adapter_of(
        &self,
        script_type_name: &str,
    ) -> Option<(ScriptCreateAdapter, ComponentId)> {
        let registration = self.script_registrations.get(script_type_name)?;
        Some((registration.on_create?, registration.component_id))
    }

    /// The `on_start` adapter and component id of a registered script type.
    fn start_adapter_of(
        &self,
        script_type_name: &str,
    ) -> Option<(ScriptStartAdapter, ComponentId)> {
        let registration = self.script_registrations.get(script_type_name)?;
        Some((registration.on_start?, registration.component_id))
    }

    /// The row of `entity` inside the archetype that carries `component_id`.
    ///
    /// Returns `None` for an entity that no longer exists, and for one that no
    /// longer carries the component. A script removed before its first start
    /// therefore never hears about the start it missed.
    fn script_row(
        &mut self,
        entity: Entity,
        component_id: ComponentId,
    ) -> Option<(&mut ComponentColumns, usize)> {
        let script_bit = self.component_registry.get_bit(&component_id)?;
        let entity_location = *self.storage.entity_locations.get(&entity)?;
        let archetype = self
            .storage
            .archetypes
            .get_mut(&entity_location.archetype_id)?;
        if !archetype.has_component_bit(script_bit) {
            return None;
        }
        Some((
            &mut archetype.component_storages,
            entity_location.index_in_archetype,
        ))
    }
}

// =============================================================================
// Removal Passes
// =============================================================================

impl World {
    /// Runs `on_stop` and then `on_destroy` for the scripts an entity is about
    /// to lose, before the removal happens.
    ///
    /// `only` names the one component a removal takes, or `None` when the whole
    /// entity is going. `on_stop` fires only inside a play session, because a
    /// script that never started running has nothing to stop. `on_destroy`
    /// always fires.
    ///
    /// The component is still there for both calls, so a lifecycle method can
    /// read its own fields and the entity's other components up to the last
    /// moment.
    pub(crate) fn run_script_removal_passes(
        &mut self,
        entity: Entity,
        only: Option<ComponentId>,
        commands: &mut CommandQueue,
    ) {
        let script_types = self.script_types_on(entity, only);
        if script_types.is_empty() {
            return;
        }
        if self.held_entity_storage.is_some() {
            let mut stop_calls_in_order: Vec<(i32, &String)> = script_types
                .iter()
                .filter_map(|(type_name, _)| {
                    let registration = self.script_registrations.get(type_name)?;
                    registration
                        .on_stop
                        .map(|_| (registration.on_stop_order, type_name))
                })
                .collect();
            stop_calls_in_order
                .sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(right.1)));
            let stop_info = StopInfo {
                cause: StopCause::Removed,
            };
            for (_, type_name) in stop_calls_in_order {
                self.call_on_stop(commands, entity, type_name, &stop_info);
            }
        }

        let mut destroy_calls_in_order: Vec<(i32, &String)> = script_types
            .iter()
            .filter_map(|(type_name, _)| {
                let registration = self.script_registrations.get(type_name)?;
                registration
                    .on_destroy
                    .map(|_| (registration.on_destroy_order, type_name))
            })
            .collect();
        destroy_calls_in_order
            .sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(right.1)));
        let destroy_info = DestroyInfo {
            cause: self.change_origin.destroy_cause(),
        };
        for (_, type_name) in destroy_calls_in_order {
            self.call_on_destroy(commands, entity, type_name, &destroy_info);
        }
    }

    /// Runs `on_stop(PlayExited)` and then `on_destroy(PlayStopRestored)` for
    /// every script in the play world, before the edit world comes back.
    ///
    /// The running rows are about to be discarded by the restore, which is the
    /// one destruction no command describes, so the session reports it here.
    pub(crate) fn run_play_stop_script_passes(&mut self, commands: &mut CommandQueue) {
        let mut script_instances: Vec<(String, Entity)> = Vec::new();
        for (type_name, registration) in &self.script_registrations {
            if registration.on_stop.is_none() && registration.on_destroy.is_none() {
                continue;
            }
            let Some(script_bit) = self.component_registry.get_bit(&registration.component_id)
            else {
                continue;
            };
            for archetype in self.storage.archetypes.values() {
                if !archetype.has_component_bit(script_bit) {
                    continue;
                }
                for &entity in &archetype.entities {
                    script_instances.push((type_name.clone(), entity));
                }
            }
        }
        if script_instances.is_empty() {
            return;
        }

        let mut stop_calls_in_order: Vec<(i32, &String, Entity)> = script_instances
            .iter()
            .filter_map(|(type_name, entity)| {
                let registration = self.script_registrations.get(type_name)?;
                registration
                    .on_stop
                    .map(|_| (registration.on_stop_order, type_name, *entity))
            })
            .collect();
        sort_lifecycle_method_calls(&mut stop_calls_in_order);
        let stop_info = StopInfo {
            cause: StopCause::PlayExited,
        };
        for (_, type_name, entity) in stop_calls_in_order {
            self.call_on_stop(commands, entity, type_name, &stop_info);
        }

        let mut destroy_calls_in_order: Vec<(i32, &String, Entity)> = script_instances
            .iter()
            .filter_map(|(type_name, entity)| {
                let registration = self.script_registrations.get(type_name)?;
                registration
                    .on_destroy
                    .map(|_| (registration.on_destroy_order, type_name, *entity))
            })
            .collect();
        sort_lifecycle_method_calls(&mut destroy_calls_in_order);
        let destroy_info = DestroyInfo {
            cause: DestroyCause::PlayStopRestored,
        };
        for (_, type_name, entity) in destroy_calls_in_order {
            self.call_on_destroy(commands, entity, type_name, &destroy_info);
        }
    }

    /// The registered scripts `entity` carries, optionally only the one with
    /// `only`'s id.
    fn script_types_on(
        &self,
        entity: Entity,
        only: Option<ComponentId>,
    ) -> Vec<(String, ComponentId)> {
        let Some(entity_location) = self.storage.entity_locations.get(&entity).copied() else {
            return Vec::new();
        };
        let Some(archetype) = self.storage.archetypes.get(&entity_location.archetype_id) else {
            return Vec::new();
        };
        let mut script_types: Vec<(String, ComponentId)> = Vec::new();
        for (type_name, registration) in &self.script_registrations {
            if only.is_some_and(|component_id| component_id != registration.component_id) {
                continue;
            }
            if registration.on_stop.is_none() && registration.on_destroy.is_none() {
                continue;
            }
            if !archetype
                .component_types
                .contains(&registration.component_id)
            {
                continue;
            }
            script_types.push((type_name.clone(), registration.component_id));
        }
        script_types
    }

    /// Calls one entity's `on_stop` for the named script type.
    fn call_on_stop(
        &mut self,
        commands: &mut CommandQueue,
        entity: Entity,
        script_type_name: &str,
        stop_info: &StopInfo,
    ) {
        // Taken before the row borrow, for the same reason as in
        // `call_on_create`. The row borrow already covers the storage.
        let world_pointer = self as *mut World;
        let commands_pointer = commands as *mut CommandQueue;
        let Some((adapter, component_id)) = self.stop_adapter_of(script_type_name) else {
            return;
        };
        let Some((component_columns, row_index)) = self.script_row(entity, component_id) else {
            return;
        };
        adapter(
            component_columns,
            row_index,
            entity,
            world_pointer,
            commands_pointer,
            stop_info,
        );
    }

    /// Calls one entity's `on_destroy` for the named script type.
    fn call_on_destroy(
        &mut self,
        commands: &mut CommandQueue,
        entity: Entity,
        script_type_name: &str,
        destroy_info: &DestroyInfo,
    ) {
        // Taken before the row borrow, as in `call_on_stop`.
        let world_pointer = self as *mut World;
        let commands_pointer = commands as *mut CommandQueue;
        let Some((adapter, component_id)) = self.destroy_adapter_of(script_type_name) else {
            return;
        };
        let Some((component_columns, row_index)) = self.script_row(entity, component_id) else {
            return;
        };
        adapter(
            component_columns,
            row_index,
            entity,
            world_pointer,
            commands_pointer,
            destroy_info,
        );
    }

    /// The `on_stop` adapter and component id of a registered script type.
    fn stop_adapter_of(&self, script_type_name: &str) -> Option<(ScriptStopAdapter, ComponentId)> {
        let registration = self.script_registrations.get(script_type_name)?;
        Some((registration.on_stop?, registration.component_id))
    }

    /// The `on_destroy` adapter and component id of a registered script type.
    fn destroy_adapter_of(
        &self,
        script_type_name: &str,
    ) -> Option<(ScriptDestroyAdapter, ComponentId)> {
        let registration = self.script_registrations.get(script_type_name)?;
        Some((registration.on_destroy?, registration.component_id))
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Sorts pending events by lifecycle method order, then type name, then entity.
///
/// Type name before entity keeps one type's entities together, the same
/// grouping the play-start scan creates. The entity keys make the result
/// independent of the order the events were queued in.
fn sort_pending_events(events_by_order: &mut [(i32, &PendingScriptEvent)]) {
    events_by_order.sort_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then_with(|| left.1.script_type_name.cmp(&right.1.script_type_name))
            .then_with(|| left.1.entity.id.cmp(&right.1.entity.id))
            .then_with(|| left.1.entity.generation.cmp(&right.1.entity.generation))
    });
}

/// Sorts `(order, type name, entity)` triples the same way the pending events
/// are sorted, so every pass in a frame runs in one predictable sequence.
fn sort_lifecycle_method_calls(calls_by_order: &mut [(i32, &String, Entity)]) {
    calls_by_order.sort_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then_with(|| left.1.cmp(right.1))
            .then_with(|| left.2.id.cmp(&right.2.id))
            .then_with(|| left.2.generation.cmp(&right.2.generation))
    });
}
