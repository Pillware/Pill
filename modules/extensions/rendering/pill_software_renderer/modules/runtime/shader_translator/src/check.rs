//! Turns a project's files into the requirements one target must meet.
//!
//! # Responsibilities
//!
//! - Walk a project's `res` tree and read the assets a target draws with: its
//!   materials and the passes its pipelines run ([`scan`]).
//! - Read a shader's structural needs - derivatives, `discard` and storage
//!   buffers - out of its WGSL ([`shader_features`]). This is the part that
//!   needs naga, which is why it cannot live in the build tooling.
//! - Read one build target's limits out of the project's settings
//!   ([`target_limits`]), so the check CLI and any other caller resolve the
//!   same config the build ships.
//!
//! # Design
//!
//! A requirement is data ([`Requirement`]), and the list of them is all
//! [`TargetLimits::check`] needs. The CLI prints one answer per project and
//! target, and nothing downstream reads the files again.
//!
//! The asset files are the YAML the editor writes, in the shapes
//! `pill_rendering`'s assets deserialize. A `*.material` names a shader by guid
//! and stores its parameters as tagged values; a `*.render_pass` names its
//! kind, its target and its scale. The scan reads only those keys, so a key it
//! does not know is ignored instead of refused, and an asset that gains a field
//! keeps scanning.
//!
// Standard library
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

// External crates
use naga::valid::{Capabilities, ValidationFlags, Validator};
use pill_engine::BuildTargetId;
use pill_renderer_api::frame::PassKind;
use pill_settings::index::SettingsIndex;
use pill_settings::resolve::{resolve_project, software_renderer_config_json, ResolveRequest};
use pill_software_renderer_config::{
    Fallback, MaterialRequirement, OffscreenFormat, OffscreenTarget, PassRequirement, Requirement,
    ShaderFeatures, ShadingMethod, SoftwareRendererConfig, TargetLimits, UnsupportedPolicy,
};

/// The name of the renderer module whose settings this check reads.
const SOFTWARE_RENDERER_MODULE: &str = "pill_software_renderer";

// =============================================================================
// Scan
// =============================================================================

/// Everything the scan read out of one project.
#[derive(Clone, Debug, Default)]
pub struct Scan {
    /// What the project uses, one entry per asset, in path order.
    pub requirements: Vec<Requirement>,
    /// The shaders the project's materials name, as project-relative paths, in
    /// the order the scan first meets each one. These are the ones the
    /// translator generates code for.
    pub shaders: Vec<String>,
    /// What the scan could not read or left out, and why, so a check says what
    /// it skipped instead of silently reporting less.
    pub notes: Vec<String>,
}

/// The folder a project's assets live in.
const ASSET_FOLDER: &str = "res";

/// Walks `project_root`'s assets into the requirements a target must meet.
///
/// `resolution` is the display size the project draws at on that target; an
/// offscreen target's size is computed from it.
///
/// A project with no `res` folder has no assets to ask a target about, since a
/// scene built in code is not one. Such a project scans to nothing and says so,
/// rather than stopping a build that has nothing for the check to judge.
///
/// # Errors
///
/// Returns a message when `project_root` is not a directory, or when an asset
/// file cannot be read. A shader that does not parse becomes a note instead of
/// an error, because the device build reports that same file itself.
pub fn scan(project_root: &Path, resolution: (u32, u32)) -> Result<Scan, String> {
    if !project_root.is_dir() {
        return Err(format!(
            "{} is not a directory, so there is nothing to scan",
            project_root.display()
        ));
    }
    let assets_directory = project_root.join(ASSET_FOLDER);
    if !assets_directory.is_dir() {
        return Ok(Scan {
            notes: vec![format!(
                "{} holds no `{ASSET_FOLDER}` folder, so this target has nothing to refuse for",
                project_root.display()
            )],
            ..Scan::default()
        });
    }
    let mut files = Vec::new();
    walk_directory(&assets_directory, &mut files)?;
    files.sort();
    let shaders = read_project_shaders(&assets_directory, &files);
    let mut scan = Scan::default();
    for path in &files {
        match extension(path).as_str() {
            "material" => scan_material(&assets_directory, path, resolution, &shaders, &mut scan)?,
            "render_pass" => scan_pass(&assets_directory, path, resolution, &mut scan)?,
            _ => {}
        }
    }
    if scan.requirements.is_empty() {
        scan.notes.push(format!(
            "{} holds no material and no render pass, so this target has nothing to refuse for",
            assets_directory.display()
        ));
    }
    Ok(scan)
}

/// Every file under `directory`, recursively.
fn walk_directory(directory: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(directory)
        .map_err(|error| format!("{} does not read: {error}", directory.display()))?;
    for entry in entries {
        let entry =
            entry.map_err(|error| format!("{} does not read: {error}", directory.display()))?;
        let path = entry.path();
        if path.is_dir() {
            walk_directory(&path, files)?;
        } else if path.is_file() {
            files.push(path);
        }
    }
    Ok(())
}

/// A path's extension, lowercase, or an empty string when it has none.
fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// The project-relative form of a path, with forward slashes.
fn to_project_relative_path(assets_directory: &Path, path: &Path) -> String {
    let project_root = assets_directory.parent().unwrap_or(assets_directory);
    path.strip_prefix(project_root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Reads the project's own shaders, keyed by the guid their `.meta` sidecar
/// declares.
///
/// A cooked shader is a `*.wgsl` file beside the `*.hlsl` source it came from.
/// The source's `.meta` carries the guid a material names, so each entry pairs
/// that guid with the WGSL the analysis reads.
fn read_project_shaders(assets_directory: &Path, files: &[PathBuf]) -> Vec<ProjectShader> {
    let mut shaders = Vec::new();
    for path in files {
        if path.to_string_lossy().ends_with(".hlsl.meta") {
            let Some(guid) = read_asset_guid(path) else {
                continue;
            };
            let source_path = PathBuf::from(path.to_string_lossy().trim_end_matches(".meta"));
            let cooked_path = source_path.with_extension("wgsl");
            if !cooked_path.is_file() {
                continue;
            }
            shaders.push(ProjectShader {
                guid,
                source_path: to_project_relative_path(assets_directory, &source_path),
                cooked_path,
            });
        }
    }
    shaders
}

/// One shader the project ships.
struct ProjectShader {
    /// The guid a material names it by.
    guid: String,
    /// Its source, as a project-relative path.
    source_path: String,
    /// The WGSL the analysis reads.
    cooked_path: PathBuf,
}

/// Reads an asset's guid from its sidecar, when the sidecar declares one.
fn read_asset_guid(path: &Path) -> Option<String> {
    let document = read_asset(path).ok()?;
    guid_text(document.get("guid"))
}

/// Returns a guid as text.
///
/// A guid is hex, so a value made only of digits reads back as a number: both
/// forms name the same asset, and a scan that took only one would miss every
/// guid written as a bare number.
fn guid_text(guid_value: Option<&serde_norway::Value>) -> Option<String> {
    match guid_value? {
        serde_norway::Value::String(text) if !text.is_empty() => Some(text.clone()),
        serde_norway::Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// Reads one asset file as YAML.
fn read_asset(path: &Path) -> Result<serde_norway::Value, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("{} does not read: {error}", path.display()))?;
    serde_norway::from_str(&text)
        .map_err(|error| format!("{} does not parse: {error}", path.display()))
}

/// Reads one `*.material` into a requirement.
fn scan_material(
    assets_directory: &Path,
    path: &Path,
    resolution: (u32, u32),
    shaders: &[ProjectShader],
    scan: &mut Scan,
) -> Result<(), String> {
    let _ = resolution;
    let document = read_asset(path)?;
    let asset = document.get("asset");
    let guid = guid_text(asset.and_then(|asset| asset.get("shader")));
    let shader = guid
        .as_ref()
        .and_then(|guid| shaders.iter().find(|shader| &shader.guid == guid));
    let mut features = ShaderFeatures::default();
    if let Some(shader) = shader {
        match std::fs::read_to_string(&shader.cooked_path) {
            Ok(source) => match shader_features(&source) {
                Ok(read) => features = read,
                Err(error) => scan.notes.push(format!("{}: {error}", shader.source_path)),
            },
            Err(error) => scan
                .notes
                .push(format!("{} does not read: {error}", shader.source_path)),
        }
        if !scan.shaders.contains(&shader.source_path) {
            scan.shaders.push(shader.source_path.clone());
        }
    }
    let shading_method = asset
        .and_then(|asset| asset.get("parameters"))
        .and_then(|parameters| parameters.get("software_shading_method"))
        .and_then(|tagged_value| tagged_value.get("Scalar"))
        .and_then(|tagged_value| tagged_value.as_f64())
        .and_then(|shading_method_index| {
            if shading_method_index < 0.0 {
                None
            } else {
                ShadingMethod::ALL
                    .get(shading_method_index as usize)
                    .copied()
            }
        });
    scan.requirements
        .push(Requirement::Material(MaterialRequirement {
            asset: to_project_relative_path(assets_directory, path),
            shading_method,
            shader_features: features,
            project_shader: shader.is_some(),
            shader: shader.map(|shader| shader.source_path.clone()),
        }));
    Ok(())
}

/// Reads one `*.render_pass` into a requirement.
fn scan_pass(
    assets_directory: &Path,
    path: &Path,
    resolution: (u32, u32),
    scan: &mut Scan,
) -> Result<(), String> {
    let document = read_asset(path)?;
    let asset = document.get("asset");
    if asset.and_then(|asset| asset.get("enabled")) == Some(&serde_norway::Value::Bool(false)) {
        scan.notes.push(format!(
            "{}: the pass is switched off, so it asks for nothing",
            to_project_relative_path(assets_directory, path)
        ));
        return Ok(());
    }
    let kind = match asset
        .and_then(|asset| asset.get("kind"))
        .and_then(|kind| kind.as_str())
    {
        Some("Fullscreen") => PassKind::Fullscreen,
        Some("Skybox") => PassKind::Skybox,
        _ => PassKind::Geometry,
    };
    let scale = asset
        .and_then(|asset| asset.get("target_scale"))
        .and_then(|scale| scale.as_f64())
        .filter(|scale| *scale > 0.0 && scale.is_finite())
        .unwrap_or(1.0) as f32;
    let extra_output_count = asset
        .and_then(|asset| asset.get("extra_targets"))
        .and_then(|targets| targets.as_sequence())
        .map_or(0, |targets| targets.len().min(usize::from(u8::MAX)) as u8);
    let target = match asset
        .and_then(|asset| asset.get("target"))
        .and_then(|target| target.as_str())
    {
        Some(name) if name != "Surface" => Some(OffscreenTarget {
            name: name.to_string(),
            format: OffscreenFormat::Rgba8,
            width: (resolution.0 as f32 * scale).round().max(1.0) as u32,
            height: (resolution.1 as f32 * scale).round().max(1.0) as u32,
        }),
        _ => None,
    };
    scan.requirements.push(Requirement::Pass(PassRequirement {
        asset: to_project_relative_path(assets_directory, path),
        kind,
        target,
        scale,
        extra_outputs: extra_output_count,
    }));
    Ok(())
}

// =============================================================================
// Shader analysis
// =============================================================================

/// Reports what a shader's WGSL needs from the hardware running it.
///
/// # Errors
///
/// Returns naga's message when the source does not parse or validate, which
/// names the line that is wrong.
pub fn shader_features(source: &str) -> Result<ShaderFeatures, String> {
    let module = naga::front::wgsl::parse_str(source)
        .map_err(|error| format!("shader: {}", error.emit_to_string(source)))?;
    Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .map_err(|error| format!("shader: {}", error.emit_to_string(source)))?;
    let mut features = ShaderFeatures::default();
    for (_, variable) in module.global_variables.iter() {
        if matches!(variable.space, naga::AddressSpace::Storage { .. }) {
            features.storage_buffers = true;
        }
    }
    for (_, function) in module.functions.iter() {
        if expression_needs_derivatives(function) {
            features.derivatives = true;
        }
        if function.body.iter().any(contains_kill) {
            features.discard = true;
        }
    }
    for entry in &module.entry_points {
        if entry.function.body.iter().any(contains_kill) {
            features.discard = true;
        }
        if expression_needs_derivatives(&entry.function) {
            features.derivatives = true;
        }
    }
    Ok(features)
}

/// Whether a function computes a screen-space derivative.
///
/// A derivative needs the neighbouring pixels of a 2x2 quad, which the
/// single-threaded scanline rasterizer does not have. A texture sample that lets
/// the hardware pick the mip level needs the same thing, so it counts as one.
fn expression_needs_derivatives(function: &naga::Function) -> bool {
    function.expressions.iter().any(|(_, expression)| {
        matches!(
            expression,
            naga::Expression::Derivative { .. }
                | naga::Expression::ImageSample {
                    level: naga::SampleLevel::Auto,
                    ..
                }
        )
    })
}

/// Whether a statement, or any inside a block it holds, discards a fragment.
fn contains_kill(statement: &naga::Statement) -> bool {
    match statement {
        naga::Statement::Kill => true,
        naga::Statement::Block(block) => block.iter().any(contains_kill),
        naga::Statement::If { accept, reject, .. } => {
            accept.iter().any(contains_kill) || reject.iter().any(contains_kill)
        }
        naga::Statement::Loop {
            body, continuing, ..
        } => body.iter().any(contains_kill) || continuing.iter().any(contains_kill),
        naga::Statement::Switch { cases, .. } => {
            cases.iter().any(|case| case.body.iter().any(contains_kill))
        }
        _ => false,
    }
}

// =============================================================================
// Target limits
// =============================================================================

/// One build target, resolved from a project's `build_target_overrides:` entry
/// and the embedded device config it names.
#[derive(Clone, Debug)]
pub struct TargetDefinition {
    /// The name the project gave it.
    pub name: String,
    /// The config it draws with.
    pub config: SoftwareRendererConfig,
    /// The fallbacks it accepts beyond the defaults.
    pub accept_fallbacks: Vec<Fallback>,
    /// What it does with a requirement its config cannot meet.
    pub on_unsupported: UnsupportedPolicy,
}

impl TargetDefinition {
    /// The limits the check reads.
    pub fn limits(&self) -> TargetLimits {
        TargetLimits::new(self.config.clone())
            .accepting(self.accept_fallbacks.clone())
            .with_policy(self.on_unsupported)
    }
}

impl fmt::Display for TargetDefinition {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} ({})", self.name, self.config.name)
    }
}

/// Reads the build target `target_name` as the project's settings resolve it.
///
/// The project's settings are resolved in one place, `pill_settings`, which the
/// shipping tools read too. So the config this check draws with is the config
/// the bundle carries, and the build, the editor and the device cannot disagree
/// about a number. By the time the config arrives, the embedded device config's values, the
/// target's own and the project's have already been applied.
///
/// # Errors
///
/// Returns a message when the settings do not read, when the project declares
/// no such build, or when the build names no embedded device config. A project that was never
/// written down for a device must be refused rather than checked against
/// another embedded device config's numbers.
pub fn target_limits(project_root: &Path, target_name: &str) -> Result<TargetDefinition, String> {
    let build = BuildTargetId::parse(target_name)?;
    let repository_root = pill_settings::repository_root()?;
    let index = settings_index(&repository_root)?;
    let resolution = resolve_project(
        &repository_root,
        index,
        &ResolveRequest {
            project_directory: project_root.to_path_buf(),
            build_target: Some(build),
            read_local: false,
        },
    )?;
    let config: SoftwareRendererConfig =
        serde_json::from_str(&software_renderer_config_json(&resolution)?)
            .map_err(|error| format!("the resolved render config does not read: {error}"))?;
    let accept_fallbacks = resolution
        .settings
        .list(SOFTWARE_RENDERER_MODULE, "accept_fallbacks")
        .iter()
        .map(|fallback_value| {
            fallback_value
                .as_text()
                .and_then(Fallback::from_name)
                .ok_or_else(|| format!("`{fallback_value:?}` is not a fallback this build accepts"))
        })
        .collect::<Result<Vec<Fallback>, String>>()
        .map_err(|error| format!("target `{target_name}`: {error}"))?;
    let on_unsupported =
        match resolution
            .settings
            .text(SOFTWARE_RENDERER_MODULE, "on_unsupported", "degrade")
        {
            "refuse" => UnsupportedPolicy::Refuse,
            _ => UnsupportedPolicy::Degrade,
        };
    Ok(TargetDefinition {
        name: target_name.to_string(),
        config,
        accept_fallbacks,
        on_unsupported,
    })
}

/// Returns the settings index, read once for the whole process. Scanning the
/// crates' sources gives the same answer for every project this command checks.
fn settings_index(repository_root: &Path) -> Result<&'static SettingsIndex, String> {
    static SETTINGS_INDEX: OnceLock<Result<SettingsIndex, String>> = OnceLock::new();
    SETTINGS_INDEX
        .get_or_init(|| SettingsIndex::read(repository_root).map_err(|error| error.to_string()))
        .as_ref()
        .map_err(Clone::clone)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch project on disk, removed when the test ends.
    struct Project {
        root: PathBuf,
    }

    impl Project {
        /// A project with these files, keyed by their path under the root.
        fn new(name: &str, files: &[(&str, &str)]) -> Project {
            let root = std::env::temp_dir().join(format!("pill_check_{name}"));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).expect("a scratch project");
            for (path, text) in files {
                let file_path = root.join(path);
                if let Some(parent) = file_path.parent() {
                    std::fs::create_dir_all(parent).expect("a scratch folder");
                }
                std::fs::write(&file_path, text).expect("a scratch file");
            }
            Project { root }
        }

        /// Runs the scan on this project at the resolution the C6 embedded device draws at.
        fn scan(&self) -> Scan {
            scan(&self.root, (240, 240)).expect("the project scans")
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// A project settings file declaring one embedded device target on the C6 XIAO's
    /// embedded_device, for the tests that only need a project to exist.
    fn settings(target: &str) -> String {
        format!(
            "modules:\n  pill_software_renderer:\n    enabled: true\n\
             build_target_overrides:\n  embedded_device:\n    targets:\n      {target}:\n\
             \x20       device:\n          embedded_device: xiao_esp32c6\n"
        )
    }

    /// A material whose shader is the guid it names.
    fn material(shader: &str, shading_method: Option<f32>) -> String {
        let shading_method_field = match shading_method {
            Some(position) => format!("    software_shading_method:\n      Scalar: {position}\n"),
            None => String::new(),
        };
        format!(
            "format_version: 1\nasset_type: pill_rendering::Material\nguid: aaaa\nasset:\n  shader: {shader}\n  textures: {{}}\n  parameters:\n{shading_method_field}"
        )
    }

    /// A WGSL fragment that samples a texture, which needs derivatives.
    const SAMPLING_FRAGMENT: &str = "\
@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var sam: sampler;

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return textureSample(tex, sam, uv);
}
";

    /// A WGSL fragment that discards and reads a storage buffer.
    const DISCARDING_FRAGMENT: &str = "\
@group(0) @binding(0) var<storage, read> counts: array<u32, 4>;

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    if counts[0] == 0u {
        discard;
    }
    return vec4<f32>(uv, 0.0, 1.0);
}
";

    /// A material scans into one requirement that names its shader, the shading method it
    /// asks for, and what that shader needs from the hardware.
    #[test]
    fn a_material_scans_into_its_shader_and_its_shading_method() {
        let project = Project::new(
            "material",
            &[
                ("project_settings.yaml", &settings("embedded_device")),
                (
                    "res/materials/painted.material",
                    &material("1111", Some(2.0)),
                ),
                ("res/shaders/painted_fragment.hlsl", ""),
                (
                    "res/shaders/painted_fragment.hlsl.meta",
                    "format_version: 1\nasset_type: pill_rendering::Shader\nguid: 1111\n",
                ),
                ("res/shaders/painted_fragment.wgsl", SAMPLING_FRAGMENT),
            ],
        );
        let scan = project.scan();

        let [Requirement::Material(material)] = scan.requirements.as_slice() else {
            panic!("one material, found {:?}", scan.requirements);
        };
        assert_eq!(material.asset, "res/materials/painted.material");
        assert_eq!(material.shading_method, Some(ShadingMethod::PerPixel));
        assert!(material.project_shader);
        assert_eq!(
            material.shader.as_deref(),
            Some("res/shaders/painted_fragment.hlsl")
        );
        assert!(
            material.shader_features.derivatives,
            "a texture sample needs derivatives"
        );
        assert_eq!(scan.shaders, ["res/shaders/painted_fragment.hlsl"]);
    }

    /// A pass scans into what it draws, at the size its scale gives it.
    #[test]
    fn a_pass_scans_into_its_kind_its_target_and_its_scale() {
        let project = Project::new(
            "pass",
            &[
                ("project_settings.yaml", &settings("embedded_device")),
                (
                    "res/bloom.render_pass",
                    "asset:\n  enabled: true\n  kind: Fullscreen\n  target: Bloom\n  target_scale: 0.5\n  extra_targets:\n  - name: bloom_a\n",
                ),
                (
                    "res/off.render_pass",
                    "asset:\n  enabled: false\n  kind: Geometry\n  target: Surface\n  target_scale: 1\n  extra_targets: []\n",
                ),
            ],
        );
        let scan = project.scan();

        let [Requirement::Pass(pass)] = scan.requirements.as_slice() else {
            panic!("one pass, found {:?}", scan.requirements);
        };
        assert_eq!(pass.asset, "res/bloom.render_pass");
        assert_eq!(pass.kind, PassKind::Fullscreen);
        assert_eq!(pass.extra_outputs, 1);
        let target = pass.target.as_ref().expect("an offscreen target");
        assert_eq!(target.name, "Bloom");
        assert_eq!((target.width, target.height), (120, 120));
        assert!(
            scan.notes
                .iter()
                .any(|note| note.contains("off.render_pass")),
            "the switched-off pass is reported, not silently dropped"
        );
    }

    /// A project with no assets at all is not a failure. A scene built in code
    /// asks a target for nothing, so the scan says so and the build goes on.
    #[test]
    fn a_project_with_no_res_folder_scans_to_nothing() {
        let project = Project::new(
            "no_res",
            &[("project_settings.yaml", &settings("embedded_device"))],
        );

        let scan = project.scan();

        assert!(scan.requirements.is_empty());
        assert!(
            scan.notes
                .iter()
                .any(|note| note.contains("holds no `res` folder")),
            "the note says why nothing was read: {:?}",
            scan.notes
        );
    }

    /// A project whose assets hold no material and no pass says so, instead of
    /// returning an empty scan that reads like a pass.
    #[test]
    fn an_empty_scan_says_it_found_nothing() {
        let project = Project::new(
            "empty",
            &[
                ("project_settings.yaml", &settings("embedded_device")),
                ("res/readme.txt", "no assets yet\n"),
            ],
        );
        let scan = project.scan();

        assert!(scan.requirements.is_empty());
        assert!(
            scan.notes
                .iter()
                .any(|note| note.contains("nothing to refuse")),
            "the note says the target was not given anything to refuse: {:?}",
            scan.notes
        );
    }

    /// The shader analysis reports exactly the three features the config
    /// vocabulary covers.
    #[test]
    fn a_shader_reports_the_features_a_target_must_have() {
        assert!(
            shader_features(SAMPLING_FRAGMENT)
                .expect("a sampling fragment")
                .derivatives
        );
        let needed_features = shader_features(DISCARDING_FRAGMENT).expect("a discarding fragment");
        assert!(needed_features.discard, "discard is a feature");
        assert!(
            needed_features.storage_buffers,
            "a storage buffer is a feature"
        );
        assert!(
            !needed_features.derivatives,
            "nothing here takes a derivative"
        );
        let plain_features = shader_features(
            "@fragment\nfn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }\n",
        )
        .expect("a plain fragment");
        assert_eq!(plain_features, ShaderFeatures::default());
    }

    /// A build resolves from its embedded device config plus the values its own overlay sets, so
    /// the config the check reads is the one the bundle carries.
    #[test]
    fn a_target_resolves_from_its_embedded_device_config_and_its_own_values() {
        let project = Project::new(
            "target",
            &[(
                "project_settings.yaml",
                "modules:\n  pill_software_renderer:\n    enabled: true\n\
                 build_target_overrides:\n  embedded_device:\n    targets:\n      esp32_c6:\n\
                 \x20       device:\n          embedded_device: xiao_esp32c6\n\
                 \x20       modules:\n          pill_software_renderer:\n\
                 \x20           default_shading_method: gouraud\n\
                 \x20           max_resolution: [160, 120]\n\
                 \x20           accept_fallbacks: [shading_method_capped]\n\
                 \x20           on_unsupported: refuse\n",
            )],
        );

        let target =
            target_limits(&project.root, "embedded_device.esp32_c6").expect("the declared build");
        assert_eq!(target.config.max_resolution, (160, 120));
        assert_eq!(target.config.default_shading_method, ShadingMethod::Gouraud);
        assert_eq!(
            target.config.ram_budget_bytes,
            Some(16_544),
            "the embedded device config's own measurement is the config's"
        );
        assert_eq!(target.accept_fallbacks, [Fallback::ShadingMethodCapped]);
        assert_eq!(target.on_unsupported, UnsupportedPolicy::Refuse);
        assert_eq!(target.config.name, "xiao_esp32c6");
    }

    /// A build the project does not declare is refused, and the message names
    /// it. A check that silently passed would be reporting on a build that does
    /// not exist.
    #[test]
    fn a_build_the_project_does_not_declare_is_refused() {
        let project = Project::new(
            "target_missing",
            &[("project_settings.yaml", &settings("esp32_c6"))],
        );
        let error = target_limits(&project.root, "embedded_device.nowhere")
            .expect_err("a build the project does not declare");
        assert!(error.contains("nowhere"), "{error}");
    }

    /// A project that still writes the old `targets:` shape is refused, with the
    /// message pointing at the key that replaced it.
    #[test]
    fn a_project_still_writing_targets_is_refused() {
        let project = Project::new(
            "target_legacy",
            &[(
                "project_settings.yaml",
                "targets:\n  embedded_device:\n    renderer: pill_software_renderer\n",
            )],
        );
        let error =
            target_limits(&project.root, "embedded_device.esp32_c6").expect_err("the old shape");
        assert!(error.contains("build_target_overrides"), "{error}");
    }
}
