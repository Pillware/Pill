//! The engine core: an archetype-based Entity Component System and everything
//! built on it.
//!
//! # Responsibilities
//!
//! - Declares the public module groups that compose the engine: the ECS, the
//!   systems and their scheduler, the assets, the reflection and scene layers,
//!   the hot-reload and persistence machinery, and the settings.
//! - Re-exports the public types at the crate root.
//! - Configures the Tracy profiled allocator when the `profiling-memory`
//!   feature is active.
//!
//! # Design
//!
//! Projects, extensions and the macros never name this crate directly. They
//! use `pill_engine`, a facade that re-exports everything here under the same
//! paths and adds the per-DLL `inventory` registries. This crate holds the
//! code every DLL shares, and never reads a registry: when it needs something
//! from one, the calling DLL passes it in. It must never depend on
//! `pill_engine`.
//!
//! The module ABI is **Rust-to-Rust by design**: a loaded project or module
//! receives an [`EngineApi`] with a pointer to the host's engine, and calls
//! the typed API through it. There is no language-neutral plugin table; see
//! [`api`] for why one would need a second copy of the whole API.

// The derive macros expand to `::pill_engine::...` paths, so this crate needs
// the name `pill_engine` in scope to use its own derives. `TransformComponent`
// derives `PillLayout` here rather than carrying hand-written offsets. Only
// `PillLayout` can be used here: the other derives submit into registries,
// which live in the facade.
extern crate self as pill_engine;

// =============================================================================
// Constants
// =============================================================================

/// Tracy profiled allocator that reports every allocation in Tracy's memory
/// view.
///
/// Only active with the opt-in `profiling-memory` feature. The sampling rate
/// comes from
/// [`crate::config::PROFILING_MEMORY_ALLOCATIONS_SAMPLING_FREQUENCY`].
///
/// It is declared here and not in the `profiling` module because it is
/// generic. Every DLL that links it creates its own copy, and that copy calls
/// Tracy's C entry points directly. Those entry points exist only inside
/// `pill_core.dll`, which exports Rust symbols alone, so a separate extension
/// DLL fails to link with "undefined symbol ___tracy_emit_memory_*".
#[cfg(feature = "profiling-memory")]
#[global_allocator]
static PROFILED_ALLOCATOR: tracy_client::ProfiledAllocator<std::alloc::System> =
    tracy_client::ProfiledAllocator::new(
        std::alloc::System,
        crate::config::PROFILING_MEMORY_ALLOCATIONS_SAMPLING_FREQUENCY,
    );

// =============================================================================
// Public Modules
// =============================================================================

/// The ABI group: the API table a loaded DLL receives, the ABI revision both
/// sides compare, and the C ABI mirrored functions cross. Its modules keep
/// their old crate-root paths through the re-exports below.
pub mod abi;

/// Many-per-type asset storage addressed by generational handle.
///
/// The counterpart to [`resource`] for data a world holds several of - meshes,
/// textures, materials - where the type alone does not name one value. The
/// store is itself a resource, so it reaches systems through the `Res` /
/// `ResMut` parameters.
///
/// The asset pipeline as a whole - the database, the file formats, the loader
/// and where bytes come from - lives with it in the [`assets`] group.
pub mod assets;

/// The engine's tunable constants and the parallel-execution settings.
pub mod config;

/// Engine-owned native dynamic buffer, re-exported from `pill_core`.
///
/// The type lives beside the allocation service that owns its blocks, so a
/// module can name it without depending on the whole ECS. It is re-exported
/// here so `pill_engine::DynamicBuffer` is found where users look for it: a
/// component field is its usual place.
pub mod dynamic_buffer {
    pub use pill_core::dynamic_buffer::*;
}

/// The ECS group: entities, components, resources, archetypes, the world and
/// its queries. Its modules keep their old crate-root paths through the
/// re-exports below.
pub mod ecs;

/// System registration, frame execution, and the parallel dispatch of
/// systems.
pub mod engine;

/// Typed error system for the ECS engine.
pub mod error;

/// The console frame breakdown: one report window's frame time, its steps and
/// every system's share of it, formatted as one block.
pub mod frame_breakdown;

/// The hot-reload group: the dispatch slots a patch redirects, and the
/// component persistence that keeps data readable across a swap. Its modules
/// keep their old crate-root paths through the re-exports below.
pub mod hot_reload;

/// The reflection group: the field layouts the derive macros emit, the
/// type-erased field access built on them, and the public type names. Its
/// modules keep their old crate-root paths through the re-exports below.
pub mod reflection;

/// The scene group: a world saved as one file, the references inside it, and
/// the startup scene a project loads first. Its modules keep their old
/// crate-root paths through the re-exports below.
pub mod scene;

/// The services group: the clock and the input the frame was given, the
/// periodic ECS report, and the profiling API. Its modules keep their old
/// crate-root paths through the re-exports below.
pub mod services;

/// The settings group: the project's declared settings, the per-build
/// overrides, and the resolution a shipped build carries. Its modules keep
/// their old crate-root paths through the re-exports below.
pub mod settings;

/// The systems group: how a function becomes a system, how the frame orders and
/// batches those systems, and the script lifecycle methods. Its modules keep
/// their old crate-root paths through the re-exports below.
pub mod systems;

// =============================================================================
// Public Re-exports
// =============================================================================

// Core engine types, re-exported so one `use` reaches them.
//
// The modules in the `ecs`, `systems`, `reflection`, `assets`, `scene`,
// `services` and `settings` groups also keep their old crate-root paths. A
// caller that names `crate::entity`, `pill_engine_core::world`,
// `crate::scripting`, `crate::asset_store` or `crate::input` therefore still
// resolves.
pub use abi::api::EngineApi;

// The abi group's modules, under the names callers have always used:
// `crate::api`, `crate::mirror` and `crate::module_abi`.
pub use abi::{api, mirror, module_abi};

pub use assets::database::{AssetDatabase, AssetRecord, GuidConflict};
pub use assets::import_registry::AssetIdentity;
pub use assets::import_registry::{
    ErasedImportError, ErasedImportOutcome, ErasedReimportStart, FieldDecorator,
    ImportRegistrationError, ImportRegistry, PendingErasedReimport, ScanReport,
};
pub use assets::loading::{import_scene_document, load_scene_asset, scene_database};
pub use assets::loads::{LoadId, LoadState, Loads, Progress};
pub use assets::metadata::{
    decode_file, AssetImport, AssetImportError, ImportOutcome, ImportedAsset, MetadataPolicy,
    MetadataSource, PendingReimport, ReimportOutcome, ReimportStart,
};
pub use assets::reference::AssetReference;
pub use assets::standalone::{hash_file_content, render_standalone, StandaloneAsset};
pub use assets::storage::{
    Asset, AssetBindingError, AssetBindingResult, AssetGuid, AssetLoadError, AssetLoadResult,
    AssetLoader, AssetManager, Handle,
};
// The assets group's modules, under the names callers have always used:
// `crate::asset` is `assets::storage`, `crate::asset_store` is `assets::store`,
// and so on. No path or item name changes.
pub use assets::{
    database as asset_database, document as asset_document,
    import_registry as asset_import_registry, loading as asset_loading, metadata as asset_metadata,
    reference as asset_reference, standalone as asset_standalone, storage as asset,
    store as asset_store,
};

// The scene, settings and services groups' modules, under the names callers
// have always used. `scene::scene` and `settings::settings` share their group's
// name, so each group re-exports its own module's items instead
// (`crate::scene::Scene`, `crate::settings::SettingsOutcome`). Only the sibling
// modules need a re-export here.
pub use scene::{saved_references, startup_scene};
pub use services::profiling_trace::{
    ProfilingChannel, ProfilingError, ProfilingFrame, ProfilingManager, ProfilingSample,
    ProfilingStorage, ProfilingTrace, TraceBuilder,
};
pub use services::{cursor, diagnostics, input, profiling, profiling_trace, time};

// The hot_reload group's modules, under the names callers have always used.
pub use hot_reload::{hot_patch, persistence};

pub use ecs::commands::{CommandError, Commands};
pub use ecs::common_components::{register_transform_component, TransformComponent};
pub use ecs::component::{Component, ComponentId, ComponentTicks, Tick};
pub use ecs::entity::{Entity, EntityId};
pub use ecs::query::{
    Added, BatchStats, Changed, Or, Query, QueryFilter, QueryTarget, ReadOnlyQueryTarget, Res,
    ResMut, With, Without,
};
pub use ecs::resource::{
    KeptLayoutDeclaration, PlayState, ResHandle, Resource, ResourceId, RestoreEpoch,
};
pub use ecs::{archetype, commands, common_components, component, entity, query, resource, world};
pub use engine::{
    Engine, PlayRefusal, RunMode, SystemDetail, SystemOptions, SystemOwner, SystemSnapshot,
    UNNAMED_COMPONENT, UNNAMED_RESOURCE,
};
pub use error::{EngineError, SystemError, SystemFailure};
pub use frame_breakdown::{
    phase_rows_overlap, FrameBreakdown, FrameBreakdownState, FrameSectionTiming, FrameStep,
    FrameStepTiming, FrameSystemRegistration, SystemTiming,
};
pub use hot_reload::hot_patch::{HotPatchError, HotPatchRegistry, HotSlot, PlainSlot};
pub use hot_reload::persistence::{
    PersistResourceManifestEntry, ResetComponentType, ResourceSnapshot,
};
pub use pill_core::DynamicBuffer;
pub use reflection::component_field::{
    parse_enum_tag, ComponentFieldError, EnumFieldTag, FieldValue,
};
pub use reflection::component_fields::{ComponentFieldId, ComponentFields};
pub use reflection::{component_field, component_fields, component_registry, type_names};
pub use scene::field_encoding::{decode_field_value, encode_field_value, SavedReferenceReader};
pub use scene::saved_references::{
    restore_asset_reference, saved_reference, SavedAssetReference, SavedEntityLink,
    SavedEntityLinks, SavedReference,
};
pub use scene::scene::{
    load_scene, save_scene, Scene, SceneDocument, SceneEntity, SceneLoad, SceneSave,
    UnresolvedReference, SCENE_VERSION,
};
pub use scene::startup_scene::{apply_startup_scene, queue_startup_scene, StartupScene};
pub use services::cursor::{CursorMode, CursorRequest};
pub use services::input::{
    ButtonState, GamepadAxis, GamepadButton, Input, InputEvent, KeyCode, Modifiers, MouseButton,
    PlayerId, RumbleRequest, ScrollDelta,
};
pub use services::time::Time;
pub use settings::baked::{unknown_paths, BakedSettings, BakedValue};
pub use settings::build_targets::{
    BuildTargetId, BuildTargetOverrides, DeviceSettings, Frontend, FrontendOverrides, Overlay,
    ProjectSettingsDocument, BUILD_TARGET_OVERRIDES_KEY, DEVICE_ENTRY, GENERAL_SECTION,
    LEGACY_TARGETS_KEY,
};
pub use settings::project::{
    apply_module_settings, build_layers, parse_environment_value, register_settings, resolve,
    resolve_layers, ApplyTiming, BuildLayers, DeclaredSchema, DeclaredSettings,
    LayeredResolutionInput, ModuleSettings, ModuleSettingsRegistration, ModuleSettingsSchema,
    OwnedSettingSpec, OwnedSettingsSchema, ProjectMetadataKey, ResolvedSettings, ResolvedValue,
    SettingDefault, SettingKind, SettingSource, SettingSpec, SettingView, SettingsDiagnostic,
    SettingsDocument, SettingsDocumentError, SettingsEnvironment, SettingsErrors, SettingsLayer,
    SettingsOutcome, SettingsResolutionInput, SettingsValue, ENABLED_KEY, ENVIRONMENT_PREFIX,
    ENVIRONMENT_SEPARATOR, PROJECT_METADATA_KEYS,
};
pub use systems::scheduler::{RunPhase, SystemAccess, SystemScheduler, TypeKey};
pub use systems::scripting::{
    CreateCause, CreateInfo, DestroyCause, DestroyInfo, ScriptComponent, ScriptContext,
    ScriptDeclaration, ScriptDeclarationData, StartCause, StartInfo, StopCause, StopInfo,
};
pub use systems::{scheduler, scripting, system};

// Serde re-exported so a downstream component can derive serialization without
// a direct dependency: the two derive names, and the crate itself. A generated
// `#[serde(crate = "::pill_engine::serde")]` resolves through that crate name.
pub use serde;
pub use serde::{Deserialize, Serialize};

// The type-map crate an asset type implements `TraitAccessible` from. It is
// re-exported so a project or module that declares an asset needs no dependency
// of its own. The macro is reached as
// `pill_engine::trait_type_map::impl_trait_accessible!`, and its expansion
// resolves through this path.
pub use trait_type_map;

// Tracing re-exported to keep telemetry under a single flat namespace.
pub use tracing;

// Registration macros, re-exported here so the facade's glob re-export carries
// them to every project and module. The `inventory::submit` they expand to is
// re-exported by the facade, which owns the registries. `component`,
// `resource` and `asset` are the declaration form an author writes; each
// expands to the derive beside it.
pub use pill_engine_macros::{
    asset, component, gizmo_override, pill_hot, pill_hot_fn, pill_hot_resolver, pill_mirror_fn,
    pill_mirror_impl, pill_mirror_method, pill_mirror_object, pill_mirror_resource, pill_module,
    pill_project, pill_value_type, pipeline, resource, script, system, PillAsset, PillComponent,
    PillLayout, PillMirror, PillResource, PillSettings,
};

// World container and its entity-builder and error types.
pub use ecs::world::{
    AddComponentError, BuildError, ChangeOrigin, ColumnChunk, EntityBuilder, EntityRow,
    RemoveComponentError, World,
};

// =============================================================================
// Profiling Macro Re-exports
// =============================================================================

// The profiling code and its `#[macro_export]` macros are written in
// `pill_core`'s `profiling` module. Re-exporting the macros here keeps this
// crate's own `crate::profile_*` call sites compiling and gives downstream
// users one flat namespace.
pub use pill_core::{
    profile_error, profile_frame_mark, profile_init, profile_message, profile_non_continuous_frame,
    profile_plot, profile_plot_config, profile_scope, profile_scope_detail, profile_scope_fine,
    profile_secondary_frame_mark, profile_thread, profile_warn,
};

// =============================================================================
// Capture Recording Re-exports
// =============================================================================

// The recording entry points live in `pill_core`'s shared library, so a module
// or a project records into the process's one recorder. Re-exported here for the
// same flat-namespace reason as the profiling macros.
pub use pill_core::capture::{
    advance_frame, frame_index, record_histogram, record_histogram_labelled, set_gauge,
};

// =============================================================================
// Test Fixtures
// =============================================================================

/// The components the crate's unit tests build worlds out of.
#[cfg(test)]
mod test_fixtures;

#[cfg(test)]
mod engine_mode_tests;
