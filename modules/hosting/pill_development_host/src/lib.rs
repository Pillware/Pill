//! The development host: builds a project and its extensions as loadable
//! modules, and reloads them while the project runs.
//!
//! # Responsibilities
//!
//! - Builds and loads native or C# project modules and the extensions.
//! - Watches project sources and runs hot reloads at frame boundaries, just
//!   before the wrapped [`pill_player::Runtime`] runs its frame.
//! - Exposes [`setup`], [`run_frame`] and, when the host draws into a window,
//!   [`setup_rendering`] and [`attach_renderer`]. A frontend owns its event
//!   loop and drives the host through [`FrameDriver`].
//!
//! # Design
//!
//! [`ProjectModuleConfig`] and [`HostConfig`] carry the backend choice, so an
//! executable crate never has to pick one. Running the game is `pill_player`'s
//! job. It owns the engine, the frame, the statically linked project and the
//! renderer's window, and a shipping build links it without this crate.
//! Everything this crate does is development work, and the switches in
//! [`switches`] decide at startup what a run watches.

// =============================================================================
// Module Declarations
// =============================================================================

/// Times the build, staging, load, init and migration steps of every module
/// and prints the measurements to the console.
///
/// Only the development pipeline records them, so a statically linked build
/// has nothing to report.
mod analytics;
/// Runs each module's build command, copies the built artifact into a private
/// folder, and works out where that build writes its output.
///
/// The project build and each extension build announce their start to the
/// startup progress, so a frontend can show how far a start has got.
mod build_runner;
/// Project and extension configuration shared by every host frontend.
mod config;
/// C# development tooling that sits on top of `pill_csharp_bridge`.
///
/// It generates the C# mirrors, runs the in-process compiler, and re-exports
/// the bridge items the rest of the host names. A shipped C# project needs
/// none of it: it starts through the bridge's `CSharpBackend`, which the
/// bridge's runtime drives.
mod csharp;
/// Builds, loads and reloads the extension modules.
mod extension;
/// The generated workspace members: the project's and each extension's
/// wrapper crate, written and pruned before the first build.
mod generated_members;
/// Per-function hot patching: decides which edits can be patched, then
/// generates, compiles and activates the patch.
mod hot_patch;
/// What each resource a module declares says its layout is made of, and
/// whether that changed since the last load.
mod layout_record;
/// The host's startup, module, reload and memory timings as declared capture
/// metrics.
mod metrics;
/// Reads a native image's dependencies, imports and exports from its bytes, so
/// a failed load can name the symbol and the dylib behind it.
mod native_binary;
/// Loads native module libraries from temporary copies that must outlive a
/// reload.
mod native_library;
/// Reloads, patches, failures and rollbacks, queued as notices for an attached
/// editor.
mod notices;
/// The loaded project module: its startup build and load, and each reload
/// after that.
mod project_module;
/// The project's settings: the declarations the host owns, the two files it
/// reads, and the values it hands to every consumer.
mod project_settings;
/// The steps every reload runs once its replacement image is loaded.
mod reload;
/// The start-up and quit progress a frontend polls. It holds one entry per
/// module and says how far that module's build, load or release has got.
pub mod startup_progress;
/// Which watchers this run starts, and which renderer it was asked to load.
/// Both come from the project's `host.*` settings.
mod switches;

/// The GPU renderer as a loaded module: builds and attaches it, then drives
/// its backend.
#[cfg(feature = "rendering")]
mod renderer_module;
/// The development host: `DevHost` and `RenderingHost`, with the functions
/// that set them up, run their frames and reload their modules.
mod runtime;
/// The file watchers: the project's source tree, its asset directory and a
/// shader source tree, each on its own worker thread.
mod watchers;

/// The project's assets as a tool sees them: the tree listing, import settings
/// and moves.
mod asset_browser;
/// The index of the project's assets and the modules' resources by guid and by
/// path, kept current as files change and modules reload.
mod asset_index;

/// Test-only helpers: temporary directories and explicit file dates.
#[cfg(test)]
mod scratch;

// =============================================================================
// Re-exports
// =============================================================================

/// The host's configuration: the project, the extensions to load and the
/// selected renderer.
pub use config::{ExtensionConfig, HostConfig, ProjectModuleBackend, ProjectModuleConfig};
/// The module ABI revision an extension must report, checked before the host
/// calls into it.
pub use extension::EXTENSION_ABI_VERSION;
/// The notice type an editor frontend reads, and the function that empties the
/// queue each frame.
pub use notices::{take as take_notices, HostNotice};
/// The error types frontends report through, with the message renderers and
/// the installed report handler.
pub use pill_core::error::{
    engine_report, install_engine_report_handler, BuildError, CSharpError, ConfigError,
    EngineMessage, EngineReportHandler, HostError, LibraryError, MessageRenderer, ModuleError,
    PlainMessageRenderer, SemanticRole, StyledDiagnosticProxy, TerminalMessageRenderer,
    WatcherError,
};
/// The assembly names and output directories of a managed project, as
/// [`ProjectModuleBackend`] stores them; defined by the C# bridge.
pub use pill_csharp_bridge::CSharpModuleConfig;
/// What a frontend's loop needs from whatever runs the game. The development
/// host implements it, as the shipping runtimes do.
pub use pill_player::FrameDriver;
/// The project's settings: the file pair and the declarations.
pub use project_settings::{
    declared_settings_schemas, ProjectSettings, PROJECT_SETTINGS_FILE, PROJECT_SETTINGS_LOCAL_FILE,
};

/// The project's assets as an editor tool sees them, plus the standalone asset
/// types a new asset can be created for.
pub use asset_browser::{standalone_file_name, standalone_types, AssetEntry, StandaloneType};
/// Stops the builds still running when the process exits.
pub use build_runner::stop_builds_for_exit;
/// One entry in a patched function's history, as returned by
/// [`DevHost::patch_generations`](runtime::DevHost::patch_generations).
pub use hot_patch::PatchGeneration;
/// The development host and the entry points that create and drive it without
/// a window.
pub use runtime::{run_frame, setup, DevHost};

/// The engine's composed error. It has no rendering variants, so headless
/// frontends use it too.
pub use pill_engine::EngineError;

// These are re-exported here so a frontend never names a renderer crate and
// needs no wgpu dependency of its own. A headless build has no renderer, so it
// also has no viewport to describe.

/// The bound a frontend's window type meets so a renderer can attach to it,
/// and the error a windowed runtime returns.
#[cfg(feature = "rendering")]
pub use pill_player::{RendererWindow, RenderingError};
/// The rectangle of a render target a renderer draws into, and the renderer's
/// error.
#[cfg(feature = "rendering")]
pub use pill_renderer_api::{RenderViewport, RendererError};

/// Rendering-only entry points: the windowed host, and attaching the renderer
/// to a frontend's window.
#[cfg(feature = "rendering")]
pub use runtime::{
    attach_renderer, setup_rendering, setup_rendering_with_tick, start_renderer, RenderingHost,
};
