//! One project's settings, resolved for one build.
//!
//! # Responsibilities
//!
//! - Reads a project's `project_settings.yaml`, its local override and the
//!   embedded device config folder of the build being resolved.
//! - Builds the layer list the build resolves: the embedded device config, the base documents of
//!   the project file and of the local override, and their overlays. It then
//!   resolves that list against the settings index.
//! - Names the project and embedded device config documents a build reads, so a caller does not
//!   keep a reader of its own.
//!
//! # Design
//!
//! The setting values are not decided here: the layering and the resolution
//! belong to the engine (`pill_engine_core::settings`), and this module only
//! hands it the documents the project wrote and the index read from source.
//! That is the point of the tool: a build, an editor and a script all see one
//! answer.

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

/// The local override file, read from the same folder.
pub const PROJECT_SETTINGS_LOCAL_FILE: &str = "project_settings.local.yaml";

/// The embedded device config folder's document for the software renderer.
pub const EMBEDDED_DEVICE_RENDERER_SETTINGS_FILE: &str = "pill_software_renderer.yaml";

/// The embedded device config folder's manifest, stating the embedded device config's triple and chip.
pub const EMBEDDED_DEVICE_MANIFEST_FILE: &str = "embedded_device.yaml";

/// The module an embedded device config folder's document configures.
pub const SOFTWARE_RENDERER_MODULE: &str = "pill_software_renderer";

/// The folder, below the checkout, that holds one folder per embedded device config.
const EMBEDDED_DEVICE_CONFIGS_DIRECTORY: &str =
    "modules/frontends/pill_embedded/res/embedded_device_configs";

// =============================================================================
// EmbeddedDeviceIdentity
// =============================================================================

/// What an embedded device config folder's `embedded_device.yaml` states about the config itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EmbeddedDeviceIdentity {
    /// The target triple the embedded device build uses.
    pub triple: Option<String>,
    /// The chip the build passes to the toolchain, such as `esp32c6`.
    pub chip: Option<String>,
}

/// Reads one embedded device config folder's `embedded_device.yaml`.
///
/// # Errors
///
/// Returns a message naming the file when it cannot be read, when it is not a
/// mapping, when a key or a value is not text, or when it holds a key other
/// than `triple` and `chip`.
pub fn read_embedded_device_identity(
    repository_root: &Path,
    embedded_device_config_name: &str,
) -> Result<EmbeddedDeviceIdentity, String> {
    let manifest_path = repository_root
        .join(EMBEDDED_DEVICE_CONFIGS_DIRECTORY)
        .join(embedded_device_config_name)
        .join(EMBEDDED_DEVICE_MANIFEST_FILE);
    let text = fs::read_to_string(&manifest_path)
        .map_err(|error| format!("{}: {error}", manifest_path.display()))?;
    let manifest_document: serde_norway::Value = serde_norway::from_str(&text)
        .map_err(|error| format!("{}: {error}", manifest_path.display()))?;
    let serde_norway::Value::Mapping(mapping) = manifest_document else {
        return Err(format!(
            "{}: an embedded device config's identity is a mapping",
            manifest_path.display()
        ));
    };
    let mut identity = EmbeddedDeviceIdentity::default();
    for (manifest_key, manifest_item) in mapping {
        let (serde_norway::Value::String(field_name), serde_norway::Value::String(field_text)) =
            (manifest_key, manifest_item)
        else {
            return Err(format!(
                "{}: every key of an embedded device config's identity is text",
                manifest_path.display()
            ));
        };
        match field_name.as_str() {
            "triple" => identity.triple = Some(field_text),
            "chip" => identity.chip = Some(field_text),
            other => {
                return Err(format!(
                    "{}: `{other}` is not a key of an embedded device config's identity; it holds `triple` and `chip`",
                    manifest_path.display()
                ));
            }
        }
    }
    Ok(identity)
}

// =============================================================================
// ResolveRequest
// =============================================================================

/// What one resolution is asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolveRequest {
    /// The project folder holding its settings file.
    pub project_directory: PathBuf,
    /// The build being resolved. `None` reads the base documents alone, which
    /// is what a development run sees.
    pub build_target: Option<BuildTargetId>,
    /// Whether the local override is read. A shipping build sets this only when
    /// it is asked to; a development run always reads the override.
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
    /// The embedded device config the build resolved with, when it named one.
    pub embedded_device: Option<String>,
    /// The embedded device config's triple, when the build named one that states it.
    pub triple: Option<String>,
    /// The chip the embedded device config states, when the build named one.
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
/// Returns a message naming the file when the project's settings, the local
/// override or the embedded device config's document cannot be read. It also fails when the
/// build names a target the project does not declare, and when the entries do
/// not resolve, where the message is the resolution's own report. Warnings the
/// resolution records stay on the returned settings.
pub fn resolve_project(
    repository_root: &Path,
    settings_index: &SettingsIndex,
    request: &ResolveRequest,
) -> Result<Resolution, String> {
    // Step 1: the project's own file, which every project must have.
    let project_path = request.project_directory.join(PROJECT_SETTINGS_FILE);
    let project_text = fs::read_to_string(&project_path)
        .map_err(|error| format!("{}: {error}", project_path.display()))?;
    let project_document = ProjectSettingsDocument::from_yaml_text(&project_text)
        .map_err(|error| format!("{}: {error}", project_path.display()))?;

    // Step 2: the local override, when the caller reads one.
    let local_path = request.project_directory.join(PROJECT_SETTINGS_LOCAL_FILE);
    let local_document = if request.read_local && local_path.is_file() {
        let local_text = fs::read_to_string(&local_path)
            .map_err(|error| format!("{}: {error}", local_path.display()))?;
        Some(
            ProjectSettingsDocument::from_yaml_text(&local_text)
                .map_err(|error| format!("{}: {error}", local_path.display()))?,
        )
    } else {
        None
    };

    // Step 2b: a named build must be one the project declares. An unknown name
    // would fall back to the frontend's shared settings, which is a build the
    // project does not have.
    if let Some(target) = &request.build_target {
        if let Some(name) = target.name() {
            let is_declared = [Some(&project_document), local_document.as_ref()]
                .into_iter()
                .flatten()
                .any(|document| {
                    document
                        .overrides()
                        .frontend(target.frontend())
                        .and_then(|overrides| overrides.target(name))
                        .is_some()
                });
            if !is_declared {
                return Err(format!(
                    "{}: `build_target_overrides` declares no target `{name}` under `{}`",
                    project_path.display(),
                    target.frontend()
                ));
            }
        }
    }

    // Step 3: the embedded device config folder the build names, whose document supplies the
    // software renderer's capabilities and defaults, and whose `embedded_device.yaml`
    // states the triple and chip the build compiles for.
    let embedded_device_config_name = request
        .build_target
        .as_ref()
        .and_then(|target| project_document.overrides().embedded_device(target))
        .map(str::to_string);
    let embedded_device_document = match &embedded_device_config_name {
        Some(name) => Some((
            name.clone(),
            read_embedded_device_document(repository_root, name)?,
        )),
        None => None,
    };
    let identity = match &embedded_device_config_name {
        Some(name) => read_embedded_device_identity(repository_root, name)?,
        None => EmbeddedDeviceIdentity::default(),
    };
    let embedded_device_layer = embedded_device_document
        .as_ref()
        .map(|(name, document)| (name.as_str(), document));

    // Step 4: the layers, lowest priority first.
    let layers = build_layers(BuildLayers {
        project: Some(&project_document),
        local: local_document.as_ref(),
        target: request.build_target.as_ref(),
        embedded_device: embedded_device_layer,
    });

    // Step 5: the resolution itself, over every entry the index declares.
    let schemas: Vec<pill_engine_core::OwnedSettingsSchema> = settings_index.schemas();
    let declared_schemas: Vec<DeclaredSchema<'_>> =
        schemas.iter().map(DeclaredSchema::Scanned).collect();
    let loaded_entries: Vec<&str> = settings_index
        .entries()
        .map(|entry| entry.name.as_str())
        .collect();
    let disabled_entries: Vec<&str> = settings_index
        .entries()
        .filter(|entry| {
            !entry.name.is_empty() && module_switch(&layers, &entry.name) == Some(false)
        })
        .map(|entry| entry.name.as_str())
        .collect();
    // A module the project lists but that declares no settings of its own - the
    // renderer's data crate is one - is deferred instead of refused. A run
    // still loads the module; it just has nothing to resolve.
    let mut listed_module_names: Vec<&str> = project_document.base().module_names().collect();
    if let Some(document) = &local_document {
        for name in document.base().module_names() {
            if !listed_module_names.contains(&name) {
                listed_module_names.push(name);
            }
        }
    }
    let deferred_entries: Vec<&str> = listed_module_names
        .into_iter()
        .filter(|name| !loaded_entries.contains(name))
        .collect();
    let environment = SettingsEnvironment::from_process();
    let resolved_settings = resolve_layers(LayeredResolutionInput {
        schemas: &declared_schemas,
        loaded_entries: &loaded_entries,
        disabled_entries: &disabled_entries,
        deferred_entries: &deferred_entries,
        layers: &layers,
        environment: &environment,
        strict: false,
    })
    .map_err(|errors| errors.to_string())?;
    // Step 6: the renderer the build links. `host.renderer` names one outright;
    // otherwise it is the first enabled module whose manifest names the data
    // crate a renderer draws with.
    let renderer = chosen_renderer(settings_index, &resolved_settings);
    let flash_use_limit_percent = match &request.build_target {
        Some(target) => project_document.overrides().flash_use_limit_percent(target),
        None => pill_engine_core::DeviceSettings::DEFAULT_FLASH_USE_LIMIT_PERCENT,
    };
    Ok(Resolution {
        settings: resolved_settings,
        embedded_device: embedded_device_config_name,
        triple: identity.triple,
        chip: identity.chip,
        renderer,
        flash_use_limit_percent,
    })
}

/// Returns the renderer the build draws with. That is the one `host.renderer`
/// names, or else the first enabled module whose manifest is tagged as a
/// renderer.
///
/// An embedded device build needs a renderer tagged for `espidf`; the caller checks
/// that with [`renderer_serves_embedded`].
pub fn chosen_renderer(
    settings_index: &SettingsIndex,
    resolved_settings: &ResolvedSettings,
) -> Option<String> {
    let named_renderer = resolved_settings
        .text("host", "renderer", "")
        .trim()
        .to_string();
    if !named_renderer.is_empty() {
        return Some(named_renderer);
    }
    settings_index
        .entries()
        .filter(|entry| resolved_settings.is_enabled(&entry.name))
        .find(|entry| entry.renderer_data.is_some())
        .map(|entry| entry.name.clone())
}

/// Whether a renderer serves an embedded device build.
///
/// A renderer declares the builds it serves as a cfg expression in its
/// manifest, and this checks that expression for `espidf`.
pub fn renderer_serves_embedded(settings_index: &SettingsIndex, renderer_name: &str) -> bool {
    settings_index
        .entries()
        .find(|entry| entry.name == renderer_name)
        .and_then(|entry| entry.renderer_target.as_deref())
        .is_some_and(|target| target.contains("espidf"))
}

/// Returns the software renderer config of one embedded device build, as JSON.
///
/// The JSON uses the config's own field names, so no setting name has to be
/// translated into a config field a second time. The resolver has already
/// applied the embedded device config, the target's own limits and the project, so this function
/// only reports the result. The shape is the one the shipping bundle's config
/// literal and the capability check read.
///
/// # Errors
///
/// Returns a message when the build names no embedded device config (a host build has no
/// config), or when the resolved `pill_software_renderer.max_resolution` does
/// not hold exactly two whole numbers.
pub fn software_renderer_config_json(resolution: &Resolution) -> Result<String, String> {
    let Some(embedded_device_config_name) = &resolution.embedded_device else {
        return Err(
            "this build names no embedded device config, so it has no software renderer config"
                .to_string(),
        );
    };
    let resolved_settings = &resolution.settings;
    let module = SOFTWARE_RENDERER_MODULE;
    let max_resolution = resolved_settings.list(module, "max_resolution");
    let [width, height] = <[i64; 2]>::try_from(
        max_resolution
            .iter()
            .filter_map(|value| value.as_integer())
            .collect::<Vec<i64>>(),
    )
    .map_err(|_| {
        format!(
            "{embedded_device_config_name}: `{module}.max_resolution` must be `[width, height]`"
        )
    })?;
    let features = resolved_settings
        .table(module, "shader_features")
        .cloned()
        .unwrap_or_default();
    let has_feature = |key: &str| {
        features
            .get(key)
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
    };
    let config_document = serde_json::json!({
        "name": embedded_device_config_name,
        "shading_methods": texts(resolved_settings, module, "shading_methods"),
        "default_shading_method": text(resolved_settings, module, "default_shading_method"),
        "pass_kinds": texts(resolved_settings, module, "pass_kinds"),
        "fullscreen_downscale_at_least": integer(resolved_settings, module, "fullscreen_downscale_at_least"),
        "offscreen_formats": texts(resolved_settings, module, "offscreen_formats"),
        "offscreen_memory": text(resolved_settings, module, "offscreen_memory"),
        "ram_budget_bytes": budget(resolved_settings, module, "ram_budget_bytes"),
        "texture_ram_budget_bytes": budget(resolved_settings, module, "texture_ram_budget_bytes"),
        "surface_budget_bytes": budget(resolved_settings, module, "surface_budget_bytes"),
        "flash_use_limit_permille": i64::from(resolution.flash_use_limit_percent) * 10,
        "double_buffering": text(resolved_settings, module, "double_buffering"),
        "max_extra_outputs": integer(resolved_settings, module, "max_extra_outputs"),
        "skybox": text(resolved_settings, module, "skybox"),
        "filtering": text(resolved_settings, module, "filtering"),
        "mipmaps": boolean(resolved_settings, module, "mipmaps"),
        "cubemaps": boolean(resolved_settings, module, "cubemaps"),
        "depth_bits": integer(resolved_settings, module, "depth_bits"),
        "shader_features": {
            "derivatives": has_feature("derivatives"),
            "discard": has_feature("discard"),
            "storage_buffers": has_feature("storage_buffers"),
        },
        "max_resolution": [width, height],
        "ray_tracing": boolean(resolved_settings, module, "ray_tracing"),
    });
    serde_json::to_string_pretty(&config_document).map_err(|error| error.to_string())
}

/// A text setting's value.
fn text(resolved_settings: &ResolvedSettings, module: &str, path: &str) -> String {
    resolved_settings.text(module, path, "").to_string()
}

/// A whole-number setting's value.
fn integer(resolved_settings: &ResolvedSettings, module: &str, path: &str) -> i64 {
    resolved_settings.integer(module, path, 0)
}

/// A flag setting's value.
fn boolean(resolved_settings: &ResolvedSettings, module: &str, path: &str) -> bool {
    resolved_settings.boolean(module, path, false)
}

/// A list setting's items, each as the text a config spells it with.
fn texts(resolved_settings: &ResolvedSettings, module: &str, path: &str) -> Vec<String> {
    resolved_settings
        .list(module, path)
        .iter()
        .map(|value| match value {
            pill_engine_core::SettingsValue::Text(text) => text.clone(),
            other => list::yaml(other).trim_matches('"').to_string(),
        })
        .collect()
}

/// A budget in bytes, with `0` reported as no measurement at all.
fn budget(resolved_settings: &ResolvedSettings, module: &str, path: &str) -> serde_json::Value {
    match resolved_settings.integer(module, path, 0) {
        0 => serde_json::Value::Null,
        bytes => serde_json::Value::from(bytes),
    }
}

/// Reads an embedded device config folder's renderer document, as the module's own settings.
///
/// # Errors
///
/// Returns a message naming the embedded device config folder and the file when it cannot be
/// read or is not a mapping of settings.
pub fn read_embedded_device_document(
    repository_root: &Path,
    embedded_device_config_name: &str,
) -> Result<SettingsDocument, String> {
    let embedded_device_settings_path = repository_root
        .join("modules/frontends/pill_embedded/res/embedded_device_configs")
        .join(embedded_device_config_name)
        .join(EMBEDDED_DEVICE_RENDERER_SETTINGS_FILE);
    let text = fs::read_to_string(&embedded_device_settings_path)
        .map_err(|error| format!("{}: {error}", embedded_device_settings_path.display()))?;
    let module_body_value: serde_norway::Value = serde_norway::from_str(&text)
        .map_err(|error| format!("{}: {error}", embedded_device_settings_path.display()))?;
    SettingsDocument::module_body(SOFTWARE_RENDERER_MODULE, module_body_value)
        .map_err(|error| format!("{}: {error}", embedded_device_settings_path.display()))
}

/// The `enabled` switch of an entry, from the highest layer that states one.
///
/// Returns `None` when no layer says anything about it.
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

/// The source of one setting's value, as the tools report it.
pub fn source_text(source: &SettingSource) -> String {
    source.describe()
}

/// Checks that a folder holds a project's settings file, and returns the
/// folder.
///
/// # Errors
///
/// Returns a `NotFound` error naming the folder when the settings file is
/// missing.
pub fn require_project(project_directory: &Path) -> io::Result<PathBuf> {
    let project_settings_path = project_directory.join(PROJECT_SETTINGS_FILE);
    if project_settings_path.is_file() {
        Ok(project_directory.to_path_buf())
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "{}: no {PROJECT_SETTINGS_FILE}",
                project_directory.display()
            ),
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
    fn an_embedded_device_config_states_its_triple_and_chip() {
        let c6_identity = read_embedded_device_identity(&root(), "esp32_c6_devkitc_1_n8")
            .expect("the C6 embedded device config reads");
        assert_eq!(
            c6_identity.triple.as_deref(),
            Some("riscv32imac-esp-espidf")
        );
        assert_eq!(c6_identity.chip.as_deref(), Some("esp32c6"));
        let s3_identity = read_embedded_device_identity(&root(), "xiao_esp32s3_psram")
            .expect("the S3 embedded device config reads");
        assert_eq!(s3_identity.triple.as_deref(), Some("xtensa-esp32s3-espidf"));
        assert_eq!(s3_identity.chip.as_deref(), Some("esp32s3"));
    }

    #[test]
    fn a_embedded_device_identity_refuses_a_key_it_does_not_hold() {
        let temporary_directory = std::env::temp_dir().join(format!(
            "pill-settings-embedded-device-{}",
            std::process::id()
        ));
        let embedded_device_config_directory = temporary_directory
            .join("modules/frontends/pill_embedded/res/embedded_device_configs/test_embedded_device_config");
        std::fs::create_dir_all(&embedded_device_config_directory).expect("the temporary folder");
        std::fs::write(
            embedded_device_config_directory.join(EMBEDDED_DEVICE_MANIFEST_FILE),
            "triple: riscv32imac-esp-espidf\nchip: esp32c6\nclock: fast\n",
        )
        .expect("the temporary embedded device");
        let error =
            read_embedded_device_identity(&temporary_directory, "test_embedded_device_config")
                .expect_err("an unknown key");
        std::fs::remove_dir_all(&temporary_directory).ok();
        assert!(error.contains("clock"), "{error}");
    }

    #[test]
    fn the_config_is_the_shape_the_bundle_and_the_check_read() {
        let repository_root = root();
        let settings_index =
            crate::index::SettingsIndex::read(&repository_root).expect("the checkout reads");
        let project_directory =
            std::env::temp_dir().join(format!("pill-settings-config-{}", std::process::id()));
        let target = BuildTargetId::parse("embedded_device.esp32_c6_gouraud").expect("a spelling");
        std::fs::create_dir_all(&project_directory).expect("the temporary project");
        std::fs::write(
            project_directory.join(PROJECT_SETTINGS_FILE),
            "name: \"Config probe\"\n\nmodules:\n  pill_software_renderer:\n    enabled: true\n\n\
             build_target_overrides:\n  embedded_device:\n    general:\n      device:\n        \
             embedded_device: esp32_c6_devkitc_1_n8\n    targets:\n      esp32_c6_gouraud:\n        modules:\n          \
             pill_software_renderer:\n            default_shading_method: gouraud\n            \
             max_resolution: [240, 280]\n",
        )
        .expect("the temporary project settings");
        let resolution = resolve_project(
            &repository_root,
            &settings_index,
            &ResolveRequest {
                project_directory: project_directory.clone(),
                build_target: Some(target),
                read_local: false,
            },
        )
        .expect("the probe resolves");
        let config = software_renderer_config_json(&resolution).expect("the build has a config");
        std::fs::remove_dir_all(&project_directory).ok();
        let config_value: serde_json::Value =
            serde_json::from_str(&config).expect("the config is JSON");
        let config_object = config_value.as_object().expect("the config is one object");
        assert_eq!(config_object.len(), 21, "every config field is written out");
        assert_eq!(config_value["name"], "esp32_c6_devkitc_1_n8");
        assert_eq!(config_value["default_shading_method"], "gouraud");
        assert_eq!(
            config_value["max_resolution"],
            serde_json::json!([240, 280])
        );
        assert_eq!(config_value["flash_use_limit_permille"], 900);
        assert_eq!(config_value["ram_budget_bytes"], 16544);
        assert_eq!(
            config_value["shading_methods"],
            serde_json::json!(["flat", "gouraud"])
        );
    }
}
