//! The callbacks a module registered for editor events, and the liveness
//! marker that shows whether the registering module is still loaded.
//!
//! # Responsibilities
//!
//! - Name the events a callback can answer ([`HookEvent`]).
//! - Hold each registration with the callback's erased function pointer and
//!   the liveness marker of the crate that registered it
//!   ([`HookRegistration`]).
//! - Hand the live callbacks to the drain ([`EditorHookRegistry`]).
//!
//! # Design
//!
//! The registry is a world resource of the shared `dylib`, so every editor
//! crate reads one identity. A registration stores owned strings, function
//! pointers and one callback address held as `usize`. The loading frontend
//! keeps the strong [`ModuleLiveness`](crate::panels::ModuleLiveness) handle
//! and the registry holds a [`Weak`], the same contract the panel registry
//! follows: a callback address points into the registering image, and a strong
//! count of zero means that image is gone. Registering again from the same
//! crate replaces the callback it registered for the same event, so a reload
//! cannot double a callback.

// Standard library
use std::sync::{Arc, Weak};

// Current crate
use crate::hooks::events::{
    call_field_edit_after, call_field_edit_before, AssetEdit, ComponentEdit,
    ElementSelectionChanged, EntityEdit, HistoryEdit, PlayEdit, SceneEdit, SelectionChanged,
    ToolActivatedEdit,
};
use crate::hooks::{FieldEditView, HookContext, HookVerdict};
use crate::panels::ModuleLiveness;

// =============================================================================
// Types
// =============================================================================

/// One event a callback can answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookEvent {
    /// Before a field edit applies; the callback may replace or refuse it.
    FieldEditBefore,
    /// After a field edit applied; the callback reacts and may queue
    /// follow-ups.
    FieldEditAfter,
    /// A component was added to or removed from an entity.
    ComponentEdit,
    /// An entity was created or destroyed.
    EntityEdit,
    /// An asset file was created, deleted, moved or written.
    AssetEdit,
    /// The editor walked the undo history.
    HistoryEdit,
    /// The shared selection changed.
    SelectionChanged,
    /// A scene was opened or a new one started.
    SceneEdit,
    /// A play session started or stopped.
    PlayEdit,
    /// The active tool changed.
    ToolActivated,
    /// The selected elements changed.
    ElementSelectionChanged,
}

impl HookEvent {
    /// The event's wire name, as the log lines spell it.
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::FieldEditBefore => "field-edit-before",
            Self::FieldEditAfter => "field-edit-after",
            Self::ComponentEdit => "component-edit",
            Self::EntityEdit => "entity-edit",
            Self::AssetEdit => "asset-edit",
            Self::HistoryEdit => "history-edit",
            Self::SelectionChanged => "selection-changed",
            Self::SceneEdit => "scene-edit",
            Self::PlayEdit => "play-edit",
            Self::ToolActivated => "tool-activated",
            Self::ElementSelectionChanged => "element-selection-changed",
        }
    }
}

/// A field-edit before-callback, erased to plain data.
///
/// The callback is stored as an address because a `fn` pointer with the
/// component's type parameters has no common type across components. The
/// applier that turns it back into the typed function is stored beside it, so
/// the pair can only have been built by
/// [`FieldEditBeforeHook::from_callback`](Self) with one `T`.
#[derive(Clone, Copy)]
pub struct FieldEditBeforeHook {
    /// The typed callback, as an address; see [`HookCallback`].
    callback_address: usize,
    /// The monomorphized applier that casts the address back and calls it.
    apply_field_edit: unsafe fn(usize, &mut HookContext<'_>, &FieldEditView<'_>) -> HookVerdict,
}

impl FieldEditBeforeHook {
    /// Erases one typed before-callback for component `T`.
    pub(crate) fn from_callback<T: pill_engine::ComponentFields>(
        callback: fn(&mut HookContext<'_>, &crate::hooks::FieldEdit<'_, T>) -> HookVerdict,
    ) -> Self {
        Self {
            callback_address: callback as usize,
            apply_field_edit: call_field_edit_before::<T>,
        }
    }
}

impl std::fmt::Debug for FieldEditBeforeHook {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FieldEditBeforeHook")
            .field("callback", &self.callback_address)
            .finish()
    }
}

/// A field-edit after-callback, erased to plain data.
#[derive(Clone, Copy)]
pub struct FieldEditAfterHook {
    /// The typed callback, as an address; see [`HookCallback`].
    callback_address: usize,
    /// The monomorphized applier that casts the address back and calls it.
    apply_field_edit: unsafe fn(usize, &mut HookContext<'_>, &FieldEditView<'_>),
}

impl FieldEditAfterHook {
    /// Erases one typed after-callback for component `T`.
    pub(crate) fn from_callback<T: pill_engine::ComponentFields>(
        callback: fn(&mut HookContext<'_>, &crate::hooks::FieldEdit<'_, T>),
    ) -> Self {
        Self {
            callback_address: callback as usize,
            apply_field_edit: call_field_edit_after::<T>,
        }
    }
}

impl std::fmt::Debug for FieldEditAfterHook {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FieldEditAfterHook")
            .field("callback", &self.callback_address)
            .finish()
    }
}

/// The erased callback of one registration.
#[derive(Clone, Copy, Debug)]
pub enum HookCallback {
    /// A before-callback for a field edit.
    FieldEditBefore(FieldEditBeforeHook),
    /// An after-callback for a field edit.
    FieldEditAfter(FieldEditAfterHook),
    /// A component add or remove.
    ComponentEdit(fn(&mut HookContext<'_>, &ComponentEdit<'_>)),
    /// An entity create or destroy.
    EntityEdit(fn(&mut HookContext<'_>, &EntityEdit)),
    /// An asset-file edit.
    AssetEdit(fn(&mut HookContext<'_>, &AssetEdit<'_>)),
    /// An undo or redo walk.
    HistoryEdit(fn(&mut HookContext<'_>, &HistoryEdit<'_>)),
    /// A selection change.
    SelectionChanged(fn(&mut HookContext<'_>, &SelectionChanged)),
    /// A scene open or new.
    SceneEdit(fn(&mut HookContext<'_>, &SceneEdit<'_>)),
    /// A play session started or stopped.
    PlayEdit(fn(&mut HookContext<'_>, &PlayEdit)),
    /// The active tool changed.
    ToolActivated(fn(&mut HookContext<'_>, &ToolActivatedEdit)),
    /// The selected elements changed.
    ElementSelectionChanged(fn(&mut HookContext<'_>, &ElementSelectionChanged)),
}

impl HookCallback {
    /// The event this callback answers.
    pub fn event(self) -> HookEvent {
        match self {
            Self::FieldEditBefore(_) => HookEvent::FieldEditBefore,
            Self::FieldEditAfter(_) => HookEvent::FieldEditAfter,
            Self::ComponentEdit(_) => HookEvent::ComponentEdit,
            Self::EntityEdit(_) => HookEvent::EntityEdit,
            Self::AssetEdit(_) => HookEvent::AssetEdit,
            Self::HistoryEdit(_) => HookEvent::HistoryEdit,
            Self::SelectionChanged(_) => HookEvent::SelectionChanged,
            Self::SceneEdit(_) => HookEvent::SceneEdit,
            Self::PlayEdit(_) => HookEvent::PlayEdit,
            Self::ToolActivated(_) => HookEvent::ToolActivated,
            Self::ElementSelectionChanged(_) => HookEvent::ElementSelectionChanged,
        }
    }

    /// Calls the callback with one field edit.
    ///
    /// # Safety
    ///
    /// The callback and its applier are a pair built together by the request
    /// constructors. The applier expects the callback address it was stored
    /// with.
    pub(crate) unsafe fn call_field_edit(
        self,
        hook_context: &mut HookContext<'_>,
        view: &FieldEditView<'_>,
    ) -> Option<HookVerdict> {
        match self {
            Self::FieldEditBefore(before) => {
                // SAFETY: the request constructors store a callback and its
                // monomorphized applier as one pair, and neither is ever
                // replaced without the other.
                Some(unsafe {
                    (before.apply_field_edit)(before.callback_address, hook_context, view)
                })
            }
            Self::FieldEditAfter(after) => {
                // SAFETY: same contract as the before arm.
                unsafe { (after.apply_field_edit)(after.callback_address, hook_context, view) };
                None
            }
            // Every other event carries a payload of its own. The hook
            // session calls those through their plain function pointer and
            // never reaches this method.
            _ => None,
        }
    }
}

/// One registered callback and the marker of the crate that registered it.
#[derive(Clone, Debug)]
pub struct HookRegistration {
    /// The crate that registered it.
    pub callback_source: String,
    /// The event it answers.
    pub event: HookEvent,
    /// The erased callback.
    pub callback: HookCallback,
    /// The marker of the registering module. It goes dead when the module
    /// unloads.
    liveness: Weak<ModuleLiveness>,
}

impl HookRegistration {
    /// Returns whether the module that registered this callback is still
    /// loaded.
    pub fn is_alive(&self) -> bool {
        self.liveness.strong_count() > 0
    }
}

/// One live callback, copied out of the registry for the drain.
#[derive(Clone, Debug)]
pub(crate) struct LiveHook {
    /// The crate that registered it, as the log lines name it.
    pub(crate) callback_source: String,
    /// The event it answers.
    pub(crate) event: HookEvent,
    /// The erased callback.
    pub(crate) callback: HookCallback,
}

/// Every callback a module registered, live or not.
#[derive(Debug, Default)]
pub struct EditorHookRegistry {
    /// The registrations, oldest first.
    registrations: Vec<HookRegistration>,
}

impl EditorHookRegistry {
    /// Registers one callback, replacing the callback the same crate registered
    /// for the same event.
    ///
    /// Dead registrations are dropped on the way through, so a reload leaves
    /// one live entry per crate and event instead of one per generation.
    pub fn register(
        &mut self,
        callback_source: &str,
        event: HookEvent,
        callback: HookCallback,
        liveness: &Arc<ModuleLiveness>,
    ) {
        self.registrations.retain(|registration| {
            registration.is_alive()
                && !(registration.callback_source == callback_source && registration.event == event)
        });
        self.registrations.push(HookRegistration {
            callback_source: callback_source.to_string(),
            event,
            callback,
            liveness: Arc::downgrade(liveness),
        });
    }

    /// Every live callback, in registration order.
    pub(crate) fn live_hooks(&self) -> Vec<LiveHook> {
        self.registrations
            .iter()
            .filter(|registration| registration.is_alive())
            .map(|registration| LiveHook {
                callback_source: registration.callback_source.clone(),
                event: registration.event,
                callback: registration.callback,
            })
            .collect()
    }

    /// Returns every registration, in registration order.
    pub fn registrations(&self) -> &[HookRegistration] {
        &self.registrations
    }

    /// Registers the resource, inserting a default only when the world has
    /// none, so a reload keeps the live registrations.
    pub fn ensure(world: &mut pill_engine::World) {
        crate::commands::ensure_resource::<Self>(world);
    }
}

impl pill_engine::Resource for EditorHookRegistry {
    /// Infrastructure, not game state: Play leaves this value alone and Stop
    /// does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    fn shared_name() -> Option<&'static str> {
        Some("pill_editor_core::EditorHookRegistry")
    }
}
