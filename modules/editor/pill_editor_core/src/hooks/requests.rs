//! The queue a module registers its callbacks through.
//!
//! # Responsibilities
//!
//! - Define the plain request a module queues ([`HookRequest`]) and the
//!   resource the executable drains ([`EditorHookRequests`]).
//! - Provide the typed constructors an `_editor` crate calls
//!   ([`FieldEditHookRequest`]).
//!
//! # Design
//!
//! The executable takes each request once, so a request from a module that has
//! unloaded cannot reach a live entry. The typed constructors build their
//! callback adapter inside the calling crate, which keeps the callback address
//! inside the registering image. The executable binds the request to that
//! image's liveness marker and drops both together when the image unloads.

// External crates
use pill_engine::{ComponentFields, Resource};

// Current crate
use crate::hooks::events::{
    AssetEdit, ComponentEdit, ElementSelectionChanged, EntityEdit, HistoryEdit, HookVerdict,
    PlayEdit, SceneEdit, SelectionChanged, ToolActivatedEdit,
};
use crate::hooks::registry::{FieldEditAfterHook, FieldEditBeforeHook, HookCallback, HookEvent};
use crate::hooks::{FieldEdit, HookContext};

// =============================================================================
// Requests
// =============================================================================

/// One callback a module asks the editor to register.
///
/// Built by [`FieldEditHookRequest`] or by [`HookRequest`]'s own constructors.
/// A typed callback is stored together with the function that calls it, and
/// only the constructors can build that pair.
#[derive(Clone, Copy, Debug)]
pub struct HookRequest {
    /// The crate registering it.
    callback_source: &'static str,
    /// The event it answers.
    event: HookEvent,
    /// The erased callback.
    callback: HookCallback,
}

impl HookRequest {
    /// The crate registering it.
    pub fn callback_source(&self) -> &'static str {
        self.callback_source
    }

    /// The event it answers.
    pub fn event(&self) -> HookEvent {
        self.event
    }

    /// The erased callback.
    pub fn callback(&self) -> HookCallback {
        self.callback
    }

    /// One request whose callback is already a plain function pointer.
    fn from_plain_callback(callback_source: &'static str, callback: HookCallback) -> HookRequest {
        HookRequest {
            callback_source,
            event: callback.event(),
            callback,
        }
    }
}

/// The callback requests queued since the executable last looked.
///
/// A request is taken once, so one queued by a module that has since unloaded
/// cannot be bound to a live entry.
#[derive(Debug, Default)]
pub struct EditorHookRequests {
    /// The requests, oldest first.
    pending_requests: Vec<HookRequest>,
}

impl EditorHookRequests {
    /// Queues one request.
    pub fn push(&mut self, request: HookRequest) {
        self.pending_requests.push(request);
    }

    /// Takes every queued request and leaves the queue empty.
    pub fn drain(&mut self) -> Vec<HookRequest> {
        std::mem::take(&mut self.pending_requests)
    }

    /// Registers the resource, inserting a default only when the world has
    /// none.
    pub fn ensure(world: &mut pill_engine::World) {
        crate::commands::ensure_resource::<Self>(world);
    }
}

impl Resource for EditorHookRequests {
    /// Marks the queue as infrastructure rather than game state. Play leaves
    /// it alone and Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    fn shared_name() -> Option<&'static str> {
        Some("pill_editor_core::EditorHookRequests")
    }
}

// =============================================================================
// Typed constructors
// =============================================================================

/// The typed field-edit constructors an `_editor` crate calls.
///
/// Pass the crate's own package name (`env!("CARGO_PKG_NAME")`) as
/// `callback_source`. The executable keys the liveness marker by it, and the
/// log lines name it.
pub struct FieldEditHookRequest;

#[allow(clippy::new_ret_no_self)]
impl FieldEditHookRequest {
    /// Builds a before-callback for component `T`'s fields.
    ///
    /// The callback runs before the edit applies and may return
    /// [`HookVerdict::Replace`] to write another value or
    /// [`HookVerdict::Refuse`] to drop the batch and post a notice.
    pub fn before<T: ComponentFields>(
        callback_source: &'static str,
        callback: fn(&mut HookContext<'_>, &FieldEdit<'_, T>) -> HookVerdict,
    ) -> HookRequest {
        HookRequest {
            callback_source,
            event: HookEvent::FieldEditBefore,
            callback: HookCallback::FieldEditBefore(FieldEditBeforeHook::from_callback::<T>(
                callback,
            )),
        }
    }

    /// Builds an after-callback for component `T`'s fields.
    ///
    /// The callback runs after the edit has applied. It reads the applied value
    /// from the `FieldEdit` view, and may queue follow-up commands that become
    /// part of the same undo step.
    pub fn after<T: ComponentFields>(
        callback_source: &'static str,
        callback: fn(&mut HookContext<'_>, &FieldEdit<'_, T>),
    ) -> HookRequest {
        HookRequest {
            callback_source,
            event: HookEvent::FieldEditAfter,
            callback: HookCallback::FieldEditAfter(FieldEditAfterHook::from_callback::<T>(
                callback,
            )),
        }
    }
}

/// The plain-event constructors an `_editor` crate calls.
///
/// Each event carries one payload and the callback is a plain function
/// pointer, so the caller does not need a per-type adapter.
impl HookRequest {
    /// Builds a component add/remove callback.
    pub fn component_edit(
        callback_source: &'static str,
        callback: fn(&mut HookContext<'_>, &ComponentEdit<'_>),
    ) -> HookRequest {
        HookRequest::from_plain_callback(callback_source, HookCallback::ComponentEdit(callback))
    }
    /// Builds an entity create/destroy callback.
    pub fn entity_edit(
        callback_source: &'static str,
        callback: fn(&mut HookContext<'_>, &EntityEdit),
    ) -> HookRequest {
        HookRequest::from_plain_callback(callback_source, HookCallback::EntityEdit(callback))
    }

    /// Builds an asset-file edit callback.
    pub fn asset_edit(
        callback_source: &'static str,
        callback: fn(&mut HookContext<'_>, &AssetEdit<'_>),
    ) -> HookRequest {
        HookRequest::from_plain_callback(callback_source, HookCallback::AssetEdit(callback))
    }

    /// Builds an undo/redo callback.
    pub fn history_edit(
        callback_source: &'static str,
        callback: fn(&mut HookContext<'_>, &HistoryEdit<'_>),
    ) -> HookRequest {
        HookRequest::from_plain_callback(callback_source, HookCallback::HistoryEdit(callback))
    }

    /// Builds a selection-change callback.
    pub fn selection_changed(
        callback_source: &'static str,
        callback: fn(&mut HookContext<'_>, &SelectionChanged),
    ) -> HookRequest {
        HookRequest::from_plain_callback(callback_source, HookCallback::SelectionChanged(callback))
    }

    /// Builds a scene open/new callback.
    pub fn scene_edit(
        callback_source: &'static str,
        callback: fn(&mut HookContext<'_>, &SceneEdit<'_>),
    ) -> HookRequest {
        HookRequest::from_plain_callback(callback_source, HookCallback::SceneEdit(callback))
    }

    /// Builds a play/stop callback.
    pub fn play_edit(
        callback_source: &'static str,
        callback: fn(&mut HookContext<'_>, &PlayEdit),
    ) -> HookRequest {
        HookRequest::from_plain_callback(callback_source, HookCallback::PlayEdit(callback))
    }

    /// Builds an active-tool callback.
    pub fn tool_activated(
        callback_source: &'static str,
        callback: fn(&mut HookContext<'_>, &ToolActivatedEdit),
    ) -> HookRequest {
        HookRequest::from_plain_callback(callback_source, HookCallback::ToolActivated(callback))
    }

    /// Builds an element-selection callback.
    pub fn element_selection_changed(
        callback_source: &'static str,
        callback: fn(&mut HookContext<'_>, &ElementSelectionChanged),
    ) -> HookRequest {
        HookRequest::from_plain_callback(
            callback_source,
            HookCallback::ElementSelectionChanged(callback),
        )
    }
}
