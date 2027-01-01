//! What a callback reads and queues while it runs.
//!
//! # Responsibilities
//!
//! - Give a callback the world, the shared selection and the cause of the edit
//!   it answers ([`HookContext`]).
//! - Hold the commands a callback queues, so they join the batch that is being
//!   applied.
//! - Wrap the editor's own recorded actions as builders, so a callback changes
//!   the editor the way the UI does instead of assembling commands.
//! - Collect the notices callbacks post ([`HookNotices`]) for the executable to
//!   fold into the editor's toast list.
//!
//! # Design
//!
//! The context is borrowed for one call and names no type from the registering
//! module, so nothing it holds can dangle when that module unloads. A command
//! queued under [`FieldEditCause::HistoryRestored`] is dropped: the replayed
//! step already holds its result, and applying it again would double the edit.
//! Notices are still collected under a replay, because they are feedback about
//! what the callback saw.
//!
//! The builders queue the same commands the editor's own rows queue, so the
//! editor records and undoes a callback's edit exactly as it does a click's. An
//! edit joins the step being applied; a control (a tool, a space, snapping)
//! never joins it, because undo does not revert a control.

// External crates
use pill_core::telemetry::telemetry_target;
use pill_engine::{Entity, Resource, World};

// Current crate
use crate::editor_state::{EditorCommand, EditorSelection};
use crate::gizmo::{GizmoMode, GizmoSpace};
use crate::hooks::events::FieldEditCause;
use crate::notices::{NoticeLevel, Notification};

// =============================================================================
// Notices
// =============================================================================

/// The notices this frame's callbacks posted, waiting for the executable.
///
/// The executable republishes [`EditorNotices`](crate::notices::EditorNotices)
/// from its own copy, so a notice written there directly would be erased; it
/// drains this queue and pushes each entry through the same toast path its own
/// notices take. The browser writes the editor's resource directly.
#[derive(Debug, Default)]
pub struct HookNotices {
    /// The notices, oldest first.
    notices: Vec<Notification>,
}

impl HookNotices {
    /// Queues one notice.
    pub fn push(&mut self, notification: Notification) {
        self.notices.push(notification);
    }

    /// Takes every queued notice and leaves the queue empty.
    pub fn drain(&mut self) -> Vec<Notification> {
        std::mem::take(&mut self.notices)
    }

    /// Registers the resource, inserting a default only when the world has
    /// none.
    pub fn ensure(world: &mut World) {
        crate::commands::ensure_resource::<Self>(world);
    }
}

impl Resource for HookNotices {
    /// Infrastructure, not game state: Play leaves this value alone and Stop
    /// does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    fn shared_name() -> Option<&'static str> {
        Some("pill_editor_core::HookNotices")
    }
}

// =============================================================================
// The queue
// =============================================================================

/// The commands the callbacks of one drain queued.
///
/// The edits go into the batch that is being applied, so one undo step holds
/// them with the command that caused them. The controls (a tool, a space,
/// snapping) are not edits: they run as an unrecorded batch of their own, which
/// is what the viewport toolbar's rows queue.
#[derive(Debug, Default)]
pub(crate) struct HookCommandQueue {
    /// The edits, in the order their callbacks queued them.
    edits: Vec<EditorCommand>,
    /// The controls, in the order their callbacks queued them.
    controls: Vec<EditorCommand>,
    /// The source of the first callback that queued an edit. A callback that
    /// answers a difference has no batch to join, so its edits become one
    /// recorded step labelled `hook {source}`.
    source: Option<String>,
    /// Whether a replay's dropped command has already been reported.
    drop_reported: bool,
}

impl HookCommandQueue {
    /// Queues one edit for the batch that is applying.
    fn push_edit(&mut self, command: EditorCommand, source: &str) {
        self.source.get_or_insert_with(|| source.to_string());
        self.edits.push(command);
    }

    /// Queues one control, which never joins an undo step.
    fn push_control(&mut self, command: EditorCommand) {
        self.controls.push(command);
    }

    /// Reports the first command a replay dropped.
    ///
    /// A replay fires every callback of the edit, so a line per dropped command
    /// would bury the log; one line per drain says what happened.
    fn report_dropped_command(&mut self, source: &str) {
        if self.drop_reported {
            return;
        }
        self.drop_reported = true;
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            source,
            "hook command dropped"
        );
    }

    /// Takes the queued edits and the callback that queued the first one.
    pub(crate) fn take_edits(&mut self) -> (Vec<EditorCommand>, Option<String>) {
        let commands = std::mem::take(&mut self.edits);
        let source = self.source.take();
        (commands, source)
    }

    /// Takes the queued controls.
    pub(crate) fn take_controls(&mut self) -> Vec<EditorCommand> {
        std::mem::take(&mut self.controls)
    }

    /// Whether a replay's dropped command has been reported for this queue.
    #[cfg(test)]
    pub(crate) fn drop_reported(&self) -> bool {
        self.drop_reported
    }
}

// =============================================================================
// The context
// =============================================================================

/// What a callback reads and queues while it runs.
///
/// The world is the live one, so a callback reads any component and resource
/// the editor holds. The selection is a copy taken before the call: a callback
/// cannot change it through this view, because a selection change is a recorded
/// command.
pub struct HookContext<'a> {
    /// The live world.
    world: &'a mut World,
    /// The shared selection as it was when the call began.
    selection: &'a EditorSelection,
    /// The commands the callback queued.
    queue: &'a mut HookCommandQueue,
    /// The notices the callback posted.
    notices: &'a mut Vec<Notification>,
    /// What made the edit happen.
    field_edit_cause: FieldEditCause,
    /// The callback this context belongs to, as it registered.
    source: &'a str,
}

impl<'a> HookContext<'a> {
    /// Builds the context for one callback call.
    pub(crate) fn new(
        world: &'a mut World,
        selection: &'a EditorSelection,
        queue: &'a mut HookCommandQueue,
        notices: &'a mut Vec<Notification>,
        field_edit_cause: FieldEditCause,
        source: &'a str,
    ) -> Self {
        Self {
            world,
            selection,
            queue,
            notices,
            field_edit_cause,
            source,
        }
    }

    /// The live world.
    pub fn world(&self) -> &World {
        self.world
    }

    /// The live world, for a callback that edits it directly.
    pub fn world_mut(&mut self) -> &mut World {
        self.world
    }

    /// The shared selection as it was when the call began.
    pub fn selection(&self) -> &EditorSelection {
        self.selection
    }

    /// The gizmo's state, when the world holds one.
    pub fn gizmo_state(&self) -> Option<&crate::gizmo::GizmoState> {
        self.world.get_resource::<crate::gizmo::GizmoState>()
    }

    /// The active tool's name, when a tool is active.
    pub fn active_tool_name(&self) -> Option<String> {
        crate::hooks::watch::active_tool_name(self.world)
    }

    /// The editor's viewports as the executable last published them.
    ///
    /// The default state when nothing has published one, so a callback can read
    /// this unconditionally.
    pub fn viewport_state(&self) -> crate::viewport::EditorViewportState {
        self.world
            .get_resource::<crate::viewport::EditorViewportState>()
            .copied()
            .unwrap_or_default()
    }

    /// What made the edit happen.
    pub fn field_edit_cause(&self) -> FieldEditCause {
        self.field_edit_cause
    }

    /// Queues a command to run right after the edit being reported and inside
    /// the same undo step.
    ///
    /// A command queued during a history replay is dropped, because the step
    /// already holds the result. A command queued here never fires the
    /// callbacks again.
    pub fn queue_command(&mut self, command: EditorCommand) {
        if self.field_edit_cause == FieldEditCause::HistoryRestored {
            self.queue.report_dropped_command(self.source);
            return;
        }
        self.queue.push_edit(command, self.source);
    }

    /// Queues a gizmo change to the tool, its space or its snapping.
    ///
    /// It is a control, not an edit, so it adds no history step and undo never
    /// reverts it. A field left as `None` keeps its current value. Under a
    /// history replay it is dropped, like every other queued command.
    pub fn queue_gizmo(
        &mut self,
        mode: Option<GizmoMode>,
        space: Option<GizmoSpace>,
        snap_translation_and_scale: Option<bool>,
        snap_angle: Option<bool>,
    ) {
        if self.field_edit_cause == FieldEditCause::HistoryRestored {
            self.queue.report_dropped_command(self.source);
            return;
        }
        self.queue.push_control(EditorCommand::SetGizmoSettings {
            mode,
            space,
            snap_translation_and_scale,
            snap_angle,
        });
    }

    /// Queues the recorded attach of a zero-initialised component, the command
    /// the Inspector's add row queues.
    ///
    /// The command joins the batch that is applying, so one undo removes the
    /// component together with the edit that added it.
    pub fn queue_add_component(&mut self, entity: Entity, component_type_name: &str) {
        let (command, _label) = crate::inspector::build_component_add(entity, component_type_name);
        self.queue_command(command);
    }

    /// Queues the recorded detach of a component, the command the Inspector's
    /// remove row queues.
    ///
    /// Removing an entity's last component destroys the entity, exactly as the
    /// Inspector's own remove does.
    pub fn queue_remove_component(&mut self, entity: Entity, component_type_name: &str) {
        let (command, _label) =
            crate::inspector::build_component_remove(entity, component_type_name);
        self.queue_command(command);
    }

    /// Queues the recorded creation of one empty entity, the command the
    /// Entities tab's new-entity row queues.
    pub fn queue_create_entity(&mut self) {
        let (command, _label) = crate::entities::build_entity_create_step();
        self.queue_command(command);
    }

    /// Queues the recorded destroy of one entity, the commands the Entities
    /// tab's delete row queues.
    ///
    /// The selection clears first, as the tab's own delete does, so one undo
    /// restores the entity and the selection that pointed at it. The entity
    /// handle is valid for this call only: undoing the destroy assigns a fresh
    /// one.
    pub fn queue_destroy_entity(&mut self, entity: Entity) {
        let (commands, _label) =
            crate::entities::build_entity_delete_step(entity, self.selected_asset_path());
        for command in commands {
            self.queue_command(command);
        }
    }

    /// Queues a recorded selection change.
    ///
    /// The entity and asset slots are exclusive, so a non-empty entity set
    /// passes no asset and clears a selected file. An empty set keeps the
    /// selected asset. One undo puts the previous selection back.
    pub fn queue_selection(&mut self, entities: Vec<Entity>) {
        let asset = if entities.is_empty() {
            self.selected_asset_path()
        } else {
            None
        };
        self.queue_command(EditorCommand::SetSelection { entities, asset });
    }

    /// The selected asset's path, which the selection commands keep.
    fn selected_asset_path(&self) -> Option<String> {
        self.selection.asset_path().map(str::to_string)
    }

    /// Posts a notification of `level` with the title `title`, using the type's
    /// default duration. This is the short form of
    /// [`HookContext::post_notification`].
    pub fn post_notice(&mut self, level: NoticeLevel, title: impl Into<String>) {
        self.notices.push(Notification::new(level, title));
    }

    /// Posts `notification`, which the editor shows as a popup notification
    /// and, when it asks to be, prints in the Console.
    pub fn post_notification(&mut self, notification: Notification) {
        self.notices.push(notification);
    }
}
