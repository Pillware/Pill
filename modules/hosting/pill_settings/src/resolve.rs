//! One project's settings, resolved for one build.
//!
//! # Responsibilities
//!
//! - Reads a project's `project_settings.yaml`, its local override and the
//!   board folder of the build being resolved.
//! - Assembles the layers the build resolves - the board, the two files' base
//!   documents and their overlays - and resolves them against the settings
//!   index.
//! - Names the project and board documents a build reads, so a caller does not
//!   keep a reader of its own.
//!
//! # Design
//!
//! Nothing here decides a value: the layering and the resolution are the
//! engine's (`pill_engine_core::settings`), and this module only feeds them the
//! documents the project wrote and the index read from source. That is the
//! point of the tool - a build, an editor and a script all see one answer.

// Standard library
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

// External crates
use pill_engine_core::{
    build_layers, resolve_layers, BuildLayers, BuildTargetId, DeclaredSchema,
    LayeredResolutionInput, ProjectSettingsDocument, ResolvedSettings, SettingSource,
    SettingsDocument, SettingsEnvironment, SettingsLayer,
};

// Current crate
use crate::index::SettingsIndex;
use crate::list;

// =============================================================================
// Constants
// =============================================================================

/// The settings file a project must have.
pub const PROJECT_SETTINGS_FILE: &str = "project_settings.yaml";

/// The local override beside it.
pub const PROJECT_SETTINGS_LOCAL_FILE: &str = "project_settings.local.yaml";

/// The board folder's document for the software renderer.
pub const BOARD_SETTINGS_FILE: &str = "pill_software_renderer.yaml";

/// The board folder's own identity: its triple and its chip.
pub const BOARD_MANIFEST_FILE: &str = "board.yaml";

/// The module a board folder's document configures.
pub const SOFTWARE_RENDERER_MODULE: &str = "pill_software_renderer";

// =============================================================================
// BoardIdentity
// =============================================================================

/// What a board folder's `board.yaml` states about the board itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BoardIdentity {
    /// The target triple the board builds for.
    pub triple: Option<String>,
    /// The chip the build passes to the toolchain, such as `esp32c6`.
    pub chip: Option<String>,
}

/// Reads one board folder's `board.yaml`.
///
/// # Errors
///
/// Returns a message naming the file when it cannot be read or is not a mapping.
pub fn read_board_identity(repository_root: &Path, board: &str) -> Result<BoardIdentity, String> {
    let path = repository_root
        .join(BOARD_CONFIGS_DIRECTORY)
        .join(board)
        .join(BOARD_MANIFEST_FILE);
    let text = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let value: serde_norway::Value =
        serde_norway::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    let serde_norway::Value::Mapping(mapping) = value else {
        return Err(format!(
            "{}: a board's identity is a mapping",
            path.display()
        ));
    };
    let mut identity = BoardIdentity::default();
    for (key, item) in mapping {
        let (serde_norway::Value::String(key), serde_norway::Value::String(item)) = (key, item)
        else {
            return Err(format!(
                "{}: every key of a board's identity is text",
                path.display()
            ));
        };
        match key.as_str() {
            "triple" => identity.triple = Some(item),
            "chip" => identity.chip = Some(item),
            other => {
                return Err(format!(
                    "{}: `{other}` is not a key of a board's identity; it holds `triple` and `chip`",
                    path.display()
                ));
            }
        }
    }
    Ok(identity)
}

/// The folder the boards sit in, below the checkout.
const BOARD_CONFIGS_DIRECTORY: &str = "modules/frontends/pill_embedded/res/board_configs";

// =============================================================================
// ResolveRequest
// =============================================================================

/// What one resolution is asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolveRequest {
    /// The project folder holding its settings file.
    pub project_directory: PathBuf,
    /// The build being resolved; `None` reads the base documents alone, which
    /// is what a development run sees.
    pub build_target: Option<BuildTargetId>,
    /// Whether the local override is read. A shipping build reads it only when
    /// it is asked to; a development run always does.
    pub read_local: bool,
}

// =============================================================================
// Resolution
// =============================================================================

/// One project's settings, resolved.
#[derive(Clone, Debug)]
pub struct Resolution {
    /// Every declared value, with the source it came from.
    pub settings: ResolvedSettings,
    /// The board the build resolved with, when it named one.
    pub board: Option<String>,
    /// The board's triple, when the build named a board that states one.
    pub triple: Option<String>,
    /// The board's chip, when the build named a board that states one.
    pub chip: Option<String>,
    /// The renderer the build links, when one of its enabled modules is one.
    pub renderer: Option<String>,
    /// The share of the flash the image may take, in percent.
    pub flash_use_limit_percent: u8,
}

/// Reads and resolves one project.
///
/// # Errors
///
/// Returns a message naming the file when the project's settings or its board's
/// document cannot be read, and the resolution's own reports stay on the
/// result.
pub fn resolve_project(
    repository_root: &Path,
    index: &SettingsIndex,
    request: &ResolveRequest,
) -> Result<Resolution, String> {
    // Step 1: the project's own file, which every project must have.
    let project_path = request.project_directory.join(PROJECT_SETTINGS_FILE);
    let project_text = fs::read_to_string(&project_path)
        .map_err(|error| format!("{}: {error}", project_path.display()))?;
    let project = ProjectSettingsDocument::from_yaml_text(&project_text)
        .map_err(|error| format!("{}: {error}", project_path.display()))?;

    // Step 2: the local override, when the caller reads one.
    let local_path = request.project_directory.join(PROJECT_SETTINGS_LOCAL_FILE);
    let local = if request.read_local && local_path.is_file() {
        let text = fs::read_to_string(&local_path)
            .map_err(|error| format!("{}: {error}", local_path.display()))?;
        Some(
            ProjectSettingsDocument::from_yaml_text(&text)
                .map_err(|error| format!("{}: {error}", local_path.display()))?,
        )
    } else {
        None
    };

    // Step 2b: a named build has to be one the project declares. A name nobody
    // wrote would resolve to the frontend's shared settings, which is a build
    // the project does not have.
    if let Some(target) = &request.build_target {
        if let Some(name) = target.name() {
            let declared = [Some(&project), local.as_ref()]
                .into_iter()
                .flatten()
                .any(|document| {
                    document
                        .overrides()
                        .frontend(target.frontend())
                        .and_then(|overrides| overrides.target(name))
                        .is_some()
                });
            if !declared {
                return Err(format!(
                    "{}: `build_target_overrides` declares no target `{name}` under `{}`",
                    project_path.display(),
                    target.frontend()
                ));
            }
        }
    }

    // Step 3: the board folder the build names, whose document supplies the
    // software renderer's capabilities and defaults, and whose `board.yaml`
    // states the triple and chip the build compiles for.
    let board_name = request
        .build_target
        .as_ref()
        .and_then(|target| project.overrides().board(target))
        .map(str::to_string);
    let board_document = match &board_name {
        Some(board) => Some((board.clone(), read_board_document(repository_root, board)?)),
        None => None,
    };
    let identity = match &board_name {
        Some(board) => read_board_identity(repository_root, board)?,
        None => BoardIdentity::default(),
    };
    let board_layer = board_document
        .as_ref()
        .map(|(board, document)| (board.as_str(), document));

    // Step 4: the layers, lowest priority first.
    let layers = build_layers(BuildLayers {
        project: Some(&project),
        local: local.as_ref(),
        target: request.build_target.as_ref(),
        board: board_layer,
    });

    // Step 5: the resolution itself, over every entry the index declares.
    let schemas: Vec<pill_engine_core::OwnedSettingsSchema> = index.schemas();
    let declared: Vec<DeclaredSchema<'_>> = schemas.iter().map(DeclaredSchema::Scanned).collect();
    let loaded: Vec<&str> = index.entries().map(|entry| entry.name.as_str()).collect();
    let disabled: Vec<&str> = index
        .entries()
        .filter(|entry| {
            !entry.name.is_empty() && module_switch(&layers, &entry.name) == Some(false)
        })
        .map(|entry| entry.name.as_str())
        .collect();
    // A module the project lists that declares no settings of its own - the
    // renderer's data crate is one - is deferred rather than refused: a run
    // loads it, and it has nothing to resolve.
    let mut listed: Vec<&str> = project.base().module_names().collect();
    if let Some(document) = &local {
        for name in document.base().module_names() {
            if !listed.contains(&name) {
                listed.push(name);
            }
        }
    }
    let deferred: Vec<&str> = listed
        .into_iter()
        .filter(|name| !loaded.contains(name))
        .collect();
    let environment = SettingsEnvironment::from_process();
    let settings = resolve_layers(LayeredResolutionInput {
        schemas: &declared,
        loaded_entries: &loaded,
        disabled_entries: &disabled,
        deferred_entries: &deferred,
        layers: &layers,
        environment: &environment,
        strict: false,
    })
    .map_err(|errors| errors.to_string())?;
    // Step 6: the renderer the build links. `host.renderer` names one outright;
    // otherwise it is the first enabled module whose manifest names the data
    // crate a renderer draws with.
    let renderer = chosen_renderer(index, &settings);
    let flash_use_limit_percent = match &request.build_target {
        Some(target) => project.overrides().flash_use_limit_percent(target),
        None => pill_engine_core::DeviceSettings::DEFAULT_FLASH_USE_LIMIT_PERCENT,
    };
    Ok(Resolution {
        settings,
        board: board_name,
        triple: identity.triple,
        chip: identity.chip,
        renderer,
        flash_use_limit_percent,
    })
}

/// The renderer an enabled module is, by the manifest tag that says so, or the
/// one `host.renderer` names.
///
/// An embedded build needs a renderer tagged for `espidf`, which the caller
/// checks with [`renderer_for_embedded`].
pub fn chosen_renderer(index: &SettingsIndex, settings: &ResolvedSettings) -> Option<String> {
    let named = settings.text("host", "renderer", "").trim().to_string();
    if !named.is_empty() {
        return Some(named);
    }
    index
        .entries()
        .filter(|entry| settings.is_enabled(&entry.name))
        .find(|entry| entry.renderer_data.is_some())
        .map(|entry| entry.name.clone())
}

/// Whether a renderer serves an embedded build, by the cfg its manifest tags it
/// with.
pub fn renderer_serves_embedded(index: &SettingsIndex, renderer: &str) -> bool {
    index
        .entries()
        .find(|entry| entry.name == renderer)
        .and_then(|entry| entry.renderer_target.as_deref())
        .is_some_and(|target| target.contains("espidf"))
}

/// The profile one embedded build draws with, as JSON in the shape the bundle's
/// literal and the capability check read.
///
/// The keys are the profile's own, so nothing has to translate a setting name
/// into a profile field twice: the resolver has already applied the board, the
/// target's own limits and the project, and this reports the result.
///
/// # Errors
///
/// Returns a message when the build names no board - a host build has no
/// profile - or when the board states no surface size, because the profile
/// needs one and a board that leaves it out has not been written down.
pub fn profile_json(resolution: &Resolution) -> Result<String, String> {
    let Some(board) = &resolution.board else {
        return Err("this build names no board, so it has no render profile".to_string());
    };
    let settings = &resolution.settings;
    let module = SOFTWARE_RENDERER_MODULE;
    let size = settings.list(module, "max_resolution");
    let [width, height] = <[i64; 2]>::try_from(
        size.iter()
            .filter_map(|value| value.as_integer())
            .collect::<Vec<i64>>(),
    )
    .map_err(|_| format!("{board}: `{module}.max_resolution` must be `[width, height]`"))?;
    let features = settings
        .table(module, "shader_features")
        .cloned()
        .unwrap_or_default();
    let feature = |key: &str| {
        features
            .get(key)
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
    };
    let document = serde_json::json!({
        "name": board,
        "tiers": texts(settings, module, "tiers"),
        "default_tier": text(settings, module, "default_tier"),
        "pass_kinds": texts(settings, module, "pass_kinds"),
        "fullscreen_downscale_at_least": integer(settings, module, "fullscreen_downscale_at_least"),
        "offscreen_formats": texts(settings, module, "offscreen_formats"),
        "offscreen_memory": text(settings, module, "offscreen_memory"),
        "ram_budget_bytes": budget(settings, module, "ram_budget_bytes"),
        "texture_ram_budget_bytes": budget(settings, module, "texture_ram_budget_bytes"),
        "surface_budget_bytes": budget(settings, module, "surface_budget_bytes"),
        "flash_use_limit_permille": i64::from(resolution.flash_use_limit_percent) * 10,
        "double_buffering": text(settings, module, "double_buffering"),
        "max_extra_outputs": integer(settings, module, "max_extra_outputs"),
        "skybox": text(settings, module, "skybox"),
        "filtering": text(settings, module, "filtering"),
        "mipmaps": boolean(settings, module, "mipmaps"),
        "cubemaps": boolean(settings, module, "cubemaps"),
        "depth_bits": integer(settings, module, "depth_bits"),
        "shader_features": {
            "derivatives": feature("derivatives"),
            "discard": feature("discard"),
            "storage_buffers": feature("storage_buffers"),
        },
        "max_resolution": [width, height],
        "ray_tracing": boolean(settings, module, "ray_tracing"),
    });
    serde_json::to_string_pretty(&document).map_err(|error| error.to_string())
}

/// A text setting's value.
fn text(settings: &ResolvedSettings, module: &str, path: &str) -> String {
    settings.text(module, path, "").to_string()
}

/// A whole-number setting's value.
fn integer(settings: &ResolvedSettings, module: &str, path: &str) -> i64 {
    settings.integer(module, path, 0)
}

/// A flag setting's value.
fn boolean(settings: &ResolvedSettings, module: &str, path: &str) -> bool {
    settings.boolean(module, path, false)
}

/// A list setting's items, each as the text a profile spells it with.
fn texts(settings: &ResolvedSettings, module: &str, path: &str) -> Vec<String> {
    settings
        .list(module, path)
        .iter()
        .map(|value| match value {
            pill_engine_core::SettingsValue::Text(text) => text.clone(),
            other => list::yaml(other).trim_matches('"').to_string(),
        })
        .collect()
}

/// A budget in bytes, with `0` reported as no measurement at all.
fn budget(settings: &ResolvedSettings, module: &str, path: &str) -> serde_json::Value {
    match settings.integer(module, path, 0) {
        0 => serde_json::Value::Null,
        bytes => serde_json::Value::from(bytes),
    }
}

/// Reads a board folder's renderer document, as the module's own settings.
///
/// # Errors
///
/// Returns a message naming the board folder and the file when it cannot be
/// read or is not a mapping of settings.
pub fn read_board_document(
    repository_root: &Path,
    board: &str,
) -> Result<SettingsDocument, String> {
    let path = repository_root
        .join("modules/frontends/pill_embedded/res/board_configs")
        .join(board)
        .join(BOARD_SETTINGS_FILE);
    let text = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let value: serde_norway::Value =
        serde_norway::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    SettingsDocument::module_body(SOFTWARE_RENDERER_MODULE, value)
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// Whether the layers turn an entry off, from the highest layer that says.
fn module_switch(layers: &[SettingsLayer<'_>], module: &str) -> Option<bool> {
    for layer in layers.iter().rev() {
        if let Some(value) = layer
            .document
            .value_at(module, pill_engine_core::ENABLED_KEY)
        {
            return value.as_bool();
        }
    }
    None
}

/// The value's source, as the tools report it.
pub fn source_text(source: &SettingSource) -> String {
    source.describe()
}

/// Reads a folder as the project it holds, failing when it has no settings
/// file.
///
/// # Errors
///
/// Returns the file's path when the folder has no settings file.
pub fn require_project(directory: &Path) -> io::Result<PathBuf> {
    let file = directory.join(PROJECT_SETTINGS_FILE);
    if file.is_file() {
        Ok(directory.to_path_buf())
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{}: no {PROJECT_SETTINGS_FILE}", directory.display()),
        ))
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The repository root this crate is built in.
    fn root() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
    }

    #[test]
    fn a_board_states_its_triple_and_chip() {
        let c6 = read_board_identity(&root(), "esp32_c6_devkitc_1_n8").expect("the C6 board reads");
        assert_eq!(c6.triple.as_deref(), Some("riscv32imac-esp-espidf"));
        assert_eq!(c6.chip.as_deref(), Some("esp32c6"));
        let s3 = read_board_identity(&root(), "xiao_esp32s3_psram").expect("the S3 board reads");
        assert_eq!(s3.triple.as_deref(), Some("xtensa-esp32s3-espidf"));
        assert_eq!(s3.chip.as_deref(), Some("esp32s3"));
    }

    #[test]
    fn a_board_identity_refuses_a_key_it_does_not_hold() {
        let temporary =
            std::env::temp_dir().join(format!("pill-settings-board-{}", std::process::id()));
        let folder = temporary.join("modules/frontends/pill_embedded/res/board_configs/test_board");
        std::fs::create_dir_all(&folder).expect("the temporary folder");
        std::fs::write(
            folder.join(BOARD_MANIFEST_FILE),
            "triple: riscv32imac-esp-espidf\nchip: esp32c6\nclock: fast\n",
        )
        .expect("the temporary board");
        let error = read_board_identity(&temporary, "test_board").expect_err("an unknown key");
        std::fs::remove_dir_all(&temporary).ok();
        assert!(error.contains("clock"), "{error}");
    }

    #[test]
    fn the_profile_is_the_shape_the_bundle_and_the_check_read() {
        let root = root();
        let index = crate::index::SettingsIndex::read(&root).expect("the checkout reads");
        let project =
            std::env::temp_dir().join(format!("pill-settings-profile-{}", std::process::id()));
        let target = BuildTargetId::parse("embedded.c6_gouraud").expect("a spelling");
        std::fs::create_dir_all(&project).expect("the temporary project");
        std::fs::write(
            project.join(PROJECT_SETTINGS_FILE),
            "name: \"Profile probe\"\n\nmodules:\n  pill_software_renderer:\n    enabled: true\n\n\
             build_target_overrides:\n  embedded:\n    general:\n      device:\n        \
             board: esp32_c6_devkitc_1_n8\n    targets:\n      c6_gouraud:\n        modules:\n          \
             pill_software_renderer:\n            default_tier: gouraud\n            \
             max_resolution: [240, 280]\n",
        )
        .expect("the temporary project settings");
        let resolution = resolve_project(
            &root,
            &index,
            &ResolveRequest {
                project_directory: project.clone(),
                build_target: Some(target),
                read_local: false,
            },
        )
        .expect("the probe resolves");
        let profile = profile_json(&resolution).expect("the build has a profile");
        std::fs::remove_dir_all(&project).ok();
        let value: serde_json::Value = serde_json::from_str(&profile).expect("the profile is JSON");
        let object = value.as_object().expect("the profile is one object");
        assert_eq!(object.len(), 21, "every profile field is written out");
        assert_eq!(value["name"], "esp32_c6_devkitc_1_n8");
        assert_eq!(value["default_tier"], "gouraud");
        assert_eq!(value["max_resolution"], serde_json::json!([240, 280]));
        assert_eq!(value["flash_use_limit_permille"], 900);
        assert_eq!(value["ram_budget_bytes"], 16544);
        assert_eq!(value["tiers"], serde_json::json!(["flat", "gouraud"]));
    }
}
