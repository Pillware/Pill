//! Proves the editor API's hook callbacks end to end, on a real engine.
//!
//! # Responsibilities
//!
//! - Prove a dead liveness marker stops a callback from being called.
//! - Prove a before-callback's replacement is written and undone, and its
//!   refusal drops the whole batch, posts a notice and records nothing.
//! - Prove a follow-up joins the same history step and never re-enters the
//!   callback, and that a replay drops what a callback queues.
//! - Prove the phase and the primary flag reach the callback.
//! - Prove the component, entity, history, selection, element, tool, play and
//!   asset events reach their callbacks with the changed data.
//! - Prove a callback reads the editor state, a module-queued request binds
//!   and fires, and every builder queues the editor's own command.
//!
//! # Design
//!
//! Most tests build a small engine with the probe component, bind a callback
//! into the registry with a fresh marker, and drive the shared drain - the
//! same path the executable takes. The callbacks are plain `fn`s that record
//! through their own static, so a test's state cannot leak into another test
//! running beside it.

// Standard library
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

// External crates
use pill_engine::{component, Engine, Entity, FieldValue};

// Current crate
use crate::commands::{ensure_command_resources, PendingEditorCommands};
use crate::drain::{self, HistoryDirection};
use crate::editor_state::{EditorCommand, EditorSelection, ElementRef};
use crate::history::CommandHistory;
use crate::hooks::{
    AssetEdit, ComponentEdit, EditorHookRegistry, ElementSelectionChanged, EntityEdit, FieldEdit,
    FieldEditHookRequest, HistoryEdit, HookContext, HookNotices, HookRequest, HookVerdict,
    PlayEdit, SelectionChanged, ToolActivatedEdit,
};
use crate::panels::ModuleLiveness;

// =============================================================================
// Fixtures
// =============================================================================

/// The component every test edits.
#[component]
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct HookProbe {
    /// The field most tests edit.
    value: f32,
    /// The field a follow-up writes.
    other: f32,
}

/// The name the world registered the probe component under.
fn probe_component_name() -> String {
    pill_engine::component::ComponentRegistry::registered_name::<HookProbe>()
}

/// An engine with the probe component registered and the command resources
/// present.
fn probe_engine() -> Engine {
    let mut engine = Engine::new();
    engine
        .world_mut()
        .register_component_with_layout::<HookProbe>(HookProbe::FIELD_LAYOUT);
    ensure_command_resources(engine.world_mut());
    engine
}

/// Spawns one probe entity and returns its handle.
fn spawn_probe(engine: &mut Engine) -> Entity {
    engine
        .world_mut()
        .create_entity()
        .with(HookProbe::default())
        .build()
        .expect("the probe entity builds")
}

/// Binds one request to a fresh marker the caller keeps alive.
fn bind_request(engine: &mut Engine, marker: &Arc<ModuleLiveness>, request: HookRequest) {
    let registry = engine
        .world_mut()
        .get_resource_mut::<EditorHookRegistry>()
        .expect("the registry exists");
    registry.register(
        request.callback_source(),
        request.event(),
        request.callback(),
        marker,
    );
}

/// Queues one recorded field write and applies it through the drain.
fn write_field(engine: &mut Engine, entity: Entity, field_name: &str, written_value: f32) {
    write_fields(engine, &[(entity, field_name)], written_value);
}

/// Queues one recorded write of the same value to each `(entity, field)`
/// pair, as one batch, and applies it through the drain.
fn write_fields(engine: &mut Engine, entity_field_pairs: &[(Entity, &str)], written_value: f32) {
    let commands = entity_field_pairs
        .iter()
        .map(|(entity, field)| EditorCommand::SetComponentField {
            entity: *entity,
            component: probe_component_name(),
            field: (*field).to_string(),
            value: FieldValue::F32(written_value),
        })
        .collect();
    let pending_commands = engine
        .world_mut()
        .get_resource_mut::<PendingEditorCommands>()
        .expect("the command queue exists");
    pending_commands.push_recorded(commands, "test write", None);
    drain::apply_pending_batches(engine, 0);
}

/// Reads one probe field from the world.
fn read_field(engine: &Engine, entity: Entity, field_name: &str) -> f32 {
    match engine
        .world()
        .read_component_field(entity, &probe_component_name(), field_name)
        .expect("the field is readable")
    {
        FieldValue::F32(value) => value,
        other => panic!("the probe field is an f32, not {other:?}"),
    }
}

/// The history's undo depth.
fn undo_depth(engine: &Engine) -> usize {
    engine
        .world()
        .get_resource::<CommandHistory>()
        .map(CommandHistory::undo_depth)
        .unwrap_or(0)
}

/// Steps the history one line back and applies what it queued.
fn undo(engine: &mut Engine) {
    drain::step_history(engine, HistoryDirection::Undo);
    drain::apply_pending_batches(engine, 0);
}

// =============================================================================
// A dead marker stops the callback
// =============================================================================

/// Calls counted by the dropped-marker test.
static DROPPED_MARKER_CALLS: AtomicUsize = AtomicUsize::new(0);

fn count_field_edits(
    _context: &mut HookContext<'_>,
    _edit: &FieldEdit<'_, HookProbe>,
) -> HookVerdict {
    DROPPED_MARKER_CALLS.fetch_add(1, Ordering::SeqCst);
    HookVerdict::Keep
}

#[test]
fn a_dropped_marker_stops_the_callback() {
    let mut engine = probe_engine();
    let entity = spawn_probe(&mut engine);
    let marker = ModuleLiveness::new();
    bind_request(
        &mut engine,
        &marker,
        FieldEditHookRequest::before::<HookProbe>("test.hooks", count_field_edits),
    );

    write_field(&mut engine, entity, "value", 2.0);
    assert_eq!(DROPPED_MARKER_CALLS.load(Ordering::SeqCst), 1);

    drop(marker);
    write_field(&mut engine, entity, "value", 3.0);
    assert_eq!(
        DROPPED_MARKER_CALLS.load(Ordering::SeqCst),
        1,
        "the callback is not called once its marker is gone"
    );
    assert_eq!(read_field(&engine, entity, "value"), 3.0);
}

// =============================================================================
// Replacement and refusal
// =============================================================================

fn clamp_to_nine(_context: &mut HookContext<'_>, _edit: &FieldEdit<'_, HookProbe>) -> HookVerdict {
    HookVerdict::Replace(FieldValue::F32(9.0))
}

#[test]
fn a_replacement_is_written_and_undone() {
    let mut engine = probe_engine();
    let entity = spawn_probe(&mut engine);
    let marker = ModuleLiveness::new();
    bind_request(
        &mut engine,
        &marker,
        FieldEditHookRequest::before::<HookProbe>("test.hooks", clamp_to_nine),
    );

    write_field(&mut engine, entity, "value", 5.0);
    assert_eq!(read_field(&engine, entity, "value"), 9.0);
    assert_eq!(undo_depth(&engine), 1);

    undo(&mut engine);
    assert_eq!(
        read_field(&engine, entity, "value"),
        0.0,
        "the step's inverse restores the value before the edit"
    );
}

/// Calls counted by the refusal test.
static REFUSAL_CALLS: AtomicUsize = AtomicUsize::new(0);

/// The entity whose command the refusal test refuses.
static REFUSED_ENTITY: Mutex<Option<Entity>> = Mutex::new(None);

fn refuse_the_second_entity(
    _context: &mut HookContext<'_>,
    edit: &FieldEdit<'_, HookProbe>,
) -> HookVerdict {
    REFUSAL_CALLS.fetch_add(1, Ordering::SeqCst);
    let refused_entity = *REFUSED_ENTITY
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if refused_entity == Some(edit.entity) {
        HookVerdict::Refuse("the probe is frozen".to_string())
    } else {
        HookVerdict::Keep
    }
}

#[test]
fn a_refusal_drops_the_whole_batch() {
    let mut engine = probe_engine();
    let first = spawn_probe(&mut engine);
    let second = spawn_probe(&mut engine);
    *REFUSED_ENTITY
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(second);
    let marker = ModuleLiveness::new();
    bind_request(
        &mut engine,
        &marker,
        FieldEditHookRequest::before::<HookProbe>("test.hooks", refuse_the_second_entity),
    );

    // The first command passes the before pass; the second entity's command is
    // refused. Neither may apply, because the before pass runs over the whole
    // batch first.
    write_fields(&mut engine, &[(first, "value"), (second, "value")], 4.0);
    assert_eq!(read_field(&engine, first, "value"), 0.0);
    assert_eq!(read_field(&engine, second, "value"), 0.0);
    assert_eq!(undo_depth(&engine), 0, "a refused batch records nothing");

    let notices = engine
        .world_mut()
        .get_resource_mut::<HookNotices>()
        .expect("the notice queue exists")
        .drain();
    assert_eq!(notices.len(), 1);
    assert!(notices[0].title.contains("the probe is frozen"));
}

// =============================================================================
// Follow-ups
// =============================================================================

/// Calls counted by the follow-up test.
static FOLLOW_UP_CALLS: AtomicUsize = AtomicUsize::new(0);

fn queue_other_after(hook_context: &mut HookContext<'_>, edit: &FieldEdit<'_, HookProbe>) {
    FOLLOW_UP_CALLS.fetch_add(1, Ordering::SeqCst);
    if edit.field == HookProbeField::Value {
        hook_context.queue_command(EditorCommand::SetComponentField {
            entity: edit.entity,
            component: probe_component_name(),
            field: "other".to_string(),
            value: FieldValue::F32(7.0),
        });
    }
}

#[test]
fn a_follow_up_joins_the_same_history_step() {
    let mut engine = probe_engine();
    let entity = spawn_probe(&mut engine);
    let marker = ModuleLiveness::new();
    bind_request(
        &mut engine,
        &marker,
        FieldEditHookRequest::after::<HookProbe>("test.hooks", queue_other_after),
    );

    write_field(&mut engine, entity, "value", 5.0);
    assert_eq!(read_field(&engine, entity, "value"), 5.0);
    assert_eq!(read_field(&engine, entity, "other"), 7.0);
    assert_eq!(
        undo_depth(&engine),
        1,
        "one command and its follow-up are one step"
    );

    undo(&mut engine);
    assert_eq!(read_field(&engine, entity, "value"), 0.0);
    assert_eq!(
        read_field(&engine, entity, "other"),
        0.0,
        "one undo reverts the follow-up with the command that caused it"
    );
}

/// Calls counted by the re-entry test.
static REENTRY_CALLS: AtomicUsize = AtomicUsize::new(0);

/// Queues the same follow-up as [`queue_other_after`], counted on its own
/// static so the two tests can run beside each other.
fn queue_other_after_counted(hook_context: &mut HookContext<'_>, edit: &FieldEdit<'_, HookProbe>) {
    REENTRY_CALLS.fetch_add(1, Ordering::SeqCst);
    if edit.field == HookProbeField::Value {
        hook_context.queue_command(EditorCommand::SetComponentField {
            entity: edit.entity,
            component: probe_component_name(),
            field: "other".to_string(),
            value: FieldValue::F32(7.0),
        });
    }
}

#[test]
fn a_follow_up_does_not_reenter_the_callback() {
    REENTRY_CALLS.store(0, Ordering::SeqCst);
    let mut engine = probe_engine();
    let entity = spawn_probe(&mut engine);
    let marker = ModuleLiveness::new();
    bind_request(
        &mut engine,
        &marker,
        FieldEditHookRequest::after::<HookProbe>("test.hooks", queue_other_after_counted),
    );

    write_field(&mut engine, entity, "value", 5.0);
    assert_eq!(
        REENTRY_CALLS.load(Ordering::SeqCst),
        1,
        "the hook sees the edit, not its own follow-up"
    );
}

// =============================================================================
// Replays
// =============================================================================

/// The causes the replay test observed.
static REPLAY_CAUSES: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

fn record_cause_and_queue(hook_context: &mut HookContext<'_>, edit: &FieldEdit<'_, HookProbe>) {
    REPLAY_CAUSES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(edit.field_edit_cause.name());
    hook_context.queue_command(EditorCommand::SetComponentField {
        entity: edit.entity,
        component: probe_component_name(),
        field: "other".to_string(),
        value: FieldValue::F32(7.0),
    });
}

#[test]
fn a_replay_calls_the_hook_and_drops_what_it_queues() {
    REPLAY_CAUSES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    let mut engine = probe_engine();
    let entity = spawn_probe(&mut engine);
    let marker = ModuleLiveness::new();
    bind_request(
        &mut engine,
        &marker,
        FieldEditHookRequest::after::<HookProbe>("test.hooks", record_cause_and_queue),
    );

    write_field(&mut engine, entity, "value", 5.0);
    assert_eq!(read_field(&engine, entity, "other"), 7.0);

    undo(&mut engine);
    assert_eq!(read_field(&engine, entity, "value"), 0.0);
    assert_eq!(
        read_field(&engine, entity, "other"),
        0.0,
        "a follow-up queued during a replay is dropped"
    );
    let replay_causes = REPLAY_CAUSES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert!(
        replay_causes.contains(&"history_restored"),
        "the hook still hears the replay: {replay_causes:?}"
    );
}

// =============================================================================
// Phase and primary
// =============================================================================

/// The payload data the phase test recorded.
static PHASE_RECORDS: Mutex<Vec<(String, bool)>> = Mutex::new(Vec::new());

fn record_phase(_context: &mut HookContext<'_>, edit: &FieldEdit<'_, HookProbe>) {
    let mut phase_records = PHASE_RECORDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    phase_records.push((edit.field_edit_phase.name().to_string(), edit.is_primary));
}

#[test]
fn the_phase_and_primary_flag_reach_the_callback() {
    PHASE_RECORDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    let mut engine = probe_engine();
    let first = spawn_probe(&mut engine);
    let second = spawn_probe(&mut engine);
    let mut selection = EditorSelection::default();
    selection.set_entities(vec![first, second]);
    engine.world_mut().insert_resource(selection);

    let marker = ModuleLiveness::new();
    bind_request(
        &mut engine,
        &marker,
        FieldEditHookRequest::after::<HookProbe>("test.hooks", record_phase),
    );

    let commands = [first, second]
        .iter()
        .map(|entity| EditorCommand::SetComponentField {
            entity: *entity,
            component: probe_component_name(),
            field: "value".to_string(),
            value: FieldValue::F32(1.0),
        })
        .collect();
    let pending_commands = engine
        .world_mut()
        .get_resource_mut::<PendingEditorCommands>()
        .expect("the command queue exists");
    pending_commands.push_recorded_with_phase(
        commands,
        "test drag",
        None,
        crate::hooks::FieldEditPhase::Interactive,
    );
    drain::apply_pending_batches(&mut engine, 0);

    let phase_records = PHASE_RECORDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(phase_records.len(), 2);
    assert!(phase_records
        .iter()
        .all(|(phase, _)| phase == "interactive"));
    let primary_records: Vec<bool> = phase_records.iter().map(|(_, primary)| *primary).collect();
    assert_eq!(
        primary_records,
        vec![false, true],
        "the last selected entity is the primary"
    );
    drop(phase_records);

    // A one-shot edit reports one committed event instead.
    write_field(&mut engine, first, "value", 2.0);
    let phase_records_after_write = PHASE_RECORDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(phase_records_after_write.len(), 3);
    assert_eq!(phase_records_after_write[2].0, "committed");
}

// =============================================================================
// The request queue
// =============================================================================

/// Calls counted by the request-queue test.
static REQUESTS_QUEUE_CALLS: AtomicUsize = AtomicUsize::new(0);

fn count_queued(_context: &mut HookContext<'_>, _edit: &FieldEdit<'_, HookProbe>) -> HookVerdict {
    REQUESTS_QUEUE_CALLS.fetch_add(1, Ordering::SeqCst);
    HookVerdict::Keep
}

#[test]
fn a_request_queued_by_a_module_binds_and_fires() {
    let mut engine = probe_engine();
    let entity = spawn_probe(&mut engine);
    let request_queue = engine
        .world_mut()
        .get_resource_mut::<crate::hooks::EditorHookRequests>()
        .expect("the request queue exists");
    request_queue.push(FieldEditHookRequest::before::<HookProbe>(
        "test.hooks",
        count_queued,
    ));
    let marker = ModuleLiveness::new();
    let drained_requests = engine
        .world_mut()
        .get_resource_mut::<crate::hooks::EditorHookRequests>()
        .expect("the request queue exists")
        .drain();
    for request in drained_requests {
        bind_request(&mut engine, &marker, request);
    }

    write_field(&mut engine, entity, "value", 6.0);
    assert_eq!(REQUESTS_QUEUE_CALLS.load(Ordering::SeqCst), 1);
}

// =============================================================================
// Component, entity and history events
// =============================================================================

/// A second component, so a test can add one the probe entity does not carry.
#[component]
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct HookExtra {
    /// The only field, unused.
    amount: f32,
}

/// The name the world registered [`HookExtra`] under.
fn extra_component_name() -> String {
    pill_engine::component::ComponentRegistry::registered_name::<HookExtra>()
}

/// The component events a test observed.
static COMPONENT_EVENTS: Mutex<Vec<(String, bool)>> = Mutex::new(Vec::new());

fn record_component_edit(_context: &mut HookContext<'_>, edit: &ComponentEdit<'_>) {
    COMPONENT_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push((edit.component_type_name.to_string(), edit.added));
}

/// The entity events a test observed.
static ENTITY_EVENTS: Mutex<Vec<(Entity, bool)>> = Mutex::new(Vec::new());

fn record_entity_edit(_context: &mut HookContext<'_>, edit: &EntityEdit) {
    ENTITY_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push((edit.entity, edit.created));
}

/// Queues one unrecorded batch and applies it through the drain.
fn queue_unrecorded_commands(engine: &mut Engine, commands: Vec<EditorCommand>) {
    let pending_commands = engine
        .world_mut()
        .get_resource_mut::<PendingEditorCommands>()
        .expect("the command queue exists");
    pending_commands.push(commands);
    drain::apply_pending_batches(engine, 0);
}

#[test]
fn the_component_and_entity_events_name_what_changed() {
    COMPONENT_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    ENTITY_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    let mut engine = probe_engine();
    engine
        .world_mut()
        .register_component_with_layout::<HookExtra>(HookExtra::FIELD_LAYOUT);
    let entity = spawn_probe(&mut engine);
    let marker = ModuleLiveness::new();
    bind_request(
        &mut engine,
        &marker,
        HookRequest::component_edit("test.hooks", record_component_edit),
    );
    bind_request(
        &mut engine,
        &marker,
        HookRequest::entity_edit("test.hooks", record_entity_edit),
    );

    queue_unrecorded_commands(
        &mut engine,
        vec![EditorCommand::AddComponent {
            entity,
            component: extra_component_name(),
        }],
    );
    queue_unrecorded_commands(
        &mut engine,
        vec![EditorCommand::RemoveComponent {
            entity,
            component: extra_component_name(),
        }],
    );
    let component_events = COMPONENT_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(
        component_events.as_slice(),
        [
            (extra_component_name(), true),
            (extra_component_name(), false)
        ],
        "one event per add and one per remove, naming the component"
    );
    drop(component_events);

    queue_unrecorded_commands(
        &mut engine,
        vec![EditorCommand::CreateEntity {
            placeholder: None,
            components: Vec::new(),
        }],
    );
    queue_unrecorded_commands(&mut engine, vec![EditorCommand::DestroyEntity { entity }]);
    let entity_events = ENTITY_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(entity_events.len(), 2);
    assert!(
        entity_events[0].1,
        "the create reports an entity that now exists"
    );
    assert_eq!(
        entity_events[1],
        (entity, false),
        "the destroy names the entity it removed"
    );
}

/// The history events a test observed.
static HISTORY_EVENTS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

fn record_history_edit(_context: &mut HookContext<'_>, edit: &HistoryEdit<'_>) {
    HISTORY_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push((
            edit.history_direction.to_string(),
            edit.step_label.to_string(),
        ));
}

#[test]
fn the_history_event_names_the_direction_and_the_step() {
    HISTORY_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    let mut engine = probe_engine();
    let entity = spawn_probe(&mut engine);
    let marker = ModuleLiveness::new();
    bind_request(
        &mut engine,
        &marker,
        HookRequest::history_edit("test.hooks", record_history_edit),
    );

    write_field(&mut engine, entity, "value", 5.0);
    undo(&mut engine);
    let history_events = HISTORY_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(
        history_events.as_slice(),
        [("undo".to_string(), "test write".to_string())],
        "one event for the walk, naming the step it replayed"
    );
}

// =============================================================================
// Selection and tool events
// =============================================================================

/// The selection events a test observed, as `(previous, current)` counts.
static SELECTION_EVENTS: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

fn record_selection_changed(_context: &mut HookContext<'_>, edit: &SelectionChanged) {
    SELECTION_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push((
            edit.previous_selection.entities.len(),
            edit.current_selection.entities.len(),
        ));
}

#[test]
fn the_selection_event_fires_once_per_change() {
    SELECTION_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    let mut engine = probe_engine();
    let entity = spawn_probe(&mut engine);
    let marker = ModuleLiveness::new();
    bind_request(
        &mut engine,
        &marker,
        HookRequest::selection_changed("test.hooks", record_selection_changed),
    );

    // The first drain records the state it found; a session that starts with
    // nothing selected must not report a change nobody made.
    drain::apply_pending_batches(&mut engine, 0);
    assert!(SELECTION_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .is_empty());

    let mut selection = EditorSelection::default();
    selection.set_entities(vec![entity]);
    engine.world_mut().insert_resource(selection);
    drain::apply_pending_batches(&mut engine, 0);
    drain::apply_pending_batches(&mut engine, 0);

    let selection_events = SELECTION_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(
        selection_events.as_slice(),
        [(0, 1)],
        "one event for the change and none for the drain after it"
    );
}

/// One element-selection event as the test handler recorded it.
type RecordedElementSelection = (Option<Entity>, String, Vec<u64>, Vec<u64>);

/// The element-selection events a test observed.
static ELEMENT_EVENTS: Mutex<Vec<RecordedElementSelection>> = Mutex::new(Vec::new());

fn record_element_selection_changed(
    _context: &mut HookContext<'_>,
    edit: &ElementSelectionChanged,
) {
    ELEMENT_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push((
            edit.element_owner,
            edit.element_kind.clone(),
            edit.previous_element_ids.clone(),
            edit.current_element_ids.clone(),
        ));
}

#[test]
fn the_element_event_fires_once_per_element_change() {
    ELEMENT_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    let mut engine = probe_engine();
    let marker = ModuleLiveness::new();
    bind_request(
        &mut engine,
        &marker,
        HookRequest::element_selection_changed("test.hooks", record_element_selection_changed),
    );

    let mut selection = EditorSelection::default();
    selection.set_entities(vec![spawn_probe(&mut engine)]);
    let entity = selection
        .primary_entity()
        .expect("the selection holds the probe entity");
    assert!(selection.set_elements("point".to_string(), vec![ElementRef { entity, id: 1 }]));
    engine.world_mut().insert_resource(selection);
    drain::apply_pending_batches(&mut engine, 0);
    assert!(
        ELEMENT_EVENTS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty(),
        "the first observation records the element slot silently"
    );

    engine
        .world_mut()
        .get_resource_mut::<EditorSelection>()
        .expect("the selection resource")
        .set_elements(
            "point".to_string(),
            vec![ElementRef { entity, id: 1 }, ElementRef { entity, id: 2 }],
        );
    drain::apply_pending_batches(&mut engine, 0);
    drain::apply_pending_batches(&mut engine, 0);

    let element_events = ELEMENT_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(
        element_events.as_slice(),
        [(Some(entity), "point".to_string(), vec![1], vec![1, 2])],
        "one event carries the previous and current ids with the same entity and kind"
    );
}

/// The tool events a test observed.
static TOOL_EVENTS: Mutex<Vec<(Option<String>, Option<String>)>> = Mutex::new(Vec::new());

fn record_tool_activated(_context: &mut HookContext<'_>, edit: &ToolActivatedEdit) {
    TOOL_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push((
            edit.previous_tool_name.clone(),
            edit.current_tool_name.clone(),
        ));
}

#[test]
fn the_tool_event_fires_when_a_command_switches_the_tool() {
    TOOL_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    let mut engine = probe_engine();
    let marker = ModuleLiveness::new();
    bind_request(
        &mut engine,
        &marker,
        HookRequest::tool_activated("test.hooks", record_tool_activated),
    );

    drain::apply_pending_batches(&mut engine, 0);
    queue_unrecorded_commands(
        &mut engine,
        vec![EditorCommand::SetGizmoSettings {
            mode: Some(crate::gizmo::GizmoMode::Rotate),
            space: None,
            snap_translation_and_scale: None,
            snap_angle: None,
        }],
    );

    let tool_events = TOOL_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(
        tool_events.as_slice(),
        [(None, Some("rotate".to_string()))],
        "the tool command is what moves the tool, and it fires one event"
    );
}

// =============================================================================
// Play and asset events
// =============================================================================

/// The play events a test observed.
static PLAY_EVENTS: Mutex<Vec<bool>> = Mutex::new(Vec::new());

fn record_play_edit(_context: &mut HookContext<'_>, edit: &PlayEdit) {
    PLAY_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(edit.playing);
}

#[test]
fn play_and_stop_fire_their_events() {
    PLAY_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    let mut engine = probe_engine();
    // An engine plays unless the editor puts it into editing, so the test
    // starts where the editor's engine starts.
    engine.set_run_mode(pill_engine::RunMode::Editing);
    spawn_probe(&mut engine);
    let marker = ModuleLiveness::new();
    bind_request(
        &mut engine,
        &marker,
        HookRequest::play_edit("test.hooks", record_play_edit),
    );

    queue_unrecorded_commands(&mut engine, vec![EditorCommand::EnterPlay]);
    assert_eq!(
        engine.run_mode(),
        pill_engine::RunMode::Playing,
        "the start command puts the engine into play"
    );
    queue_unrecorded_commands(&mut engine, vec![EditorCommand::ExitPlay]);
    assert_eq!(
        engine.run_mode(),
        pill_engine::RunMode::Editing,
        "the stop command puts the engine back into editing"
    );

    let play_events = PLAY_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(
        play_events.as_slice(),
        [true, false],
        "the start reports the run mode the session reached, the stop reports editing"
    );
}

/// The play events a refused start observed.
static REFUSED_PLAY_EVENTS: Mutex<Vec<bool>> = Mutex::new(Vec::new());

fn record_refused_play(_context: &mut HookContext<'_>, edit: &PlayEdit) {
    REFUSED_PLAY_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(edit.playing);
}

#[test]
fn a_refused_play_fires_no_started_event() {
    /// A component that owns heap data and is not `Clone`, so the world
    /// cannot be copied into a session.
    #[derive(Debug)]
    struct UncopyableProbe {
        /// The heap data that makes the type uncopyable.
        #[allow(dead_code)]
        buffer: Vec<u32>,
    }
    impl pill_engine::Component for UncopyableProbe {}

    REFUSED_PLAY_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    let mut engine = probe_engine();
    engine.set_run_mode(pill_engine::RunMode::Editing);
    engine.world_mut().register_component::<UncopyableProbe>();
    engine
        .world_mut()
        .create_entity()
        .with(UncopyableProbe { buffer: vec![1] })
        .build()
        .expect("the uncopyable entity builds");
    let marker = ModuleLiveness::new();
    bind_request(
        &mut engine,
        &marker,
        HookRequest::play_edit("test.hooks", record_refused_play),
    );

    queue_unrecorded_commands(&mut engine, vec![EditorCommand::EnterPlay]);

    assert_eq!(
        engine.run_mode(),
        pill_engine::RunMode::Editing,
        "a refused play leaves the editor editing"
    );
    assert!(
        REFUSED_PLAY_EVENTS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty(),
        "a session that never started must not report a start"
    );
}

// =============================================================================
// The editor state a callback reads
// =============================================================================

/// One callback's reading of the editor state.
type StateRead = (
    String,
    String,
    bool,
    Option<String>,
    Option<usize>,
    Option<(f32, f32)>,
    Option<Entity>,
);

/// The state reads a test observed.
static STATE_READS: Mutex<Vec<StateRead>> = Mutex::new(Vec::new());

fn record_editor_state(hook_context: &mut HookContext<'_>, _edit: &ComponentEdit<'_>) {
    let gizmo_settings = hook_context
        .gizmo_state()
        .map(|gizmo_state| gizmo_state.settings)
        .unwrap_or_default();
    let viewport = hook_context.viewport_state();
    STATE_READS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push((
            format!("{:?}", gizmo_settings.mode),
            format!("{:?}", gizmo_settings.space),
            gizmo_settings.snap_translation_and_scale,
            hook_context.active_tool_name(),
            viewport.active_view_index,
            viewport.pointer_position_in_view,
            hook_context.selection().primary_entity(),
        ));
}

#[test]
fn a_hook_reads_the_editor_state() {
    STATE_READS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    let mut engine = probe_engine();
    engine
        .world_mut()
        .register_component_with_layout::<HookExtra>(HookExtra::FIELD_LAYOUT);
    let entity = spawn_probe(&mut engine);
    {
        // The tool, the gizmo settings and the selection the callback should
        // read.
        let world = engine.world_mut();
        crate::tools::activate_tool(world, Some("rotate")).expect("rotate is a built-in");
        if let Some(state) = world.get_resource_mut::<crate::gizmo::GizmoState>() {
            state.settings.mode = crate::gizmo::GizmoMode::Rotate;
            state.settings.space = crate::gizmo::GizmoSpace::Local;
            state.settings.snap_translation_and_scale = true;
            state.settings.snap_angle = true;
        }
        let mut selection = EditorSelection::default();
        selection.set_entities(vec![entity]);
        world.insert_resource(selection);
    }
    let marker = ModuleLiveness::new();
    bind_request(
        &mut engine,
        &marker,
        HookRequest::component_edit("test.hooks", record_editor_state),
    );

    // The first call runs before any executable published a viewport.
    queue_unrecorded_commands(
        &mut engine,
        vec![EditorCommand::AddComponent {
            entity,
            component: extra_component_name(),
        }],
    );
    engine
        .world_mut()
        .insert_resource(crate::viewport::EditorViewportState {
            active_view_index: Some(1),
            pointer_position_in_view: Some((10.0, 20.0)),
            active_view_rect: None,
            view_count: 2,
        });
    queue_unrecorded_commands(
        &mut engine,
        vec![EditorCommand::RemoveComponent {
            entity,
            component: extra_component_name(),
        }],
    );

    let state_reads = STATE_READS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(state_reads.len(), 2);
    assert_eq!(
        state_reads[0],
        (
            "Rotate".to_string(),
            "Local".to_string(),
            true,
            Some("rotate".to_string()),
            None,
            None,
            Some(entity),
        ),
        "the gizmo, the tool, the selection and the empty viewport posture reach the callback"
    );
    assert_eq!(
        state_reads[1].4,
        Some(1),
        "the published viewport names the active view"
    );
    assert_eq!(state_reads[1].5, Some((10.0, 20.0)));
}

/// The asset events a test observed.
static ASSET_EVENTS: Mutex<Vec<(crate::hooks::AssetEditKind, String)>> = Mutex::new(Vec::new());

fn record_asset_edit(_context: &mut HookContext<'_>, edit: &AssetEdit<'_>) {
    ASSET_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push((edit.edit_kind, edit.asset_path.to_string()));
}

#[test]
fn an_asset_edit_fires_with_its_kind_and_path() {
    ASSET_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    let _mount = crate::test_support::lock_asset_mount();
    let asset_directory =
        std::env::temp_dir().join(format!("pill-editor-hooks-assets-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&asset_directory);
    std::fs::create_dir_all(&asset_directory).unwrap();
    std::fs::write(asset_directory.join("plain.material"), b"body").unwrap();
    pill_engine::asset_store::mount_directory(&asset_directory);

    let mut engine = probe_engine();
    let marker = ModuleLiveness::new();
    bind_request(
        &mut engine,
        &marker,
        HookRequest::asset_edit("test.hooks", record_asset_edit),
    );

    queue_unrecorded_commands(
        &mut engine,
        vec![EditorCommand::DeleteAssetFile {
            path: "plain.material".to_string(),
        }],
    );

    let asset_events = ASSET_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(
        asset_events.as_slice(),
        [(
            crate::hooks::AssetEditKind::Deleted,
            "plain.material".to_string()
        )],
        "the delete reports its kind and the file it removed"
    );
}

// =============================================================================
// Commands from callbacks
// =============================================================================

/// Adds [`HookExtra`] whenever the probe's `value` is written.
fn add_extra_after(hook_context: &mut HookContext<'_>, edit: &FieldEdit<'_, HookProbe>) {
    if edit.field == HookProbeField::Value {
        hook_context.queue_add_component(edit.entity, &extra_component_name());
    }
}

#[test]
fn an_after_hook_that_adds_a_component_joins_the_step() {
    let mut engine = probe_engine();
    engine
        .world_mut()
        .register_component_with_layout::<HookExtra>(HookExtra::FIELD_LAYOUT);
    let entity = spawn_probe(&mut engine);
    let marker = ModuleLiveness::new();
    bind_request(
        &mut engine,
        &marker,
        FieldEditHookRequest::after::<HookProbe>("test.hooks", add_extra_after),
    );

    write_field(&mut engine, entity, "value", 5.0);
    assert!(
        engine.world().get_component::<HookExtra>(entity).is_some(),
        "the builder's component is on the entity"
    );
    assert_eq!(
        undo_depth(&engine),
        1,
        "the component joins the step of the edit that caused it"
    );

    undo(&mut engine);
    assert_eq!(read_field(&engine, entity, "value"), 0.0);
    assert!(
        engine.world().get_component::<HookExtra>(entity).is_none(),
        "one undo removes the component with the edit that added it"
    );
}

/// Rotates the gizmo whenever the probe's `value` is written.
fn rotate_after(hook_context: &mut HookContext<'_>, edit: &FieldEdit<'_, HookProbe>) {
    if edit.field == HookProbeField::Value {
        hook_context.queue_gizmo(
            Some(crate::gizmo::GizmoMode::Rotate),
            None,
            Some(true),
            Some(true),
        );
    }
}

/// The gizmo settings the world holds.
fn gizmo_settings(engine: &Engine) -> crate::gizmo::GizmoSettings {
    engine
        .world()
        .get_resource::<crate::gizmo::GizmoState>()
        .copied()
        .expect("the tool change registered the gizmo state")
        .settings
}

#[test]
fn a_queued_gizmo_change_records_no_step() {
    let mut engine = probe_engine();
    let entity = spawn_probe(&mut engine);
    let marker = ModuleLiveness::new();
    bind_request(
        &mut engine,
        &marker,
        FieldEditHookRequest::after::<HookProbe>("test.hooks", rotate_after),
    );

    write_field(&mut engine, entity, "value", 5.0);
    let applied_gizmo_settings = gizmo_settings(&engine);
    assert_eq!(applied_gizmo_settings.mode, crate::gizmo::GizmoMode::Rotate);
    assert!(
        applied_gizmo_settings.snap_translation_and_scale,
        "both settings the builder named applied"
    );
    assert!(
        applied_gizmo_settings.snap_angle,
        "both settings the builder named applied"
    );
    assert_eq!(
        undo_depth(&engine),
        1,
        "the tool change adds no step of its own"
    );

    undo(&mut engine);
    assert_eq!(read_field(&engine, entity, "value"), 0.0);
    assert_eq!(
        gizmo_settings(&engine).mode,
        crate::gizmo::GizmoMode::Rotate,
        "undo does not walk a tool choice back"
    );
}

#[test]
fn a_gizmo_command_naming_one_snapping_flag_leaves_the_other_alone() {
    let mut engine = probe_engine();
    queue_unrecorded_commands(
        &mut engine,
        vec![EditorCommand::SetGizmoSettings {
            mode: None,
            space: None,
            snap_translation_and_scale: Some(true),
            snap_angle: None,
        }],
    );
    assert!(
        gizmo_settings(&engine).snap_translation_and_scale,
        "the flag the command named changed"
    );
    assert!(
        !gizmo_settings(&engine).snap_angle,
        "the flag the command left out kept its value"
    );
    queue_unrecorded_commands(
        &mut engine,
        vec![EditorCommand::SetGizmoSettings {
            mode: None,
            space: None,
            snap_translation_and_scale: None,
            snap_angle: Some(true),
        }],
    );
    assert!(
        gizmo_settings(&engine).snap_translation_and_scale,
        "the translation and scale flag survived the angle edit"
    );
    assert!(gizmo_settings(&engine).snap_angle, "the angle flag applied");
}

/// The entity a selection hook selects.
static SELECTION_TARGET: Mutex<Option<Entity>> = Mutex::new(None);

/// Selects [`SELECTION_TARGET`] whenever the selection moves.
fn select_the_target(hook_context: &mut HookContext<'_>, _edit: &SelectionChanged) {
    let Some(target) = *SELECTION_TARGET
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
    else {
        return;
    };
    if hook_context.selection().entities().len() == 1
        && hook_context.selection().primary_entity() == Some(target)
    {
        return;
    }
    hook_context.queue_selection(vec![target]);
}

/// Sets the shared selection's entities, creating the selection resource when
/// it is missing.
fn set_selection(engine: &mut Engine, entities: Vec<Entity>) {
    if engine.world().get_resource::<EditorSelection>().is_none() {
        engine
            .world_mut()
            .insert_resource(EditorSelection::default());
    }
    if let Some(selection) = engine.world_mut().get_resource_mut::<EditorSelection>() {
        selection.set_entities(entities);
    }
}

/// The shared selection's primary entity.
fn selected_entity(engine: &Engine) -> Option<Entity> {
    engine
        .world()
        .get_resource::<EditorSelection>()
        .and_then(EditorSelection::primary_entity)
}

#[test]
fn a_selection_hook_that_selects_another_entity_is_one_step() {
    *SELECTION_TARGET
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    let mut engine = probe_engine();
    let first = spawn_probe(&mut engine);
    let second = spawn_probe(&mut engine);
    let marker = ModuleLiveness::new();
    bind_request(
        &mut engine,
        &marker,
        HookRequest::selection_changed("test.hooks", select_the_target),
    );

    // The first drain records the empty selection silently, so the click below
    // is the change the hook answers.
    drain::apply_pending_batches(&mut engine, 0);
    *SELECTION_TARGET
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(second);

    set_selection(&mut engine, vec![first]);
    drain::apply_pending_batches(&mut engine, 0);
    assert_eq!(
        selected_entity(&engine),
        Some(second),
        "the hook's selection change applied"
    );
    assert_eq!(undo_depth(&engine), 1, "the hook's selection is one step");

    undo(&mut engine);
    assert_eq!(
        selected_entity(&engine),
        Some(first),
        "undo puts the previous selection back, and the replay drops the hook's own"
    );
}

#[test]
fn every_builder_queues_the_editors_own_command() {
    use crate::hooks::context::HookCommandQueue;
    use crate::hooks::FieldEditCause;

    let mut engine = probe_engine();
    let entity = spawn_probe(&mut engine);
    let selection = EditorSelection::default();
    let mut queue = HookCommandQueue::default();
    let mut notices = Vec::new();
    {
        let mut hook_context = HookContext::new(
            engine.world_mut(),
            &selection,
            &mut queue,
            &mut notices,
            FieldEditCause::Authored,
            "test.hooks",
        );
        hook_context.queue_add_component(entity, &extra_component_name());
        hook_context.queue_remove_component(entity, &probe_component_name());
        hook_context.queue_create_entity();
        hook_context.queue_destroy_entity(entity);
        hook_context.queue_selection(vec![entity]);
        hook_context.queue_gizmo(
            Some(crate::gizmo::GizmoMode::Rotate),
            None,
            Some(true),
            Some(true),
        );
    }

    let (edits, callback_source) = queue.take_edits();
    assert_eq!(
        callback_source.as_deref(),
        Some("test.hooks"),
        "the queue names the callback that queued the edits"
    );
    let (add, _label) = crate::inspector::build_component_add(entity, &extra_component_name());
    let (remove, _label) =
        crate::inspector::build_component_remove(entity, &probe_component_name());
    let (create, _label) = crate::entities::build_entity_create_step();
    let (destroy, _label) = crate::entities::build_entity_delete_step(entity, None);
    let mut expected_edits = vec![add, remove, create];
    expected_edits.extend(destroy);
    expected_edits.push(crate::editor_state::EditorCommand::SetSelection {
        entities: vec![entity],
        asset: None,
    });
    assert_eq!(
        edits, expected_edits,
        "each builder queues the command the editor's own row queues"
    );
    assert_eq!(
        queue.take_controls(),
        vec![crate::editor_state::EditorCommand::SetGizmoSettings {
            mode: Some(crate::gizmo::GizmoMode::Rotate),
            space: None,
            snap_translation_and_scale: Some(true),
            snap_angle: Some(true),
        }],
        "a gizmo change is a control, not an edit"
    );
}

#[test]
fn a_replay_drops_what_the_builders_queue() {
    let mut engine = probe_engine();
    engine
        .world_mut()
        .register_component_with_layout::<HookExtra>(HookExtra::FIELD_LAYOUT);
    let entity = spawn_probe(&mut engine);
    let marker = ModuleLiveness::new();
    bind_request(
        &mut engine,
        &marker,
        FieldEditHookRequest::after::<HookProbe>("test.hooks", add_extra_after),
    );

    write_field(&mut engine, entity, "value", 5.0);
    assert!(engine.world().get_component::<HookExtra>(entity).is_some());

    // The undo replays the step, so the callback runs again and queues the
    // same component; nothing it queues may apply on top of the step.
    undo(&mut engine);
    assert_eq!(read_field(&engine, entity, "value"), 0.0);
    assert!(
        engine.world().get_component::<HookExtra>(entity).is_none(),
        "a builder's command queued during a replay is dropped"
    );
}

#[test]
fn every_builder_is_a_no_op_under_a_replay_and_reports_once() {
    use crate::hooks::context::HookCommandQueue;
    use crate::hooks::FieldEditCause;

    let mut engine = probe_engine();
    let entity = spawn_probe(&mut engine);
    let selection = EditorSelection::default();
    let mut queue = HookCommandQueue::default();
    let mut notices = Vec::new();
    {
        let mut hook_context = HookContext::new(
            engine.world_mut(),
            &selection,
            &mut queue,
            &mut notices,
            FieldEditCause::HistoryRestored,
            "test.hooks",
        );

        hook_context.queue_add_component(entity, &extra_component_name());
        hook_context.queue_remove_component(entity, &probe_component_name());
        hook_context.queue_create_entity();
        hook_context.queue_destroy_entity(entity);
        hook_context.queue_selection(vec![entity]);
        hook_context.queue_gizmo(
            Some(crate::gizmo::GizmoMode::Rotate),
            None,
            Some(true),
            Some(true),
        );
        hook_context.queue_command(EditorCommand::SetSelection {
            entities: Vec::new(),
            asset: None,
        });
    }

    let (edits, callback_source) = queue.take_edits();
    assert!(edits.is_empty(), "no edit survives a replay: {edits:?}");
    assert!(
        callback_source.is_none(),
        "nothing was attributed to a callback"
    );
    assert!(
        queue.take_controls().is_empty(),
        "no control survives a replay either"
    );
    assert!(
        queue.drop_reported(),
        "the drop is reported once for the session"
    );

    // The same session keeps dropping without reporting again, and nothing
    // accumulates for a later round.
    {
        let mut after_drop_hook_context = HookContext::new(
            engine.world_mut(),
            &selection,
            &mut queue,
            &mut notices,
            FieldEditCause::HistoryRestored,
            "test.hooks",
        );
        after_drop_hook_context.queue_gizmo(
            None,
            Some(crate::gizmo::GizmoSpace::Local),
            None,
            None,
        );
    }
    assert!(
        queue.take_controls().is_empty(),
        "a control queued after the first drop is still dropped"
    );
    assert!(queue.drop_reported());
}
