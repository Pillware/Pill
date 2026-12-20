//! Project and extension configuration shared by every host frontend.
//!
//! # Responsibilities
//!
//! - Describes how the project module and each extension are built, watched
//!   and loaded.
//! - Reads the configuration from `PROJECT_PATH` and the project's own
//!   `project_settings.yaml`: backend, extensions, renderer, assets, logging
//!   and startup scene.
//! - Finds the renderer's two crates and an editor host's editor crates, and
//!   writes the generated workspace members that build the project and each
//!   extension crate.
//! - Reads `editor:` from the project's own settings: the theme and the
//!   play-time focus switch.
//! - Copies the host's cargo profile, target triple and dioxus-CLI wrapper
//!   onto every build the host starts.
//!
//! # Design
//!
//! [`ProjectModuleConfig`] holds the project module's values, and [`HostConfig`]
//! adds the extension list and the switches that select the editor posture.
//! The backend (native Rust or managed C#) comes from the manifest in the
//! project directory (`Cargo.toml` or `*.csproj`). Every path, command and
//! assembly name is derived from that manifest, so no project identity is
//! compiled into the host binary. A missing or unreadable project fails at
//! once with a [`ConfigError`] that names the offending path.

// Standard library
use std::collections::HashSet;
use std::env;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

// External crates
use pill_core::error::ConfigError;
use pill_core::telemetry::telemetry_target;
use pill_csharp_bridge::CSharpModuleConfig;
use toml_edit::{DocumentMut, Item, Table, Value};

// Current crate
use crate::generated_members::{
    declared_editor_frontend, declared_pill_tag, materialize_host_module_wrapper,
    materialize_host_project_member, prune_stale_host_module_wrappers,
    prune_stale_project_editor_wrappers, resolve_project_editor_crate, WrapperTarget,
};
use crate::project_settings::{
    EditorSettings, ProjectSettings, ScopeProfilingSettings, PROJECT_SETTINGS_FILE,
};

// =============================================================================
// Constants
// =============================================================================

/// The variable that selects the project to run: the project directory,
/// relative to the workspace root (for example `../examples/local/project_rs`).
const PROJECT_PATH_ENVIRONMENT_VARIABLE: &str = "PROJECT_PATH";

/// Opt-in variable that adds cargo's `--timings` report to every host-driven
/// build.
///
/// Off by default. The report makes cargo write an HTML timing file and adds
/// work to every build, and only the automated build measurements read it, so
/// a developer rarely wants it. Set the variable to any value when per-crate
/// build times are needed. The measurements then read the report this
/// process's builds produce.
const CARGO_TIMINGS_ENVIRONMENT_VARIABLE: &str = "PILL_CARGO_TIMINGS";

/// Assembly name of the bundled `csharp_runtime` collectible loader.
const CSHARP_RUNTIME_ASSEMBLY_NAME: &str = "csharp_runtime";

/// Workspace-root-relative directory of the C# runtime project. Its build
/// output appears under `bin/<configuration>/<framework>` inside it.
const CSHARP_RUNTIME_PROJECT_SUBDIRECTORY: &str = "csharp/pill_csharp_runtime";

/// Target framework the managed project and the runtime are built for.
const CSHARP_TARGET_FRAMEWORK: &str = "net10.0";

/// The C# build profiles `host.csharp_profile` accepts, each paired with the
/// MSBuild configuration it builds, spelled as MSBuild names its output
/// directory.
///
/// `debug` is the default because it is the one a managed debugger can use: a
/// `Release` build is optimized by Roslyn, so local variables are gone from the
/// IL and no JIT setting brings them back. The runtime is a `ProjectReference`
/// of every gameplay project, so it is built in the same configuration and its
/// output path follows.
const CSHARP_PROFILES: [(&str, &str); 2] = [("debug", "Debug"), ("release", "Release")];

/// Workspace-relative manifest of the in-process C# compiler.
///
/// The compiler is deliberately not referenced by any managed project. Roslyn
/// is large and does not work well with NativeAOT, so the compiler is built
/// and loaded only when the host enables hot reload, and never reaches a
/// shipping bundle.
pub(crate) const CSHARP_COMPILER_MANIFEST: &str =
    "csharp/pill_csharp_compiler/pill_csharp_compiler.csproj";

/// Assembly name of the in-process C# compiler.
pub(crate) const CSHARP_COMPILER_ASSEMBLY_NAME: &str = "pill_csharp_compiler";

/// Workspace-relative output directory of the in-process C# compiler.
pub(crate) const CSHARP_COMPILER_OUTPUT_SUBDIRECTORY: &str =
    "csharp/pill_csharp_compiler/bin/Release/net10.0";

/// Workspace-relative MSBuild file that captures a project's compiler command
/// line, injected into a managed project's build.
pub(crate) const CSHARP_COMPILER_ARGUMENTS_TARGETS: &str =
    "csharp/pill_csharp_compiler/PillCaptureCompilerArgs.targets";

/// File the capture target writes inside a managed project's `obj` directory.
///
/// This name is the whole contract between the host and the targets file.
/// MSBuild derives the directory from the project it builds, and the host
/// derives the same path from the project's output directory.
pub(crate) const CSHARP_COMPILER_ARGUMENTS_FILE: &str = "pill_compiler_args.rsp";

/// Workspace-relative directory holding the in-process compiler's sources.
pub(crate) const CSHARP_COMPILER_SOURCE_DIRECTORY: &str = "csharp/pill_csharp_compiler/src";

/// Workspace-relative file holding the one Roslyn version the compiler and the
/// components it loads are built against.
pub(crate) const CSHARP_ROSLYN_PROPS: &str = "csharp/Roslyn.props";

/// Workspace-relative directory holding one folder per extension.
///
/// Each folder, `extensions/<extension>/`, holds the extension's crates under
/// its `modules/` folder (`modules/runtime` and `modules/editor`), beside the
/// runnable examples under `examples/` and the host-written wrappers under
/// `generated/`. The workspace manifest globs `extensions/*/modules/*`, so a
/// module is found because it exists, not because a list names it.
pub(crate) const EXTENSION_DIRECTORY: &str = "extensions";

/// Folder, inside an extension's folder or the editor's folder, holding the
/// host-generated wrapper crates of the crates beside it.
pub(crate) const GENERATED_DIRECTORY: &str = "generated";

/// Workspace-relative directory holding the editor's own crates: the editor
/// executables, the shared editor core and the editor modules.
///
/// An editor module is a crate directly under it whose manifest tags the editor
/// frontend it belongs to (`editor_frontend` under `[package.metadata.pill]`);
/// the executables and the core carry no tag. Every editor session of that
/// frontend loads it after the extensions' editor crates, and no game build
/// compiles it. Its generated wrapper is written into this directory's
/// [`GENERATED_DIRECTORY`], which the `editor/generated/*` workspace glob finds.
pub(crate) const EDITOR_DIRECTORY: &str = "editor";

/// Folder, inside an extension's folder, holding its crates: `runtime` holds
/// the extension itself and `editor` its editor part.
pub(crate) const EXTENSION_MODULES_DIRECTORY: &str = "modules";

/// Folder, inside an extension's `modules/` folder, holding the extension
/// crate. A folder that groups crates instead - the rendering data and logic
/// crates under `runtime/{data,core}`, the software renderer's own crates under
/// `runtime/{core,profile,shader_runtime,shader_generated,shader_translator,dev_interpreter}` -
/// holds one crate per child directory.
const RUNTIME_CRATE_DIRECTORY: &str = "runtime";

/// Folder, inside an extension's `modules/` folder, holding its editor crate.
const EDITOR_CRATE_DIRECTORY: &str = "editor";

/// Suffix every editor crate's package name carries. The host pairs an
/// extension's editor part by location (`modules/editor`) and refuses a crate
/// there whose name lacks the suffix, so the two markers cannot disagree. The
/// suffix also keeps `modules:` and a shipping bundle from linking an editor
/// crate by accident.
pub(crate) const EDITOR_CRATE_SUFFIX: &str = "_editor";

/// The editor frontend name a configuration uses when its caller names none.
///
/// `pill_editor` names `egui` explicitly through
/// [`HostConfig::from_environment_for_editor_frontend`]. A crate that tags
/// itself for another frontend loads only under that frontend.
pub(crate) const DEFAULT_EDITOR_FRONTEND: &str = "egui";

/// The editor frontend tag no host accepts. A crate that declares it is
/// refused during resolution, because no host would ever load its editor
/// part.
pub(crate) const RETIRED_EDITOR_FRONTEND: &str = "pill_ui";

/// Workspace-relative directory holding the generated project member.
///
/// Projects live outside the workspace, so the member that builds one as part
/// of it is generated here. The `projects_generated/*` workspace glob finds
/// it without any entry in the workspace manifest.
pub(crate) const PROJECT_MEMBER_DIRECTORY: &str = "projects_generated";

/// Name prefix of the generated workspace member that builds a native project.
///
/// The member lives under [`PROJECT_MEMBER_DIRECTORY`], and its package is
/// `<prefix><project package name>`.
pub(crate) const HOST_PROJECT_MEMBER_PREFIX: &str = "host_project_";

/// Name prefix of the generated workspace member that builds one extension's
/// loadable artifact.
///
/// The host writes one wrapper per loaded extension crate, into the
/// [`GENERATED_DIRECTORY`] of the extension folder that holds the crate, so
/// the `extensions/*/generated/*` glob finds it. The wrapper is the `cdylib`;
/// the extension stays a plain library inside it. That is what lets the module
/// build and every project build compile one identical copy of the extension.
pub(crate) const HOST_MODULE_MEMBER_PREFIX: &str = "host_module_";

/// Cargo profile directory this host was compiled into, recorded by `build.rs`.
///
/// `debug` for an ordinary `cargo build`, `release` for `--release`, and the
/// profile's own name for any custom profile (`release-fast`,
/// `release-with-debug`).
const HOST_PROFILE_DIRECTORY: &str = env!("PILL_HOST_PROFILE_DIRECTORY");

/// Target triple the host was compiled for, recorded by `build.rs`.
///
/// Empty when the host was built natively (an ordinary `cargo build` or
/// `cargo run` without `--target`), which is every host except one launched by
/// the dioxus CLI (`dx serve`). dx always passes `--target <host-triple>` to
/// cargo, and cargo folds the target into each crate's metadata hash. A module
/// built natively against a `--target` host would then get different symbol
/// names than the engine dylibs export, so every module load would fail with
/// "The specified procedure could not be found" (os error 127). Host-spawned
/// module builds pass the same triple so both sides agree.
const HOST_TARGET_TRIPLE: &str = env!("PILL_HOST_TARGET_TRIPLE");

/// Environment variable the dioxus CLI sets on every app it launches.
///
/// Its presence tells the host it is running as an app built and served by
/// `dx`. That matters because dx builds by wrapping every workspace-member
/// rustc invocation through its own binary (see [`dioxus_executable_path`]).
const DIOXUS_CLI_ENABLED_ENVIRONMENT: &str = "DIOXUS_CLI_ENABLED";

/// Cargo's workspace-wrapper environment variable.
///
/// Cargo wraps only workspace member crates through this executable and folds
/// the executable's path into their `-C metadata` hash, which is how dx's
/// build diverges from a plain cargo build. The name is kept in this one
/// constant so it and the dx-specific `DX_RUSTC` sibling stay together.
const RUSTC_WORKSPACE_WRAPPER_ENVIRONMENT: &str = "RUSTC_WORKSPACE_WRAPPER";

/// Environment variable that makes dx's own binary act as a rustc wrapper.
///
/// Without it, dx treats a `dx <rustc> <args>` invocation as a normal CLI call
/// and fails. With it, dx records the invocation in the directory the variable
/// names and then runs the real `rustc`. A host-spawned build that copies dx's
/// workspace wrapper must set both variables together.
const DX_RUSTC_WRAPPER_ENVIRONMENT: &str = "DX_RUSTC";

/// Private build tree for every cargo build the host spawns.
///
/// The running host binary maps the engine dylibs out of the regular target
/// directory ([`host_target_directory`]). A GUI frontend like the editor adds
/// features to crates those dylibs depend on, so the engine the host runs can
/// need different artifacts than a module build. A module build that rewrote
/// the shared directory would make cargo delete a DLL the host has mapped, and
/// Windows refuses to replace a loaded image. Host-spawned builds write here
/// instead; their engine artifacts are copied into the hot-load directory when
/// the two sets differ.
///
/// With a `--target` host ([`HOST_TARGET_TRIPLE`]) the builds pass the same
/// triple, so the subtree appears under `target/hot/build/<triple>/<profile>`.
pub(crate) const MODULE_BUILD_TARGET_DIRECTORY: &str = "target/hot/build";

/// A project's source asset directory, relative to the project root.
const PROJECT_ASSET_DIRECTORY: &str = "res";

/// The editor theme a project's editor layer uses when `editor.theme` names
/// none and the file is there.
const DEFAULT_EDITOR_THEME: &str = "editor/editor.theme";

/// The renderer the editor requires a project to list. Used in the refusal
/// message only: the editor needs a GPU renderer for its viewports, and it says
/// which entry to add.
const EDITOR_RENDERER: &str = "pill_renderer";

/// The `host.renderer` value that selects no renderer at all: neither its data
/// crate nor its GPU module loads.
const NO_RENDERER: &str = "none";

/// Manifest key, under `[package.metadata.pill]`, through which a renderer
/// names the data crate it draws with: `renderer_data = "pill_rendering"`.
/// Naming it in the renderer's own manifest is what lets two renderers share
/// one data crate.
pub(crate) const RENDERER_DATA_TAG: &str = "renderer_data";

/// Directory at a module crate's root holding the resources it ships, its
/// shader sources among them (under `shaders/`), relative to the crate.
///
/// A module's build script cooks this tree, and the shader watcher cooks it
/// again, so a stage's path relative to the tree is the same in both places.
/// That path is also the stage's asset path. The development host declares the
/// renderer's tree from this directory before the project loads, because a
/// project's shaders name stages under the renderer's tree.
pub(crate) const MODULE_RESOURCES_DIRECTORY: &str = "res";

/// Dependency tables whose entries link code into the build.
///
/// The workspace-wide `[workspace.dependencies]` table is deliberately absent:
/// it is shared infrastructure rather than a dependency of this project.
pub(crate) const LINKING_DEPENDENCY_TABLES: [&str; 3] =
    ["dependencies", "dev-dependencies", "build-dependencies"];

// =============================================================================
// Types
// =============================================================================

/// Backend-specific output information for a hot-reloadable project module.
///
/// The variant determines how the host locates and loads the built output:
/// a native shared library or a managed assembly hosted by `csharp_runtime`.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub enum ProjectModuleBackend {
    /// A native shared library exporting `pill_module_init`.
    NativeLibrary {
        /// Library name without the platform prefix or suffix.
        library_name: String,
        /// Output subdirectory relative to the workspace root.
        output_subdirectory: String,
    },
    /// A managed project assembly loaded through the stable `csharp_runtime` host.
    CSharp(CSharpModuleConfig),
}

impl ProjectModuleBackend {
    /// The backend's kind as the startup lines spell it: `native` or `csharp`.
    pub(crate) fn kind_name(&self) -> &'static str {
        match self {
            Self::NativeLibrary { .. } => "native",
            Self::CSharp(_) => "csharp",
        }
    }
}

/// Configuration for a hot-reloadable project module.
///
/// Describes how to build the module, where to find its output, and which
/// source directories to watch. [`Self::from_environment`] builds it from the
/// `PROJECT_PATH` variable plus the project's manifest, and it owns every
/// value, so no project identity is compiled into the host binary.
///
/// `#[non_exhaustive]` lets new fields be added without breaking frontends, so
/// prefer [`Self::from_environment`] over struct literals.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct ProjectModuleConfig {
    /// Human-readable name used in log messages.
    pub name: String,

    /// Workspace-relative path to the project's manifest file.
    ///
    /// The host re-reads it at runtime to answer dependency questions, such as
    /// whether a reloaded extension is linked by this project.
    pub manifest_path: Option<String>,

    /// Directory to watch for source changes, relative to the workspace root.
    pub watch_directory: String,

    /// Build command: the first element is the program and the rest are
    /// arguments.
    pub build_command: Vec<String>,

    /// Environment variables applied to the build process.
    ///
    /// Used to override values the build would otherwise inherit from the
    /// host's environment or from the workspace Cargo configuration.
    pub build_environment: Vec<(String, String)>,

    /// How the built module is loaded and executed.
    pub backend: ProjectModuleBackend,
}

/// Build, watch and load description for one extension.
///
/// Extensions are workspace members of the engine workspace. Each one is
/// built through a generated `host_module_<name>` wrapper crate
/// ([`materialize_host_module_wrapper`]). The wrapper is the `cdylib` that
/// carries the loadable-artifact entry points, and the extension itself is
/// compiled inside it as a plain library. Both share the workspace's lockfile
/// and Cargo configuration. That shared setup is what lets them link the
/// engine dynamically and share one copy of its statics with the host.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct ExtensionConfig {
    /// The crate's package name, also the log field and temporary-copy prefix.
    pub name: String,

    /// The extension folder under `extensions/` that holds the crate, or
    /// `editor` for one of the editor's own modules, which no runtime crate
    /// shares.
    pub folder: String,

    /// The crate's directory, relative to the workspace root, with `/`
    /// separators.
    pub crate_directory: String,

    /// Whether this is an editor crate. Two kinds qualify: a folder's
    /// `modules/editor` crate, which an editor host loads after the folder's
    /// runtime crates and reloads with them, and a crate that only an editor
    /// host loads (an editor module, a project's editor crate).
    pub is_editor_crate: bool,

    /// Library name of the artifact the host loads, which is the extension's
    /// own name. The wrapper's DLL is staged under it, and the host names the
    /// module by it in logs, analytics and the reload graveyard.
    pub library_name: String,

    /// Library name of the generated wrapper crate the build command selects;
    /// the artifact it produces is staged under [`Self::library_name`].
    pub wrapper_library_name: String,

    /// Directory of that generated wrapper crate, relative to the workspace
    /// root, with `/` separators: inside the `generated/` folder of the
    /// extension folder or the editor folder that holds the crate, or under
    /// `projects_generated/` for a project's editor crate.
    pub wrapper_directory: String,

    /// Directory to watch for source changes, relative to the workspace root.
    pub watch_directory: String,

    /// Build command: the first element is the program and the rest are
    /// arguments.
    pub build_command: Vec<String>,

    /// Directory of the hot-load artifact, relative to the workspace root.
    ///
    /// Cargo writes the freshly built library into the shared output slot
    /// first. The host copies it into this private directory and loads it from
    /// there, so a project build that overwrites the shared slot cannot
    /// corrupt the loaded module.
    pub output_subdirectory: String,
}

impl ExtensionConfig {
    /// Derives the configuration of an extension crate from where it lives.
    ///
    /// The location determines everything: sources in the crate directory's
    /// `src`, the generated `host_module_<name>` wrapper carrying the loadable
    /// artifact, and the private `target/hot` directory it is copied into. The
    /// crate and its wrapper are both workspace members found by glob, so a new
    /// module needs no manifest edit.
    ///
    /// Building inside the workspace is required, not merely convenient: it
    /// makes the module resolve the same dependency graph as the host. That
    /// keeps component type identities and the mangled symbol names of the
    /// shared `pill_core` library in agreement.
    pub(crate) fn workspace_member(location: &ExtensionCrateLocation) -> Self {
        let package_name = location.package_name.as_str();
        let wrapper_library_name = format!("{HOST_MODULE_MEMBER_PREFIX}{package_name}");
        // The wrapper's manifest enables the extension's own features on its
        // dependency edge (`materialize_host_module_wrapper`). The command
        // line only mirrors the `development` feature, which [`host_cargo_command`]
        // applies for every host-spawned build.
        let build_command = host_cargo_command(std::slice::from_ref(&wrapper_library_name));
        let crate_directory = location.workspace_relative_directory();
        let wrapper_directory = format!(
            "{EXTENSION_DIRECTORY}/{}/{GENERATED_DIRECTORY}/{wrapper_library_name}",
            location.folder
        );

        Self {
            name: package_name.to_string(),
            folder: location.folder.clone(),
            watch_directory: format!("{crate_directory}/src"),
            crate_directory,
            is_editor_crate: location.is_editor_crate,
            library_name: package_name.to_string(),
            wrapper_library_name,
            wrapper_directory,
            build_command,
            output_subdirectory: "target/hot".to_string(),
        }
    }

    /// The configuration of one of the editor's own modules: the crate in
    /// `editor/<directory_name>` whose manifest declares `package_name`.
    ///
    /// Its generated wrapper is the `host_module_<package>` member in
    /// `editor/generated/`. `folder` is `editor`, which no extension folder's
    /// runtime crate carries, so no runtime crate's reload cascades into the
    /// module.
    pub(crate) fn editor_module(directory_name: &str, package_name: &str) -> Self {
        let wrapper_library_name = format!("{HOST_MODULE_MEMBER_PREFIX}{package_name}");
        let build_command = host_cargo_command(std::slice::from_ref(&wrapper_library_name));
        let crate_directory = format!("{EDITOR_DIRECTORY}/{directory_name}");
        Self {
            name: package_name.to_string(),
            folder: EDITOR_DIRECTORY.to_string(),
            watch_directory: format!("{crate_directory}/src"),
            crate_directory,
            is_editor_crate: true,
            library_name: package_name.to_string(),
            wrapper_directory: format!(
                "{EDITOR_DIRECTORY}/{GENERATED_DIRECTORY}/{wrapper_library_name}"
            ),
            wrapper_library_name,
            build_command,
            output_subdirectory: "target/hot".to_string(),
        }
    }

    /// [`Self::workspace_member`] for the crate `package_name`, in whichever
    /// extension folder under `workspace_root` holds it (the folder of its own
    /// name when none does yet, so a missing crate fails at its watch path).
    pub fn located_workspace_member(workspace_root: &Path, package_name: &str) -> Self {
        let location =
            find_extension_crate(&workspace_root.join(EXTENSION_DIRECTORY), package_name)
                .unwrap_or_else(|| ExtensionCrateLocation::conventional(package_name));
        Self::workspace_member(&location)
    }

    /// The configuration of a project's own editor crate.
    ///
    /// The crate lives at `<project_path>/<package>_editor/`, the project
    /// directory's analogue of an extension's `modules/editor` folder. Its
    /// generated wrapper is the `host_module_<package>_editor` member under
    /// `projects_generated/`, so the workspace glob that already finds the
    /// generated project members finds this one too.
    ///
    /// [`Self::is_editor_crate`] is true for it, and `folder` is the project's
    /// package name, which keeps the log lines naming the project rather than a
    /// path.
    pub fn project_editor(project_path: &str, package_name: &str) -> Self {
        let editor_package_name = format!("{package_name}{EDITOR_CRATE_SUFFIX}");
        let wrapper_library_name = format!("{HOST_MODULE_MEMBER_PREFIX}{editor_package_name}");
        let build_command = host_cargo_command(std::slice::from_ref(&wrapper_library_name));
        let crate_directory = format!("{project_path}/{editor_package_name}");
        Self {
            is_editor_crate: true,
            library_name: editor_package_name.clone(),
            watch_directory: format!("{crate_directory}/src"),
            crate_directory,
            build_command,
            output_subdirectory: "target/hot".to_string(),
            wrapper_directory: format!("{PROJECT_MEMBER_DIRECTORY}/{wrapper_library_name}"),
            wrapper_library_name,
            folder: package_name.to_string(),
            name: editor_package_name,
        }
    }

    /// Verifies that the configuration is internally consistent.
    ///
    /// # Errors
    ///
    /// Returns a typed [`ConfigError`] naming the first invalid field.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.name.is_empty() {
            return Err(ConfigError::EmptyModuleName);
        }
        if self.watch_directory.is_empty() {
            return Err(ConfigError::EmptyWatchDirectory);
        }
        if self.build_command.is_empty() {
            return Err(ConfigError::EmptyBuildCommand);
        }
        Ok(())
    }
}

/// The renderer a project draws with. It holds the GPU module the windowed
/// host loads and the data crate that module's manifest names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RendererSelection {
    /// The renderer's GPU module crate.
    pub(crate) renderer: String,

    /// The data crate from the module's `renderer_data` tag. It loads first
    /// among the modules, in every posture, so a project's render components
    /// exist whether or not anything draws them.
    pub(crate) data_crate: String,
}

/// Complete host configuration: the project module plus every extension
/// the host should build, watch and load.
///
/// Assembled by [`Self::from_environment`] so executable crates stay free of
/// any project or module identity.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct HostConfig {
    /// The project's display name from `project_settings.yaml`; used as the
    /// window title.
    pub name: String,

    /// The project directory the configuration was read from: joined onto the
    /// workspace root and turned into a full real path when it exists. `None`
    /// when the configuration was not read from a project directory.
    pub project_directory: Option<PathBuf>,

    /// The artifact file base from `project_settings.yaml`; letters, digits
    /// and underscores only, so it is safe as a file name.
    pub build_binary_name: String,

    /// The project module selected by `PROJECT_PATH`.
    pub project: ProjectModuleConfig,

    /// Extensions selected by the project's `project_settings.yaml`,
    /// loaded before the project. When a renderer is selected, the data crate
    /// its manifest names comes first, whatever the settings list.
    pub extensions: Vec<ExtensionConfig>,

    /// Whether this host loads extension editor crates: the editor posture.
    ///
    /// Only editor frontends set it, through
    /// [`Self::from_environment_for_editor_frontend`]. Every other build never
    /// builds or loads an editor crate. When set, [`Self::extensions`] ends
    /// with the editor crates of the loaded extensions' folders, then those of
    /// every editor-only folder, then the editor's own modules (the crates
    /// under `editor/` tagged for this frontend, the shell among them).
    pub load_editor_crates: bool,

    /// Editor-only modules whose first load may fail without aborting setup:
    /// a folder holding only its `modules/editor` crate, and the editor's own
    /// modules under `editor/`. The embedder handles their absence - the
    /// editor's safe mode covers the shell. Filled by
    /// [`Self::from_environment_for_editor_frontend`], empty in every other
    /// posture.
    pub first_load_optional: Vec<String>,

    /// The renderer's GPU module: the module the settings' `host.renderer` key
    /// names, or otherwise the enabled module whose manifest carries the
    /// renderer tag (`pill_renderer` in a stock project); `None` for
    /// `renderer: none`, which the editor posture refuses.
    ///
    /// Only a windowed host loads it. Its data crate ([`Self::renderer_data`])
    /// is among [`Self::extensions`] in every build, headless included, so a
    /// project's render components exist whether or not anything draws them.
    pub renderer: Option<String>,

    /// The data crate the renderer's manifest names through `renderer_data`;
    /// `None` for `renderer: none`. It is the first module that loads.
    pub renderer_data: Option<String>,

    /// The settings' `engine.scope_profiling:` table: the level scope
    /// profiling records for every zone, and the per-module targets applied
    /// after it. `None` leaves the recorder off and Tracy's own gate alone.
    pub scope_profiling: Option<ScopeProfilingSettings>,

    /// The project's `res` directory, which asset paths are relative to;
    /// `None` when the configuration was not read from a project directory.
    pub asset_directory: Option<PathBuf>,

    /// The project's own editor crate, when the project has one and this host
    /// is an editor host: `<PROJECT_PATH>/<package>_editor/`, discovered by
    /// convention like an extension's editor crate.
    ///
    /// Filled by [`Self::from_environment_for_editor_frontend`] and `None` in
    /// every other posture, so a game build neither builds, watches nor loads
    /// it. It loads after the project, because it exists to change the editor
    /// the project runs in.
    pub project_editor: Option<ExtensionConfig>,

    /// The project's settings as resolved: its modules, the values in effect
    /// and where each came from.
    pub settings: ProjectSettings,

    /// The generated module wrappers this configuration wrote, in the order it
    /// wrote them, so a later settings edit can rewrite the ones whose build
    /// options moved.
    pub wrappers: Vec<WrapperTarget>,
}

impl HostConfig {
    /// Assembles the host configuration from the environment and the project's
    /// own settings file.
    ///
    /// `PROJECT_PATH` selects the project, and the project's own
    /// `project_settings.yaml` supplies the extension list, so which project
    /// runs and which modules load are both visible at the project itself.
    ///
    /// # Errors
    ///
    /// Returns a [`ConfigError`] when `PROJECT_PATH` is not set, the project
    /// configuration cannot be derived, the project settings file is missing
    /// or cannot be read/parsed, or a configured module is invalid.
    pub fn from_environment() -> Result<Self, ConfigError> {
        Self::from_environment_in_posture(false, DEFAULT_EDITOR_FRONTEND)
    }

    /// The editor host's configuration: [`Self::from_environment`] plus the
    /// extensions' editor crates, for a named editor frontend.
    ///
    /// Editor crates load, and one whose manifest declares
    /// `[package.metadata.pill] editor_frontend = "<name>"` loads only when
    /// that name is this host's. Untagged editor crates
    /// load under every editor frontend.
    ///
    /// # Errors
    ///
    /// As [`Self::from_environment`].
    pub fn from_environment_for_editor_frontend(
        editor_frontend: &str,
    ) -> Result<Self, ConfigError> {
        Self::from_environment_in_posture(true, editor_frontend)
    }

    /// The configuration of either posture; `load_editor_crates` selects the
    /// editor one and `editor_frontend` names this host's editor frontend. That
    /// name decides which tagged editor crates load (`resolve_editor_crates`).
    ///
    /// # Errors
    ///
    /// Returns the same [`ConfigError`]s as [`Self::from_environment`].
    fn from_environment_in_posture(
        load_editor_crates: bool,
        editor_frontend: &str,
    ) -> Result<Self, ConfigError> {
        // Step 1: Resolve the project from the PROJECT_PATH environment
        // variable; there is no other source for it. A directory that does
        // not exist is reported as that, before its settings file is looked
        // for.
        let project_path = required_environment(PROJECT_PATH_ENVIRONMENT_VARIABLE)?;
        let workspace_root = engine_workspace_root()?;
        let project_root = workspace_root.join(&project_path);
        if !project_root.is_dir() {
            return Err(ConfigError::ProjectDirectoryMissing { path: project_path });
        }

        // Step 2: Read the project's settings. The file is the only source of
        // the module list and of the required `name` / `build_binary_name`, so
        // a missing file is a configuration error reported as such, not
        // masked as a missing field. The settings are read before the project
        // module, because `host.csharp_profile` says which configuration a C#
        // project is built and loaded in.
        let project_directory = resolved_project_directory(&workspace_root, &project_path);
        let settings_path = project_root.join(PROJECT_SETTINGS_FILE);
        let settings = ProjectSettings::read(&project_root)?;
        let csharp_configuration =
            csharp_build_configuration(settings.csharp_profile(), &settings_path)?;
        let mut project = ProjectModuleConfig::from_path(&project_path, csharp_configuration)?;

        // Step 3: Resolve the required project name and binary name. The name
        // is the window title. The build binary name is the artifact file base
        // and must be filename-safe (letters, digits and underscores only). A
        // settings file missing either is a configuration error, not a silent
        // default.
        let project_name = settings
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .ok_or(ConfigError::MissingProjectName {
                path: settings_path.display().to_string(),
            })?
            .to_string();
        let build_binary_name = settings
            .build_binary_name
            .as_deref()
            .map(str::trim)
            .filter(|binary_name| is_valid_build_binary_name(binary_name))
            .ok_or(ConfigError::InvalidBuildBinaryName {
                path: settings_path.display().to_string(),
            })?
            .to_string();

        // Step 4: Resolve the modules, checking every name before it is used
        // in a watch path or a cargo selector. A traversal or duplicate entry,
        // or a crate that no folder under `extensions/` holds, is a
        // configuration error here. Otherwise the host would watch an
        // arbitrary directory, pass a malformed `--package`, or load a second
        // copy of a module.
        let extensions_root = workspace_root.join(EXTENSION_DIRECTORY);
        validate_extension_crate_names(&extensions_root)?;
        // The editor always needs a renderer: its viewports draw through the
        // GPU module, so a project that lists none is refused with the two
        // entries to add.
        let renderer_setting =
            Self::renderer_setting_for_posture(load_editor_crates, settings.requested_renderer());
        if renderer_setting != settings.requested_renderer() {
            tracing::info!(
                target: telemetry_target::EDITOR,
                setting = crate::switches::RENDERER_SETTING,
                named = settings.requested_renderer().unwrap_or_default(),
                "the editor ignores the project's renderer setting and follows the enabled modules"
            );
        }
        // A renderer names the data crate it draws with in its own manifest, so
        // a project lists the renderer and gets the crate with it. Listing the
        // crate too stays legal and changes nothing.
        let enabled_module_names = Self::effective_enabled_modules(
            renderer_setting,
            &settings.enabled_modules,
            &settings.disabled_modules,
            &extensions_root,
        )?;
        let renderer =
            Self::resolve_renderer(renderer_setting, &enabled_module_names, &extensions_root)?;
        if load_editor_crates && renderer.is_none() {
            return Err(ConfigError::EditorRendererRequired {
                name: EDITOR_RENDERER.to_string(),
            });
        }
        let module_names_with_data_crate = Self::module_names_with_renderer_data(
            renderer
                .as_ref()
                .map(|selection| selection.data_crate.as_str()),
            &enabled_module_names,
        );
        // A C# build compiles the mirrors of exactly these modules, so it is
        // told the effective set: the props cannot see a renderer's data crate
        // in the settings file, because the pairing lives in the manifest. The
        // names are `|`-separated: MSBuild reads `;` in a `-p:` value as the
        // start of another property.
        if matches!(&project.backend, ProjectModuleBackend::CSharp(_)) {
            project
                .build_command
                .push(format!("-p:PillModules={}", enabled_module_names.join("|")));
        }
        // The renderer itself is loaded only by a windowed host, through the
        // renderer module; a headless host builds its wrapper and loads
        // nothing. Its data crate stays in the list, first.
        let loadable_module_names: Vec<String> = module_names_with_data_crate
            .into_iter()
            .filter(|name| {
                renderer
                    .as_ref()
                    .is_none_or(|selection| name != &selection.renderer)
            })
            .collect();
        let mut extensions = Self::resolve_extensions(&loadable_module_names, &extensions_root)?;
        let mut first_load_optional: Vec<String> = Vec::new();
        // An editor host also loads the editor crates, after every runtime
        // crate, so each finds its extension already registered.
        if load_editor_crates {
            let mut runtime_folders: Vec<String> = extensions
                .iter()
                .map(|extension| extension.folder.clone())
                .collect();
            if let Some(renderer_location) = renderer
                .as_ref()
                .and_then(|selection| find_extension_crate(&extensions_root, &selection.renderer))
            {
                runtime_folders.push(renderer_location.folder);
            }
            let (editor_crates, editor_only_crate_names) =
                Self::resolve_editor_crates(&runtime_folders, &extensions_root, editor_frontend)?;
            extensions.extend(editor_crates);
            // The editor's own modules (its shell) load last, after every
            // extension's editor crate.
            let editor_modules = Self::resolve_editor_modules(
                &workspace_root.join(EDITOR_DIRECTORY),
                editor_frontend,
            )?;
            // The editor-only modules may fail their first load without
            // taking the editor down. The embedder shows the errors and
            // offers a retry.
            first_load_optional = editor_only_crate_names;
            first_load_optional.extend(editor_modules.iter().map(|module| module.name.clone()));
            extensions.extend(editor_modules);
        }

        // Step 5: Resolve the project's own editor crate, when it has one.
        // It is not an extension: it lives beside the project's manifest, loads
        // after the project and reloads with it, so the game postures never
        // see it and a project without one is the ordinary case.
        let project_editor = if load_editor_crates {
            resolve_project_editor_crate(
                &workspace_root,
                &project_path,
                &project.name,
                editor_frontend,
            )?
        } else {
            None
        };
        // Whatever posture this is, a wrapper left by another project would
        // still be a workspace member pointing into a folder that may be gone.
        prune_stale_project_editor_wrappers(
            &workspace_root,
            project_editor
                .as_ref()
                .map(|editor_configuration| {
                    workspace_root.join(&editor_configuration.wrapper_directory)
                })
                .as_deref(),
        );

        // Step 6: Write every loaded crate's wrapper into the `generated/`
        // folder beside it (its extension folder's, or the editor folder's)
        // before the first build, and clear wrappers for crates this project
        // no longer loads. The renderer module gets one too, with its renderer
        // ABI entry points added to the generated source.
        let mut kept_wrappers: Vec<PathBuf> = Vec::new();
        let mut wrappers: Vec<WrapperTarget> = Vec::new();
        for extension in &extensions {
            let module_build_options = settings.build_options(&extension.name);
            materialize_host_module_wrapper(
                &workspace_root,
                extension,
                false,
                &module_build_options,
            )?;
            kept_wrappers.push(workspace_root.join(&extension.wrapper_directory));
            wrappers.push(WrapperTarget {
                extension: extension.clone(),
                is_renderer_module: false,
            });
        }
        if let Some(renderer_name) = renderer
            .as_ref()
            .map(|selection| selection.renderer.as_str())
        {
            let renderer_location = find_extension_crate(&extensions_root, renderer_name)
                .ok_or_else(|| ConfigError::ExtensionDirectoryMissing {
                    name: renderer_name.to_string(),
                })?;
            let renderer_module = ExtensionConfig::workspace_member(&renderer_location);
            let renderer_build_options = settings.build_options(renderer_name);
            materialize_host_module_wrapper(
                &workspace_root,
                &renderer_module,
                true,
                &renderer_build_options,
            )?;
            kept_wrappers.push(workspace_root.join(&renderer_module.wrapper_directory));
            wrappers.push(WrapperTarget {
                extension: renderer_module,
                is_renderer_module: true,
            });
        }
        prune_stale_host_module_wrappers(&workspace_root, &kept_wrappers);

        let scope_profiling = settings.scope_profiling().validate(&settings_path)?;

        Ok(Self {
            name: project_name,
            project_directory: Some(project_directory),
            build_binary_name,
            project,
            extensions,
            load_editor_crates,
            first_load_optional,
            renderer: renderer
                .as_ref()
                .map(|selection| selection.renderer.clone()),
            renderer_data: renderer
                .as_ref()
                .map(|selection| selection.data_crate.clone()),
            scope_profiling,
            asset_directory: Some(project_root.join(PROJECT_ASSET_DIRECTORY)),
            project_editor,
            settings,
            wrappers,
        })
    }

    /// The settings' `startup_scene:` value, checked to be a relative path to
    /// a `.scene` file below the asset directory.
    ///
    /// A blank value means no startup scene.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::InvalidStartupScene`] naming the settings file
    /// and the reason when the value is absolute, climbs out of the asset
    /// directory, or does not name a `.scene` file.
    pub(crate) fn validate_startup_scene(
        setting: Option<&str>,
        settings_path: &Path,
    ) -> Result<Option<String>, ConfigError> {
        let Some(configured_path) = setting else {
            return Ok(None);
        };
        let scene_path = configured_path.trim();
        if scene_path.is_empty() {
            return Ok(None);
        }
        let startup_scene_error = |details: &str| ConfigError::InvalidStartupScene {
            path: settings_path.display().to_string(),
            details: details.to_string(),
        };
        if !scene_path.to_ascii_lowercase().ends_with(".scene") {
            return Err(startup_scene_error("it does not name a .scene file"));
        }
        if scene_path.starts_with('/') || scene_path.starts_with('\\') || scene_path.contains(':') {
            return Err(startup_scene_error("it is not a relative path"));
        }
        if scene_path
            .split(['/', '\\'])
            .any(|component| component == ".." || component == ".")
        {
            return Err(startup_scene_error("it climbs out of the asset directory"));
        }
        if pill_engine::asset_metadata::checked_relative(scene_path).is_err() {
            return Err(startup_scene_error(
                "it is not a plain path below the asset directory",
            ));
        }
        Ok(Some(scene_path.to_string()))
    }

    /// The `host.renderer` value a posture resolves: the editor ignores the
    /// override and follows the project's enabled modules, while every other
    /// posture uses the value as written.
    fn renderer_setting_for_posture(
        load_editor_crates: bool,
        setting: Option<&str>,
    ) -> Option<&str> {
        if load_editor_crates {
            return None;
        }
        setting
    }

    /// Resolves the project's renderer from its enabled modules, or from the
    /// `host.renderer` value when it names one.
    ///
    /// A renderer is an enabled module whose manifest names the data crate it
    /// draws with ([`RENDERER_DATA_TAG`]). One renderer is the answer; two is
    /// an error naming both; none means headless. A named renderer must be
    /// listed and enabled; its data crate need not be, because
    /// [`Self::effective_enabled_modules`] adds it.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::InvalidExtensionName`] for a name that is not a
    /// crate directory, [`ConfigError::RendererNotEnabled`] when the named
    /// renderer is not in the enabled list,
    /// [`ConfigError::ExtensionDirectoryMissing`] when a crate has no folder,
    /// [`ConfigError::RendererDataTagMissing`] when the renderer
    /// names no data crate, and [`ConfigError::MultipleRenderers`] when the
    /// project enables two.
    fn resolve_renderer(
        setting: Option<&str>,
        enabled_modules: &[String],
        extensions_root: &Path,
    ) -> Result<Option<RendererSelection>, ConfigError> {
        let requested_renderer = setting.map(str::trim).unwrap_or_default();
        if requested_renderer == NO_RENDERER {
            return Ok(None);
        }
        let is_module_enabled = |name: &str| enabled_modules.iter().any(|module| module == name);
        let renderer_name = if requested_renderer.is_empty() {
            let mut renderers: Vec<&str> = Vec::new();
            for module in enabled_modules {
                let Some(location) = find_extension_crate(extensions_root, module) else {
                    continue;
                };
                if declared_pill_tag(
                    &location.directory_under(extensions_root),
                    RENDERER_DATA_TAG,
                )
                .is_some()
                {
                    renderers.push(module.as_str());
                }
            }
            match renderers.as_slice() {
                [] => return Ok(None),
                [only] => *only,
                [first, second, ..] => {
                    return Err(ConfigError::MultipleRenderers {
                        first: (*first).to_string(),
                        second: (*second).to_string(),
                    });
                }
            }
        } else {
            if !is_valid_module_directory_name(requested_renderer) {
                return Err(ConfigError::InvalidExtensionName {
                    name: requested_renderer.to_string(),
                });
            }
            if !is_module_enabled(requested_renderer) {
                return Err(ConfigError::RendererNotEnabled {
                    name: requested_renderer.to_string(),
                });
            }
            requested_renderer
        };
        let Some(renderer_location) = find_extension_crate(extensions_root, renderer_name) else {
            return Err(ConfigError::ExtensionDirectoryMissing {
                name: renderer_name.to_string(),
            });
        };
        let data_crate = declared_pill_tag(
            &renderer_location.directory_under(extensions_root),
            RENDERER_DATA_TAG,
        )
        .ok_or_else(|| ConfigError::RendererDataTagMissing {
            name: renderer_name.to_string(),
        })?;
        Ok(Some(RendererSelection {
            renderer: renderer_name.to_string(),
            data_crate,
        }))
    }

    /// The modules a run actually loads: the ones the project lists, plus the
    /// data crate each listed module declares in its own manifest.
    ///
    /// A renderer names the crate it draws with ([`RENDERER_DATA_TAG`]), so a
    /// project lists the renderer and gets that crate with it. Listing the
    /// crate too stays legal: it is already in the list and is not added twice.
    /// `host.renderer: none` adds nothing, because a run that draws with no
    /// renderer has no use for one.
    ///
    /// A name that no extension folder holds is left for
    /// [`Self::resolve_extensions`] to refuse with its own error.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::RendererDataCrateDisabled`] when a listed module
    /// draws with a crate the project turns off.
    fn effective_enabled_modules(
        renderer_setting: Option<&str>,
        enabled_modules: &[String],
        disabled_modules: &[String],
        extensions_root: &Path,
    ) -> Result<Vec<String>, ConfigError> {
        if renderer_setting.map(str::trim) == Some(NO_RENDERER) {
            return Ok(enabled_modules.to_vec());
        }
        let mut effective_modules = enabled_modules.to_vec();
        for module_name in enabled_modules {
            let Some(location) = find_extension_crate(extensions_root, module_name) else {
                continue;
            };
            let Some(data_crate) = declared_pill_tag(
                &location.directory_under(extensions_root),
                RENDERER_DATA_TAG,
            ) else {
                continue;
            };
            if data_crate == module_name.trim() {
                continue;
            }
            if disabled_modules
                .iter()
                .any(|disabled_name| disabled_name.trim() == data_crate)
            {
                return Err(ConfigError::RendererDataCrateDisabled {
                    name: module_name.clone(),
                    data_crate,
                });
            }
            if !effective_modules
                .iter()
                .any(|name| name.trim() == data_crate)
            {
                effective_modules.push(data_crate);
            }
        }
        Ok(effective_modules)
    }

    /// The module load order: the renderer's data crate first, when a renderer
    /// is selected, then the settings' own list without it.
    ///
    /// First because extensions and the project may use its components. A
    /// project that also lists the data crate gets it once, not twice.
    fn module_names_with_renderer_data(
        renderer_data: Option<&str>,
        listed_module_names: &[String],
    ) -> Vec<String> {
        let Some(data_crate_name) = renderer_data else {
            return listed_module_names.to_vec();
        };
        std::iter::once(data_crate_name.to_string())
            .chain(
                listed_module_names
                    .iter()
                    .filter(|listed_name| listed_name.trim() != data_crate_name)
                    .cloned(),
            )
            .collect()
    }

    /// Resolves the settings file's module names against the extension folders
    /// under `extensions/`.
    ///
    /// Split from [`Self::from_environment`] so the validation is testable
    /// without changing the process's working directory. No test in this crate
    /// does that, and it would race the parallel test threads. The checks run
    /// in the order their errors matter: a name that is not a crate directory
    /// is refused before anything is derived from it, a repeated name before a
    /// second copy of the module could load, and a missing folder before the
    /// module is configured at all.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::InvalidExtensionName`],
    /// [`ConfigError::EditorCrateListed`] or
    /// [`ConfigError::DuplicateExtensionName`] for a bad entry, and
    /// [`ConfigError::ExtensionDirectoryMissing`] when no folder holds the
    /// crate.
    fn resolve_extensions(
        module_names: &[String],
        extensions_root: &Path,
    ) -> Result<Vec<ExtensionConfig>, ConfigError> {
        let mut seen_names: HashSet<&str> = HashSet::new();
        let mut extension_configs = Vec::new();
        for name in module_names {
            let name = name.trim();
            if !is_valid_module_directory_name(name) {
                return Err(ConfigError::InvalidExtensionName {
                    name: name.to_string(),
                });
            }
            if name.ends_with(EDITOR_CRATE_SUFFIX) {
                return Err(ConfigError::EditorCrateListed {
                    name: name.to_string(),
                });
            }
            if !seen_names.insert(name) {
                return Err(ConfigError::DuplicateExtensionName {
                    name: name.to_string(),
                });
            }
            let Some(location) = find_extension_crate(extensions_root, name) else {
                return Err(ConfigError::ExtensionDirectoryMissing {
                    name: name.to_string(),
                });
            };
            let extension = ExtensionConfig::workspace_member(&location);
            extension.validate()?;
            extension_configs.push(extension);
        }
        Ok(extension_configs)
    }

    /// Returns the editor crates an editor host loads, in load order, and the
    /// names of the editor-only ones.
    ///
    /// First the editor crate of each folder in `runtime_folders` that has one,
    /// in that order. A folder loads its editor crate once, after its runtime
    /// crates. Then every editor-only folder - a folder whose only crate is its
    /// editor crate - in name order, each loaded when its frontend tag allows.
    /// A folder without an editor crate contributes nothing, silently.
    /// Bookkeeping folders (`_...`) are never searched. The second half of the
    /// return names the editor-only crates, which an editor host may load
    /// without failing setup (`HostConfig::first_load_optional`).
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::RetiredEditorFrontend`] when an editor crate is
    /// tagged for the retired `pill_ui` frontend.
    fn resolve_editor_crates(
        runtime_folders: &[String],
        extensions_root: &Path,
        editor_frontend: &str,
    ) -> Result<(Vec<ExtensionConfig>, Vec<String>), ConfigError> {
        let crate_locations = extension_crate_locations(extensions_root);
        let find_editor_crate_in = |folder: &str| {
            crate_locations
                .iter()
                .find(|location| location.folder == folder && location.is_editor_crate)
        };
        // A crate tagged for another editor frontend is left out; an untagged
        // one loads under every editor frontend. The `pill_ui` tag is refused
        // rather than skipped: no host runs that frontend, so skipping the
        // crate would silently drop its editor part.
        let should_load_editor_crate =
            |editor_crate: &ExtensionCrateLocation| match declared_editor_frontend(
                &editor_crate.directory_under(extensions_root),
            ) {
                Some(frontend_tag) if frontend_tag == RETIRED_EDITOR_FRONTEND => {
                    Err(ConfigError::RetiredEditorFrontend {
                        name: editor_crate.package_name.clone(),
                    })
                }
                Some(frontend_tag) => Ok(frontend_tag == editor_frontend),
                None => Ok(true),
            };
        let mut editor_crates: Vec<&ExtensionCrateLocation> = Vec::new();
        for folder in runtime_folders {
            let Some(editor_crate) = find_editor_crate_in(folder) else {
                continue;
            };
            if !editor_crates.contains(&editor_crate) && should_load_editor_crate(editor_crate)? {
                editor_crates.push(editor_crate);
            }
        }
        // Editor-only folders: the editor crate is the folder's only crate.
        let mut editor_only_crate_names: Vec<String> = Vec::new();
        for editor_crate in crate_locations
            .iter()
            .filter(|location| location.is_editor_crate)
        {
            if editor_crates.contains(&editor_crate) {
                continue;
            }
            if !should_load_editor_crate(editor_crate)? {
                continue;
            }
            let holds_runtime_crate = crate_locations.iter().any(|location| {
                location.folder == editor_crate.folder && !location.is_editor_crate
            });
            if !holds_runtime_crate {
                editor_crates.push(editor_crate);
                editor_only_crate_names.push(editor_crate.package_name.clone());
            }
        }
        let editor_crate_configs = editor_crates
            .into_iter()
            .map(ExtensionConfig::workspace_member)
            .collect();
        Ok((editor_crate_configs, editor_only_crate_names))
    }

    /// Returns the editor's own modules an editor host of `editor_frontend`
    /// loads, in directory name order.
    ///
    /// An editor module is a crate directly under `editor_root` whose manifest
    /// tags an editor frontend. An untagged crate there (an executable, the
    /// shared core) is not a module, and a crate tagged for another frontend
    /// loads only under that one. The `generated/` folder holds the wrappers
    /// and is never searched.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::RetiredEditorFrontend`] when a crate is tagged for
    /// the retired `pill_ui` frontend.
    fn resolve_editor_modules(
        editor_root: &Path,
        editor_frontend: &str,
    ) -> Result<Vec<ExtensionConfig>, ConfigError> {
        let mut directory_names: Vec<String> = std::fs::read_dir(editor_root)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| entry.path().is_dir())
                    .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
                    .filter(|directory_name| directory_name != GENERATED_DIRECTORY)
                    .collect()
            })
            .unwrap_or_default();
        directory_names.sort();
        let mut editor_modules = Vec::new();
        for directory_name in directory_names {
            let directory = editor_root.join(&directory_name);
            let Some(package_name) = declared_package_name(&directory) else {
                continue;
            };
            match declared_editor_frontend(&directory) {
                Some(frontend_tag) if frontend_tag == RETIRED_EDITOR_FRONTEND => {
                    return Err(ConfigError::RetiredEditorFrontend { name: package_name });
                }
                Some(frontend_tag) if frontend_tag == editor_frontend => {
                    editor_modules.push(ExtensionConfig::editor_module(
                        &directory_name,
                        &package_name,
                    ));
                }
                _ => {}
            }
        }
        Ok(editor_modules)
    }
}

impl From<ProjectModuleConfig> for HostConfig {
    /// Runs one project with no extensions.
    ///
    /// Lets an embedder that holds a [`ProjectModuleConfig`] wrap it without
    /// naming every host field.
    fn from(project: ProjectModuleConfig) -> Self {
        Self {
            name: project.name.clone(),
            project_directory: None,
            build_binary_name: project.name.clone(),
            project,
            extensions: Vec::new(),
            load_editor_crates: false,
            first_load_optional: Vec::new(),
            renderer: None,
            renderer_data: None,
            scope_profiling: None,
            asset_directory: None,
            project_editor: None,
            settings: ProjectSettings::default(),
            wrappers: Vec::new(),
        }
    }
}

impl ProjectModuleConfig {
    /// Checks that the configuration is internally consistent.
    ///
    /// Every field that must be non-empty is checked, and the first violation
    /// returns at once so callers can fix one problem at a time.
    ///
    /// # Errors
    ///
    /// Returns a typed [`ConfigError`] naming the first invalid field.
    pub fn validate(&self) -> Result<(), ConfigError> {
        // Step 1: Reject an empty name so log messages never reference a blank module.
        if self.name.is_empty() {
            return Err(ConfigError::EmptyModuleName);
        }
        // Step 2: Reject an empty watch directory so the watcher has a real path to monitor.
        if self.watch_directory.is_empty() {
            return Err(ConfigError::EmptyWatchDirectory);
        }
        // Step 3: Reject an empty build command so the runner never spawns a bare process.
        if self.build_command.is_empty() {
            return Err(ConfigError::EmptyBuildCommand);
        }
        Ok(())
    }

    /// Assembles the module configuration from an explicit workspace-relative
    /// project path.
    ///
    /// The backend comes from the directory contents (`Cargo.toml` selects the
    /// native Rust backend, a `*.csproj` the managed C# one), and every path,
    /// command and assembly name is derived from the project manifest.
    /// `csharp_configuration` is the MSBuild configuration a C# project is
    /// built in, from [`csharp_build_configuration`]; a Rust project ignores
    /// it. [`HostConfig::from_environment`] uses this entry point to apply the
    /// `PROJECT_PATH` value.
    ///
    /// # Errors
    ///
    /// Returns a [`ConfigError`] when the directory cannot be inspected, no
    /// supported manifest exists, or a manifest field cannot be read.
    fn from_path(project_path: &str, csharp_configuration: &str) -> Result<Self, ConfigError> {
        // Step 1: Resolve the directory against the engine workspace root, not
        // the working directory. A launcher that sets its own working directory
        // (`dx serve` runs the editor from `pill_editor/`) would otherwise
        // resolve the project, and the `extensions/` directory beside it, to
        // directories that do not exist.
        let workspace_root = engine_workspace_root()?;
        let project_root = workspace_root.join(project_path);
        if !project_root.is_dir() {
            return Err(ConfigError::ProjectDirectoryMissing {
                path: project_path.to_string(),
            });
        }

        // Step 2: Detect the backend from the manifest files in the directory.
        let cargo_manifest = project_root.join("Cargo.toml");
        if cargo_manifest.is_file() {
            return Self::native_from_manifest(&workspace_root, project_path, &cargo_manifest);
        }
        let csproj_manifest = find_csproj_manifest(&project_root)?;
        Self::csharp_from_manifest(project_path, &csproj_manifest, csharp_configuration)
    }

    /// Derives a native shared-library configuration from a `Cargo.toml`.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::ProjectManifestReadFailed`] or
    /// [`ConfigError::ProjectPackageNameMissing`], plus the errors
    /// [`materialize_host_project_member`] reports while it writes the
    /// generated member.
    fn native_from_manifest(
        workspace_root: &Path,
        project_path: &str,
        manifest_path: &Path,
    ) -> Result<Self, ConfigError> {
        // Step 1: Read the manifest to discover the package and library names.
        let manifest_text = std::fs::read_to_string(manifest_path).map_err(|source| {
            ConfigError::ProjectManifestReadFailed {
                path: manifest_path.display().to_string(),
                source,
            }
        })?;
        let package_name =
            manifest_string_value(&manifest_text, "package", "name").ok_or_else(|| {
                ConfigError::ProjectPackageNameMissing {
                    path: manifest_path.display().to_string(),
                }
            })?;
        let library_name = manifest_string_value(&manifest_text, "lib", "name")
            .unwrap_or_else(|| package_name.clone());

        // Step 2: Write a workspace member for the project so it compiles
        // against the engine workspace (one Cargo.lock, one target directory,
        // one crate-metadata set). This is what keeps `pill_spline::Spline`
        // the same type in the project DLL and in the extension DLLs. The
        // member is generated under `projects_generated/` and found by the
        // `projects_generated/*` glob, so the workspace manifest never names
        // the project.
        materialize_host_project_member(workspace_root, project_path, &package_name)?;

        // Step 3: Derive the source watch directory and the build output
        // location. Sources are watched in place at the real project path,
        // while the built artifact appears in the workspace target directory.
        let watch_directory = format!("{project_path}/src");
        // The artifact goes into the private build tree that host-spawned
        // builds write into (see [`module_build_artifact_directory`]). It never
        // goes into the shared `target/<profile>`, which holds the engine
        // dylibs the host binary maps.
        let output_subdirectory = module_build_artifact_directory();

        // Step 4: Build the Cargo command. The project is a workspace member,
        // so the build selects it by package name from the workspace root. It
        // inherits the workspace's `-C prefer-dynamic` rustflags, matching the
        // extensions, because a shared crate keeps one metadata identity
        // (and therefore one `TypeId`) only when every side is compiled with
        // the same inputs.
        //
        // The command selects the generated member, not the project package it
        // was copied from. The two are distinct packages so a shipping binary
        // can link the project directly without colliding with this one. The
        // mirrored engine features - the package-qualified `development`
        // feature among them - are applied by [`host_cargo_command`].
        let build_command =
            host_cargo_command(&[format!("{HOST_PROJECT_MEMBER_PREFIX}{package_name}")]);

        Ok(Self {
            name: package_name,
            manifest_path: Some(format!("{project_path}/Cargo.toml")),
            watch_directory,
            build_command,
            build_environment: spawned_build_environment(),
            backend: ProjectModuleBackend::NativeLibrary {
                library_name,
                output_subdirectory,
            },
        })
    }

    /// Derives a managed C# configuration from a `.csproj` manifest, built in
    /// the MSBuild configuration `build_configuration` (`Debug` or `Release`).
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::ProjectManifestMissing`] when the file name has
    /// no stem, and [`ConfigError::EngineWorkspaceRootUndetermined`] when the
    /// workspace root cannot be derived.
    fn csharp_from_manifest(
        project_path: &str,
        csproj_path: &Path,
        build_configuration: &str,
    ) -> Result<Self, ConfigError> {
        // Step 1: The assembly name follows the project file name.
        let project_assembly_name = csproj_path
            .file_stem()
            .and_then(OsStr::to_str)
            .ok_or_else(|| ConfigError::ProjectManifestMissing {
                path: csproj_path.display().to_string(),
            })?
            .to_string();

        // Step 2: Derive the source watch directory, build command, and output.
        // The runtime and the project share one configuration because the
        // project build is what builds the runtime, as its project reference.
        let watch_directory = format!("{project_path}/src");
        let project_output_subdirectory =
            format!("{project_path}/bin/{build_configuration}/{CSHARP_TARGET_FRAMEWORK}");
        let runtime_output_subdirectory = format!(
            "{CSHARP_RUNTIME_PROJECT_SUBDIRECTORY}/bin/{build_configuration}/{CSHARP_TARGET_FRAMEWORK}"
        );
        // `PillEngineRoot` tells the project where the engine's shared C# build
        // (`csharp/Pill.CSharp.props`) is, so a project's location below the
        // repository is not baked into its `.csproj`.
        let engine_root = engine_workspace_root()?;
        let build_command = vec![
            "dotnet".to_string(),
            "build".to_string(),
            format!("{project_path}/{project_assembly_name}.csproj"),
            "-c".to_string(),
            build_configuration.to_string(),
            format!(
                "-p:PillEngineRoot={}/",
                engine_root.display().to_string().replace('\\', "/")
            ),
            "--nologo".to_string(),
        ];

        Ok(Self {
            name: project_assembly_name.clone(),
            manifest_path: None,
            watch_directory,
            build_command,
            // The managed build never invokes rustc, so it needs no overrides.
            build_environment: Vec::new(),
            backend: ProjectModuleBackend::CSharp(CSharpModuleConfig::new(
                CSHARP_RUNTIME_ASSEMBLY_NAME,
                runtime_output_subdirectory,
                project_assembly_name,
                project_output_subdirectory,
            )),
        })
    }
}

// =============================================================================
// Free functions
// =============================================================================

/// Cargo profile *name* matching [`HOST_PROFILE_DIRECTORY`].
///
/// Cargo names the default profile `dev` but writes it into `target/debug`;
/// every other profile's directory is its own name. This is the only place
/// the two vocabularies are reconciled.
///
/// Module builds must use the host's profile. A host and a module built with
/// different profiles resolve different crate-metadata hashes, so the module's
/// exports do not match what the host looks up. `LoadLibrary` then fails with
/// "The specified procedure could not be found" and does not say which crate
/// disagreed.
pub(crate) fn host_profile_name() -> &'static str {
    profile_name_for_directory(HOST_PROFILE_DIRECTORY)
}

/// The `--target` triple host-spawned builds must pass, when the host itself
/// was built with one.
pub(crate) fn host_target_triple() -> Option<&'static str> {
    if HOST_TARGET_TRIPLE.is_empty() {
        None
    } else {
        Some(HOST_TARGET_TRIPLE)
    }
}

/// Maps a cargo profile *directory* to the profile *name* that produces it.
///
/// Split out from [`host_profile_name`] so the mapping is testable without
/// rebuilding the host under every profile.
fn profile_name_for_directory(directory: &str) -> &str {
    // The one profile whose directory and name differ. `test` and `bench`
    // builds also write into `debug`, but those profiles apply to test and
    // benchmark targets, never to the host executables this name is used for.
    if directory == "debug" {
        "dev"
    } else {
        directory
    }
}

/// Whether a cargo profile enables link-time optimization, the one case where
/// a host-spawned build must drop the workspace's `-C prefer-dynamic` rustflag.
///
/// rustc refuses `prefer-dynamic` combined with `lto = "fat"` outright
/// ("cannot prefer dynamic linking when performing LTO"), so a host running
/// with an LTO profile has to clear the flag for every build it spawns. Every
/// other profile - `dev`, and launcher-injected dev-like profiles such as the
/// dioxus CLI's `desktop-dev` - keeps `prefer-dynamic`. That flag is what
/// makes modules dynamic: they import the one shared `pill_core.dll` instead
/// of embedding a private engine copy.
fn profile_uses_lto(profile: &str) -> bool {
    // The workspace manifest sets `lto = "fat"` on `release` and everything
    // that inherits from it. Custom profiles that inherit `dev` (for example
    // the dioxus CLI's `desktop-dev`) deliberately stay out of this list.
    matches!(profile, "release" | "release-fast" | "release-with-debug")
}

/// Whether this host binary is running as an app launched by the dioxus CLI.
///
/// `dx serve` and `dx run` set `DIOXUS_CLI_ENABLED` (plus `DIOXUS_BUILD_ID`
/// and friends) on the environment of every app they build and launch
/// (dioxus-cli `build/builder.rs`, `child_environment_variables`); a plain
/// `cargo run` never sets it. That is what separates the dx-built editor -
/// whose engine dylibs carry dx's workspace-wrapper hash - from every other
/// host. [`crate::build_runner::apply_cargo_host_overrides`] reads it too,
/// because it keeps the cargo anchor for editor hosts and dx-launched hosts:
/// the editor's renderer graph must be present when project modules are
/// built, and under dx its macro graph adds features to proc-macro units that
/// the engine manifests cannot list.
pub(crate) fn running_under_dioxus_cli() -> bool {
    env::var_os(DIOXUS_CLI_ENABLED_ENVIRONMENT).is_some()
}

/// Turns a path into a full real path without the Windows `\\?\` verbatim prefix.
///
/// `std::fs::canonicalize` returns `\\?\C:\...` on Windows; dx canonicalizes
/// its own executable with `dunce` (which strips the prefix), and the two
/// strings must be byte-identical or cargo's metadata hash will not agree.
pub(crate) fn canonicalize_plain(path: &Path) -> Option<PathBuf> {
    let canonical = std::fs::canonicalize(path).ok()?;
    let canonical_text = canonical.to_string_lossy();
    let plain_text = canonical_text
        .strip_prefix(r"\\?\")
        .unwrap_or(&canonical_text);
    Some(PathBuf::from(plain_text))
}

/// The project directory a start reports: the path joined onto the workspace
/// root, turned into a full real path when it exists, so `..` segments and
/// symlinks do not reach the log.
///
/// A directory that does not resolve keeps the joined path. That path is still
/// absolute because the workspace root is.
fn resolved_project_directory(workspace_root: &Path, project_path: &str) -> PathBuf {
    let joined = workspace_root.join(project_path);
    canonicalize_plain(&joined).unwrap_or(joined)
}

/// Canonical path of the `dx` executable that launched this host, if any.
///
/// dx builds by setting `RUSTC_WORKSPACE_WRAPPER` to its own canonical
/// executable path (dioxus-cli `build/request.rs`, `cargo_build_command`),
/// and cargo folds that exact path into the `-C metadata` hash of workspace
/// member crates (cargo `compiler/build_runner/compilation_files.rs`,
/// `compute_metadata`). Host-spawned builds must use the same path string for
/// their member crates to hash identically to the editor's. This function
/// therefore finds dx the same way dx finds itself: it prefers a wrapper value
/// already recorded in the environment, and otherwise looks `dx` up on `PATH`
/// and canonicalizes it. The result is cached because it is read for every
/// spawned build.
fn dioxus_executable_path() -> Option<&'static Path> {
    static DIOXUS_EXECUTABLE_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIOXUS_EXECUTABLE_PATH
        .get_or_init(|| {
            // A launcher may already have set the wrapper (or dx may have left
            // it in the environment); reuse it rather than guessing on PATH.
            if let Some(recorded_wrapper) = env::var_os(RUSTC_WORKSPACE_WRAPPER_ENVIRONMENT) {
                let recorded_path = PathBuf::from(recorded_wrapper);
                return canonicalize_plain(&recorded_path).or(Some(recorded_path));
            }
            let executable_name = if cfg!(windows) { "dx.exe" } else { "dx" };
            for directory in env::split_paths(&env::var_os("PATH")?) {
                let candidate_executable = directory.join(executable_name);
                if candidate_executable.is_file() {
                    return canonicalize_plain(&candidate_executable);
                }
            }
            None
        })
        .as_deref()
}

/// Directory dx's wrapper writes captured member rustc invocations into.
///
/// dx acts as a rustc wrapper only when `DX_RUSTC` names a directory. It
/// records one JSON file per member crate there (this host never reads them
/// back) and then runs the real `rustc`. A private temp directory keeps these
/// host-driven captures out of dx's own `target/dx/.captured-args` scope,
/// which `dx serve` reads for its own thin-rebuild replay.
fn dioxus_wrapper_args_directory() -> PathBuf {
    std::env::temp_dir().join("pill-host-dx-rustc-args")
}

/// Environment every host-spawned cargo build needs, on top of the host's own.
///
/// The entries keep the spawned build's crate metadata byte-identical to the
/// running host binary. `RUSTFLAGS` is cleared for LTO profiles, where the
/// workspace's `-C prefer-dynamic` cannot survive (rustc rejects the pairing),
/// and as the fail-safe below. It is the only lever, because cargo MERGES
/// `build.rustflags` arrays, so an explicit empty `RUSTFLAGS` wins.
///
/// Under the dioxus CLI the build also copies dx's `RUSTC_WORKSPACE_WRAPPER`:
/// dx wraps every member's rustc invocation through its own binary, cargo folds
/// that path into the member crates' `-C metadata`, and registry crates are
/// unaffected. dx intercepts linker-driver invocations only, and host builds
/// link through `link.exe`, so member compiles reach the real `rustc`.
///
/// Fail-safe: under dx with an unresolvable wrapper path, `prefer-dynamic` is
/// dropped too and modules stay static. A static module loads whatever the
/// wrapper hash is, where a dynamic one fails with os error 127.
pub(crate) fn spawned_build_environment() -> Vec<(String, String)> {
    let mut environment = Vec::new();
    let is_under_dioxus_cli = running_under_dioxus_cli();
    let wrapper_mirrored = is_under_dioxus_cli && dioxus_executable_path().is_some();
    if profile_uses_lto(host_profile_name()) || (is_under_dioxus_cli && !wrapper_mirrored) {
        environment.push(("RUSTFLAGS".to_string(), String::new()));
    }
    if wrapper_mirrored {
        if let Some(executable_path) = dioxus_executable_path() {
            environment.push((
                RUSTC_WORKSPACE_WRAPPER_ENVIRONMENT.to_string(),
                executable_path.display().to_string(),
            ));
            environment.push((
                DX_RUSTC_WRAPPER_ENVIRONMENT.to_string(),
                dioxus_wrapper_args_directory().display().to_string(),
            ));
        }
    }
    environment
}

/// Workspace-relative directory cargo wrote this host's profile into.
///
/// Used as the host's own artifact location, so the host looks for the engine
/// dylibs it maps where its own profile put them rather than always in
/// `target/debug`. A host built with `--target` (the dioxus CLI) lives under
/// `target/<triple>/<profile>`; a native one under `target/<profile>`.
pub(crate) fn host_target_directory() -> String {
    match host_target_triple() {
        Some(triple) => format!("target/{triple}/{HOST_PROFILE_DIRECTORY}"),
        None => format!("target/{HOST_PROFILE_DIRECTORY}"),
    }
}

/// Profile subdirectory inside [`MODULE_BUILD_TARGET_DIRECTORY`] where cargo
/// writes a host-spawned build's artifacts: `target/hot/build/debug` for a
/// native dev host, and `target/hot/build/x86_64-pc-windows-msvc/desktop-dev`
/// under the dioxus CLI, which builds with an explicit `--target`.
pub(crate) fn module_build_artifact_directory() -> String {
    match host_target_triple() {
        Some(triple) => {
            format!("{MODULE_BUILD_TARGET_DIRECTORY}/{triple}/{HOST_PROFILE_DIRECTORY}")
        }
        None => format!("{MODULE_BUILD_TARGET_DIRECTORY}/{HOST_PROFILE_DIRECTORY}"),
    }
}

/// Reads a required configuration variable or reports it as missing.
///
/// # Errors
///
/// Returns [`ConfigError::MissingEnvironmentVariable`] when the variable is
/// absent, so callers can fix the launch environment in one step.
fn required_environment(environment_variable: &'static str) -> Result<String, ConfigError> {
    env::var(environment_variable).map_err(|_| ConfigError::MissingEnvironmentVariable {
        variable: environment_variable,
    })
}

/// Whether host-driven cargo builds should emit a timing report.
///
/// [`host_cargo_command`] reads the variable, and the analytics collector
/// reads the report cargo then writes, so the flag cannot be set on one side
/// and silently unread on the other.
pub(crate) fn cargo_timings_enabled() -> bool {
    std::env::var_os(CARGO_TIMINGS_ENVIRONMENT_VARIABLE).is_some()
}

/// Builds the host's cargo command for one or more selected packages.
///
/// Every host-spawned build - a single extension wrapper, the native project
/// member, or the startup batch - assembles its command here. The order -
/// package selections, `--offline`, the host's profile, the optional timings
/// flag, the package-qualified hot-patch feature - therefore cannot drift
/// between a per-module build and the batch. `--offline` avoids the `~/.cargo`
/// package cache lock rust-analyzer can hold. The profile is explicit because
/// a release host loading a debug module fails inside `LoadLibrary` on
/// mismatched crate-metadata hashes.
///
/// The engine core's symbol names hash its features. A module built without
/// `development` imports names `pill_engine_core.dll` does not export, and its
/// own `register_system` creates no dispatch slot, so every patch is refused
/// with "no hot-patchable system registered". The feature is package-qualified
/// because one invocation may select several packages. The host's other engine
/// features travel through [`crate::build_runner::apply_cargo_host_overrides`].
pub(crate) fn host_cargo_command(packages: &[String]) -> Vec<String> {
    let mut command = vec!["cargo".to_string(), "build".to_string()];
    for package in packages {
        command.push("--package".to_string());
        command.push(package.clone());
    }
    command.push("--offline".to_string());
    command.push("--profile".to_string());
    command.push(host_profile_name().to_string());
    if cargo_timings_enabled() {
        command.push("--timings".to_string());
    }
    command.push("--features".to_string());
    command.push("pill_engine/development".to_string());
    command
}

/// The MSBuild configuration a `host.csharp_profile` value builds.
///
/// The value is matched without regard to case. The result is in MSBuild's own
/// spelling, because it also names the output directory the host loads from.
/// An empty value means the default, `debug`.
///
/// # Errors
///
/// Returns [`ConfigError::InvalidCSharpProfile`] naming `settings_path` for any
/// other value, rather than falling back. A mistyped `release` that silently
/// built `Debug` would leave a measurement running unoptimized code with no
/// hint why.
fn csharp_build_configuration(
    profile: &str,
    settings_path: &Path,
) -> Result<&'static str, ConfigError> {
    let requested_profile = profile.trim();
    if requested_profile.is_empty() {
        return Ok(CSHARP_PROFILES[0].1);
    }
    CSHARP_PROFILES
        .into_iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(requested_profile))
        .map(|(_, configuration)| configuration)
        .ok_or_else(|| ConfigError::InvalidCSharpProfile {
            path: settings_path.display().to_string(),
            profile: requested_profile.to_string(),
        })
}

/// Directory holding the engine workspace: the base every stored relative path
/// is resolved against.
///
/// The value is taken from this crate's own build location, a compile-time
/// fact, rather than from the process's working directory. The dioxus CLI runs
/// the editor with `pill_editor/` as its working directory, which would
/// otherwise resolve `extensions/` under the editor crate and fail with
/// [`ConfigError::ExtensionDirectoryMissing`].
///
/// # Errors
///
/// Returns [`ConfigError::EngineWorkspaceRootUndetermined`] when the manifest
/// directory has no parent.
pub(crate) fn engine_workspace_root() -> Result<PathBuf, ConfigError> {
    // Two levels up, because this crate sits two directories below the root it
    // is looking for: `hosting/pill_development_host` -> `hosting` -> the workspace root.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or(ConfigError::EngineWorkspaceRootUndetermined)
}

/// Finds a `.csproj` manifest inside a project directory.
///
/// Returns the first `.csproj` the directory lists.
///
/// # Errors
///
/// Returns [`ConfigError::ProjectDirectoryMissing`] when the directory cannot
/// be listed and [`ConfigError::ProjectManifestMissing`] when no `.csproj`
/// file is found.
fn find_csproj_manifest(project_root: &Path) -> Result<PathBuf, ConfigError> {
    let entries =
        std::fs::read_dir(project_root).map_err(|_| ConfigError::ProjectDirectoryMissing {
            path: project_root.display().to_string(),
        })?;
    for entry in entries {
        let entry = entry.map_err(|_| ConfigError::ProjectDirectoryMissing {
            path: project_root.display().to_string(),
        })?;
        let entry_path = entry.path();
        if entry_path.extension() == Some(OsStr::new("csproj")) {
            return Ok(entry_path);
        }
    }
    Err(ConfigError::ProjectManifestMissing {
        path: project_root.display().to_string(),
    })
}

/// Reads a string value out of one section of a TOML manifest.
///
/// Used only for the handful of fields the host infers from a `Cargo.toml`
/// (the package name and the library name). A manifest that does not parse
/// therefore answers `None`, exactly like a missing key. The same manifest is
/// parsed again, with the error reported, when the workspace member is
/// written.
fn manifest_string_value(manifest_text: &str, section: &str, key: &str) -> Option<String> {
    let document = manifest_text.parse::<DocumentMut>().ok()?;
    document
        .get(section)?
        .as_table()?
        .get(key)?
        .as_str()
        .map(str::to_string)
}

#[cfg(feature = "rendering")]
impl ProjectModuleConfig {
    /// The source directories of the extension crates the project links but none of `modules` is.
    pub(crate) fn linked_sources(
        &self,
        workspace_root: &Path,
        modules: &[ExtensionConfig],
    ) -> Vec<(String, String)> {
        let manifest = self.manifest_path.as_deref().map(Path::new);
        let Some(directory) = manifest.and_then(Path::parent) else {
            return Vec::new();
        };
        let names: Vec<&str> = modules.iter().map(|module| module.name.as_str()).collect();
        linked_crate_source_directories(workspace_root, &directory.to_string_lossy(), &names)
    }
}

/// Whether the project manifest declares a direct dependency on `crate_name`.
///
/// Reads the project's manifest again at runtime because the decision depends
/// on the module that just changed, which is only known during the frame loop.
/// A missing or unreadable manifest counts as "no dependency", so a transient
/// filesystem state can never force the project through an extra reload.
pub(crate) fn project_depends_on_crate(
    workspace_root: &Path,
    project: &ProjectModuleConfig,
    crate_name: &str,
) -> bool {
    // Only a native Rust project can link an extension crate; a managed
    // project cannot reference it, so it never needs this reload.
    if !matches!(project.backend, ProjectModuleBackend::NativeLibrary { .. }) {
        return false;
    }
    let Some(manifest_path) = &project.manifest_path else {
        return false;
    };
    let Ok(manifest_text) = std::fs::read_to_string(workspace_root.join(manifest_path)) else {
        return false;
    };
    manifest_depends_on_crate(&manifest_text, crate_name)
}

/// Whether a `Cargo.toml` declares a dependency on `crate_name`.
///
/// Reads the document rather than scanning lines: a dependency may be an
/// inline table, a sub-table, renamed through `package = "..."`, or declared
/// under a target-specific table.
fn manifest_depends_on_crate(manifest_text: &str, crate_name: &str) -> bool {
    let Ok(document) = manifest_text.parse::<DocumentMut>() else {
        return false;
    };
    linking_dependency_tables(&document)
        .iter()
        .any(|table| declares_dependency(table, crate_name))
}

/// Every dependency table in `document`: the three linking tables at the top
/// level, and the same three under each `[target.<cfg>]` table.
fn linking_dependency_tables(document: &DocumentMut) -> Vec<&Table> {
    let mut tables = Vec::new();
    for section in LINKING_DEPENDENCY_TABLES {
        if let Some(table) = document.get(section).and_then(Item::as_table) {
            tables.push(table);
        }
    }
    if let Some(targets) = document.get("target").and_then(Item::as_table) {
        for (_, target) in targets.iter() {
            let Some(target_table) = target.as_table() else {
                continue;
            };
            for section in LINKING_DEPENDENCY_TABLES {
                if let Some(table) = target_table.get(section).and_then(Item::as_table) {
                    tables.push(table);
                }
            }
        }
    }
    tables
}

/// Whether one dependency table declares `crate_name`, directly or as the
/// `package` of a renamed entry.
fn declares_dependency(table: &Table, crate_name: &str) -> bool {
    table.iter().any(|(key, item)| {
        if key == crate_name {
            return true;
        }
        match item {
            Item::Value(Value::InlineTable(inline_table)) => {
                inline_table.get("package").and_then(Value::as_str) == Some(crate_name)
            }
            Item::Table(sub_table) => {
                sub_table.get("package").and_then(Item::as_str) == Some(crate_name)
            }
            _ => false,
        }
    })
}

/// The source directories of the crates `crate_directory` links by path, as
/// `(package name, workspace-relative directory)` pairs.
///
/// A module compiles the crates it depends on by path into its own image, so a
/// source save in one of them has to rebuild and reload the module too. The
/// host watches a module's own `src`; this adds the libraries it links, which
/// is what makes an edit in `pill_rendering_core` reach a running renderer.
///
/// Only crates that ship inside `extensions/` are listed. The engine's own
/// crates are linked by the host as well, so the host image would have to be
/// rebuilt with them: that is a host restart, not a module reload.
///
/// The list is read from the manifest every time a module starts, so adding a
/// path dependency needs no host change. `skip_packages` names crates the host
/// already watches as modules of their own, so their sources must not also
/// trigger a reload of a second module.
#[cfg(feature = "rendering")]
pub(crate) fn linked_crate_source_directories(
    workspace_root: &Path,
    crate_directory: &str,
    skip_packages: &[&str],
) -> Vec<(String, String)> {
    let crate_path = workspace_root.join(crate_directory);
    // Both sides are resolved through the filesystem, so a `..` in a `path`
    // dependency cannot make an outside crate look like one under
    // `extensions/`.
    let Ok(workspace_root) = workspace_root.canonicalize() else {
        return Vec::new();
    };
    let Ok(manifest_text) = std::fs::read_to_string(crate_path.join("Cargo.toml")) else {
        return Vec::new();
    };
    let Ok(document) = manifest_text.parse::<DocumentMut>() else {
        return Vec::new();
    };
    let mut linked_source_directories = Vec::new();
    for table in linking_dependency_tables(&document) {
        for (key, item) in table.iter() {
            let Some((package, dependency_path)) = path_dependency(key, item) else {
                continue;
            };
            if skip_packages.contains(&package.as_str()) {
                continue;
            }
            // The watch path is relative to the workspace root, so a module's
            // sources are named one way whatever the current directory is.
            let Ok(linked_path) = crate_path.join(dependency_path).canonicalize() else {
                continue;
            };
            let Ok(relative_directory) = linked_path.strip_prefix(&workspace_root) else {
                continue;
            };
            // Only crates that ship inside `extensions/`: the engine's own
            // crates are linked by the host too, so changing one needs a host
            // rebuild, not a module reload.
            if !relative_directory.starts_with(EXTENSION_DIRECTORY) {
                continue;
            }
            let sources_directory = relative_directory.join("src");
            if !workspace_root.join(&sources_directory).is_dir() {
                continue;
            }
            linked_source_directories.push((
                package,
                sources_directory.to_string_lossy().replace('\\', "/"),
            ));
        }
    }
    linked_source_directories
}

/// The package name and path of a dependency entry that links a crate by path.
///
/// A path dependency may be a table, an inline table, renamed through
/// `package = "..."`, or a plain version string that links nothing.
#[cfg(feature = "rendering")]
fn path_dependency(dependency_key: &str, dependency_item: &Item) -> Option<(String, String)> {
    let (package, dependency_path) = match dependency_item {
        Item::Value(Value::InlineTable(inline_table)) => (
            inline_table
                .get("package")
                .and_then(Value::as_str)
                .map(str::to_string),
            inline_table.get("path").and_then(Value::as_str),
        ),
        Item::Table(sub_table) => (
            sub_table
                .get("package")
                .and_then(Item::as_str)
                .map(str::to_string),
            sub_table.get("path").and_then(Item::as_str),
        ),
        _ => return None,
    };
    let dependency_path = dependency_path?;
    Some((
        package.unwrap_or_else(|| dependency_key.to_string()),
        dependency_path.to_string(),
    ))
}

/// Returns the theme path the project layer adds: the `editor.theme` value
/// when the entry names one, `editor/editor.theme` when the project ships that
/// file, and nothing otherwise.
///
/// The path is relative to the project's `res`. It is checked against the
/// editor theme scope when it loads, not here, so a file naming
/// `ui/x.theme` is refused at load rather than resolved.
pub fn resolve_editor_theme(
    project_directory: &Path,
    editor_settings: &EditorSettings,
) -> Option<String> {
    if let Some(path) = editor_settings.editor_theme.clone() {
        return Some(path);
    }
    project_directory
        .join(PROJECT_ASSET_DIRECTORY)
        .join("editor")
        .join("editor.theme")
        .is_file()
        .then(|| DEFAULT_EDITOR_THEME.to_string())
}

/// Whether `build_binary_name` is a safe artifact file base: letters, digits
/// and underscores only.
fn is_valid_build_binary_name(build_binary_name: &str) -> bool {
    !build_binary_name.is_empty()
        && build_binary_name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
}

/// Whether `module_directory_name` is a usable extension folder name.
///
/// The name becomes a path segment under `extensions/` and a cargo package
/// selector, so it is checked more strictly than `build_binary_name`. A
/// leading digit is refused, because crate folders start with a letter. `-`
/// is allowed, because real crate folders use it. Every other character -
/// path separators, spaces and dots - is rejected rather than placed into a
/// watch path.
fn is_valid_module_directory_name(module_directory_name: &str) -> bool {
    let mut characters = module_directory_name.chars();
    let Some(first_character) = characters.next() else {
        return false;
    };
    first_character.is_ascii_alphabetic()
        && characters.all(|character| {
            character.is_ascii_alphanumeric() || character == '_' || character == '-'
        })
}

/// Where one extension crate lives under `extensions/`, as its manifest
/// declares it.
///
/// Every question the host asks about an extension crate goes through this
/// record: which folder holds it, where its sources are, and whether it is its
/// folder's editor crate. The package name comes from the crate's own
/// `Cargo.toml`, so the directory a crate sits in does not have to repeat it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExtensionCrateLocation {
    /// The package name the crate's manifest declares: the name `modules:`
    /// lists, the cargo selector and the library name the host loads.
    pub(crate) package_name: String,

    /// The extension folder under `extensions/` that holds the crate, with `/`
    /// separators: `pill_audio`, or `rendering/pill_renderer` for an extension
    /// inside a group folder.
    pub(crate) folder: String,

    /// The crate's directory inside its extension folder, with `/`
    /// separators: `modules/runtime`, `modules/editor`, or one level deeper
    /// under a `modules/runtime` that groups crates.
    pub(crate) directory_in_folder: String,

    /// Whether this is the folder's editor crate: the crate in
    /// `modules/editor`.
    pub(crate) is_editor_crate: bool,
}

impl ExtensionCrateLocation {
    /// The location a crate that no folder holds would have:
    /// `extensions/<package>/modules/runtime`. A configuration built from it
    /// fails at its watch path, which names the crate that is missing.
    fn conventional(package_name: &str) -> Self {
        Self {
            package_name: package_name.to_string(),
            folder: package_name.to_string(),
            directory_in_folder: format!("{EXTENSION_MODULES_DIRECTORY}/{RUNTIME_CRATE_DIRECTORY}"),
            is_editor_crate: false,
        }
    }

    /// The crate's directory relative to the workspace root, with `/`
    /// separators.
    pub(crate) fn workspace_relative_directory(&self) -> String {
        format!(
            "{EXTENSION_DIRECTORY}/{}/{}",
            self.folder, self.directory_in_folder
        )
    }

    /// The extension folder's own name, without the group prefix [`Self::folder`]
    /// carries: `pill_renderer` for `rendering/pill_renderer`. This is the name
    /// the folder gives the crate it holds.
    fn directory_name(&self) -> &str {
        self.folder
            .rsplit('/')
            .next()
            .unwrap_or(self.folder.as_str())
    }

    /// The crate's directory under `extensions_root`.
    pub(crate) fn directory_under(&self, extensions_root: &Path) -> PathBuf {
        extensions_root
            .join(&self.folder)
            .join(&self.directory_in_folder)
    }

    /// Whether the crate sits one level below `modules/runtime`, in a runtime
    /// folder that groups crates instead of holding one (the rendering data
    /// and logic crates).
    fn is_nested_runtime_crate(&self) -> bool {
        self.directory_in_folder
            .strip_prefix(EXTENSION_MODULES_DIRECTORY)
            .and_then(|rest| rest.strip_prefix('/'))
            .and_then(|rest| rest.strip_prefix(RUNTIME_CRATE_DIRECTORY))
            .is_some_and(|rest| rest.starts_with('/'))
    }
}

/// The names of the directories in `directory`, sorted, or an empty list when
/// it cannot be read.
fn sorted_directory_names(directory: &Path) -> Vec<String> {
    let mut directory_names: Vec<String> = std::fs::read_dir(directory)
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| entry.path().is_dir())
                .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    directory_names.sort();
    directory_names
}

/// Every extension folder under `extensions_root`, as a `/`-separated path
/// relative to it, in folder order.
///
/// The rule is structural. A directory directly under `extensions_root` that
/// holds a `modules/` folder is an extension folder itself (`pill_audio`); any
/// other directory is a group, and its direct children are extension folders
/// (`rendering/pill_renderer`). A group holds no extension crates of its own
/// and does not nest, so a directory is extension or group, never both.
/// Bookkeeping folders (`_...`) are skipped at both levels.
fn extension_folders(extensions_root: &Path) -> Vec<String> {
    let mut folders = Vec::new();
    for folder in sorted_directory_names(extensions_root) {
        if folder.starts_with('_') {
            continue;
        }
        let folder_path = extensions_root.join(&folder);
        if folder_path.join(EXTENSION_MODULES_DIRECTORY).is_dir() {
            folders.push(folder);
            continue;
        }
        for child in sorted_directory_names(&folder_path) {
            if !child.starts_with('_') {
                folders.push(format!("{folder}/{child}"));
            }
        }
    }
    folders
}

/// Returns every extension crate under `extensions_root`, in folder order.
///
/// An extension folder holds its extension in `modules/runtime` and its editor
/// part in `modules/editor`; a `modules/runtime` that groups crates holds one
/// per child directory. A crate is a directory holding a
/// `Cargo.toml` that declares a package name. [`extension_folders`] decides
/// which folders are extension folders, so a crate in a group folder reports it
/// with the group prefix (`rendering/pill_renderer`).
pub(crate) fn extension_crate_locations(extensions_root: &Path) -> Vec<ExtensionCrateLocation> {
    let mut crate_locations = Vec::new();
    for folder in extension_folders(extensions_root) {
        let modules_directory = extensions_root
            .join(&folder)
            .join(EXTENSION_MODULES_DIRECTORY);
        let runtime_directory = modules_directory.join(RUNTIME_CRATE_DIRECTORY);
        // The runtime crate is `modules/runtime` itself, unless that folder
        // groups crates instead (the rendering data and logic crates, the
        // software renderer's own crates).
        let runtime_crates = match declared_package_name(&runtime_directory) {
            Some(package_name) => vec![(
                format!("{EXTENSION_MODULES_DIRECTORY}/{RUNTIME_CRATE_DIRECTORY}"),
                package_name,
            )],
            None => sorted_directory_names(&runtime_directory)
                .into_iter()
                .filter_map(|directory_name| {
                    let directory = runtime_directory.join(&directory_name);
                    let package_name = declared_package_name(&directory)?;
                    let directory_in_folder = format!(
                        "{EXTENSION_MODULES_DIRECTORY}/{RUNTIME_CRATE_DIRECTORY}/{directory_name}"
                    );
                    Some((directory_in_folder, package_name))
                })
                .collect(),
        };
        for (directory_in_folder, package_name) in runtime_crates {
            crate_locations.push(ExtensionCrateLocation {
                package_name,
                folder: folder.clone(),
                directory_in_folder,
                is_editor_crate: false,
            });
        }
        let editor_directory = modules_directory.join(EDITOR_CRATE_DIRECTORY);
        if let Some(package_name) = declared_package_name(&editor_directory) {
            crate_locations.push(ExtensionCrateLocation {
                package_name,
                folder: folder.clone(),
                directory_in_folder: format!(
                    "{EXTENSION_MODULES_DIRECTORY}/{EDITOR_CRATE_DIRECTORY}"
                ),
                is_editor_crate: true,
            });
        }
    }
    crate_locations
}

/// Refuses an extension crate whose package name disagrees with the folder it
/// sits in.
///
/// An editor crate is the crate in `modules/editor`, and its package name must
/// end in [`EDITOR_CRATE_SUFFIX`]; a runtime crate must not carry that suffix.
/// Splitting the two markers would let a crate load as an editor part by
/// location while `modules:` or a shipping bundle selected it as a runtime
/// module.
///
/// The folder name must also match the crate it holds: a runtime crate is
/// named after its extension folder (`extensions/pill_audio/modules/runtime` holds
/// `pill_audio`) and an editor crate after that folder plus the suffix
/// (`pill_audio_editor`). A grouped extension is named after its own directory, so
/// `extensions/rendering/pill_renderer/modules/runtime` holds `pill_renderer`.
/// A path therefore names the crate it holds, and the conventional path a
/// missing crate falls back to resolves to a real directory. A nested runtime
/// crate is exempt, because the folder it sits in cannot name it too:
/// `extensions/rendering/pill_rendering_core/modules/runtime` holds `data`
/// (`pill_rendering`) beside `core` (`pill_rendering_core`).
///
/// # Errors
///
/// Returns [`ConfigError::EditorCrateNameMismatch`],
/// [`ConfigError::RuntimeCrateNameMismatch`] or
/// [`ConfigError::ExtensionFolderNameMismatch`], naming the crate.
pub(crate) fn validate_extension_crate_names(extensions_root: &Path) -> Result<(), ConfigError> {
    for location in extension_crate_locations(extensions_root) {
        let has_editor_suffix = location.package_name.ends_with(EDITOR_CRATE_SUFFIX);
        if location.is_editor_crate && !has_editor_suffix {
            return Err(ConfigError::EditorCrateNameMismatch {
                name: location.package_name,
            });
        }
        if !location.is_editor_crate && has_editor_suffix {
            return Err(ConfigError::RuntimeCrateNameMismatch {
                name: location.package_name,
            });
        }
        if location.is_nested_runtime_crate() {
            continue;
        }
        let expected_package_name = if location.is_editor_crate {
            format!("{}{EDITOR_CRATE_SUFFIX}", location.directory_name())
        } else {
            location.directory_name().to_string()
        };
        if location.package_name != expected_package_name {
            return Err(ConfigError::ExtensionFolderNameMismatch {
                folder: format!("{EXTENSION_DIRECTORY}/{}", location.folder),
                name: location.package_name,
            });
        }
    }
    Ok(())
}

/// Returns the extension crate whose manifest declares `package_name`, or
/// `None` when no folder under `extensions_root` holds it.
///
/// A crate in a folder named after the package wins, which is what a crate
/// seeded outside the layout looks like; otherwise the first match in folder
/// order is returned. The folder's own name counts, so a grouped crate in
/// `rendering/pill_renderer` is that folder's namesake. Package names are
/// unique across the workspace, so the real tree has exactly one match.
pub(crate) fn find_extension_crate(
    extensions_root: &Path,
    package_name: &str,
) -> Option<ExtensionCrateLocation> {
    let mut matching_locations = extension_crate_locations(extensions_root)
        .into_iter()
        .filter(|location| location.package_name == package_name)
        .peekable();
    let first_match = matching_locations.peek().cloned();
    matching_locations
        .find(|location| location.directory_name() == package_name)
        .or(first_match)
}

/// Returns the absolute directory of the extension crate named
/// `package_name`, or the conventional `extensions/<package>/modules/runtime`
/// when no folder holds it yet.
pub(crate) fn extension_crate_directory(workspace_root: &Path, package_name: &str) -> PathBuf {
    let extensions_root = workspace_root.join(EXTENSION_DIRECTORY);
    find_extension_crate(&extensions_root, package_name)
        .unwrap_or_else(|| ExtensionCrateLocation::conventional(package_name))
        .directory_under(&extensions_root)
}

/// The package name `directory/Cargo.toml` declares, or `None` when the
/// directory holds no manifest or its manifest declares no package.
pub(crate) fn declared_package_name(directory: &Path) -> Option<String> {
    let manifest_text = std::fs::read_to_string(directory.join("Cargo.toml")).ok()?;
    let document = manifest_text.parse::<DocumentMut>().ok()?;
    let package_name = document.get("package")?.get("name")?.as_str()?;
    Some(package_name.to_string())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_settings::read_editor_settings;
    use crate::scratch::ScratchDirectory;

    /// A native project manifest that links the extension directly.
    const DEPENDENT_MANIFEST: &str = r#"
[package]
name = "project"

[dependencies]
pill_engine = { path = "../../modules/engine/pill_engine" }
pill_spline = { path = "../../modules/extensions/pill_spline/modules/runtime" }
"#;

    /// A native project manifest with no extension dependency.
    const INDEPENDENT_MANIFEST: &str = r#"
[package]
name = "project"

[dependencies]
pill_engine = { path = "../../modules/engine/pill_engine" }
serde = { version = "1", features = ["derive"] }
"#;

    /// A native `ProjectModuleConfig` for dependency-check tests.
    fn native_config(manifest_path: Option<&str>) -> ProjectModuleConfig {
        ProjectModuleConfig {
            name: "project".to_string(),
            manifest_path: manifest_path.map(str::to_string),
            watch_directory: "project/src".to_string(),
            build_command: vec!["cargo".to_string(), "build".to_string()],
            build_environment: Vec::new(),
            backend: ProjectModuleBackend::NativeLibrary {
                library_name: "project".to_string(),
                output_subdirectory: "target/debug".to_string(),
            },
        }
    }

    #[cfg(feature = "rendering")]
    #[test]
    fn a_projects_linked_sources_are_the_extension_crates_no_module_loads() {
        let scratch = ScratchDirectory::new("linked_sources");
        for path in ["extensions/passes", "extensions/audio", "engine/core"] {
            scratch.write(&format!("modules/{path}/src/lib.rs"), "");
        }
        let manifest = r#"
[dependencies]
passes = { path = "../modules/extensions/passes" }
audio = { path = "../modules/extensions/audio" }
core = { path = "../modules/engine/core" }
"#;
        scratch.write("game/Cargo.toml", manifest);
        let modules = [ExtensionConfig::workspace_member(
            &ExtensionCrateLocation::conventional("audio"),
        )];
        let mut project = native_config(Some("../game/Cargo.toml"));

        let linked = project.linked_sources(&scratch.path().join("modules"), &modules);

        let expected = ("passes".to_owned(), "extensions/passes/src".to_owned());
        assert_eq!(linked, [expected]);
        project.manifest_path = None;
        assert!(project.linked_sources(scratch.path(), &modules).is_empty());
    }

    /// A managed `ProjectModuleConfig`; it carries no Rust manifest path.
    fn csharp_config() -> ProjectModuleConfig {
        ProjectModuleConfig {
            name: "project_cs".to_string(),
            manifest_path: None,
            watch_directory: "project_cs/src".to_string(),
            build_command: vec!["dotnet".to_string(), "build".to_string()],
            build_environment: Vec::new(),
            backend: ProjectModuleBackend::CSharp(CSharpModuleConfig::new(
                "csharp_runtime",
                "csharp/pill_csharp_runtime/bin/Release/net10.0",
                "project_cs",
                "project_cs/bin/Release/net10.0",
            )),
        }
    }

    /// A scratch directory holding one `Cargo.toml`, and the manifest's path.
    ///
    /// The directory guard is returned so it lives as long as the test; it
    /// removes the tree when the test ends, however the test ends.
    fn write_manifest(subdirectory: &str, contents: &str) -> (ScratchDirectory, PathBuf) {
        let scratch = ScratchDirectory::new(subdirectory);
        let manifest_path = scratch.write("Cargo.toml", contents);
        (scratch, manifest_path)
    }

    // =========================================================================
    // project settings file
    // =========================================================================

    /// A project settings file yields its module list in order, and the
    /// switches its `host:` entry sets.
    #[test]
    fn project_settings_file_lists_modules() {
        let directory = ScratchDirectory::new("project_settings_parse");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("project_settings.yaml"),
            "name: \"Bouncing Balls\"\nbuild_binary_name: \"BouncingBalls\"\n\
             modules:\n  pill_spline:\n    enabled: true\n  pill_test:\n    enabled: true\n\
             host:\n  hot_reloading: false\n",
        )
        .unwrap();
        let settings = ProjectSettings::read(&directory).expect("the settings file parses");
        assert_eq!(settings.name.as_deref(), Some("Bouncing Balls"));
        assert_eq!(settings.build_binary_name.as_deref(), Some("BouncingBalls"));
        assert_eq!(settings.enabled_modules, ["pill_spline", "pill_test"]);
        assert!(!settings.hot_reloading());
    }

    /// The `startup_scene:` key reads a relative `.scene` path and refuses
    /// anything that would leave the asset directory.
    #[test]
    fn the_startup_scene_key_reads_a_relative_scene_path() {
        let settings_directory = ScratchDirectory::new("project_settings_startup_scene");
        let settings_path = settings_directory.join("project_settings.yaml");

        let accepted =
            HostConfig::validate_startup_scene(Some("scenes/start.scene"), &settings_path)
                .expect("a relative scene path is accepted");
        assert_eq!(accepted.as_deref(), Some("scenes/start.scene"));
        assert_eq!(
            HostConfig::validate_startup_scene(None, &settings_path).unwrap(),
            None
        );
        assert_eq!(
            HostConfig::validate_startup_scene(Some("   "), &settings_path).unwrap(),
            None,
            "a blank value means no startup scene"
        );

        for refused in ["scenes/start.txt", "/scenes/start.scene", "..\\start.scene"] {
            assert!(
                HostConfig::validate_startup_scene(Some(refused), &settings_path).is_err(),
                "`{refused}` must be refused"
            );
        }
    }

    /// The `host.logging` section is optional, reads levels by name, and names
    /// a level it cannot read.
    #[test]
    fn the_logging_section_reads_levels_and_refuses_bad_ones() {
        use tracing::level_filters::LevelFilter;

        let directory = ScratchDirectory::new("project_settings_logging");
        std::fs::create_dir_all(&directory).unwrap();
        let header = "name: \"Logging\"\nbuild_binary_name: \"Logging\"\n";
        let read = |extra: &str| {
            std::fs::write(
                directory.join("project_settings.yaml"),
                format!("{header}{extra}"),
            )
            .unwrap();
            ProjectSettings::read(&directory).expect("the file parses")
        };
        let read_error = |extra: &str| {
            std::fs::write(
                directory.join("project_settings.yaml"),
                format!("{header}{extra}"),
            )
            .unwrap();
            ProjectSettings::read(&directory).expect_err("the file is refused")
        };

        let absent = read("").logging().clone();
        assert_eq!(absent, pill_player::LoggingSettings::default());

        let warning_level_settings = read(
            "host:\n  logging:\n    level: warn\n    targets:\n      engine::rendering: Info\n",
        )
        .logging()
        .clone();
        assert_eq!(warning_level_settings.level, Some(LevelFilter::WARN));
        assert_eq!(
            warning_level_settings.targets,
            vec![("engine::rendering".to_owned(), LevelFilter::INFO)]
        );

        let error = read_error("host:\n  logging:\n    targets:\n      wgpu: loud\n");
        assert!(error.to_string().contains("loud"), "{error}");
        // The message names the target whose level was rejected. A shipping
        // bundle reports a bad target with the same text, because both builds
        // use one conversion.
        assert!(error.to_string().contains("wgpu: "), "{error}");

        let time_only = read("host:\n  logging:\n    timestamp: time\n")
            .logging()
            .clone();
        assert_eq!(
            time_only.timestamp,
            Some(pill_core::telemetry::TimestampFormat::Time)
        );
        let located = read("host:\n  logging:\n    source_location: true\n")
            .logging()
            .clone();
        assert_eq!(located.source_location, Some(true));
        let error = read_error("host:\n  logging:\n    timestamp: unix\n");
        assert!(error.to_string().contains("unix"), "{error}");

        let settings = read("host:\n  logging:\n    levels: info\n");
        assert!(
            settings
                .resolved()
                .diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.path == "host.logging.levels"),
            "a misspelled key is reported"
        );
    }

    /// The `host.assets` section defaults every key to off.
    #[test]
    fn the_assets_section_defaults_off_and_reads_scan_on_start() {
        let directory = ScratchDirectory::new("project_settings_assets");
        std::fs::create_dir_all(&directory).unwrap();
        let header = "name: \"Assets\"\nbuild_binary_name: \"Assets\"\n";
        let write = |extra: &str| {
            std::fs::write(
                directory.join("project_settings.yaml"),
                format!("{header}{extra}"),
            )
            .unwrap();
        };

        write("");
        let absent = ProjectSettings::read(&directory).expect("the file parses");
        assert!(!absent.scan_assets_on_start());

        write("host:\n  assets:\n    scan_on_start: true\n");
        let scan_on_start_settings = ProjectSettings::read(&directory).expect("the file parses");
        assert!(scan_on_start_settings.scan_assets_on_start());
    }

    /// A project that sets no `host.csharp_profile` builds C# in `Debug`, and
    /// one that names `release` builds it in `Release`.
    #[test]
    fn the_csharp_profile_defaults_to_debug_and_reads_release() {
        let directory = ScratchDirectory::new("project_settings_csharp_profile");
        std::fs::create_dir_all(&directory).unwrap();
        let settings_path = directory.join("project_settings.yaml");
        let header = "name: \"Profile\"\nbuild_binary_name: \"Profile\"\n";
        let configuration_for = |extra: &str| {
            std::fs::write(&settings_path, format!("{header}{extra}")).unwrap();
            let settings = ProjectSettings::read(&directory).expect("the file parses");
            csharp_build_configuration(settings.csharp_profile(), &settings_path)
        };

        assert_eq!(configuration_for("").unwrap(), "Debug");
        assert_eq!(
            configuration_for("host:\n  csharp_profile: release\n").unwrap(),
            "Release"
        );
    }

    /// A C# profile is matched without regard to case and spelled as MSBuild
    /// names its output directory; an empty value is the default.
    #[test]
    fn a_csharp_profile_names_its_msbuild_configuration() {
        let settings_path = Path::new("project/project_settings.yaml");
        assert_eq!(
            csharp_build_configuration("", settings_path).unwrap(),
            "Debug"
        );
        assert_eq!(
            csharp_build_configuration("Debug", settings_path).unwrap(),
            "Debug"
        );
        assert_eq!(
            csharp_build_configuration(" RELEASE ", settings_path).unwrap(),
            "Release"
        );
    }

    /// A C# profile that is neither `debug` nor `release` stops the run,
    /// naming the value, rather than quietly building the default.
    #[test]
    fn an_unknown_csharp_profile_is_refused() {
        let error = csharp_build_configuration("fast", Path::new("project/project_settings.yaml"))
            .expect_err("an unknown profile is refused");
        assert!(matches!(
            error,
            ConfigError::InvalidCSharpProfile { ref profile, .. } if profile == "fast"
        ));
    }

    /// A missing project settings file is a configuration error, not an empty
    /// project.
    #[test]
    fn missing_project_settings_file_is_refused() {
        let directory = ScratchDirectory::new("project_settings_missing");
        std::fs::create_dir_all(&directory).unwrap();
        assert!(matches!(
            ProjectSettings::read(&directory),
            Err(ConfigError::ProjectSettingsFileMissing { .. })
        ));
    }

    // =========================================================================
    // host configuration identity
    // =========================================================================

    /// The backend kind is the spelling both startup lines print.
    #[test]
    fn the_backend_kind_is_spelled_as_the_startup_lines_print_it() {
        assert_eq!(native_config(None).backend.kind_name(), "native");
        assert_eq!(csharp_config().backend.kind_name(), "csharp");
    }

    /// The project directory a start reports is the joined path, canonical
    /// once it exists so `..` segments never reach the log.
    #[test]
    fn the_project_directory_is_canonicalized_when_it_exists() {
        let workspace = ScratchDirectory::new("project_directory");
        let existing = workspace.join("project");
        std::fs::create_dir_all(&existing).unwrap();

        assert_eq!(
            resolved_project_directory(&workspace, "project"),
            canonicalize_plain(&existing).expect("the created directory canonicalizes")
        );

        let missing = resolved_project_directory(&workspace, "missing_project");
        assert!(missing.is_absolute());
        assert!(missing.ends_with("missing_project"));
    }

    /// A configuration built from a module alone has no project directory to
    /// report.
    #[test]
    fn a_module_only_configuration_has_no_project_directory() {
        let host_config = HostConfig::from(native_config(None));
        assert_eq!(host_config.name, "project");
        assert!(host_config.project_directory.is_none());
    }

    // =========================================================================
    // editor settings file
    // =========================================================================

    /// The editor's project layer reads `editor.theme` from the settings file.
    #[test]
    fn the_editor_settings_file_reads_the_theme_key() {
        let directory = ScratchDirectory::new("editor_settings");
        std::fs::create_dir_all(&directory).unwrap();

        let absent = read_editor_settings(&directory).expect("no file is not an error");
        assert_eq!(absent, EditorSettings::default());
        assert_eq!(absent.editor_theme, None);

        std::fs::write(
            directory.join("project_settings.yaml"),
            "name: \"Probe\"\nbuild_binary_name: \"Probe\"\neditor:\n  theme: \"editor/alt.theme\"\n",
        )
        .unwrap();
        let named_settings = read_editor_settings(&directory).expect("the key parses");
        assert_eq!(
            named_settings.editor_theme.as_deref(),
            Some("editor/alt.theme")
        );

        std::fs::write(
            directory.join("project_settings.yaml"),
            "name: \"Probe\"\nbuild_binary_name: \"Probe\"\neditor:\n  theme:\n",
        )
        .unwrap();
        assert_eq!(
            read_editor_settings(&directory).unwrap().editor_theme,
            None,
            "an empty value is no selection"
        );
    }

    /// The project layer falls back to `editor/editor.theme` only when the
    /// project ships that file, and a named path always wins over the default.
    #[test]
    fn the_editor_theme_resolves_the_default_file() {
        let directory = ScratchDirectory::new("editor_settings_default");
        std::fs::create_dir_all(directory.join("res").join("editor")).unwrap();
        let settings = EditorSettings::default();

        assert_eq!(
            resolve_editor_theme(&directory, &settings),
            None,
            "a project without the file has no project layer"
        );

        std::fs::write(
            directory.join("res").join("editor").join("editor.theme"),
            "{}",
        )
        .unwrap();
        assert_eq!(
            resolve_editor_theme(&directory, &settings).as_deref(),
            Some("editor/editor.theme")
        );

        let named_settings = EditorSettings {
            editor_theme: Some("editor/alt.theme".to_string()),
            focus_game_on_play: true,
        };
        assert_eq!(
            resolve_editor_theme(&directory, &named_settings).as_deref(),
            Some("editor/alt.theme"),
            "the key names the layer even when the default file exists"
        );
    }

    /// An `extensions/` directory holding the named runtime crates, each in
    /// the `modules/runtime` folder of a folder of its own name.
    fn extensions_root_with(scratch_name: &str, crate_names: &[&str]) -> ScratchDirectory {
        let root = ScratchDirectory::new(scratch_name);
        for crate_name in crate_names {
            seed_runtime_crate(&root, crate_name, crate_name);
        }
        root
    }

    /// Creates `<extensions_root>/<folder>/modules/runtime/Cargo.toml`.
    fn seed_runtime_crate(extensions_root: &Path, folder: &str, crate_name: &str) {
        seed_crate_at(extensions_root, folder, "modules/runtime", crate_name);
    }

    #[test]
    fn a_pill_tag_reads_any_legal_toml_spelling_and_no_prefix() {
        let (_manifest_scratch, manifest_path) = write_manifest(
            "pill_tag_spellings",
            "[package]\nname = \"probe\"\n\n[package.metadata.pill]\n\
             editor_frontend_extra = \"other\"\neditor_frontend = 'egui'  # the frontend it serves\n",
        );
        let directory = manifest_path
            .parent()
            .expect("the manifest sits in its folder");

        assert_eq!(
            declared_pill_tag(directory, "editor_frontend"),
            Some("egui".to_string()),
            "a single-quoted tag with a trailing comment reads, and a longer key does not answer for it"
        );
    }

    /// Appends `renderer_data = "<data_crate>"` under `[package.metadata.pill]`
    /// to a seeded renderer's manifest.
    fn tag_renderer_data(extensions_root: &Path, renderer: &str, data_crate: &str) {
        let manifest_path = extensions_root
            .join(renderer)
            .join("modules/runtime/Cargo.toml");
        let mut manifest_text = std::fs::read_to_string(&manifest_path).unwrap();
        manifest_text.push_str(&format!(
            "\n[package.metadata.pill]\nrenderer_data = \"{data_crate}\"\n"
        ));
        std::fs::write(&manifest_path, manifest_text).unwrap();
    }

    /// An `extensions/` directory holding a renderer crate that names
    /// `data_crate` through its `renderer_data` tag, and that data crate.
    fn extensions_root_with_renderer(
        scratch_name: &str,
        renderer: &str,
        data_crate: &str,
    ) -> ScratchDirectory {
        let root = extensions_root_with(scratch_name, &[renderer, data_crate]);
        tag_renderer_data(&root, renderer, data_crate);
        root
    }

    /// Creates `<extensions_root>/<folder>/modules/editor/Cargo.toml`.
    fn seed_editor_crate(extensions_root: &Path, folder: &str, crate_name: &str) {
        seed_crate_at(extensions_root, folder, "modules/editor", crate_name);
    }

    /// Creates `<extensions_root>/<folder>/<directory_in_folder>/Cargo.toml`
    /// declaring `crate_name`.
    fn seed_crate_at(
        extensions_root: &Path,
        folder: &str,
        directory_in_folder: &str,
        crate_name: &str,
    ) {
        let directory = extensions_root.join(folder).join(directory_in_folder);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("Cargo.toml"),
            format!("[package]\nname = \"{crate_name}\"\n"),
        )
        .unwrap();
    }

    /// The folder that holds the crate `package_name`, as the index reports it.
    fn folder_holding(extensions_root: &Path, package_name: &str) -> Option<String> {
        find_extension_crate(extensions_root, package_name).map(|location| location.folder)
    }

    /// A crate is found in the folder of its own name first, and otherwise in
    /// whichever folder holds it - the rendering data crate sits one level
    /// below its folder's `modules/runtime`. Bookkeeping folders (`_...`) are
    /// never searched.
    #[test]
    fn finds_crates_in_their_extension_folders() {
        let root = ScratchDirectory::new("find_extension_crate");
        seed_runtime_crate(&root, "pill_renderer", "pill_renderer");
        seed_crate_at(
            &root,
            "pill_rendering_core",
            "modules/runtime/data",
            "pill_rendering",
        );
        seed_crate_at(&root, "_workspace_anchor", "modules/runtime", "pill_hidden");

        assert_eq!(
            folder_holding(&root, "pill_renderer").as_deref(),
            Some("pill_renderer")
        );
        assert_eq!(
            folder_holding(&root, "pill_rendering").as_deref(),
            Some("pill_rendering_core"),
            "a crate nested under another folder's runtime is found by scanning"
        );
        let data_location = find_extension_crate(&root, "pill_rendering").expect("the data crate");
        assert_eq!(data_location.directory_in_folder, "modules/runtime/data");
        assert_eq!(folder_holding(&root, "pill_hidden"), None);
        assert_eq!(folder_holding(&root, "pill_absent"), None);
    }

    /// A group folder - a directory under `extensions/` with no `modules/`
    /// folder of its own - holds extension folders, and every path derived from
    /// a grouped crate carries the group prefix. Bookkeeping folders are
    /// skipped at both levels.
    #[test]
    fn finds_crates_in_a_group_folder() {
        let root = ScratchDirectory::new("group_folder");
        seed_runtime_crate(&root, "rendering/pill_renderer", "pill_renderer");
        seed_crate_at(
            &root,
            "rendering/pill_rendering_core",
            "modules/runtime/data",
            "pill_rendering",
        );
        seed_editor_crate(&root, "rendering/pill_renderer", "pill_renderer_editor");
        seed_runtime_crate(&root, "_bookkeeping/group_member", "pill_hidden");
        seed_runtime_crate(&root, "rendering/_hidden", "pill_also_hidden");

        validate_extension_crate_names(&root).expect("a grouped folder names its own crate");

        let renderer_location =
            find_extension_crate(&root, "pill_renderer").expect("the grouped crate");
        assert_eq!(renderer_location.folder, "rendering/pill_renderer");
        assert_eq!(
            renderer_location.workspace_relative_directory(),
            "extensions/rendering/pill_renderer/modules/runtime"
        );
        let configuration = ExtensionConfig::workspace_member(&renderer_location);
        assert_eq!(
            configuration.crate_directory,
            "extensions/rendering/pill_renderer/modules/runtime"
        );
        assert_eq!(
            configuration.wrapper_directory,
            "extensions/rendering/pill_renderer/generated/host_module_pill_renderer",
            "the wrapper lives in the grouped extension's own folder"
        );

        let data_location = find_extension_crate(&root, "pill_rendering").expect("the data crate");
        assert_eq!(data_location.folder, "rendering/pill_rendering_core");
        assert_eq!(data_location.directory_in_folder, "modules/runtime/data");

        let editor_location =
            find_extension_crate(&root, "pill_renderer_editor").expect("the editor crate");
        assert!(editor_location.is_editor_crate);
        assert_eq!(editor_location.folder, "rendering/pill_renderer");

        assert_eq!(find_extension_crate(&root, "pill_hidden"), None);
        assert_eq!(find_extension_crate(&root, "pill_also_hidden"), None);
        assert_eq!(
            extension_crate_locations(&root).len(),
            3,
            "the two runtime crates and the editor crate are indexed"
        );
    }

    /// The index names a crate by the package its manifest declares, and every
    /// path the host derives follows the directory the crate sits in - here the
    /// renderer's folder, whose data crate sits one level below its
    /// `modules/runtime`. The generated wrappers and the examples are not
    /// crates of the extension.
    #[test]
    fn a_crate_is_found_by_its_package_name_whatever_its_directory() {
        let root = ScratchDirectory::new("package_name_not_directory");
        let write_crate = |folder: &str, directory_in_folder: &str, package_name: &str| {
            let directory = root.join(folder).join(directory_in_folder);
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(
                directory.join("Cargo.toml"),
                format!("[package]\nname = \"{package_name}\"\n"),
            )
            .unwrap();
        };
        write_crate("pill_renderer", "modules/runtime", "pill_renderer");
        write_crate(
            "pill_rendering_core",
            "modules/runtime/data",
            "pill_rendering",
        );
        write_crate(
            "pill_renderer",
            "generated/host_module_pill_renderer",
            "host_module_pill_renderer",
        );
        std::fs::create_dir_all(root.join("pill_renderer").join("examples").join("demo")).unwrap();

        let renderer_location =
            find_extension_crate(&root, "pill_renderer").expect("the renderer crate");
        assert_eq!(renderer_location.folder, "pill_renderer");
        assert_eq!(renderer_location.directory_in_folder, "modules/runtime");
        assert!(!renderer_location.is_editor_crate);
        let configuration = ExtensionConfig::workspace_member(&renderer_location);
        assert_eq!(configuration.name, "pill_renderer");
        assert_eq!(
            configuration.crate_directory,
            "extensions/pill_renderer/modules/runtime"
        );
        assert_eq!(
            configuration.watch_directory,
            "extensions/pill_renderer/modules/runtime/src"
        );

        let data_location = find_extension_crate(&root, "pill_rendering").expect("the data crate");
        assert_eq!(data_location.folder, "pill_rendering_core");
        assert_eq!(data_location.directory_in_folder, "modules/runtime/data");
        assert!(
            !data_location.is_editor_crate,
            "a runtime folder's child crate is not an editor crate"
        );
        seed_editor_crate(&root, "pill_widget", "pill_widget_editor");
        let editor_location =
            find_extension_crate(&root, "pill_widget_editor").expect("the editor crate");
        assert_eq!(editor_location.directory_in_folder, "modules/editor");
        assert!(
            editor_location.is_editor_crate,
            "the crate in `modules/editor` is the folder's editor crate"
        );
        assert_eq!(
            find_extension_crate(&root, "host_module_pill_renderer"),
            None,
            "a generated wrapper is not an extension crate"
        );
        assert_eq!(
            extension_crate_locations(&root).len(),
            3,
            "the two runtime crates and the editor crate are indexed"
        );
    }

    /// The editor posture's crates, in load order: each loaded folder's editor
    /// crate after the runtime crates, then every editor-only folder. A folder
    /// without an editor crate contributes nothing, and an unloaded folder's
    /// editor crate stays out.
    #[test]
    fn resolves_editor_crates_by_convention() {
        let root = ScratchDirectory::new("editor_crates");
        seed_runtime_crate(&root, "pill_spline", "pill_spline");
        seed_editor_crate(&root, "pill_spline", "pill_spline_editor");
        seed_runtime_crate(&root, "pill_audio", "pill_audio");
        seed_runtime_crate(&root, "pill_test", "pill_test");
        seed_editor_crate(&root, "pill_test", "pill_test_editor");
        seed_editor_crate(&root, "pill_gadget_shell", "pill_gadget_shell_editor");
        seed_editor_crate(&root, "_workspace_anchor", "_workspace_anchor_editor");

        let (resolved, editor_only) = HostConfig::resolve_editor_crates(
            &["pill_audio".to_string(), "pill_spline".to_string()],
            &root,
            "legacy",
        )
        .expect("a seeded tree resolves");
        let crate_names: Vec<&str> = resolved
            .iter()
            .map(|crate_config| crate_config.name.as_str())
            .collect();
        assert_eq!(
            crate_names,
            ["pill_spline_editor", "pill_gadget_shell_editor"]
        );
        assert_eq!(
            editor_only,
            ["pill_gadget_shell_editor"],
            "only a folder whose editor crate is its only crate is optional at first load"
        );
        assert!(resolved
            .iter()
            .all(|crate_config| crate_config.is_editor_crate));
        assert_eq!(
            resolved[0].watch_directory,
            "extensions/pill_spline/modules/editor/src"
        );

        let (audio_only_crates, audio_only_optional_names) =
            HostConfig::resolve_editor_crates(&["pill_audio".to_string()], &root, "legacy")
                .expect("a seeded tree resolves");
        assert_eq!(
            audio_only_crates
                .iter()
                .map(|crate_config| crate_config.name.as_str())
                .collect::<Vec<_>>(),
            ["pill_gadget_shell_editor"],
            "only the editor-only folder loads when no loaded folder has an editor crate"
        );
        assert_eq!(audio_only_optional_names, ["pill_gadget_shell_editor"]);

        // A crate tagged for another editor frontend stays out of this
        // frontend's editor crates and loads under its own.
        let tagged_manifest_path = root
            .join("pill_gadget_shell")
            .join("modules")
            .join("editor")
            .join("Cargo.toml");
        let mut manifest_text =
            std::fs::read_to_string(&tagged_manifest_path).expect("seeded manifest");
        manifest_text.push_str("\n[package.metadata.pill]\neditor_frontend = \"egui\"\n");
        std::fs::write(&tagged_manifest_path, manifest_text).expect("tag the manifest");
        let (untagged_editor_crates, untagged_optional_names) =
            HostConfig::resolve_editor_crates(&["pill_audio".to_string()], &root, "legacy")
                .expect("a seeded tree resolves");
        assert!(untagged_editor_crates.is_empty());
        assert!(untagged_optional_names.is_empty());
        let (tagged_editor_crates, tagged_optional_names) =
            HostConfig::resolve_editor_crates(&["pill_audio".to_string()], &root, "egui")
                .expect("a seeded tree resolves");
        assert_eq!(
            tagged_editor_crates
                .iter()
                .map(|crate_config| crate_config.name.as_str())
                .collect::<Vec<_>>(),
            ["pill_gadget_shell_editor"],
            "the tagged crate loads under its own frontend"
        );
        assert_eq!(tagged_optional_names, ["pill_gadget_shell_editor"]);
    }

    /// A crate still tagged for the `pill_ui` editor is refused. No host runs
    /// that frontend, so skipping the crate would silently drop its editor
    /// part.
    #[test]
    fn refuses_the_retired_editor_frontend_tag() {
        let root = ScratchDirectory::new("retired_frontend");
        seed_runtime_crate(&root, "pill_spline", "pill_spline");
        seed_editor_crate(&root, "pill_spline", "pill_spline_editor");
        let manifest_path = root
            .join("pill_spline")
            .join("modules")
            .join("editor")
            .join("Cargo.toml");
        let mut manifest_text = std::fs::read_to_string(&manifest_path).expect("seeded manifest");
        manifest_text.push_str("\n[package.metadata.pill]\neditor_frontend = \"pill_ui\"\n");
        std::fs::write(&manifest_path, manifest_text).expect("tag the manifest");

        let refusal = HostConfig::resolve_editor_crates(
            &["pill_spline".to_string()],
            &root,
            DEFAULT_EDITOR_FRONTEND,
        );
        assert!(
            matches!(&refusal, Err(ConfigError::RetiredEditorFrontend { name }) if name == "pill_spline_editor"),
            "{refusal:?}"
        );
    }

    /// An editor crate named in `modules:` is refused. It loads with its
    /// extension in an editor host, never on its own.
    #[test]
    fn refuses_editor_crates_in_the_module_list() {
        let root = ScratchDirectory::new("editor_crate_listed");
        seed_editor_crate(&root, "pill_spline", "pill_spline_editor");
        let refusal = HostConfig::resolve_extensions(&[String::from("pill_spline_editor")], &root);
        assert!(
            matches!(&refusal, Err(ConfigError::EditorCrateListed { name }) if name == "pill_spline_editor"),
            "{refusal:?}"
        );
    }

    /// A runtime crate is never mistaken for an editor crate, and neither is
    /// another folder's editor crate.
    #[test]
    fn only_the_folders_editor_crate_is_flagged() {
        let root = ScratchDirectory::new("editor_crate_flag");
        seed_runtime_crate(&root, "pill_spline", "pill_spline");
        seed_editor_crate(&root, "pill_spline", "pill_spline_editor");
        seed_runtime_crate(&root, "pill_other", "pill_other_editor");
        let is_editor_crate = |package_name: &str| {
            let location = find_extension_crate(&root, package_name).expect("a seeded crate");
            ExtensionConfig::workspace_member(&location).is_editor_crate
        };

        assert!(is_editor_crate("pill_spline_editor"));
        assert!(!is_editor_crate("pill_spline"));
        assert!(!is_editor_crate("pill_other_editor"));
    }

    /// An editor crate must carry the `_editor` suffix and a runtime crate must
    /// not, and each crate must be named after the folder that holds it. Every
    /// mismatch is refused by name, so a crate cannot load as an editor part by
    /// location while `modules:` selects it as a module. A path cannot stop
    /// naming the crate it holds either.
    #[test]
    fn refuses_a_crate_whose_name_disagrees_with_its_folder() {
        // One mismatch per subject: each check gets a directory holding only
        // the crate it is about, so the reported refusal is unambiguous.
        let editor_name_workspace = ScratchDirectory::new("crate_name_mismatch_editor_name");
        seed_crate_at(
            &editor_name_workspace,
            "pill_widget",
            "modules/editor",
            "pill_widget",
        );
        let editor_mismatch = validate_extension_crate_names(&editor_name_workspace);
        assert!(
            matches!(
                &editor_mismatch,
                Err(ConfigError::EditorCrateNameMismatch { name }) if name == "pill_widget"
            ),
            "{editor_mismatch:?}"
        );

        let runtime_name_workspace = ScratchDirectory::new("crate_name_mismatch_runtime_name");
        seed_crate_at(
            &runtime_name_workspace,
            "pill_widget",
            "modules/runtime",
            "pill_widget_editor",
        );
        let runtime_mismatch = validate_extension_crate_names(&runtime_name_workspace);
        assert!(
            matches!(
                &runtime_mismatch,
                Err(ConfigError::RuntimeCrateNameMismatch { name }) if name == "pill_widget_editor"
            ),
            "{runtime_mismatch:?}"
        );

        let runtime_folder_workspace = ScratchDirectory::new("crate_name_mismatch_runtime_folder");
        seed_crate_at(
            &runtime_folder_workspace,
            "pill_widget",
            "modules/runtime",
            "pill_gadget",
        );
        let runtime_folder_mismatch = validate_extension_crate_names(&runtime_folder_workspace);
        assert!(
            matches!(
                &runtime_folder_mismatch,
                Err(ConfigError::ExtensionFolderNameMismatch { folder, name })
                    if name == "pill_gadget" && folder == "extensions/pill_widget"
            ),
            "{runtime_folder_mismatch:?}"
        );

        let editor_folder_workspace = ScratchDirectory::new("crate_name_mismatch_editor_folder");
        seed_crate_at(
            &editor_folder_workspace,
            "pill_widget",
            "modules/editor",
            "pill_gadget_editor",
        );
        let editor_folder_mismatch = validate_extension_crate_names(&editor_folder_workspace);
        assert!(
            matches!(
                &editor_folder_mismatch,
                Err(ConfigError::ExtensionFolderNameMismatch { folder, name })
                    if name == "pill_gadget_editor" && folder == "extensions/pill_widget"
            ),
            "{editor_folder_mismatch:?}"
        );

        let accepted = ScratchDirectory::new("crate_name_mismatch_accepted");
        seed_runtime_crate(&accepted, "pill_widget", "pill_widget");
        seed_editor_crate(&accepted, "pill_widget", "pill_widget_editor");
        assert!(
            validate_extension_crate_names(&accepted).is_ok(),
            "a folder that spells its crates is accepted"
        );
    }

    /// The rendering data crate sits one level below its folder's
    /// `modules/runtime` (`pill_rendering_core/modules/runtime/data`), so it is
    /// a nested runtime crate and exempt from the rule that the folder names
    /// its crate. One folder cannot name both it and the folder's own crate.
    #[test]
    fn a_nested_runtime_crate_is_exempt_from_the_folder_rule() {
        let root = ScratchDirectory::new("renderer_nested_crate");
        seed_crate_at(
            &root,
            "pill_rendering_core",
            "modules/runtime/data",
            "pill_rendering",
        );
        seed_runtime_crate(&root, "pill_renderer", "pill_renderer");
        tag_renderer_data(&root, "pill_renderer", "pill_rendering");
        let enabled_module_names = ["pill_renderer".to_string(), "pill_rendering".to_string()];
        assert_eq!(
            HostConfig::resolve_renderer(None, &enabled_module_names, &root).unwrap(),
            Some(RendererSelection {
                renderer: "pill_renderer".to_string(),
                data_crate: "pill_rendering".to_string(),
            })
        );
        assert!(
            validate_extension_crate_names(&root).is_ok(),
            "a nested runtime crate is exempt from the folder rule"
        );
    }

    /// The renderer is the enabled module whose manifest names a data crate,
    /// and that data crate must be enabled too.
    #[test]
    fn the_enabled_renderer_is_the_one_the_modules_select() {
        let root =
            extensions_root_with_renderer("renderer_default", "pill_renderer", "pill_rendering");
        let enabled_module_names = ["pill_rendering".to_string(), "pill_renderer".to_string()];
        assert_eq!(
            HostConfig::resolve_renderer(None, &enabled_module_names, &root).unwrap(),
            Some(RendererSelection {
                renderer: "pill_renderer".to_string(),
                data_crate: "pill_rendering".to_string(),
            })
        );
    }

    /// Two enabled renderers are refused, naming both.
    #[test]
    fn two_enabled_renderers_are_refused() {
        let root = extensions_root_with(
            "renderer_two",
            &["pill_renderer", "pill_rendering", "other_renderer"],
        );
        tag_renderer_data(&root, "pill_renderer", "pill_rendering");
        tag_renderer_data(&root, "other_renderer", "pill_rendering");
        let enabled_module_names = [
            "pill_rendering".to_string(),
            "pill_renderer".to_string(),
            "other_renderer".to_string(),
        ];
        let error = HostConfig::resolve_renderer(None, &enabled_module_names, &root).unwrap_err();
        assert!(
            matches!(&error, ConfigError::MultipleRenderers { first, second }
                if first == "pill_renderer" && second == "other_renderer"),
            "{error:?}"
        );
    }

    /// A project lists the renderer; the crate it draws with comes with it.
    #[test]
    fn a_listed_renderer_brings_its_data_crate() {
        let root = extensions_root_with_renderer(
            "renderer_data_implicit",
            "pill_renderer",
            "pill_rendering",
        );
        assert_eq!(
            HostConfig::effective_enabled_modules(None, &["pill_renderer".to_string()], &[], &root)
                .unwrap(),
            ["pill_renderer", "pill_rendering"]
        );
    }

    /// The rule is the tag, not the crate name, so the software renderer gets
    /// the same treatment.
    #[test]
    fn the_software_renderer_brings_its_data_crate_too() {
        let root = extensions_root_with_renderer(
            "renderer_data_software",
            "pill_software_renderer",
            "pill_rendering",
        );
        assert_eq!(
            HostConfig::effective_enabled_modules(
                None,
                &["pill_software_renderer".to_string()],
                &[],
                &root
            )
            .unwrap(),
            ["pill_software_renderer", "pill_rendering"]
        );
    }

    /// The effective list is what the renderer resolution sees, so a
    /// renderer-only project still resolves the crate it draws with.
    #[test]
    fn a_renderer_only_project_resolves_its_data_crate() {
        let root = extensions_root_with_renderer(
            "renderer_data_resolved",
            "pill_renderer",
            "pill_rendering",
        );
        let enabled_module_names =
            HostConfig::effective_enabled_modules(None, &["pill_renderer".to_string()], &[], &root)
                .unwrap();
        assert_eq!(
            HostConfig::resolve_renderer(None, &enabled_module_names, &root).unwrap(),
            Some(RendererSelection {
                renderer: "pill_renderer".to_string(),
                data_crate: "pill_rendering".to_string(),
            })
        );
    }

    /// Listing the data crate too keeps the list as written, and adds it once.
    #[test]
    fn an_explicit_data_crate_entry_is_kept_once() {
        let root = extensions_root_with_renderer(
            "renderer_data_explicit",
            "pill_renderer",
            "pill_rendering",
        );
        let listed_module_names = ["pill_rendering".to_string(), "pill_renderer".to_string()];
        assert_eq!(
            HostConfig::effective_enabled_modules(None, &listed_module_names, &[], &root).unwrap(),
            listed_module_names
        );
    }

    /// Turning off the crate a listed renderer draws with is refused, naming
    /// both the renderer and the crate.
    #[test]
    fn a_disabled_data_crate_is_refused() {
        let root = extensions_root_with_renderer(
            "renderer_data_disabled",
            "pill_renderer",
            "pill_rendering",
        );
        let error = HostConfig::effective_enabled_modules(
            None,
            &["pill_renderer".to_string()],
            &["pill_rendering".to_string()],
            &root,
        )
        .unwrap_err();
        assert!(
            matches!(&error, ConfigError::RendererDataCrateDisabled { name, data_crate }
                if name == "pill_renderer" && data_crate == "pill_rendering"),
            "{error:?}"
        );
    }

    /// `host.renderer: none` adds nothing: a run that draws with no renderer
    /// needs no crate for one.
    #[test]
    fn renderer_none_adds_no_data_crate() {
        let root =
            extensions_root_with_renderer("renderer_data_none", "pill_renderer", "pill_rendering");
        assert_eq!(
            HostConfig::effective_enabled_modules(
                Some("none"),
                &["pill_renderer".to_string()],
                &[],
                &root
            )
            .unwrap(),
            ["pill_renderer"]
        );
    }

    /// A renderer the project names but does not enable is refused.
    #[test]
    fn a_named_renderer_that_is_not_enabled_is_refused() {
        let root = extensions_root_with_renderer(
            "renderer_not_enabled",
            "pill_renderer",
            "pill_rendering",
        );
        let error = HostConfig::resolve_renderer(Some("pill_renderer"), &[], &root).unwrap_err();
        assert!(
            matches!(&error, ConfigError::RendererNotEnabled { name } if name == "pill_renderer"),
            "{error:?}"
        );
    }

    /// The editor ignores the renderer override and follows the enabled
    /// modules; every other posture uses the value as written.
    #[test]
    fn the_editor_posture_ignores_the_renderer_setting() {
        assert_eq!(
            HostConfig::renderer_setting_for_posture(true, Some("none")),
            None
        );
        assert_eq!(HostConfig::renderer_setting_for_posture(true, None), None);
        assert_eq!(
            HostConfig::renderer_setting_for_posture(false, Some("none")),
            Some("none")
        );
        assert_eq!(HostConfig::renderer_setting_for_posture(false, None), None);
    }

    /// `host.renderer: none` selects no renderer, and needs no renderer crates.
    #[test]
    fn renderer_none_selects_no_renderer() {
        let root = extensions_root_with("renderer_none", &[]);
        assert_eq!(
            HostConfig::resolve_renderer(Some("none"), &[], &root).unwrap(),
            None
        );
    }

    /// A renderer whose manifest carries no `renderer_data` tag is refused,
    /// naming the renderer.
    #[test]
    fn a_renderer_without_its_data_tag_is_refused() {
        let root = extensions_root_with(
            "renderer_no_tag",
            &["other_renderer", "other_renderer_data"],
        );
        let error = HostConfig::resolve_renderer(
            Some("other_renderer"),
            &["other_renderer".to_string()],
            &root,
        )
        .unwrap_err();
        assert!(
            matches!(&error, ConfigError::RendererDataTagMissing { name } if name == "other_renderer"),
            "{error:?}"
        );
    }

    /// The renderer's data crate loads first, and once even when the settings
    /// list it too; without a renderer the list is unchanged.
    #[test]
    fn the_renderer_data_crate_loads_first_and_once() {
        let listed_module_names = vec![
            "pill_spline".to_string(),
            "pill_rendering".to_string(),
            "pill_audio".to_string(),
        ];
        assert_eq!(
            HostConfig::module_names_with_renderer_data(
                Some("pill_rendering"),
                &listed_module_names
            ),
            ["pill_rendering", "pill_spline", "pill_audio"]
        );
        assert_eq!(
            HostConfig::module_names_with_renderer_data(None, &listed_module_names),
            listed_module_names
        );
    }

    /// A key the settings model does not declare is reported by path rather
    /// than silently changing the module set.
    #[test]
    fn unknown_settings_key_is_reported() {
        let directory = ScratchDirectory::new("project_settings_unknown_key");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("project_settings.yaml"),
            "name: \"Bouncing Balls\"\nbuild_binary_name: \"BouncingBalls\"\n\
             host:\n  hot_reload: true\n",
        )
        .unwrap();

        let settings = ProjectSettings::read(&directory).expect("warn mode reads");
        let diagnostic = settings
            .resolved()
            .diagnostics()
            .first()
            .expect("the misspelled key is reported");
        assert_eq!(diagnostic.path, "host.hot_reload");
        assert_eq!(diagnostic.suggestion.as_deref(), Some("host.hot_reloading"));
    }

    /// Extension names are checked before they become a watch path and a
    /// cargo selector.
    ///
    /// `workspace_member` places the name into both without checking it. Left
    /// unchecked, `../pill_spline` would point the watcher outside
    /// `extensions/` and hand cargo a malformed `--package`. The test drives
    /// the same resolution `from_environment` runs, so it needs no
    /// process-wide working directory.
    #[test]
    fn rejects_traversal_and_duplicate_module_names() {
        let root = ScratchDirectory::new("extension_names");
        let extensions_root = root.join("extensions");
        seed_runtime_crate(&extensions_root, "pill_spline", "pill_spline");

        let traversal_attempt =
            HostConfig::resolve_extensions(&[String::from("../pill_spline")], &extensions_root);
        assert!(
            matches!(
                &traversal_attempt,
                Err(ConfigError::InvalidExtensionName { .. })
            ),
            "a traversal entry must be refused: {traversal_attempt:?}"
        );

        let duplicate_attempt = HostConfig::resolve_extensions(
            &[String::from("pill_spline"), String::from("pill_spline")],
            &extensions_root,
        );
        assert!(
            matches!(
                &duplicate_attempt,
                Err(ConfigError::DuplicateExtensionName { .. })
            ),
            "a repeated entry must be refused: {duplicate_attempt:?}"
        );

        let missing_attempt =
            HostConfig::resolve_extensions(&[String::from("pill_absent")], &extensions_root);
        assert!(
            matches!(
                &missing_attempt,
                Err(ConfigError::ExtensionDirectoryMissing { .. })
            ),
            "a name without a sibling directory must be refused: {missing_attempt:?}"
        );

        let resolved_configurations =
            HostConfig::resolve_extensions(&[String::from("pill_spline")], &extensions_root)
                .expect("a real sibling directory resolves");
        assert_eq!(resolved_configurations.len(), 1);
        assert_eq!(resolved_configurations[0].name, "pill_spline");
        assert_eq!(resolved_configurations[0].folder, "pill_spline");
        assert_eq!(
            resolved_configurations[0].watch_directory,
            "extensions/pill_spline/modules/runtime/src",
            "the validated name still derives the documented watch path"
        );
    }

    /// Every host-spawned build emits the same common flag sequence, in the
    /// same order, with its package selections up front.
    #[test]
    fn host_cargo_command_emits_the_common_flag_sequence() {
        let command = host_cargo_command(&["first".to_string(), "second".to_string()]);
        let expected: Vec<String> = [
            "cargo",
            "build",
            "--package",
            "first",
            "--package",
            "second",
            "--offline",
            "--profile",
            host_profile_name(),
        ]
        .iter()
        .map(|part| part.to_string())
        .collect();
        assert_eq!(command[..expected.len()], expected[..]);
        assert_eq!(
            command.contains(&"--timings".to_string()),
            cargo_timings_enabled(),
            "the timings flag follows the same gate the analytics collector reads"
        );
        assert_eq!(
            &command[command.len() - 2..],
            ["--features", "pill_engine/development"],
            "the development feature is package-qualified onto the engine and comes last"
        );
    }

    // =========================================================================
    // manifest_depends_on_crate
    // =========================================================================

    /// A direct dependency declared as an inline table is detected.
    #[test]
    fn direct_dependency_is_detected() {
        assert!(manifest_depends_on_crate(DEPENDENT_MANIFEST, "pill_spline"));
    }

    /// A dependency renamed through `package = "..."` is detected.
    #[test]
    fn renamed_dependency_is_detected() {
        let manifest_text = r#"
[dependencies]
spline_path = { package = "pill_spline", path = "../../modules/extensions/pill_spline/modules/runtime" }
"#;
        assert!(manifest_depends_on_crate(manifest_text, "pill_spline"));
    }

    /// A dependency with a quoted key (renamed to a non-identifier) is detected
    /// through its `package` value.
    #[test]
    fn quoted_key_rename_is_detected() {
        let manifest_text = r#"
[dependencies]
"spline-path" = { package = "pill_spline", path = "../../modules/extensions/pill_spline/modules/runtime" }
"#;
        assert!(manifest_depends_on_crate(manifest_text, "pill_spline"));
    }

    /// Dev and build dependencies also link the crate into the build.
    #[test]
    fn dev_and_build_dependencies_are_detected() {
        let manifest_text = r#"
[dev-dependencies]
pill_spline = { path = "../../modules/extensions/pill_spline/modules/runtime" }

[build-dependencies]
pill_spline = { path = "../../modules/extensions/pill_spline/modules/runtime" }
"#;
        assert!(manifest_depends_on_crate(manifest_text, "pill_spline"));
    }

    /// A target-specific dependency table is detected.
    #[test]
    fn target_specific_dependency_is_detected() {
        let manifest_text = r#"
[target.'cfg(windows)'.dependencies]
pill_spline = { path = "../../modules/extensions/pill_spline/modules/runtime" }
"#;
        assert!(manifest_depends_on_crate(manifest_text, "pill_spline"));
    }

    /// A dependency written as its own sub-table is detected.
    #[test]
    fn sub_table_dependency_is_detected() {
        let manifest_text = r#"
[dependencies.pill_spline]
path = "../../modules/extensions/pill_spline/modules/runtime"
"#;
        assert!(manifest_depends_on_crate(manifest_text, "pill_spline"));
    }

    /// A manifest that never mentions the crate reports no dependency.
    #[test]
    fn missing_dependency_is_not_detected() {
        assert!(!manifest_depends_on_crate(
            INDEPENDENT_MANIFEST,
            "pill_spline"
        ));
    }

    /// A crate listed only under `[workspace.dependencies]` is shared
    /// infrastructure, not something this project links directly.
    #[test]
    fn workspace_shared_dependency_is_not_a_project_dependency() {
        let manifest_text = r#"
[workspace.dependencies]
pill_spline = { path = "../../modules/extensions/pill_spline/modules/runtime" }

[dependencies]
pill_engine = { path = "../../modules/engine/pill_engine" }
"#;
        assert!(!manifest_depends_on_crate(manifest_text, "pill_spline"));
    }

    /// A crate name appearing outside any dependency section is not a link.
    #[test]
    fn same_name_outside_dependency_sections_is_ignored() {
        let manifest_text = r#"
[package]
name = "pill_spline"

[features]
pill_spline = []

[dependencies]
pill_engine = { path = "../../modules/engine/pill_engine" }
"#;
        assert!(!manifest_depends_on_crate(manifest_text, "pill_spline"));
    }

    /// A longer crate name sharing the prefix must not match.
    #[test]
    fn shared_prefix_does_not_match() {
        let manifest_text = r#"
[dependencies]
pill_spline_extra = { path = "../../modules/extensions/spline_extra/modules/runtime" }
"#;
        assert!(!manifest_depends_on_crate(manifest_text, "pill_spline"));
    }

    // =========================================================================
    // project_depends_on_crate
    // =========================================================================

    /// The project manifest is read from disk and a direct dependency found.
    #[test]
    fn reads_the_project_manifest() {
        let (_manifest_scratch, manifest_path) = write_manifest("dependent", DEPENDENT_MANIFEST);
        let project = native_config(Some(manifest_path.to_str().unwrap()));
        assert!(project_depends_on_crate(
            Path::new("."),
            &project,
            "pill_spline"
        ));
    }

    /// A project that does not depend on the module is not triggered.
    #[test]
    fn independent_manifest_is_not_triggered() {
        let (_manifest_scratch, manifest_path) =
            write_manifest("independent", INDEPENDENT_MANIFEST);
        let project = native_config(Some(manifest_path.to_str().unwrap()));
        assert!(!project_depends_on_crate(
            Path::new("."),
            &project,
            "pill_spline"
        ));
    }

    /// A managed project is never triggered, even with a manifest path set,
    /// because it cannot link a Rust extension crate.
    #[test]
    fn managed_project_is_never_triggered() {
        let (_manifest_scratch, manifest_path) = write_manifest("managed", "# csproj contents\n");
        let mut project = csharp_config();
        project.manifest_path = Some(manifest_path.to_string_lossy().into_owned());
        assert!(!project_depends_on_crate(
            Path::new("."),
            &project,
            "pill_spline"
        ));
    }

    /// A missing manifest counts as "no dependency" rather than an error.
    #[test]
    fn missing_manifest_file_is_not_an_error() {
        let project = native_config(Some("does/not/exist/Cargo.toml"));
        assert!(!project_depends_on_crate(
            Path::new("."),
            &project,
            "pill_spline"
        ));
    }

    /// A config without a manifest path counts as "no dependency".
    #[test]
    fn missing_manifest_path_is_not_an_error() {
        let project = native_config(None);
        assert!(!project_depends_on_crate(
            Path::new("."),
            &project,
            "pill_spline"
        ));
    }
}

#[cfg(test)]
mod profile_tests {
    use super::{
        host_profile_name, host_target_directory, profile_name_for_directory, profile_uses_lto,
    };

    /// The one profile whose cargo name and target directory differ.
    #[test]
    fn the_default_profile_is_named_dev_but_builds_into_debug() {
        assert_eq!(profile_name_for_directory("debug"), "dev");
    }

    /// Only the release family enables LTO, which is what forces spawned builds
    /// to drop `-C prefer-dynamic`. Dev-like launcher profiles (for example
    /// the dioxus CLI's `desktop-dev`) must keep it so modules stay dynamic.
    #[test]
    fn only_the_release_family_uses_lto() {
        for lto_profile in ["release", "release-fast", "release-with-debug"] {
            assert!(
                profile_uses_lto(lto_profile),
                "{lto_profile} must be treated as an LTO profile"
            );
        }
        for dynamic_profile in ["dev", "desktop-dev", "shipping", "test", "bench"] {
            assert!(
                !profile_uses_lto(dynamic_profile),
                "{dynamic_profile} must keep `-C prefer-dynamic`"
            );
        }
    }

    /// Every other profile's directory is its own name, including custom ones.
    #[test]
    fn every_other_profile_directory_is_its_own_name() {
        for directory in ["release", "release-fast", "release-with-debug", "shipping"] {
            assert_eq!(
                profile_name_for_directory(directory),
                directory,
                "{directory} should map to itself"
            );
        }
    }

    /// Whatever the build script recorded has to be usable as a cargo
    /// `--profile` value, or every module build this host runs fails.
    #[test]
    fn the_recorded_profile_is_a_usable_cargo_argument() {
        let profile_name = host_profile_name();
        assert!(
            !profile_name.is_empty(),
            "the profile name must not be empty"
        );
        assert!(
            !profile_name.starts_with('-'),
            "{profile_name:?} would be parsed as a flag, not a profile"
        );
        assert!(
            !profile_name.contains(char::is_whitespace),
            "{profile_name:?} would split into two arguments"
        );
    }

    /// The output directory must be the workspace-relative `target/<profile>`
    /// cargo actually writes into, not an absolute or parent-relative path.
    #[test]
    fn the_target_directory_is_workspace_relative() {
        let target_directory = host_target_directory();
        assert!(
            target_directory.starts_with("target/"),
            "{target_directory:?} must live under the workspace target directory"
        );
        assert!(
            !target_directory.contains(".."),
            "{target_directory:?} must not escape it"
        );
    }

    /// Under `cargo test` the host is a debug build, which is the one case
    /// where the two vocabularies differ - so this pins the pairing end to end.
    #[test]
    fn the_name_and_the_directory_describe_the_same_profile() {
        let expected_name = profile_name_for_directory(
            host_target_directory()
                .strip_prefix("target/")
                .expect("the directory is workspace-relative"),
        )
        .to_string();
        assert_eq!(host_profile_name(), expected_name);
    }
}

#[cfg(test)]
mod host_project_member_validation_tests {
    use super::{
        materialize_host_project_member, EXTENSION_DIRECTORY, HOST_PROJECT_MEMBER_PREFIX,
        PROJECT_MEMBER_DIRECTORY,
    };
    use pill_core::error::ConfigError;

    use crate::scratch::ScratchDirectory;

    /// A project manifest whose one path dependency is filled in per test, so
    /// each case differs only in whether that path resolves.
    fn manifest_with_dependency(dependency_path: &str) -> String {
        format!(
            "[package]\nname = \"project\"\nversion = \"0.1.0\"\n\n[lib]\ncrate-type = [\"cdylib\"]\n\n[dependencies]\npill_engine = {{ path = \"{dependency_path}\" }}\n"
        )
    }

    /// Lays out a workspace with a project at `project/` and returns its root.
    ///
    /// The project directory is a sibling of `extensions/`, matching the real
    /// layout closely enough that relative paths behave the same way.
    fn workspace(test_name: &str, dependency_path: &str) -> ScratchDirectory {
        let root = ScratchDirectory::new(test_name);
        std::fs::create_dir_all(root.join(EXTENSION_DIRECTORY)).unwrap();
        std::fs::create_dir_all(root.join("project").join("src")).unwrap();
        std::fs::write(
            root.join("project").join("Cargo.toml"),
            manifest_with_dependency(dependency_path),
        )
        .unwrap();
        std::fs::write(root.join("project").join("src").join("lib.rs"), "").unwrap();
        root
    }

    /// Path of the member `materialize_host_project_member` would generate.
    fn member_directory(root: &std::path::Path) -> std::path::PathBuf {
        root.join(PROJECT_MEMBER_DIRECTORY)
            .join(format!("{HOST_PROJECT_MEMBER_PREFIX}project"))
    }

    #[test]
    fn writes_the_member_when_every_path_resolves() {
        let root = workspace("resolves", "../real_dependency");
        std::fs::create_dir_all(root.join("real_dependency")).unwrap();

        materialize_host_project_member(&root, "project", "project").unwrap();

        assert!(member_directory(&root).join("Cargo.toml").is_file());
    }

    #[test]
    fn inherits_the_workspace_lints() {
        let root = workspace("inherits_lints", "../real_dependency");
        std::fs::create_dir_all(root.join("real_dependency")).unwrap();

        materialize_host_project_member(&root, "project", "project").unwrap();

        let generated_manifest =
            std::fs::read_to_string(member_directory(&root).join("Cargo.toml")).unwrap();
        assert!(
            generated_manifest.contains("[lints]\nworkspace = true"),
            "the member takes the engine workspace's lint policy: {generated_manifest}"
        );
    }

    #[test]
    fn refuses_to_write_a_member_with_an_unresolvable_path() {
        let root = workspace("unresolvable", "../../modules/engine/pill_engine");

        let error = materialize_host_project_member(&root, "project", "project")
            .expect_err("a dependency path that does not exist must be reported");

        match error {
            ConfigError::ProjectDependencyPathMissing {
                ref dependency,
                ref resolved_path,
                ..
            } => {
                assert_eq!(dependency, "pill_engine");
                assert!(
                    resolved_path.contains("pill_engine"),
                    "the message must name the path that failed, got {resolved_path}"
                );
            }
            other => panic!("expected ProjectDependencyPathMissing, got {other:?}"),
        }
        assert!(
            !member_directory(&root).join("Cargo.toml").exists(),
            "a member Cargo cannot load must never reach the workspace"
        );
    }

    #[test]
    fn clears_a_member_an_earlier_run_left_behind() {
        // The failure this guards against: a member written while the paths
        // did resolve, then invalidated by the project moving. Cargo then
        // refuses to load the workspace, so the build that would rewrite the
        // member cannot run. The host has to clear it on the way out.
        let root = workspace("clears_stale", "../gone");
        let stale_member_directory = member_directory(&root);
        std::fs::create_dir_all(&stale_member_directory).unwrap();
        std::fs::write(
            stale_member_directory.join("Cargo.toml"),
            "[package]\nname = \"stale\"\n",
        )
        .unwrap();

        let _ = materialize_host_project_member(&root, "project", "project")
            .expect_err("the dependency path does not exist");

        assert!(
            !stale_member_directory.exists(),
            "the unloadable member must be removed"
        );
    }

    #[test]
    fn drops_the_projects_workspace_tables() {
        let root = workspace("workspace_tables", "../real_dependency");
        std::fs::create_dir_all(root.join("real_dependency")).unwrap();
        // A standalone project declares itself a workspace root; the generated
        // member must not carry those tables, or Cargo reports multiple
        // workspace roots.
        let manifest_text = format!(
            "{}\n[workspace.dependencies]\nshared = {{ version = \"1\" }}\n\n[workspace]\n",
            manifest_with_dependency("../real_dependency")
        );
        std::fs::write(root.join("project").join("Cargo.toml"), manifest_text).unwrap();

        materialize_host_project_member(&root, "project", "project").unwrap();

        let generated_manifest =
            std::fs::read_to_string(member_directory(&root).join("Cargo.toml")).unwrap();
        assert!(
            !generated_manifest.contains("[workspace"),
            "workspace tables must be dropped: {generated_manifest}"
        );
        assert!(
            generated_manifest.contains(&format!("name = \"{HOST_PROJECT_MEMBER_PREFIX}project\"")),
            "the member carries its own package name: {generated_manifest}"
        );
    }

    #[test]
    fn reports_a_manifest_that_is_not_valid_toml() {
        let root = workspace("invalid_toml", "../real_dependency");
        std::fs::write(
            root.join("project").join("Cargo.toml"),
            "this is not = = toml",
        )
        .unwrap();

        let error = materialize_host_project_member(&root, "project", "project")
            .expect_err("a manifest that does not parse must be reported");

        assert!(
            matches!(error, ConfigError::ProjectManifestParseFailed { .. }),
            "expected ProjectManifestParseFailed, got {error:?}"
        );
    }
}

#[cfg(test)]
mod host_project_member_pruning_tests {
    use super::{EXTENSION_DIRECTORY, PROJECT_MEMBER_DIRECTORY};
    use crate::generated_members::prune_stale_host_project_members;

    use crate::scratch::ScratchDirectory;

    /// Creates `<member_directory_name>/<member_name>/Cargo.toml` under `root`
    /// and returns its directory, so a test can assert on the directory rather
    /// than the file.
    fn seed_member_in(
        root: &std::path::Path,
        member_directory_name: &str,
        member_name: &str,
    ) -> std::path::PathBuf {
        let member_directory = root.join(member_directory_name).join(member_name);
        std::fs::create_dir_all(&member_directory).unwrap();
        std::fs::write(
            member_directory.join("Cargo.toml"),
            "[package]
name = \"x\"
",
        )
        .unwrap();
        member_directory
    }

    /// A generated project member under `projects_generated/`.
    fn seed_member(root: &std::path::Path, member_name: &str) -> std::path::PathBuf {
        seed_member_in(root, PROJECT_MEMBER_DIRECTORY, member_name)
    }

    /// Builds a temporary workspace root holding only `projects_generated/`,
    /// removed on drop.
    fn workspace(test_name: &str) -> ScratchDirectory {
        let root = ScratchDirectory::new(test_name);
        std::fs::create_dir_all(root.join(PROJECT_MEMBER_DIRECTORY)).unwrap();
        root
    }

    #[test]
    fn removes_a_member_left_by_a_previous_project() {
        let root = workspace("previous");
        let stale_member = seed_member(&root, "host_project_old");
        let legacy_member = seed_member_in(&root, EXTENSION_DIRECTORY, "host_project_flat");
        let kept_member = seed_member(&root, "host_project_current");

        prune_stale_host_project_members(&root, &kept_member);

        assert!(
            !stale_member.exists(),
            "the previous project's member must be gone"
        );
        assert!(
            !legacy_member.exists(),
            "a member an older host left flat in extensions/ must be gone"
        );
        assert!(
            kept_member.exists(),
            "the member being materialized must survive"
        );
    }

    #[test]
    fn leaves_real_extensions_alone() {
        let root = workspace("real_modules");
        let real_module = seed_member_in(&root, EXTENSION_DIRECTORY, "pill_spline");
        let kept_member = seed_member(&root, "host_project_current");

        prune_stale_host_project_members(&root, &kept_member);

        assert!(
            real_module.exists(),
            "only host-generated members carry the prefix; a real module must not be deleted"
        );
    }

    #[test]
    fn tolerates_a_missing_extensions_directory() {
        let root = ScratchDirectory::new("prune_missing");

        // This must not panic. A workspace with no `extensions/` folder yet is
        // valid, and refusing to start because of that would be worse than the
        // stale member this function exists to clean up.
        prune_stale_host_project_members(&root, &root.join("nothing"));
    }
}

#[cfg(test)]
mod hot_patch_manifest_tests {
    use super::{
        materialize_host_project_member, HOST_PROJECT_MEMBER_PREFIX, PROJECT_MEMBER_DIRECTORY,
    };

    use crate::scratch::ScratchDirectory;

    /// A hot-patching host needs the generated member to build an `rlib` too,
    /// or a patch has nothing to link the project's types from.
    #[test]
    fn generated_member_builds_an_rlib_for_hot_patching() {
        let root = ScratchDirectory::new("member_hot_patch_rlib");
        std::fs::create_dir_all(root.join("project").join("src")).unwrap();
        std::fs::write(
            root.join("project").join("Cargo.toml"),
            "[package]\nname = \"project\"\n\n[lib]\ncrate-type = [\"cdylib\"]\n\n[dependencies]\n",
        )
        .unwrap();
        std::fs::write(root.join("project").join("src").join("lib.rs"), "").unwrap();

        materialize_host_project_member(&root, "project", "project").unwrap();

        let generated_manifest = std::fs::read_to_string(
            root.join(PROJECT_MEMBER_DIRECTORY)
                .join(format!("{HOST_PROJECT_MEMBER_PREFIX}project"))
                .join("Cargo.toml"),
        )
        .unwrap();
        assert!(
            generated_manifest.contains("cdylib"),
            "{generated_manifest}"
        );
        assert!(
            generated_manifest.contains("rlib"),
            "the member must build an rlib when hot patching: {generated_manifest}"
        );
    }
}

#[cfg(test)]
mod host_module_wrapper_pruning_tests {
    use super::{
        prune_stale_host_module_wrappers, EDITOR_DIRECTORY, EXTENSION_DIRECTORY,
        GENERATED_DIRECTORY,
    };

    use crate::scratch::ScratchDirectory;

    /// Creates `<parent>/generated/<wrapper>/Cargo.toml` under `root` and
    /// returns the wrapper's directory.
    ///
    /// The manifest carries the engine dependency every generated wrapper has
    /// and, when a wrapped crate is given, links that crate by path. That path
    /// may not exist, standing in for a crate that moved away.
    fn seed_wrapper(
        root: &std::path::Path,
        parent_directory: &std::path::Path,
        wrapper_name: &str,
        wrapped_crate: Option<&std::path::Path>,
    ) -> std::path::PathBuf {
        let directory = root
            .join(parent_directory)
            .join(GENERATED_DIRECTORY)
            .join(wrapper_name);
        std::fs::create_dir_all(&directory).unwrap();
        let mut manifest_text = format!(
            "[package]\nname = \"{wrapper_name}\"\nversion = \"0.1.0\"\n\n[dependencies]\n\
             pill_engine = {{ path = \"{}\" }}\n",
            toml_path(&root.join("engine").join("pill_engine"))
        );
        if let Some(wrapped_crate) = wrapped_crate {
            let wrapped_crate_name = wrapper_name.trim_start_matches("host_module_");
            manifest_text.push_str(&format!(
                "{wrapped_crate_name} = {{ path = \"{}\" }}\n",
                toml_path(wrapped_crate)
            ));
        }
        std::fs::write(directory.join("Cargo.toml"), manifest_text).unwrap();
        directory
    }

    /// The extension folder `folder`, relative to the workspace root.
    fn extension_folder_path(folder: &str) -> std::path::PathBuf {
        std::path::Path::new(EXTENSION_DIRECTORY).join(folder)
    }

    /// A path as a TOML basic string holds it: forward slashes, so a Windows
    /// backslash is not read as an escape.
    fn toml_path(path: &std::path::Path) -> String {
        path.display().to_string().replace('\\', "/")
    }

    /// A kept wrapper survives, in an extension folder and in the editor
    /// folder alike. So does a wrapper whose crate is still on disk even when
    /// this run does not load it, because another posture may be loading that
    /// crate. A wrapper whose crate is gone, one in a folder the crate no
    /// longer lives in, and one an older host left directly in `extensions/`
    /// are all removed. A grouped extension's wrappers are pruned in the
    /// extension's own `generated/`. Real crates and the anchor are never
    /// touched.
    #[test]
    fn keeps_the_wrappers_of_crates_that_still_exist() {
        let root = ScratchDirectory::new("prune_wrappers");
        let spline_crate = root
            .join(EXTENSION_DIRECTORY)
            .join("pill_spline")
            .join("modules")
            .join("runtime");
        std::fs::create_dir_all(&spline_crate).unwrap();
        let audio_crate = root
            .join(EXTENSION_DIRECTORY)
            .join("pill_audio")
            .join("modules")
            .join("runtime");
        std::fs::create_dir_all(&audio_crate).unwrap();
        let kept_wrapper = seed_wrapper(
            &root,
            &extension_folder_path("pill_spline"),
            "host_module_pill_spline",
            Some(&spline_crate),
        );
        // Not loaded by this run, but its crate is there: another posture owns
        // it.
        let other_posture_wrapper = seed_wrapper(
            &root,
            &extension_folder_path("pill_audio"),
            "host_module_pill_audio",
            Some(&audio_crate),
        );
        // Its crate has moved away, so the member it would be cannot resolve.
        let gone_crate_wrapper = seed_wrapper(
            &root,
            &extension_folder_path("pill_gone"),
            "host_module_pill_gone",
            Some(
                &root
                    .join(EXTENSION_DIRECTORY)
                    .join("pill_gone")
                    .join("modules"),
            ),
        );
        let moved_wrapper = seed_wrapper(
            &root,
            &extension_folder_path("pill_old_folder"),
            "host_module_pill_spline",
            None,
        );
        let kept_group_wrapper = seed_wrapper(
            &root,
            &extension_folder_path("rendering/pill_renderer"),
            "host_module_pill_renderer",
            None,
        );
        let unloaded_group_wrapper = seed_wrapper(
            &root,
            &extension_folder_path("rendering/pill_audio"),
            "host_module_pill_audio",
            None,
        );
        let kept_editor_wrapper = seed_wrapper(
            &root,
            std::path::Path::new(EDITOR_DIRECTORY),
            "host_module_pill_editor_shell",
            None,
        );
        let unloaded_editor_wrapper = seed_wrapper(
            &root,
            std::path::Path::new(EDITOR_DIRECTORY),
            "host_module_pill_editor_gadget",
            None,
        );
        let editor_anchor = root
            .join(EDITOR_DIRECTORY)
            .join(GENERATED_DIRECTORY)
            .join("README.md");
        std::fs::write(&editor_anchor, "anchor").unwrap();
        let flat_wrapper = root.join(EXTENSION_DIRECTORY).join("host_module_pill_test");
        std::fs::create_dir_all(&flat_wrapper).unwrap();
        let real_crate = root
            .join(EXTENSION_DIRECTORY)
            .join("pill_spline")
            .join("pill_spline");
        std::fs::create_dir_all(&real_crate).unwrap();

        prune_stale_host_module_wrappers(
            &root,
            &[
                kept_wrapper.clone(),
                kept_editor_wrapper.clone(),
                kept_group_wrapper.clone(),
            ],
        );

        assert!(
            kept_wrapper.exists(),
            "the loaded crate's wrapper must survive"
        );
        assert!(
            other_posture_wrapper.exists(),
            "a wrapper whose crate still exists must survive an unloaded run: another host is loading it"
        );
        assert!(
            kept_group_wrapper.exists(),
            "a grouped crate's wrapper must survive"
        );
        assert!(
            !unloaded_group_wrapper.exists(),
            "a grouped crate whose wrapper names no live crate must lose it"
        );
        assert!(
            kept_editor_wrapper.exists(),
            "the loaded editor module's wrapper must survive"
        );
        assert!(
            !gone_crate_wrapper.exists(),
            "a wrapper whose crate moved away must be gone"
        );
        assert!(
            !unloaded_editor_wrapper.exists(),
            "a wrapper of an editor module whose wrapper names no live crate must be gone"
        );
        assert!(
            !moved_wrapper.exists(),
            "a wrapper in the wrong folder must be gone"
        );
        assert!(
            !flat_wrapper.exists(),
            "a flat wrapper from an older host must be gone"
        );
        assert!(real_crate.exists(), "a real crate must never be removed");
        assert!(
            editor_anchor.exists(),
            "the tracked anchor of the editor's generated folder must stay"
        );
    }
}

#[cfg(test)]
mod editor_module_tests {
    use super::{
        materialize_host_module_wrapper, HostConfig, EDITOR_DIRECTORY, GENERATED_DIRECTORY,
    };
    use pill_core::error::ConfigError;
    use std::collections::BTreeMap;

    use crate::scratch::ScratchDirectory;

    /// Creates `editor/<directory_name>/Cargo.toml` under `root`, declaring
    /// `package_name` and, when given, the `editor_frontend` tag.
    fn seed_editor_folder_crate(
        root: &std::path::Path,
        directory_name: &str,
        package_name: &str,
        editor_frontend: Option<&str>,
    ) {
        let directory = root.join(EDITOR_DIRECTORY).join(directory_name);
        std::fs::create_dir_all(directory.join("src")).unwrap();
        let mut manifest_text =
            format!("[package]\nname = \"{package_name}\"\nversion = \"0.1.0\"\n");
        if let Some(tag) = editor_frontend {
            manifest_text.push_str(&format!(
                "\n[package.metadata.pill]\neditor_frontend = \"{tag}\"\n"
            ));
        }
        std::fs::write(directory.join("Cargo.toml"), manifest_text).unwrap();
    }

    /// Only the crates tagged for this host's frontend are editor modules, in
    /// directory name order. The untagged executables and core, a crate tagged
    /// for another frontend, and the wrappers' `generated/` folder stay out.
    #[test]
    fn resolves_the_tagged_crates_of_the_editor_folder() {
        let root = ScratchDirectory::new("editor_modules");
        seed_editor_folder_crate(&root, "pill_editor", "pill_editor", None);
        seed_editor_folder_crate(&root, "pill_editor_core", "pill_editor_core", None);
        seed_editor_folder_crate(
            &root,
            "pill_editor_shell",
            "pill_editor_shell",
            Some("egui"),
        );
        seed_editor_folder_crate(
            &root,
            "pill_editor_alpha",
            "pill_editor_alpha",
            Some("egui"),
        );
        seed_editor_folder_crate(
            &root,
            "pill_editor_other",
            "pill_editor_other",
            Some("other"),
        );
        seed_editor_folder_crate(
            &root,
            &format!("{GENERATED_DIRECTORY}/host_module_pill_editor_shell"),
            "host_module_pill_editor_shell",
            Some("egui"),
        );

        let modules = HostConfig::resolve_editor_modules(&root.join(EDITOR_DIRECTORY), "egui")
            .expect("a seeded editor folder resolves");

        let crate_names: Vec<&str> = modules.iter().map(|module| module.name.as_str()).collect();
        assert_eq!(crate_names, ["pill_editor_alpha", "pill_editor_shell"]);
        let shell = &modules[1];
        assert!(shell.is_editor_crate);
        assert_eq!(shell.folder, EDITOR_DIRECTORY);
        assert_eq!(shell.crate_directory, "editor/pill_editor_shell");
        assert_eq!(shell.watch_directory, "editor/pill_editor_shell/src");
        assert_eq!(shell.library_name, "pill_editor_shell");
        assert_eq!(shell.wrapper_library_name, "host_module_pill_editor_shell");
        assert_eq!(
            shell.wrapper_directory,
            "editor/generated/host_module_pill_editor_shell"
        );
    }

    /// A workspace without an editor folder has no editor modules.
    #[test]
    fn a_missing_editor_folder_has_no_modules() {
        let root = ScratchDirectory::new("editor_modules_missing");

        let modules = HostConfig::resolve_editor_modules(&root.join(EDITOR_DIRECTORY), "egui")
            .expect("a missing folder is not an error");

        assert!(modules.is_empty());
    }

    /// A crate in the editor folder still tagged for the `pill_ui` frontend is
    /// refused rather than skipped, like an extension's editor crate.
    #[test]
    fn refuses_the_retired_editor_frontend_tag() {
        let root = ScratchDirectory::new("editor_modules_retired");
        seed_editor_folder_crate(&root, "pill_editor_old", "pill_editor_old", Some("pill_ui"));

        let refusal = HostConfig::resolve_editor_modules(&root.join(EDITOR_DIRECTORY), "egui");

        assert!(
            matches!(&refusal, Err(ConfigError::RetiredEditorFrontend { name }) if name == "pill_editor_old"),
            "{refusal:?}"
        );
    }

    /// The module's wrapper is written into the editor folder's `generated/`,
    /// linking the crate where it lives.
    #[test]
    fn writes_the_wrapper_into_the_editor_generated_folder() {
        let root = ScratchDirectory::new("editor_modules_wrapper");
        seed_editor_folder_crate(
            &root,
            "pill_editor_shell",
            "pill_editor_shell",
            Some("egui"),
        );
        let modules = HostConfig::resolve_editor_modules(&root.join(EDITOR_DIRECTORY), "egui")
            .expect("a seeded editor folder resolves");

        materialize_host_module_wrapper(&root, &modules[0], false, &BTreeMap::new())
            .expect("the wrapper is written");

        let wrapper = root
            .join(EDITOR_DIRECTORY)
            .join(GENERATED_DIRECTORY)
            .join("host_module_pill_editor_shell");
        let manifest_text = std::fs::read_to_string(wrapper.join("Cargo.toml")).unwrap();
        assert!(
            manifest_text.contains("name = \"host_module_pill_editor_shell\""),
            "{manifest_text}"
        );
        assert!(
            manifest_text.contains("pill_editor_shell = { path ="),
            "the wrapper links the module by its path: {manifest_text}"
        );
        let source_text = std::fs::read_to_string(wrapper.join("src").join("lib.rs")).unwrap();
        assert!(
            source_text.contains("pill_editor_shell::__pill_module_entry_points!();"),
            "{source_text}"
        );
    }
}

#[cfg(test)]
mod project_editor_crate_tests {
    use super::{
        prune_stale_project_editor_wrappers, resolve_project_editor_crate,
        HOST_MODULE_MEMBER_PREFIX, PROJECT_MEMBER_DIRECTORY,
    };
    use pill_core::error::ConfigError;
    use std::collections::BTreeMap;

    use crate::scratch::ScratchDirectory;

    /// Lays out a workspace with a project at `project/`, optionally with its
    /// editor crate at `project/project_editor/` and a frontend tag.
    fn workspace(test_name: &str, editor_tag: Option<&str>) -> ScratchDirectory {
        let root = ScratchDirectory::new(test_name);
        std::fs::create_dir_all(root.join("project").join("src")).unwrap();
        std::fs::write(
            root.join("project").join("Cargo.toml"),
            "[package]\nname = \"project\"\nversion = \"0.1.0\"\n\n[lib]\ncrate-type = [\"cdylib\"]\n",
        )
        .unwrap();
        std::fs::write(root.join("project").join("src").join("lib.rs"), "").unwrap();
        if let Some(tag) = editor_tag {
            let crate_directory = root.join("project").join("project_editor");
            std::fs::create_dir_all(crate_directory.join("src")).unwrap();
            std::fs::write(
                crate_directory.join("Cargo.toml"),
                format!(
                    "[package]\nname = \"project_editor\"\nversion = \"0.1.0\"\n\n[package.metadata.pill]\neditor_frontend = \"{tag}\"\n"
                ),
            )
            .unwrap();
            std::fs::write(crate_directory.join("src").join("lib.rs"), "").unwrap();
        }
        root
    }

    /// The wrapper `resolve_project_editor_crate` writes for `project`.
    fn wrapper_directory(root: &std::path::Path) -> std::path::PathBuf {
        root.join(PROJECT_MEMBER_DIRECTORY)
            .join(format!("{HOST_MODULE_MEMBER_PREFIX}project_editor"))
    }

    #[test]
    fn an_untagged_editor_crate_is_resolved_and_wrapped() {
        let root = workspace("project_editor_resolved", Some(""));
        // A tag-less crate: write the manifest again without the metadata
        // table, which is what a project author writes by omitting the tag.
        std::fs::write(
            root.join("project")
                .join("project_editor")
                .join("Cargo.toml"),
            "[package]\nname = \"project_editor\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let configuration = resolve_project_editor_crate(&root, "project", "project", "egui")
            .unwrap()
            .expect("an untagged editor crate resolves under every frontend");

        assert_eq!(configuration.name, "project_editor");
        assert!(configuration.is_editor_crate);
        assert_eq!(
            configuration.watch_directory, "project/project_editor/src",
            "the crate is watched where it lives"
        );
        assert_eq!(
            configuration.wrapper_library_name,
            "host_module_project_editor"
        );
        let manifest_text =
            std::fs::read_to_string(wrapper_directory(&root).join("Cargo.toml")).unwrap();
        assert!(
            manifest_text.contains("name = \"host_module_project_editor\""),
            "{manifest_text}"
        );
        assert!(
            manifest_text.contains("project_editor = { path ="),
            "the wrapper links the editor crate by its resolved path: {manifest_text}"
        );
        assert!(wrapper_directory(&root)
            .join("src")
            .join("lib.rs")
            .is_file());
    }

    #[test]
    fn a_project_without_an_editor_crate_has_none() {
        let root = workspace("project_editor_absent", None);

        let configuration = resolve_project_editor_crate(&root, "project", "project", "egui")
            .expect("a project without an editor part is the ordinary case");

        assert!(configuration.is_none());
        assert!(
            !wrapper_directory(&root).exists(),
            "no wrapper is written for a crate that does not exist"
        );
    }

    #[test]
    fn a_crate_tagged_for_another_frontend_is_skipped() {
        let root = workspace("project_editor_other_frontend", Some("some_other_editor"));

        let configuration = resolve_project_editor_crate(&root, "project", "project", "egui")
            .expect("another frontend's crate is not an error");

        assert!(
            configuration.is_none(),
            "a crate tagged for another frontend is left out"
        );
        assert!(!wrapper_directory(&root).exists());
    }

    #[test]
    fn the_retired_frontend_tag_is_refused() {
        let root = workspace("project_editor_retired_frontend", Some("pill_ui"));

        let error = resolve_project_editor_crate(&root, "project", "project", "egui")
            .expect_err("the retired frontend tag is refused rather than skipped");

        match error {
            ConfigError::RetiredEditorFrontend { name } => assert_eq!(name, "project_editor"),
            other => panic!("expected the retired-frontend error, got {other:?}"),
        }
    }

    #[test]
    fn a_leftover_wrapper_is_pruned_and_the_kept_one_survives() {
        let root = workspace("project_editor_prune", Some(""));
        std::fs::write(
            root.join("project")
                .join("project_editor")
                .join("Cargo.toml"),
            "[package]\nname = \"project_editor\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        resolve_project_editor_crate(&root, "project", "project", "egui")
            .unwrap()
            .expect("the project's editor crate resolves");
        let kept_wrapper = wrapper_directory(&root);
        assert!(kept_wrapper.join("Cargo.toml").is_file());
        let stale_wrapper = root
            .join(PROJECT_MEMBER_DIRECTORY)
            .join(format!("{HOST_MODULE_MEMBER_PREFIX}another_project_editor"));
        std::fs::create_dir_all(&stale_wrapper).unwrap();
        std::fs::write(
            stale_wrapper.join("Cargo.toml"),
            "[package]\nname = \"x\"\n",
        )
        .unwrap();

        prune_stale_project_editor_wrappers(&root, Some(kept_wrapper.as_path()));
        assert!(
            kept_wrapper.join("Cargo.toml").is_file(),
            "the wrapper of the project this host runs survives"
        );
        assert!(
            !stale_wrapper.exists(),
            "a wrapper of a project the host no longer runs must be gone"
        );

        prune_stale_project_editor_wrappers(&root, None);
        assert!(
            kept_wrapper.join("Cargo.toml").is_file(),
            "a game posture keeps the wrapper of an editor crate that still exists: \
             an editor host beside it is still loading that module"
        );
        assert!(
            !stale_wrapper.exists(),
            "a wrapper naming no live crate is pruned in either posture"
        );
    }

    /// A settings edit that moves a build option rewrites that module's wrapper
    /// and names it; the same settings again rewrite nothing.
    #[test]
    fn a_settings_edit_rewrites_only_the_wrapper_whose_options_moved() {
        let root = ScratchDirectory::new("wrapper_settings_edit");
        let root_path = root.path().to_path_buf();
        let crate_directory = root_path
            .join(super::EXTENSION_DIRECTORY)
            .join("pill_probe")
            .join("modules")
            .join("runtime");
        std::fs::create_dir_all(&crate_directory).expect("the crate directory is created");
        std::fs::write(
            crate_directory.join("Cargo.toml"),
            "[package]\n\
             name = \"pill_probe\"\n\
             version = \"0.1.0\"\n\
             edition = \"2021\"\n\
             \n\
             [features]\n\
             default = []\n\
             ray_tracing = []\n\
             \n\
             [package.metadata.pill.settings.build]\n\
             ray_tracing = { default = false }\n",
        )
        .expect("the manifest is written");
        let crate_location =
            super::find_extension_crate(&root_path.join(super::EXTENSION_DIRECTORY), "pill_probe")
                .expect("the probe crate is found");
        let wrappers = [super::WrapperTarget {
            extension: super::ExtensionConfig::workspace_member(&crate_location),
            is_renderer_module: false,
        }];
        let project_settings_for = |build: &str| {
            let directory = ScratchDirectory::new("wrapper_settings_project");
            std::fs::write(
                directory.path().join(super::PROJECT_SETTINGS_FILE),
                format!(
                    "name: \"Probe\"\nbuild_binary_name: \"Probe\"\nmodules:\n  pill_probe:\n    enabled: true\n{build}"
                ),
            )
            .expect("the project file writes");
            super::ProjectSettings::read(directory.path()).expect("the project reads")
        };
        let option_off_settings = project_settings_for("");
        let option_on_settings = project_settings_for("    build:\n      ray_tracing: true\n");

        let rewritten_modules = crate::generated_members::rewrite_wrappers_for_settings(
            &root_path,
            &wrappers,
            &option_off_settings,
            &option_on_settings,
        )
        .expect("the wrapper is rewritten");
        assert_eq!(
            rewritten_modules,
            ["pill_probe"],
            "the module whose option moved is named"
        );

        let second_rewrite_modules = crate::generated_members::rewrite_wrappers_for_settings(
            &root_path,
            &wrappers,
            &option_on_settings,
            &option_on_settings,
        )
        .expect("nothing is rewritten");
        assert!(
            second_rewrite_modules.is_empty(),
            "the same settings rewrite no wrapper: {second_rewrite_modules:?}"
        );
    }

    /// A build option follows the project. The wrapper turns on the features
    /// the project chose, keeps the module's own features, and refuses a name
    /// the manifest never declared.
    #[test]
    fn a_build_option_follows_the_project() {
        let root = ScratchDirectory::new("wrapper_build_options");
        let root_path = root.path().to_path_buf();
        let crate_directory = root_path
            .join(super::EXTENSION_DIRECTORY)
            .join("pill_probe")
            .join("modules")
            .join("runtime");
        std::fs::create_dir_all(&crate_directory).expect("the crate directory is created");
        std::fs::write(
            crate_directory.join("Cargo.toml"),
            "[package]\n\
             name = \"pill_probe\"\n\
             version = \"0.1.0\"\n\
             edition = \"2021\"\n\
             \n\
             [features]\n\
             default = []\n\
             internal = []\n\
             ray_tracing = []\n\
             \n\
             [package.metadata.pill.settings.build]\n\
             ray_tracing = { default = false }\n",
        )
        .expect("the manifest is written");
        let crate_location =
            super::find_extension_crate(&root_path.join(super::EXTENSION_DIRECTORY), "pill_probe")
                .expect("the probe crate is found");
        let extension = super::ExtensionConfig::workspace_member(&crate_location);
        let manifest_path = root_path
            .join(&extension.wrapper_directory)
            .join("Cargo.toml");
        let written_features = || {
            let manifest_text =
                std::fs::read_to_string(&manifest_path).expect("the wrapper manifest is written");
            manifest_text
                .lines()
                .find(|line| line.starts_with("pill_probe = "))
                .expect("the wrapper links the extension")
                .to_string()
        };

        super::materialize_host_module_wrapper(&root_path, &extension, false, &BTreeMap::new())
            .expect("a project that chooses nothing writes the wrapper");
        assert!(
            written_features().contains("features = [\"internal\"]"),
            "the module's own feature stays on and the build option's default off: {}",
            written_features()
        );

        let mut chosen_options = BTreeMap::new();
        chosen_options.insert("ray_tracing".to_string(), true);
        super::materialize_host_module_wrapper(&root_path, &extension, false, &chosen_options)
            .expect("a project that turns the option on writes the wrapper");
        assert!(
            written_features().contains("features = [\"internal\", \"ray_tracing\"]"),
            "the chosen option joins the module's own feature: {}",
            written_features()
        );

        let mut unknown_options = BTreeMap::new();
        unknown_options.insert("gpu_timing".to_string(), true);
        let refusal =
            super::materialize_host_module_wrapper(&root_path, &extension, false, &unknown_options);
        assert!(
            matches!(&refusal, Err(ConfigError::UnknownModuleFeature { module, option })
                if module == "pill_probe" && option == "gpu_timing"),
            "{refusal:?}"
        );
    }
}
