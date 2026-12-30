//! The payloads the editor API's callbacks receive.
//!
//! # Responsibilities
//!
//! - Say which part of a field interaction an edit belongs to
//!   ([`FieldEditPhase`]) and what made it happen ([`FieldEditCause`]).
//! - Define the type-erased field payload the registry hands around
//!   ([`FieldEditView`]) and the typed view a callback reads ([`FieldEdit`]).
//! - Define what a before-callback decides ([`HookVerdict`]).
//! - Turn a stored callback address back into the typed callback and call it
//!   with the component type it was registered for.

// Standard library
use std::any::type_name;

// External crates
use pill_engine::component_field::FieldValue;
use pill_engine::{ComponentFieldId, ComponentFields, Entity};

// Current crate
use crate::hooks::HookContext;

// =============================================================================
// Phases and causes
// =============================================================================

/// Which part of one field interaction an edit belongs to.
///
/// A drag or scrub reports [`Self::Interactive`] on every frame it changes
/// something and one [`Self::Committed`] when the pointer is released. A
/// checkbox, an enum pick, an asset pick, a text field that lost focus and a
/// scripted or panel write report one [`Self::Committed`] edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldEditPhase {
    /// One frame of a continuous interaction.
    Interactive,
    /// The interaction ended, or it was a one-shot edit.
    Committed,
}

impl FieldEditPhase {
    /// The phase's wire name, as the log lines spell it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Interactive => "interactive",
            Self::Committed => "committed",
        }
    }
}

/// What made a field edit happen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldEditCause {
    /// A person or a script authored the edit.
    Authored,
    /// The editor replayed a history step; the step already holds the result,
    /// so a callback's follow-ups are dropped.
    HistoryRestored,
}

impl FieldEditCause {
    /// The cause's wire name, as the log lines spell it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Authored => "authored",
            Self::HistoryRestored => "history_restored",
        }
    }
}

// =============================================================================
// Verdict
// =============================================================================

/// What a before-callback decides about a field edit.
#[derive(Clone, Debug, PartialEq)]
pub enum HookVerdict {
    /// Apply the edit as planned.
    Keep,
    /// Apply this value instead; the edit's history step keeps the original
    /// value as its inverse.
    Replace(FieldValue),
    /// Refuse the edit. The whole batch it belongs to is dropped, nothing is
    /// recorded, and the reason becomes an editor notice.
    Refuse(String),
}

// =============================================================================
// Payloads
// =============================================================================

/// One field edit, as the type-erased registry hands it to a callback.
///
/// `component_type_name` and `field_name` borrow the queued command for the
/// call only; the values are owned copies.
#[derive(Clone, Debug)]
pub struct FieldEditView<'a> {
    /// The entity the edit targets.
    pub entity: Entity,
    /// The component's registered type name.
    pub component_type_name: &'a str,
    /// The field's name, as the field layer spells it.
    pub field_name: &'a str,
    /// The array element the edit targets, when it targets one.
    pub element_index: Option<usize>,
    /// The value before the edit.
    pub previous_value: FieldValue,
    /// The value the edit proposes for a before-callback, or the applied value
    /// for an after-callback.
    pub current_value: FieldValue,
    /// What made the edit happen.
    pub field_edit_cause: FieldEditCause,
    /// The interaction phase the edit belongs to.
    pub field_edit_phase: FieldEditPhase,
    /// Whether the entity is the selection's primary.
    pub is_primary: bool,
}

/// One field edit, typed by the component and its generated field enum.
///
/// A callback registered with
/// [`FieldEditHookRequest::before`](crate::hooks::FieldEditHookRequest::before)
/// or [`FieldEditHookRequest::after`](crate::hooks::FieldEditHookRequest::after)
/// receives this view only for the component type it named. An edit of another
/// component, or of a field the type does not have, never reaches it.
pub struct FieldEdit<'a, T: ComponentFields> {
    /// The entity the edit targets.
    pub entity: Entity,
    /// The field, as the component's generated enum names it.
    pub field: T::Field,
    /// The field's text name, for log lines.
    pub field_name: &'a str,
    /// The array element the edit targets, when it targets one.
    pub element_index: Option<usize>,
    /// The value before the edit.
    pub previous_value: FieldValue,
    /// The value the edit proposes for a before-callback, or the applied value
    /// for an after-callback.
    pub current_value: FieldValue,
    /// What made the edit happen.
    pub field_edit_cause: FieldEditCause,
    /// The interaction phase the edit belongs to.
    pub field_edit_phase: FieldEditPhase,
    /// Whether the entity is the selection's primary.
    pub is_primary: bool,
}

// =============================================================================
// Erasure
// =============================================================================

/// Whether `component_type_name` names `T`, by its registered name or its Rust
/// path.
///
/// A command carries the name the world registered the component under; an
/// editor test may queue the Rust path instead, so both are accepted.
pub(crate) fn component_matches<T: ComponentFields>(component_type_name: &str) -> bool {
    component_type_name == pill_engine::component::ComponentRegistry::registered_name::<T>()
        || component_type_name == type_name::<T>()
}

/// Calls one typed before-callback with the view of the component it named.
///
/// # Safety
///
/// `callback` must be a `fn(&mut HookContext<'_>, &FieldEdit<'_, T>) ->
/// HookVerdict` stored by
/// [`FieldEditHookRequest::before`](crate::hooks::FieldEditHookRequest::before)
/// with this same `T`. The registry only ever pairs a callback with the applier
/// it was stored with, and drops both together when the registering module
/// unloads.
pub(crate) unsafe fn call_field_edit_before<T: ComponentFields>(
    callback: usize,
    hook_context: &mut HookContext<'_>,
    field_edit_view: &FieldEditView<'_>,
) -> HookVerdict {
    let Some(edit) = build_typed_field_edit::<T>(field_edit_view) else {
        return HookVerdict::Keep;
    };
    // SAFETY: the caller's contract states that `callback` names a function
    // with exactly this signature for this `T`.
    let typed_callback: fn(&mut HookContext<'_>, &FieldEdit<'_, T>) -> HookVerdict =
        unsafe { core::mem::transmute(callback) };
    typed_callback(hook_context, &edit)
}

/// Calls one typed after-callback with the view of the component it named.
///
/// # Safety
///
/// `callback` must be a `fn(&mut HookContext<'_>, &FieldEdit<'_, T>)` stored by
/// [`FieldEditHookRequest::after`](crate::hooks::FieldEditHookRequest::after)
/// with this same `T`, under the same rule as [`call_field_edit_before`].
pub(crate) unsafe fn call_field_edit_after<T: ComponentFields>(
    callback: usize,
    hook_context: &mut HookContext<'_>,
    field_edit_view: &FieldEditView<'_>,
) {
    let Some(edit) = build_typed_field_edit::<T>(field_edit_view) else {
        return;
    };
    // SAFETY: the caller's contract states that `callback` names a function
    // with exactly this signature for this `T`.
    let typed_callback: fn(&mut HookContext<'_>, &FieldEdit<'_, T>) =
        unsafe { core::mem::transmute(callback) };
    typed_callback(hook_context, &edit);
}

/// Builds the typed field edit a callback receives, or `None` when the view
/// names another component or a field `T` does not have.
fn build_typed_field_edit<'a, T: ComponentFields>(
    field_edit_view: &FieldEditView<'a>,
) -> Option<FieldEdit<'a, T>> {
    if !component_matches::<T>(field_edit_view.component_type_name) {
        return None;
    }
    let field = T::Field::from_name(field_edit_view.field_name)?;
    Some(FieldEdit {
        entity: field_edit_view.entity,
        field,
        field_name: field_edit_view.field_name,
        element_index: field_edit_view.element_index,
        previous_value: field_edit_view.previous_value.clone(),
        current_value: field_edit_view.current_value.clone(),
        field_edit_cause: field_edit_view.field_edit_cause,
        field_edit_phase: field_edit_view.field_edit_phase,
        is_primary: field_edit_view.is_primary,
    })
}

// =============================================================================
// The other editor events
// =============================================================================

/// One component added to or removed from an entity.
#[derive(Clone, Copy, Debug)]
pub struct ComponentEdit<'a> {
    /// The entity the component belongs to.
    pub entity: Entity,
    /// The component's registered type name.
    pub component_type_name: &'a str,
    /// `true` when it was added, `false` when it was removed.
    pub added: bool,
}

/// One entity created or destroyed.
#[derive(Clone, Copy, Debug)]
pub struct EntityEdit {
    /// The entity, as the command applied it.
    pub entity: Entity,
    /// `true` when it was created, `false` when it was destroyed.
    pub created: bool,
}

/// What an asset edit did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetEditKind {
    /// A standalone asset file was created.
    Created,
    /// An asset file was deleted.
    Deleted,
    /// An asset file was moved or renamed.
    Moved,
    /// A `.meta` sidecar was written.
    MetaWritten,
    /// An asset's settings or standalone document were written.
    SettingsWritten,
    /// Files were imported into the asset directory.
    Imported,
}

impl AssetEditKind {
    /// The kind's wire name, as the log lines spell it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Deleted => "deleted",
            Self::Moved => "moved",
            Self::MetaWritten => "meta-written",
            Self::SettingsWritten => "settings-written",
            Self::Imported => "imported",
        }
    }
}

/// One asset-file edit.
#[derive(Clone, Copy, Debug)]
pub struct AssetEdit<'a> {
    /// What the edit did.
    pub edit_kind: AssetEditKind,
    /// The asset key involved: the file's path, or the import's destination.
    pub asset_path: &'a str,
}

/// One walk through the undo history.
#[derive(Clone, Copy, Debug)]
pub struct HistoryEdit<'a> {
    /// `"undo"` or `"redo"`.
    pub history_direction: &'a str,
    /// The step's label, as the history recorded it.
    pub step_label: &'a str,
}

/// The selection's four slots at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SelectionSnapshot {
    /// The selected entities, the primary last.
    pub entities: Vec<Entity>,
    /// The selected asset's key.
    pub asset_path: Option<String>,
    /// The selected resource's stable name.
    pub resource_name: Option<String>,
    /// The element slot's kind, empty when nothing is selected.
    pub element_kind: String,
    /// The entity the selected elements belong to.
    pub element_owner: Option<Entity>,
    /// The selected element ids.
    pub element_ids: Vec<u64>,
}

/// One selection change, whatever made it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionChanged {
    /// The selection before the change.
    pub previous_selection: SelectionSnapshot,
    /// The selection after it.
    pub current_selection: SelectionSnapshot,
}

/// One scene document change.
#[derive(Clone, Copy, Debug)]
pub struct SceneEdit<'a> {
    /// `true` for an opened file, `false` for a new empty scene.
    pub loaded: bool,
    /// The opened file's path, when one was opened.
    pub scene_path: Option<&'a str>,
}

/// One play-mode change.
#[derive(Clone, Copy, Debug)]
pub struct PlayEdit {
    /// `true` when a session started, `false` when it stopped.
    pub playing: bool,
}

/// One active-tool change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolActivatedEdit {
    /// The tool that was active, when one was.
    pub previous_tool_name: Option<String>,
    /// The tool that is active now, when one is.
    pub current_tool_name: Option<String>,
}

/// One element-selection change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElementSelectionChanged {
    /// The entity the elements belong to now.
    pub element_owner: Option<Entity>,
    /// The kind the elements belong to.
    pub element_kind: String,
    /// The previously selected element ids.
    pub previous_element_ids: Vec<u64>,
    /// The element ids selected now.
    pub current_element_ids: Vec<u64>,
}
