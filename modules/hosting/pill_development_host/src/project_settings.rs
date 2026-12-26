//! The project's settings: the declarations the host owns, the two files it
//! reads, and the one resolution every consumer asks for.
//!
//! # Responsibilities
//!
//! - Declares the `host`, `engine` and `editor` entries: the switches the
//!   development host obeys, the values a shipped build starts with, and the
//!   editor's project layer.
//! - Reads `project_settings.yaml` and `project_settings.local.yaml`, in that
//!   order, into the engine's settings documents, which hold only what the
//!   files set.
//! - Resolves them against the declarations and the environment, logs what
//!   came from where, and reports what cannot be used - as a warning, or as a
//!   configuration error under the strict switch.
//! - Names the modules the project enables, in the order the file lists them,
//!   which is the order they load in.
//!
//! # Design
//!
//! One resolver serves the host and every module: this module only supplies
//! the declarations it owns and the two documents. The order values are
//! applied in, where each one came from and the diagnostics all live in
//! `pill_engine`'s settings model. A module's own runtime settings are
//! declared in the module, so the host does not know their schema: it
//! validates the entries that are its own and lets a module's registration
//! supply the rest.

// Standard library
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// External crates
use serde::Deserialize;
use tracing::{info, warn};

// Current crate
use pill_core::error::ConfigError;
use pill_core::profiling::{ScopeLevel, ScopeProfilingConfiguration};
use pill_core::telemetry::telemetry_target;
use pill_engine::{
    parse_environment_value, resolve, ApplyTiming, BuildTargetOverrides, ModuleSettingsSchema,
    Overlay, ProjectSettingsDocument, ResolvedSettings, SettingDefault, SettingSpec,
    SettingsDocument, SettingsEnvironment, SettingsResolutionInput,
};

// =============================================================================
// Constants
// =============================================================================

/// The project's settings file, in the project root.
pub const PROJECT_SETTINGS_FILE: &str = "project_settings.yaml";

/// The local override that sits beside the project file. It has the same
/// shape, its values are read after the project file's so they win, and it is
/// never committed.
pub const PROJECT_SETTINGS_LOCAL_FILE: &str = "project_settings.local.yaml";

/// The environment variable plain text used to set the scope-profiling level.
///
/// It still sets the level when the table's own
/// `PILL__ENGINE__SCOPE_PROFILING__LEVEL` is absent, and the host says which
/// name it read. Targets are file-only, like `host.logging.targets`.
pub const LEGACY_SCOPE_PROFILING_VARIABLE: &str = "PILL__ENGINE__SCOPE_PROFILING";

// =============================================================================
// SettingsStamp
// =============================================================================

/// When a project's two settings files last changed, so an edit is noticed.
///
/// The shape of a file is its length and its modification time. A settings
/// file is a few hundred bytes of text, so a rewrite that changes neither -
/// which an editor can do - is not worth hashing the content of both files on
/// every frame.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsStamp {
    /// The project file's shape, or `None` when it does not exist.
    project_file: Option<FileShape>,
    /// The local override's shape, or `None` when it does not exist.
    local_file: Option<FileShape>,
}

/// One file's length and modification time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileShape {
    /// The file's length in bytes.
    length: u64,
    /// The file's modification time, in nanoseconds since the Unix epoch.
    modified: u128,
}

impl FileShape {
    /// The shape of `path`, or `None` when it cannot be read.
    fn from_path(path: &Path) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok()?;
        let modified = metadata
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_nanos();
        Some(Self {
            length: metadata.len(),
            modified,
        })
    }
}

impl SettingsStamp {
    /// The current shape of a project's two settings files.
    pub fn of(project_directory: &Path) -> Self {
        Self {
            project_file: FileShape::from_path(&project_directory.join(PROJECT_SETTINGS_FILE)),
            local_file: FileShape::from_path(&project_directory.join(PROJECT_SETTINGS_LOCAL_FILE)),
        }
    }

    /// The project's settings and their new stamp, once either file has
    /// changed since this stamp was taken.
    ///
    /// Returns `None` when both files are as they were. It also returns `None`
    /// when the new text cannot be read or parsed: the caller keeps running
    /// the settings it has, and the next edit tries again.
    pub fn reread(&self, project_directory: &Path) -> Option<(Self, ProjectSettings)> {
        let stamp = Self::of(project_directory);
        if stamp == *self {
            return None;
        }
        let project_settings = ProjectSettings::read(project_directory).ok()?;
        Some((stamp, project_settings))
    }
}

/// The host's own settings: `host: {}` in the project's file.
pub(crate) const HOST_SETTINGS: ModuleSettingsSchema = ModuleSettingsSchema::new(
    "host",
    &[
        SettingSpec::new(
            "",
            "renderer",
            SettingDefault::Text(""),
            "The renderer this run draws with, or `none`. Empty follows the enabled modules.",
        ),
        SettingSpec::new(
            "",
            "hot_reloading",
            SettingDefault::Bool(true),
            "Whether an edit to the project or an extension is noticed.",
        )
        .with_timing(ApplyTiming::Live),
        SettingSpec::new(
            "",
            "function_hot_patching",
            SettingDefault::Bool(true),
            "Whether a watched edit may be compiled into the running module.",
        )
        .with_timing(ApplyTiming::Live),
        SettingSpec::new(
            "",
            "assets_hot_reloading",
            SettingDefault::Bool(true),
            "Whether the asset and shader trees are watched.",
        )
        .with_timing(ApplyTiming::Live),
        SettingSpec::new(
            "",
            "watch_debounce_ms",
            SettingDefault::Integer(60),
            "How many milliseconds a burst of file events is collected before it counts \
             as one change. Raise it when an editor's save arrives in pieces.",
        )
        .with_minimum(0.0),
        SettingSpec::new(
            "",
            "strict_settings",
            SettingDefault::Bool(false),
            "Whether a settings problem stops the run instead of warning.",
        ),
        SettingSpec::new(
            "",
            "csharp_profile",
            SettingDefault::Text("debug"),
            "How a C# project and the C# runtime are built: `debug`, which a debugger \
             can step through, or `release`, which is optimized.",
        ),
        SettingSpec::new(
            "assets",
            "scan_on_start",
            SettingDefault::Bool(false),
            "Whether every source asset is imported right after the project starts.",
        ),
        SettingSpec::new(
            "logging",
            "level",
            SettingDefault::Text(""),
            "One log level for every target.",
        ),
        SettingSpec::new(
            "logging",
            "timestamp",
            SettingDefault::Text(""),
            "How each log line writes its local time: `date_time` or `time`.",
        ),
        SettingSpec::new(
            "logging",
            "source_location",
            SettingDefault::Bool(false),
            "Whether each log line ends with its source file and line.",
        ),
        SettingSpec::new(
            "logging",
            "targets",
            SettingDefault::EmptyTable,
            "A log level per target.",
        ),
    ],
);

/// The engine's own settings: `engine: {}` in the project's file.
pub(crate) const ENGINE_SETTINGS: ModuleSettingsSchema = ModuleSettingsSchema::new(
    "engine",
    &[
        SettingSpec::new(
            "",
            "debug_draw",
            SettingDefault::Bool(false),
            "Whether a shipping or web build starts with debug drawing on.",
        ),
        SettingSpec::new(
            "",
            "frame_breakdown",
            SettingDefault::Bool(false),
            "Whether every frontend logs a frame breakdown - the frame's time and each \
             step's and system's share of it, slowest first - once every few seconds. \
             Applies at start-up.",
        ),
        SettingSpec::new(
            "",
            "startup_scene",
            SettingDefault::Text(""),
            "The `.scene` the project starts with, as a path below `res`.",
        ),
        SettingSpec::new(
            "",
            "present_mode",
            SettingDefault::Text("vsync"),
            "How the window presents its frames: `vsync`, which waits for the display; \
             `low_latency`, which replaces a queued frame instead of waiting; or `immediate`, \
             which presents at once and may tear. A mode the window or its driver refuses \
             presents with vsync instead.",
        ),
        SettingSpec::new(
            "",
            "display_size",
            SettingDefault::List(&[]),
            "The resolution a renderer that draws on the processor draws at when a window \
             shows its frames, as `[width, height]`. Empty keeps the renderer's own size. A \
             build that drives a display itself takes the display's resolution instead.",
        ),
        SettingSpec::new(
            "",
            "gpu_profiling",
            SettingDefault::Bool(false),
            "Whether the renderer times each pass on the graphics device and reports the \
             timings. Needs a device with timestamp queries.",
        ),
        SettingSpec::new(
            "",
            "parallel_slice_size",
            SettingDefault::Integer(0),
            "How many entities one slice of a parallel query holds. 0 sizes each slice from \
             the size of the components the query reads.",
        )
        .with_minimum(0.0),
        SettingSpec::new(
            "",
            "ecs_threads",
            SettingDefault::Integer(0),
            "How many threads run the systems and parallel queries of a frame. 0 takes the \
             cores the job threads leave.",
        )
        .with_minimum(0.0),
        SettingSpec::new(
            "",
            "job_threads",
            SettingDefault::Integer(0),
            "How many threads run background jobs, such as asset loading, that span frames. 0 \
             takes a quarter of the cores, rounded up.",
        )
        .with_minimum(0.0),
        SettingSpec::new(
            "scope_profiling",
            "level",
            SettingDefault::Text(""),
            "What scope profiling records for every zone: off, standard or detailed.",
        ),
        SettingSpec::new(
            "scope_profiling",
            "targets",
            SettingDefault::EmptyTable,
            "A scope-profiling level per module path, applied after the level.",
        ),
    ],
);

/// The editor's project layer: `editor: {}` in the project's file.
pub(crate) const EDITOR_SETTINGS: ModuleSettingsSchema = ModuleSettingsSchema::new(
    "editor",
    &[
        SettingSpec::new(
            "",
            "theme",
            SettingDefault::Text(""),
            "The project's editor theme, as a path below `res`.",
        ),
        SettingSpec::new(
            "",
            "focus_game_on_play",
            SettingDefault::Bool(true),
            "Whether Play brings the Game tab forward.",
        ),
    ],
);

// =============================================================================
// EditorSettings
// =============================================================================

/// The editor's project layer, as `editor:` declares it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorSettings {
    /// The `theme:` value: a path below the project's `res`.
    pub editor_theme: Option<String>,
    /// Whether Play brings the Game tab forward.
    pub focus_game_on_play: bool,
}

impl Default for EditorSettings {
    fn default() -> Self {
        Self {
            editor_theme: None,
            focus_game_on_play: true,
        }
    }
}

// =============================================================================
// ProjectMetadata
// =============================================================================

/// The project's identity, which is not a setting.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
struct ProjectMetadataFile {
    /// The project's display name, used as the window title.
    name: Option<String>,
    /// The file name a build gives the project's executable or image.
    build_binary_name: Option<String>,
}

// =============================================================================
// ProjectSettings
// =============================================================================

/// One project's settings, read and resolved.
#[derive(Debug, Clone)]
pub struct ProjectSettings {
    /// The resolved values of the entries the host declares.
    resolved: ResolvedSettings,
    /// The project's display name.
    pub(crate) name: Option<String>,
    /// The file name a build gives the project's executable or image.
    pub(crate) build_binary_name: Option<String>,
    /// The modules the project turns on, in the order the file lists them.
    pub enabled_modules: Vec<String>,
    /// The modules the project lists but turns off. Their runtime settings
    /// are not checked, which the startup log reports once.
    pub disabled_modules: Vec<String>,
    /// The build options each enabled module's entry turns on, from
    /// `modules.<module>.build`.
    build_options: BTreeMap<String, BTreeMap<String, bool>>,
    /// `project_settings.yaml`, as read: the editor's tab shows which values
    /// come from here.
    project_document: SettingsDocument,
    /// `project_settings.local.yaml`, as read, or an empty document.
    local_document: SettingsDocument,
    /// `project_settings.yaml`'s per-build overrides, as the file spells them.
    project_overrides: BuildTargetOverrides,
    /// `project_settings.local.yaml`'s per-build overrides.
    local_overrides: BuildTargetOverrides,
    /// The `logging:` section, validated once when the files were read.
    logging: pill_player::LoggingSettings,
    /// The `engine.startup_scene:` value, checked when the files were read.
    startup_scene: Option<String>,
}

impl Default for ProjectSettings {
    /// Builds a project that sets nothing. Every setting keeps its declared
    /// default and no module is enabled.
    ///
    /// An embedder that wraps a [`ProjectModuleConfig`](crate::config::ProjectModuleConfig)
    /// with no settings file of its own starts here.
    fn default() -> Self {
        let schemas = [HOST_SETTINGS, ENGINE_SETTINGS, EDITOR_SETTINGS];
        let resolved = resolve(SettingsResolutionInput {
            schemas: &schemas,
            loaded_entries: &["engine", "host", "editor"],
            disabled_entries: &[],
            deferred_entries: &[],
            project: None,
            local: None,
            environment: &SettingsEnvironment::empty(),
            strict: false,
        })
        .unwrap_or_default();
        Self {
            resolved,
            name: None,
            build_binary_name: None,
            enabled_modules: Vec::new(),
            disabled_modules: Vec::new(),
            build_options: BTreeMap::new(),
            project_document: SettingsDocument::empty(),
            local_document: SettingsDocument::empty(),
            project_overrides: BuildTargetOverrides::default(),
            local_overrides: BuildTargetOverrides::default(),
            logging: pill_player::LoggingSettings::default(),
            startup_scene: None,
        }
    }
}

/// Resolves a project's settings against the declarations the host owns and
/// the schemas the loaded modules registered.
///
/// A run resolves twice: once at startup, when no artifact has registered
/// anything yet, and again after the modules load, when their entries are
/// known. Only the second resolution can validate `modules.<module>.*`.
///
/// # Errors
///
/// Returns [`ConfigError::ProjectSettingsFileMissing`] when the project has no
/// `project_settings.yaml`, a read or parse error naming the file, and
/// [`ConfigError::InvalidSettings`] when a strict run finds a setting it cannot
/// use.
pub(crate) fn resolve_with_modules(
    project_directory: &Path,
    module_schemas: &[ModuleSettingsSchema],
) -> Result<ResolvedSettings, ConfigError> {
    let SettingsFiles { project, local, .. } = read_documents(project_directory)?;
    let (project_document, local_document) = (project.base(), local.base());
    let environment = SettingsEnvironment::from_process();
    let (enabled_modules, disabled_modules) =
        declared_modules(project_document, local_document, &environment);
    let strict = declared_boolean(
        "host",
        "strict_settings",
        false,
        project_document,
        local_document,
        &environment,
    );
    let mut loaded_entries: Vec<&str> = enabled_modules.iter().map(String::as_str).collect();
    loaded_entries.extend(["engine", "host", "editor"]);
    let disabled_entries: Vec<&str> = disabled_modules.iter().map(String::as_str).collect();
    let mut schemas: Vec<ModuleSettingsSchema> =
        vec![HOST_SETTINGS, ENGINE_SETTINGS, EDITOR_SETTINGS];
    schemas.extend(module_schemas.iter().copied());
    resolve(SettingsResolutionInput {
        schemas: &schemas,
        loaded_entries: &loaded_entries,
        disabled_entries: &disabled_entries,
        deferred_entries: &[],
        project: Some(project_document),
        local: Some(local_document),
        environment: &environment,
        strict,
    })
    .map_err(|errors| ConfigError::InvalidSettings {
        path: project_directory
            .join(PROJECT_SETTINGS_FILE)
            .display()
            .to_string(),
        details: errors.to_string(),
    })
}

/// The settings entries the host declares: `host`, `engine` and `editor`.
///
/// A module declares its own entry in its crate, so a reader that wants every
/// schema - the editor's Project Settings tab, for one - takes these three and
/// adds what the loaded modules registered.
pub fn declared_settings_schemas() -> [ModuleSettingsSchema; 3] {
    [HOST_SETTINGS, ENGINE_SETTINGS, EDITOR_SETTINGS]
}

/// The project's two settings files, read once each: the project file's path
/// and text, and the document parsed from each file.
///
/// Each file is parsed once, so resolution, the metadata struct and the
/// overlays all see the same file.
struct SettingsFiles {
    project_path: PathBuf,
    project_text: String,
    project: ProjectSettingsDocument,
    local: ProjectSettingsDocument,
}

/// Reads the project's two settings files: its own, and the local override
/// when it exists.
fn read_documents(project_directory: &Path) -> Result<SettingsFiles, ConfigError> {
    let project_path = project_directory.join(PROJECT_SETTINGS_FILE);
    if !project_path.is_file() {
        return Err(ConfigError::ProjectSettingsFileMissing {
            path: project_path.display().to_string(),
        });
    }
    let project_text = read_settings_text(&project_path)?;
    let project = parse_document(&project_path, &project_text)?;
    let local_path = project_directory.join(PROJECT_SETTINGS_LOCAL_FILE);
    let local = if local_path.is_file() {
        let text = read_settings_text(&local_path)?;
        parse_document(&local_path, &text)?
    } else {
        ProjectSettingsDocument::empty()
    };
    Ok(SettingsFiles {
        project_path,
        project_text,
        project,
        local,
    })
}

impl ProjectSettings {
    /// Reads and resolves one project's settings.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::ProjectSettingsFileMissing`] when the project has
    /// no `project_settings.yaml`, a read or parse error naming the file it
    /// came from, and [`ConfigError::InvalidSettings`] when a strict run finds
    /// a setting it cannot use.
    pub(crate) fn read(project_directory: &Path) -> Result<Self, ConfigError> {
        // Step 1: the project's file, which every project must have, and the
        // local override, which is optional and never committed. Both are read
        // and parsed once, and every step below works from those documents.
        let SettingsFiles {
            project_path,
            project_text,
            project,
            local,
        } = read_documents(project_directory)?;
        let project_metadata: ProjectMetadataFile =
            serde_norway::from_str(&project_text).unwrap_or_default();
        // The per-build overrides are not applied by a development run: a run
        // uses the base settings, and a shipped build is what resolves a
        // target. They are logged so a project's targets are visible here.
        let project_overrides = project.overrides().clone();
        let local_overrides = local.overrides().clone();
        let project_document = project.base().clone();
        let local_document = local.base().clone();

        // Step 2: which modules this project turns on, in its own order.
        let environment = SettingsEnvironment::from_process();
        let (enabled_modules, disabled_modules) =
            declared_modules(&project_document, &local_document, &environment);

        // Step 3: resolve the entries the host declares, strictly when asked.
        let strict = declared_boolean(
            "host",
            "strict_settings",
            false,
            &project_document,
            &local_document,
            &environment,
        );
        // The settings entries the host declares are here; a module's entry is
        // not, because a module declares its own settings in its crate and
        // registers the schema when it loads. Those entries are deferred to the
        // second resolution, which runs after the modules have loaded, so this
        // one neither checks nor reports them.
        let loaded_entries: Vec<&str> = vec!["engine", "host", "editor"];
        let deferred_entries: Vec<&str> = enabled_modules.iter().map(String::as_str).collect();
        let disabled_entries: Vec<&str> = disabled_modules.iter().map(String::as_str).collect();
        let schemas = [HOST_SETTINGS, ENGINE_SETTINGS, EDITOR_SETTINGS];
        let resolved = resolve(SettingsResolutionInput {
            schemas: &schemas,
            loaded_entries: &loaded_entries,
            disabled_entries: &disabled_entries,
            deferred_entries: &deferred_entries,
            project: Some(&project_document),
            local: Some(&local_document),
            environment: &environment,
            strict,
        })
        .map_err(|errors| ConfigError::InvalidSettings {
            path: project_path.display().to_string(),
            details: errors.to_string(),
        })?;

        // Step 4: say what was used, and what was ignored.
        for (path, value) in resolved.non_default_values() {
            info!(
                target: telemetry_target::ENGINE,
                setting = path.as_str(),
                value = value.value.describe().as_str(),
                source = value.source.describe().as_str(),
                "a setting overrides its default"
            );
        }
        for module in &disabled_modules {
            info!(
                target: telemetry_target::ENGINE,
                module = module.as_str(),
                "the project disables this module; its runtime settings are not checked"
            );
        }
        for diagnostic in resolved.diagnostics() {
            warn!(
                target: telemetry_target::ENGINE,
                settings = %diagnostic,
                "a project setting is not used"
            );
        }

        // Step 5: say which targets the project declares, which a development
        // run keeps as layers the editor can edit but does not apply.
        log_overrides(PROJECT_SETTINGS_FILE, &project_overrides);
        log_overrides(PROJECT_SETTINGS_LOCAL_FILE, &local_overrides);
        let mut project_settings = Self {
            name: project_metadata.name,
            build_binary_name: project_metadata.build_binary_name,
            resolved,
            build_options: declared_build_options(
                &enabled_modules,
                &project_document,
                &local_document,
                &environment,
            ),
            enabled_modules,
            disabled_modules,
            project_document,
            local_document,
            project_overrides,
            local_overrides,
            logging: pill_player::LoggingSettings::default(),
            startup_scene: None,
        };
        project_settings.logging = project_settings.logging_values().validate(&project_path)?;
        project_settings.startup_scene = crate::config::HostConfig::validate_startup_scene(
            project_settings.startup_scene_text(),
            &project_path,
        )?;
        Ok(project_settings)
    }

    /// `project_settings.yaml`, as this run read it.
    pub fn project_document(&self) -> &SettingsDocument {
        &self.project_document
    }

    /// `project_settings.local.yaml`, as this run read it; empty when the
    /// project has none.
    pub fn local_document(&self) -> &SettingsDocument {
        &self.local_document
    }

    /// `project_settings.yaml`'s per-build overrides: the layers a shipped
    /// build picks from, which a development run does not apply.
    pub fn project_overrides(&self) -> &BuildTargetOverrides {
        &self.project_overrides
    }

    /// `project_settings.local.yaml`'s per-build overrides.
    pub fn local_overrides(&self) -> &BuildTargetOverrides {
        &self.local_overrides
    }

    /// The resolved values of the host, engine and editor entries, with where
    /// each came from.
    pub fn resolved(&self) -> &ResolvedSettings {
        &self.resolved
    }

    /// The renderer the project names outright, or `None` when the choice
    /// follows the enabled modules.
    pub(crate) fn requested_renderer(&self) -> Option<&str> {
        let renderer_name = self.resolved.text("host", "renderer", "").trim();
        (!renderer_name.is_empty()).then_some(renderer_name)
    }

    /// The build options a module's entry turns on, each being a cargo feature
    /// its manifest declares, and whether it is on.
    pub(crate) fn build_options(&self, module: &str) -> BTreeMap<String, bool> {
        self.build_options.get(module).cloned().unwrap_or_default()
    }

    /// The `logging:` section, validated when the files were read.
    pub(crate) fn logging(&self) -> &pill_player::LoggingSettings {
        &self.logging
    }

    /// The `logging:` section, as the file spells it.
    fn logging_values(&self) -> LoggingValues {
        let targets = self
            .resolved
            .table("host", "logging.targets")
            .map(|table| {
                table
                    .iter()
                    .filter_map(|(target, level)| {
                        level
                            .as_text()
                            .map(|level| (target.clone(), level.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        LoggingValues {
            level: self.optional_setting_text("host", "logging.level"),
            timestamp: self.optional_setting_text("host", "logging.timestamp"),
            source_location: self
                .resolved
                .boolean("host", "logging.source_location", false),
            targets,
        }
    }

    /// Whether an edit to the project or an extension is noticed.
    pub(crate) fn hot_reloading(&self) -> bool {
        self.resolved.boolean("host", "hot_reloading", true)
    }

    /// Whether a watched edit may be compiled into the running module.
    pub(crate) fn function_hot_patching(&self) -> bool {
        self.resolved.boolean("host", "function_hot_patching", true)
    }

    /// Whether the asset and shader trees are watched.
    pub(crate) fn assets_hot_reloading(&self) -> bool {
        self.resolved.boolean("host", "assets_hot_reloading", true)
    }

    /// How many milliseconds the file watchers collect a burst of events
    /// before reporting it as one change. A negative value counts as zero.
    pub(crate) fn watch_debounce_milliseconds(&self) -> u64 {
        let milliseconds = self.resolved.integer("host", "watch_debounce_ms", 60);
        u64::try_from(milliseconds).unwrap_or(0)
    }

    /// The `host.csharp_profile:` value, trimmed: the build profile a C#
    /// project is built in. It is read once, when the host starts.
    pub(crate) fn csharp_profile(&self) -> &str {
        self.resolved.text("host", "csharp_profile", "debug").trim()
    }

    /// Whether the host imports every source asset after the project starts.
    pub(crate) fn scan_assets_on_start(&self) -> bool {
        self.resolved.boolean("host", "assets.scan_on_start", false)
    }

    /// Whether the run logs a frame breakdown every few seconds.
    ///
    /// Read once, at start-up, like `engine.debug_draw`: the host keeps the
    /// value in its configuration and applies it to the engine before the
    /// first frame.
    pub(crate) fn frame_breakdown(&self) -> bool {
        self.resolved.boolean("engine", "frame_breakdown", false)
    }

    /// The startup scene, checked when the files were read.
    pub(crate) fn startup_scene(&self) -> Option<&str> {
        self.startup_scene.as_deref()
    }

    /// The `engine.startup_scene:` value, as written.
    fn startup_scene_text(&self) -> Option<&str> {
        let scene = self.resolved.text("engine", "startup_scene", "").trim();
        (!scene.is_empty()).then_some(scene)
    }

    /// The `engine.scope_profiling:` table, as the files and the environment
    /// spell it.
    pub(crate) fn scope_profiling(&self) -> ScopeProfilingValues {
        let targets = self
            .resolved
            .table("engine", "scope_profiling.targets")
            .map(|table| {
                table
                    .iter()
                    .filter_map(|(target, level)| {
                        level
                            .as_text()
                            .map(|level| (target.clone(), level.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        ScopeProfilingValues {
            level: self
                .resolved
                .text("engine", "scope_profiling.level", "")
                .trim()
                .to_string(),
            targets,
            legacy_level: SettingsEnvironment::from_process()
                .get(LEGACY_SCOPE_PROFILING_VARIABLE)
                .map(|value| value.trim().to_string())
                .unwrap_or_default(),
        }
    }

    /// One setting's text, trimmed, or `None` when the setting is unset or
    /// empty.
    fn optional_setting_text(&self, entry_name: &str, setting_path: &str) -> Option<String> {
        let text = self.resolved.text(entry_name, setting_path, "").trim();
        (!text.is_empty()).then(|| text.to_string())
    }
}

// =============================================================================
// ScopeProfilingValues
// =============================================================================

/// The `engine.scope_profiling:` table, as the files and the environment
/// spell it.
pub(crate) struct ScopeProfilingValues {
    /// The level every call site without a matching target takes.
    pub(crate) level: String,
    /// One level per module path, as written.
    pub(crate) targets: BTreeMap<String, String>,
    /// The level the older environment variable names, if it is set.
    pub(crate) legacy_level: String,
}

/// What the host applies from the project's scope-profiling table.
#[derive(Debug, Clone)]
pub struct ScopeProfilingSettings {
    /// The level and the targets, ready for the profiling front.
    pub configuration: ScopeProfilingConfiguration,
    /// Whether the level came from the older environment variable.
    pub legacy_environment: bool,
}

impl ScopeProfilingValues {
    /// Checks the level and every target, and turns them into the profiling
    /// front's form.
    ///
    /// A table with no level and no target is the project saying nothing about
    /// scope profiling: `None` leaves the recorder off and Tracy to its own
    /// gate. A table with targets but no level records everything at
    /// `standard`, which is what a project narrowing a few modules means.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::InvalidScopeProfilingLevel`] for a level that
    /// names none, and [`ConfigError::InvalidScopeProfilingTarget`] naming the
    /// target that does not read.
    pub(crate) fn validate(
        &self,
        path: &Path,
    ) -> Result<Option<ScopeProfilingSettings>, ConfigError> {
        let settings_path = || path.display().to_string();
        let legacy_environment = self.level.is_empty() && !self.legacy_level.is_empty();
        let written = if legacy_environment {
            self.legacy_level.as_str()
        } else {
            self.level.as_str()
        };
        let level = match written.trim() {
            "" => None,
            written => Some(ScopeLevel::parse(written).ok_or_else(|| {
                ConfigError::InvalidScopeProfilingLevel {
                    path: settings_path(),
                    level: written.to_string(),
                }
            })?),
        };
        if level.is_none() && self.targets.is_empty() {
            return Ok(None);
        }
        let mut targets = Vec::with_capacity(self.targets.len());
        for (target, written_level) in &self.targets {
            check_scope_profiling_target(target).map_err(|details| {
                ConfigError::InvalidScopeProfilingTarget {
                    path: settings_path(),
                    target: target.clone(),
                    details,
                }
            })?;
            let target_level = ScopeLevel::parse(written_level).ok_or_else(|| {
                ConfigError::InvalidScopeProfilingTarget {
                    path: settings_path(),
                    target: target.clone(),
                    details: format!(
                        "`{written_level}` is not a level; use off, standard or detailed"
                    ),
                }
            })?;
            targets.push((target.clone(), target_level));
        }
        Ok(Some(ScopeProfilingSettings {
            configuration: ScopeProfilingConfiguration::new(
                level.unwrap_or(ScopeLevel::Standard),
                targets,
            ),
            legacy_environment,
        }))
    }
}

/// Checks that a target names a module path.
///
/// A module path is what `module_path!()` returns: identifiers joined by `::`.
fn check_scope_profiling_target(target: &str) -> Result<(), String> {
    let valid = !target.is_empty()
        && target
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "_:".contains(character));
    if valid {
        Ok(())
    } else {
        Err("a target is a module path: letters, digits and `_`, joined by `::`".to_string())
    }
}

// =============================================================================
// LoggingValues
// =============================================================================

/// The `logging:` section, read as text before it is validated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LoggingValues {
    /// One level for every target.
    pub(crate) level: Option<String>,
    /// How each line writes its local time.
    pub(crate) timestamp: Option<String>,
    /// Whether each line ends with its source location.
    pub(crate) source_location: bool,
    /// A level per target.
    pub(crate) targets: BTreeMap<String, String>,
}

impl LoggingValues {
    /// Checks the levels, the timestamp format and the targets, and turns them
    /// into the runtime's form.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::InvalidLoggingSettings`] naming the first level,
    /// timestamp format or target that does not read.
    pub(crate) fn validate(
        &self,
        path: &Path,
    ) -> Result<pill_player::LoggingSettings, ConfigError> {
        let invalid_logging_settings = |details: String| ConfigError::InvalidLoggingSettings {
            path: path.display().to_string(),
            details,
        };
        let target_levels: Vec<(&str, &str)> = self
            .targets
            .iter()
            .map(|(target, level)| (target.as_str(), level.as_str()))
            .collect();
        // One conversion serves the development host and a shipping bundle
        // alike, so the same text rules refuse a bad level or target in both.
        pill_player::LoggingSettings::from_text(
            self.level.as_deref(),
            self.timestamp.as_deref(),
            Some(self.source_location).filter(|enabled| *enabled),
            &target_levels,
        )
        .map_err(invalid_logging_settings)
    }
}

// =============================================================================
// Reading
// =============================================================================

/// Reads the editor's project layer from a project's files.
///
/// A project with no settings file has no project layer; that is not an error,
/// because the editor opens whatever project it is pointed at.
///
/// # Errors
///
/// Returns a message naming the file when it exists but cannot be read or is
/// not valid YAML.
pub fn read_editor_settings(project_directory: &Path) -> Result<EditorSettings, String> {
    let project = read_optional_document(project_directory, PROJECT_SETTINGS_FILE)?;
    let local = read_optional_document(project_directory, PROJECT_SETTINGS_LOCAL_FILE)?;
    let environment = SettingsEnvironment::from_process();
    let schemas = [EDITOR_SETTINGS];
    let resolved = resolve(SettingsResolutionInput {
        schemas: &schemas,
        loaded_entries: &["editor"],
        disabled_entries: &[],
        deferred_entries: &[],
        project: project.as_ref(),
        local: local.as_ref(),
        environment: &environment,
        strict: false,
    })
    .map_err(|errors| errors.to_string())?;
    let theme = resolved.text("editor", "theme", "").trim().to_string();
    Ok(EditorSettings {
        editor_theme: (!theme.is_empty()).then_some(theme),
        focus_game_on_play: resolved.boolean("editor", "focus_game_on_play", true),
    })
}

/// Reads one settings file into a document, when it exists.
fn read_optional_document(
    project_directory: &Path,
    file_name: &str,
) -> Result<Option<SettingsDocument>, String> {
    let path = project_directory.join(file_name);
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("`{}` could not be read: {error}", path.display()))?;
    SettingsDocument::from_yaml_text(&text)
        .map(Some)
        .map_err(|error| format!("`{}`: {error}", path.display()))
}

/// Reads a settings file's text.
fn read_settings_text(path: &Path) -> Result<String, ConfigError> {
    std::fs::read_to_string(path).map_err(|source| ConfigError::ProjectSettingsFileReadFailed {
        path: path.display().to_string(),
        source,
    })
}

/// Parses a settings file's text into a document, which also carries the
/// file's per-build overrides.
fn parse_document(path: &Path, text: &str) -> Result<ProjectSettingsDocument, ConfigError> {
    ProjectSettingsDocument::from_yaml_text(text).map_err(|error| {
        ConfigError::ProjectSettingsFileParseFailed {
            path: path.display().to_string(),
            details: error.to_string(),
        }
    })
}

/// Logs the build targets one settings file declares, and what each one sets.
///
/// A development run applies no overlay: an overlay's values reach a shipped
/// build, which resolves the target it is built for. Logging them here keeps a
/// project's targets visible without any run obeying them.
fn log_overrides(settings_file_name: &str, overrides: &BuildTargetOverrides) {
    for (frontend, frontend_overrides) in overrides.frontends() {
        log_overlay(
            settings_file_name,
            frontend.as_str(),
            "general",
            frontend_overrides.general(),
        );
        for (name, overlay) in frontend_overrides.targets() {
            log_overlay(
                settings_file_name,
                &format!("{frontend}.{name}"),
                name,
                overlay,
            );
        }
    }
}

/// Logs one overlay: the embedded device config it names and the settings it sets.
fn log_overlay(settings_file_name: &str, build: &str, layer: &str, overlay: &Overlay) {
    let mut setting_paths: Vec<String> = Vec::new();
    for (entry, value) in overlay.settings().entries() {
        match value.as_table() {
            Some(table) if !table.is_empty() => {
                setting_paths.extend(table.keys().map(|key| format!("{entry}.{key}")));
            }
            _ => setting_paths.push(entry.to_string()),
        }
    }
    info!(
        target: telemetry_target::ENGINE,
        settings_file = settings_file_name,
        build = build,
        layer = layer,
        embedded_device = overlay.device().embedded_device().unwrap_or("none"),
        sets = %setting_paths.join(", "),
        "the project declares this build overlay; a development run uses the base settings"
    );
}

/// The modules a project turns on and off, in the order the files list them.
fn declared_modules(
    project_document: &SettingsDocument,
    local_document: &SettingsDocument,
    environment: &SettingsEnvironment,
) -> (Vec<String>, Vec<String>) {
    let mut module_names: Vec<String> = project_document
        .module_names()
        .map(str::to_string)
        .collect();
    for name in local_document.module_names() {
        if !module_names.iter().any(|listed| listed.as_str() == name) {
            module_names.push(name.to_string());
        }
    }
    let mut enabled_modules = Vec::new();
    let mut disabled_modules = Vec::new();
    for module_name in module_names {
        if declared_boolean(
            &module_name,
            "enabled",
            false,
            project_document,
            local_document,
            environment,
        ) {
            enabled_modules.push(module_name);
        } else {
            disabled_modules.push(module_name);
        }
    }
    (enabled_modules, disabled_modules)
}

/// The environment variable the engine's resolver reads for one dotted path of
/// one entry.
///
/// The engine fixes how the name is spelled, so it is built from the engine's
/// own [`pill_engine::ENVIRONMENT_PREFIX`] and
/// [`pill_engine::ENVIRONMENT_SEPARATOR`]. It holds the prefix, then the entry
/// name, then the setting path with each dot written as the separator. The
/// entry name and the path are upper case. Both bootstrap readers below build
/// their keys here, so a change to the rule breaks one place instead of two
/// readers that silently disagree.
fn environment_variable(entry_name: &str, setting_path: &str) -> String {
    format!(
        "{prefix}{entry}{separator}{path}",
        prefix = pill_engine::ENVIRONMENT_PREFIX,
        entry = entry_name.to_ascii_uppercase(),
        separator = pill_engine::ENVIRONMENT_SEPARATOR,
        path = setting_path
            .replace('.', pill_engine::ENVIRONMENT_SEPARATOR)
            .to_ascii_uppercase(),
    )
}

/// One flag as the files and the environment set it, without a schema.
fn declared_boolean(
    entry_name: &str,
    setting_path: &str,
    fallback: bool,
    project_document: &SettingsDocument,
    local_document: &SettingsDocument,
    environment: &SettingsEnvironment,
) -> bool {
    let variable = environment_variable(entry_name, setting_path);
    let flag_spec = SettingSpec::new(
        "",
        "flag",
        SettingDefault::Bool(fallback),
        "A flag read before its entry's schema is known.",
    );
    if let Some(raw) = environment.get(&variable) {
        if let Ok(value) = parse_environment_value(&flag_spec, raw) {
            if let Some(flag) = value.as_bool() {
                return flag;
            }
        }
    }
    for document in [local_document, project_document] {
        if let Some(flag) = document
            .value_at(entry_name, setting_path)
            .and_then(|value| value.as_bool())
        {
            return flag;
        }
    }
    fallback
}

/// The build options each enabled module's entry sets, as the files and the
/// environment spell them.
///
/// Only an option a file names can be overridden in the environment. The
/// environment is read once into a map and cannot list its own variables, so
/// an option no file mentions keeps its declared default.
fn declared_build_options(
    enabled_modules: &[String],
    project_document: &SettingsDocument,
    local_document: &SettingsDocument,
    environment: &SettingsEnvironment,
) -> BTreeMap<String, BTreeMap<String, bool>> {
    let mut build_options_by_module: BTreeMap<String, BTreeMap<String, bool>> = BTreeMap::new();
    for module in enabled_modules {
        let mut module_build_options: BTreeMap<String, bool> = BTreeMap::new();
        for document in [project_document, local_document] {
            let Some(build_table) = document
                .value_at(module, "build")
                .and_then(|value| value.as_table())
            else {
                continue;
            };
            for (option, value) in build_table {
                if let Some(on) = value.as_bool() {
                    module_build_options.insert(option.clone(), on);
                }
            }
        }
        for (option, on) in module_build_options.iter_mut() {
            let variable = environment_variable(module, &format!("build.{option}"));
            if let Some(raw) = environment.get(&variable) {
                let option_spec = SettingSpec::new(
                    "",
                    "option",
                    SettingDefault::Bool(*on),
                    "A build option read before its entry's schema is known.",
                );
                if let Some(flag) = parse_environment_value(&option_spec, raw)
                    .ok()
                    .and_then(|value| value.as_bool())
                {
                    *on = flag;
                }
            }
        }
        build_options_by_module.insert(module.clone(), module_build_options);
    }
    build_options_by_module
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A project directory holding the given settings text.
    fn project_with(text: &str) -> crate::scratch::ScratchDirectory {
        let directory = crate::scratch::ScratchDirectory::new("project-settings");
        std::fs::write(directory.path().join(PROJECT_SETTINGS_FILE), text)
            .expect("the settings file writes");
        directory
    }

    #[test]
    fn a_project_that_lists_nothing_turns_every_module_off() {
        let directory = project_with("name: \"Probe\"\nbuild_binary_name: \"Probe\"\n");
        let settings = ProjectSettings::read(directory.path()).expect("the project reads");

        assert_eq!(settings.name.as_deref(), Some("Probe"));
        assert!(settings.enabled_modules.is_empty());
        assert!(settings.disabled_modules.is_empty());
    }

    #[test]
    fn a_module_entry_reads_enabled_and_keeps_document_order() {
        let directory = project_with(
            r#"name: "Probe"
build_binary_name: "Probe"
modules:
  pill_rendering:
    enabled: true
  pill_renderer:
    enabled: true
  pill_spline:
    enabled: false
"#,
        );
        let settings = ProjectSettings::read(directory.path()).expect("the project reads");

        assert_eq!(
            settings.enabled_modules,
            ["pill_rendering", "pill_renderer"]
        );
        assert_eq!(settings.disabled_modules, ["pill_spline"]);
    }

    #[test]
    fn the_local_file_overrides_the_project_file() {
        let directory = project_with(
            "name: \"Probe\"\nbuild_binary_name: \"Probe\"\nhost:\n  hot_reloading: true\n",
        );
        std::fs::write(
            directory.path().join(PROJECT_SETTINGS_LOCAL_FILE),
            "host:\n  hot_reloading: false\n",
        )
        .expect("the local file writes");
        let settings = ProjectSettings::read(directory.path()).expect("the project reads");

        assert!(!settings.hot_reloading());
    }

    #[test]
    fn an_unknown_key_warns_and_strict_mode_refuses_it() {
        let directory = project_with(
            "name: \"Probe\"\nbuild_binary_name: \"Probe\"\nhost:\n  hot_reload: true\n",
        );
        let settings = ProjectSettings::read(directory.path()).expect("warn mode reads");
        assert!(settings.hot_reloading(), "the default is kept");
        assert_eq!(settings.resolved().diagnostics().len(), 1);

        std::fs::write(
            directory.path().join(PROJECT_SETTINGS_LOCAL_FILE),
            "host:\n  strict_settings: true\n",
        )
        .expect("the strict switch writes");
        let error = ProjectSettings::read(directory.path()).expect_err("strict refuses it");
        assert!(matches!(error, ConfigError::InvalidSettings { .. }));
    }

    #[test]
    fn a_metadata_problem_leaves_the_name_unset_without_failing_the_read() {
        // `name` is a list here: the YAML reads, the metadata struct does not,
        // and that is not a settings error - the name is simply unset.
        let directory = project_with("name: [Probe]\nbuild_binary_name: \"Probe\"\n");

        let settings =
            ProjectSettings::read(directory.path()).expect("a metadata problem is not an error");
        assert_eq!(settings.name, None);
    }

    #[test]
    fn the_flat_shape_is_reported_by_key() {
        let directory =
            project_with("name: \"Probe\"\nbuild_binary_name: \"Probe\"\nrenderer: none\n");
        let settings = ProjectSettings::read(directory.path()).expect("warn mode reads");

        let diagnostics = settings.resolved().diagnostics();
        assert!(diagnostics
            .iter()
            .any(|diagnostic| diagnostic.path == "renderer"));
    }

    #[test]
    fn the_editor_entry_reads_its_two_values() {
        let directory = project_with(
            "name: \"Probe\"\nbuild_binary_name: \"Probe\"\neditor:\n  theme: \"editor/editor.theme\"\n  focus_game_on_play: false\n",
        );

        assert_eq!(
            read_editor_settings(directory.path()).expect("the project reads"),
            EditorSettings {
                editor_theme: Some("editor/editor.theme".to_string()),
                focus_game_on_play: false,
            }
        );
    }

    #[test]
    fn the_engine_entry_reads_the_frame_breakdown_switch() {
        let directory = project_with(
            "name: \"Probe\"\nbuild_binary_name: \"Probe\"\nengine:\n  frame_breakdown: true\n",
        );
        let settings = ProjectSettings::read(directory.path()).expect("the project reads");
        assert!(settings.frame_breakdown());

        let quiet_directory = project_with("name: \"Probe\"\nbuild_binary_name: \"Probe\"\n");
        let quiet_settings =
            ProjectSettings::read(quiet_directory.path()).expect("the project reads");
        assert!(
            !quiet_settings.frame_breakdown(),
            "a project that leaves the switch out stays quiet"
        );
    }

    /// The stamp notices an edit to either file and nothing else.
    #[test]
    fn the_stamp_notices_an_edit_to_either_settings_file() {
        let directory = project_with("name: \"Probe\"\nbuild_binary_name: \"Probe\"\n");
        let stamp = SettingsStamp::of(directory.path());
        assert!(
            stamp.reread(directory.path()).is_none(),
            "an untouched project is the stamp it was"
        );

        std::fs::write(
            directory.path().join(PROJECT_SETTINGS_FILE),
            "name: \"Probe\"\nbuild_binary_name: \"Probe\"\nhost:\n  hot_reloading: false\n",
        )
        .expect("the project file writes");
        let (project_edit_stamp, project_edit_settings) =
            stamp.reread(directory.path()).expect("the edit is noticed");
        assert!(!project_edit_settings.hot_reloading());

        std::fs::write(
            directory.path().join(PROJECT_SETTINGS_LOCAL_FILE),
            "host:\n  hot_reloading: true\n",
        )
        .expect("the local file writes");
        let (local_edit_stamp, local_edit_settings) = project_edit_stamp
            .reread(directory.path())
            .expect("the local edit is noticed");
        assert!(
            local_edit_settings.hot_reloading(),
            "the local file overrides the project one"
        );
        assert!(
            local_edit_stamp.reread(directory.path()).is_none(),
            "the new stamp is the files as they now are"
        );
    }

    /// Every `project_settings.yaml` in a folder tree, added to `found`.
    fn settings_files_under(directory: &Path, found: &mut Vec<std::path::PathBuf>) {
        let Ok(directory_entries) = std::fs::read_dir(directory) else {
            return;
        };
        for entry in directory_entries.flatten() {
            let file_name = entry.file_name();
            let file_name_text = file_name.to_string_lossy();
            let entry_path = entry.path();
            if entry_path.is_dir() {
                let skipped = matches!(
                    &*file_name_text,
                    "target"
                        | ".git"
                        | "bin"
                        | "obj"
                        | "node_modules"
                        | ".construction_site"
                        // A build and the suites write scratch projects into
                        // this folder, so a project found there is not the
                        // repository's own.
                        | "build"
                );
                if !skipped {
                    settings_files_under(&entry_path, found);
                }
            } else if file_name_text == PROJECT_SETTINGS_FILE {
                found.push(entry_path);
            }
        }
    }

    #[test]
    fn a_module_entry_reads_its_build_options() {
        let directory = project_with(
            r#"name: "Probe"
build_binary_name: "Probe"
modules:
  pill_renderer:
    enabled: true
    build:
      ray_tracing: true
      gpu_timing: false
"#,
        );
        let settings = ProjectSettings::read(directory.path()).expect("the project reads");

        let build_options = settings.build_options("pill_renderer");
        assert_eq!(build_options.get("ray_tracing"), Some(&true));
        assert_eq!(build_options.get("gpu_timing"), Some(&false));
        assert!(settings.build_options("pill_audio").is_empty());
    }

    /// Checks that the repository's projects all follow one shape. Every
    /// settings file has to resolve without a diagnostic, and a project that
    /// enables a renderer has to enable the data crate it draws with.
    #[test]
    fn every_project_in_the_repository_resolves() {
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let extensions_root = repository.join("modules").join("extensions");
        let mut settings_files = Vec::new();
        settings_files_under(&repository, &mut settings_files);
        settings_files.sort();
        // The repository has to hold the projects this test is about: the
        // suites' own, and the examples a person runs. A count of files would
        // pass on a folder some suite left behind, and would miss a project
        // that moved.
        for project_directory in [
            "devops/tests/projects/native",
            "devops/tests/projects/scene",
            "devops/tests/projects/managed",
            "devops/tests/projects/editor_api",
            "examples/cube/cube_rust",
            "examples/headless/headless_rust",
        ] {
            let expected_path = repository
                .join(project_directory)
                .join(PROJECT_SETTINGS_FILE);
            assert!(
                settings_files.contains(&expected_path),
                "`{}` is one of the projects this test resolves",
                expected_path.display()
            );
        }

        for settings_file in settings_files {
            let directory = settings_file
                .parent()
                .expect("a settings file sits in a folder");
            let settings = ProjectSettings::read(directory).unwrap_or_else(|error| {
                panic!("`{}` does not resolve: {error}", settings_file.display())
            });
            assert!(
                settings.resolved().diagnostics().is_empty(),
                "`{}` carries a setting nothing reads: {:?}",
                settings_file.display(),
                settings.resolved().diagnostics()
            );

            for name in &settings.enabled_modules {
                let Some(extension_location) =
                    crate::config::find_extension_crate(&extensions_root, name)
                else {
                    continue;
                };
                let Some(data_crate) = crate::generated_members::declared_pill_tag(
                    &extension_location.directory_under(&extensions_root),
                    crate::config::RENDERER_DATA_TAG,
                ) else {
                    continue;
                };
                assert!(
                    settings.enabled_modules.contains(&data_crate),
                    "`{}` enables `{name}` without its data crate `{data_crate}`",
                    settings_file.display()
                );
            }
        }
    }

    /// The two readers that work before an entry's schema is known build their
    /// keys from the engine's own prefix and separator. So the names they read
    /// are the ones the engine documents.
    #[test]
    fn an_environment_override_is_honoured_under_the_engine_spelling() {
        let environment = SettingsEnvironment::from_pairs([
            ("PILL__HOST__STRICT_SETTINGS".to_string(), "1".to_string()),
            (
                "PILL__PILL_SPLINE__BUILD__WATCH_ASSETS".to_string(),
                "0".to_string(),
            ),
        ]);

        assert!(
            declared_boolean(
                "host",
                "strict_settings",
                false,
                &SettingsDocument::empty(),
                &SettingsDocument::empty(),
                &environment,
            ),
            "the flag the engine documents has to reach the host's reader"
        );

        let project_document =
            SettingsDocument::from_yaml_text("pill_spline:\n  build:\n    watch_assets: true\n")
                .expect("the document reads");
        let build_options_by_module = declared_build_options(
            &["pill_spline".to_string()],
            &project_document,
            &SettingsDocument::empty(),
            &environment,
        );
        assert!(
            !build_options_by_module["pill_spline"]["watch_assets"],
            "the build option the engine documents has to reach the host's reader"
        );
    }

    /// Reads the scope-profiling table a project file writes.
    fn scope_profiling_of(
        text: &str,
    ) -> (
        crate::scratch::ScratchDirectory,
        Result<Option<ScopeProfilingSettings>, ConfigError>,
    ) {
        let directory = project_with(text);
        let settings = ProjectSettings::read(directory.path()).expect("the project reads");
        let validated = settings
            .scope_profiling()
            .validate(&directory.path().join(PROJECT_SETTINGS_FILE));
        (directory, validated)
    }

    #[test]
    fn a_project_that_sets_no_scope_profiling_applies_nothing() {
        let (_directory, settings) = scope_profiling_of("name: \"Probe\"\n");
        assert!(
            settings.expect("an empty table validates").is_none(),
            "no level and no target leaves scope profiling unconfigured"
        );
    }

    #[test]
    fn the_scope_profiling_table_reads_a_level_and_its_targets() {
        let (_directory, settings) = scope_profiling_of(
            r#"name: "Probe"
engine:
  scope_profiling:
    level: standard
    targets:
      pill_engine_core::ecs::query: detailed
      pill_renderer: off
"#,
        );
        let settings = settings
            .expect("the table validates")
            .expect("a level and targets configure it");
        assert_eq!(settings.configuration.level(), ScopeLevel::Standard);
        assert_eq!(
            settings.configuration.targets(),
            [
                (
                    "pill_engine_core::ecs::query".to_string(),
                    ScopeLevel::Detailed
                ),
                ("pill_renderer".to_string(), ScopeLevel::Off),
            ]
        );
        assert!(!settings.legacy_environment);
    }

    #[test]
    fn targets_without_a_level_record_everything_at_standard() {
        let (_directory, settings) = scope_profiling_of(
            r#"name: "Probe"
engine:
  scope_profiling:
    targets:
      pill_renderer: off
"#,
        );
        let settings = settings
            .expect("targets alone validate")
            .expect("targets configure it");
        assert_eq!(settings.configuration.level(), ScopeLevel::Standard);
        assert_eq!(
            settings.configuration.decision_for("pill_physics::sync"),
            pill_core::profiling::ScopeDecision::Standard
        );
    }

    #[test]
    fn a_scope_profiling_level_that_does_not_read_is_refused() {
        for written in ["loud", "coarse", "fine"] {
            let (_directory, settings) = scope_profiling_of(&format!(
                "name: \"Probe\"\nengine:\n  scope_profiling:\n    level: {written}\n"
            ));
            let error = settings.expect_err("the level is refused");
            let text = error.to_string();
            assert!(
                text.contains("use off, standard or detailed"),
                "`{written}` is refused by naming the levels: {text}"
            );
        }
    }

    #[test]
    fn a_scope_profiling_target_that_does_not_read_is_refused() {
        let (_directory, settings) = scope_profiling_of(
            r#"name: "Probe"
engine:
  scope_profiling:
    targets:
      "pill renderer": off
"#,
        );
        let text = settings
            .expect_err("a target that is not a module path is refused")
            .to_string();
        assert!(
            text.contains("pill renderer") && text.contains("module path"),
            "the refusal names the target: {text}"
        );

        let (_directory, settings) = scope_profiling_of(
            r#"name: "Probe"
engine:
  scope_profiling:
    targets:
      pill_renderer: loud
"#,
        );
        let text = settings
            .expect_err("a target level that does not read is refused")
            .to_string();
        assert!(
            text.contains("pill_renderer") && text.contains("use off, standard or detailed"),
            "the refusal names the target and the levels: {text}"
        );
    }

    #[test]
    fn the_legacy_variable_sets_the_level_when_the_table_names_none() {
        let values = ScopeProfilingValues {
            level: String::new(),
            targets: BTreeMap::new(),
            legacy_level: "detailed".to_string(),
        };
        let settings = values
            .validate(Path::new("project_settings.yaml"))
            .expect("the legacy level validates")
            .expect("a level through the old variable still configures scope profiling");
        assert_eq!(settings.configuration.level(), ScopeLevel::Detailed);
        assert!(
            settings.legacy_environment,
            "the host says which name it read"
        );

        let values = ScopeProfilingValues {
            level: "off".to_string(),
            targets: BTreeMap::new(),
            legacy_level: "detailed".to_string(),
        };
        let settings = values
            .validate(Path::new("project_settings.yaml"))
            .expect("the table's own level validates")
            .expect("an explicit level configures scope profiling");
        assert_eq!(
            settings.configuration.level(),
            ScopeLevel::Off,
            "the table's own level wins over the old variable"
        );
        assert!(!settings.legacy_environment);
    }

    /// The editor draws one row per declared setting, so the scope-profiling
    /// table has to be declared as a level row and a table row.
    #[test]
    fn the_engine_entry_declares_a_level_row_and_a_target_table_row() {
        let paths = ENGINE_SETTINGS.paths();
        assert!(
            paths.contains(&"scope_profiling.level".to_string()),
            "the level is a row: {paths:?}"
        );
        assert!(
            paths.contains(&"scope_profiling.targets".to_string()),
            "the targets are a row: {paths:?}"
        );
        assert_eq!(
            ENGINE_SETTINGS
                .spec("scope_profiling.targets")
                .map(|spec| spec.kind()),
            Some(pill_engine::SettingKind::Table)
        );
        assert!(
            !paths.contains(&"scope_profiling".to_string()),
            "the old scalar row is gone: {paths:?}"
        );
    }

    #[test]
    fn a_scalar_scope_profiling_value_is_refused() {
        let directory = project_with("name: \"Probe\"\nengine:\n  scope_profiling: standard\n");
        let settings = ProjectSettings::read(directory.path()).expect("the project reads");
        let diagnostics: Vec<String> = settings
            .resolved()
            .diagnostics()
            .iter()
            .map(|diagnostic| diagnostic.to_string())
            .collect();
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.contains("engine.scope_profiling")),
            "a scalar where the table belongs is reported: {diagnostics:?}"
        );
        assert!(
            settings
                .scope_profiling()
                .validate(&directory.path().join(PROJECT_SETTINGS_FILE))
                .expect("the rest of the settings still read")
                .is_none(),
            "a scalar configures nothing"
        );
    }
}
