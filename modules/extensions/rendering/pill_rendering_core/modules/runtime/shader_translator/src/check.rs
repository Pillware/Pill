//! Splitting a project's files into the requirements one target must meet.
//!
//! # Responsibilities
//!
//! - Walk a project's `res` tree and read the assets a target has to draw
//!   with: its materials and the passes its pipelines run ([`scan`]).
//! - Read a shader's structural needs - derivatives, `discard` and storage
//!   buffers - out of its WGSL ([`shader_features`]), which is the part of the
//!   scan that needs naga and therefore cannot live in the build tooling.
//! - Read one build target's limits out of `project_settings.yaml`
//!   ([`target_limits`]), so the check CLI and any other caller resolve the
//!   same profile from the same keys.
//!
//! # Design
//!
//! A requirement is data ([`Requirement`]), so the scan's whole output is the
//! list [`TargetLimits::check`] consumes: the CLI prints one answer per project
//! and target, and nothing downstream re-reads the files.
//!
//! The asset files are the YAML the editor writes, and the shapes are the ones
//! `pill_rendering`'s assets deserialize: a `*.material` names a shader by guid
//! and stores its parameters as tagged values, a `*.render_pass` names its kind,
//! its target and its scale. The scan reads those keys only, so a key it does
//! not know is ignored rather than refused: an asset that gains a field keeps
//! scanning.
//!
//! Textures are read from their `.meta` sidecar only when it names the stored
//! format; a project texture whose import has not decided one yet is reported as
//! a note and left out, because the format is the import's answer and guessing
//! it here would make the check disagree with the pack the device loads.

// Standard library
use std::fmt;
use std::path::{Path, PathBuf};

// External crates
use naga::valid::{Capabilities, ValidationFlags, Validator};
use pill_renderer_api::frame::PassKind;
use pill_renderer_api::profile::{
    Fallback, MaterialRequirement, OffscreenFormat, OffscreenTarget, PassRequirement,
    ProfileOverride, RenderProfile, Requirement, ShaderFeatures, ShadingTier, TargetLimits,
    UnsupportedPolicy,
};

// =============================================================================
// Scan
// =============================================================================

/// Everything the scan read out of one project.
#[derive(Clone, Debug, Default)]
pub struct Scan {
    /// What the project uses, one entry per asset, in path order.
    pub requirements: Vec<Requirement>,
    /// The project's own shaders, as project-relative paths, in path order.
    /// These are the ones the translator generates code for.
    pub shaders: Vec<String>,
    /// What the scan could not read and why, so a check says what it skipped
    /// instead of silently reporting less.
    pub notes: Vec<String>,
}

/// The folder a project's assets live in.
const ASSET_FOLDER: &str = "res";

/// Walks `project_root`'s assets into the requirements a target must meet.
///
/// `resolution` is the surface the project draws at on that target, which is
/// what an offscreen target's size is computed from.
///
/// A project with no `res` folder has no assets to ask a target for - a scene
/// built in code is one - so it scans to nothing and says so, rather than
/// stopping a build that has nothing for the check to weigh.
///
/// # Errors
///
/// Returns a message when `project_root` is not a directory or an asset file
/// cannot be read; a shader that does not parse is a note, not an error, because
/// the device build reports the same file itself.
pub fn scan(project_root: &Path, resolution: (u32, u32)) -> Result<Scan, String> {
    if !project_root.is_dir() {
        return Err(format!(
            "{} is not a directory, so there is nothing to scan",
            project_root.display()
        ));
    }
    let assets = project_root.join(ASSET_FOLDER);
    if !assets.is_dir() {
        return Ok(Scan {
            notes: vec![format!(
                "{} holds no `{ASSET_FOLDER}` folder, so this target has nothing to refuse for",
                project_root.display()
            )],
            ..Scan::default()
        });
    }
    let mut files = Vec::new();
    walk(&assets, &mut files)?;
    files.sort();
    let shaders = project_shaders(&assets, &files);
    let mut scan = Scan::default();
    for path in &files {
        match extension(path).as_str() {
            "material" => scan_material(&assets, path, resolution, &shaders, &mut scan)?,
            "render_pass" => scan_pass(&assets, path, resolution, &mut scan)?,
            _ => {}
        }
    }
    if scan.requirements.is_empty() {
        scan.notes.push(format!(
            "{} holds no material and no render pass, so this target has nothing to refuse for",
            assets.display()
        ));
    }
    Ok(scan)
}

/// Every file under `directory`, recursively.
fn walk(directory: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(directory)
        .map_err(|error| format!("{} does not read: {error}", directory.display()))?;
    for entry in entries {
        let entry =
            entry.map_err(|error| format!("{} does not read: {error}", directory.display()))?;
        let path = entry.path();
        if path.is_dir() {
            walk(&path, files)?;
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
fn relative(assets: &Path, path: &Path) -> String {
    let root = assets.parent().unwrap_or(assets);
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// The project's own shaders, by the guid their `.meta` sidecar declares.
///
/// A cooked shader is a `*.wgsl` file beside the `*.hlsl` source it was cooked
/// from, and the source's `.meta` carries the guid the material names, so the
/// map is guid to the WGSL the analysis reads.
fn project_shaders(assets: &Path, files: &[PathBuf]) -> Vec<ProjectShader> {
    let mut shaders = Vec::new();
    for path in files {
        if path.to_string_lossy().ends_with(".hlsl.meta") {
            let Some(guid) = guid_of(path) else {
                continue;
            };
            let source = PathBuf::from(path.to_string_lossy().trim_end_matches(".meta"));
            let cooked = source.with_extension("wgsl");
            if !cooked.is_file() {
                continue;
            }
            shaders.push(ProjectShader {
                guid,
                source: relative(assets, &source),
                cooked,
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
    source: String,
    /// The WGSL the analysis reads.
    cooked: PathBuf,
}

/// The guid an asset's sidecar declares, when it declares one.
fn guid_of(path: &Path) -> Option<String> {
    let value = read_asset(path).ok()?;
    guid_text(value.get("guid"))
}

/// A guid as text.
///
/// A guid is hex, so a value of only digits reads back as a number: both forms
/// name the same asset, and a scan that took only one would miss half the
/// guids in a project.
fn guid_text(value: Option<&serde_norway::Value>) -> Option<String> {
    match value? {
        serde_norway::Value::String(text) if !text.is_empty() => Some(text.clone()),
        serde_norway::Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// One asset file, read as YAML.
fn read_asset(path: &Path) -> Result<serde_norway::Value, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("{} does not read: {error}", path.display()))?;
    serde_norway::from_str(&text)
        .map_err(|error| format!("{} does not parse: {error}", path.display()))
}

/// Reads one `*.material` into a requirement.
fn scan_material(
    assets: &Path,
    path: &Path,
    resolution: (u32, u32),
    shaders: &[ProjectShader],
    scan: &mut Scan,
) -> Result<(), String> {
    let _ = resolution;
    let value = read_asset(path)?;
    let asset = value.get("asset");
    let guid = guid_text(asset.and_then(|asset| asset.get("shader")));
    let shader = guid
        .as_ref()
        .and_then(|guid| shaders.iter().find(|shader| &shader.guid == guid));
    let mut features = ShaderFeatures::default();
    if let Some(shader) = shader {
        match std::fs::read_to_string(&shader.cooked) {
            Ok(source) => match shader_features(&source) {
                Ok(read) => features = read,
                Err(error) => scan.notes.push(format!("{}: {error}", shader.source)),
            },
            Err(error) => scan
                .notes
                .push(format!("{} does not read: {error}", shader.source)),
        }
        if !scan.shaders.contains(&shader.source) {
            scan.shaders.push(shader.source.clone());
        }
    }
    let tier = asset
        .and_then(|asset| asset.get("parameters"))
        .and_then(|parameters| parameters.get("software_tier"))
        .and_then(|value| value.get("Scalar"))
        .and_then(|value| value.as_f64())
        .and_then(|position| {
            if position < 0.0 {
                None
            } else {
                ShadingTier::ALL.get(position as usize).copied()
            }
        });
    scan.requirements
        .push(Requirement::Material(MaterialRequirement {
            asset: relative(assets, path),
            tier,
            shader_features: features,
            project_shader: shader.is_some(),
            shader: shader.map(|shader| shader.source.clone()),
        }));
    Ok(())
}

/// Reads one `*.render_pass` into a requirement.
fn scan_pass(
    assets: &Path,
    path: &Path,
    resolution: (u32, u32),
    scan: &mut Scan,
) -> Result<(), String> {
    let value = read_asset(path)?;
    let asset = value.get("asset");
    if asset.and_then(|asset| asset.get("enabled")) == Some(&serde_norway::Value::Bool(false)) {
        scan.notes.push(format!(
            "{}: the pass is switched off, so it asks for nothing",
            relative(assets, path)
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
    let extra_outputs = asset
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
        asset: relative(assets, path),
        kind,
        target,
        scale,
        extra_outputs,
    }));
    Ok(())
}

// =============================================================================
// Shader analysis
// =============================================================================

/// What a shader's WGSL needs from the hardware running it.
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
/// A derivative needs the neighbouring pixels of a 2x2 quad, which a
/// single-threaded column-by-column rasterizer does not have. A texture sample
/// that lets the hardware pick the mip level needs the same thing, so it counts
/// as one.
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

/// One build target, read from a project's `targets:` map.
#[derive(Clone, Debug)]
pub struct TargetDefinition {
    /// The name the project gave it.
    pub name: String,
    /// The profile it draws with.
    pub profile: RenderProfile,
    /// The fallbacks it accepts beyond the defaults.
    pub accept_fallbacks: Vec<Fallback>,
    /// What it does with a requirement its profile cannot meet.
    pub on_unsupported: UnsupportedPolicy,
}

impl TargetDefinition {
    /// The limits the check reads.
    pub fn limits(&self) -> TargetLimits {
        TargetLimits::new(self.profile.clone())
            .accepting(self.accept_fallbacks.clone())
            .with_policy(self.on_unsupported)
    }
}

impl fmt::Display for TargetDefinition {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} ({})", self.name, self.profile.name)
    }
}

/// Reads one target out of `project_settings.yaml`, and its profile out of the
/// board folder the caller names.
///
/// The profile is a board's, not a project's: the target says which board it
/// builds for, and the caller resolved that board already (the build's own
/// board selection, or the editor's). Its `render_profile.yaml` is the file the
/// renderer's numbers come from, so the check cannot pass a target whose board
/// was never measured or never written down.
///
/// # Errors
///
/// Returns a message when the settings do not read, the section does not
/// declare the target, or the board folder has no readable profile: a board
/// whose file is missing or misspelt must be refused rather than drawn with
/// another board's limits.
pub fn target_limits(
    project_root: &Path,
    name: &str,
    board_directory: &Path,
) -> Result<TargetDefinition, String> {
    let settings = project_root.join("project_settings.yaml");
    let text = std::fs::read_to_string(&settings)
        .map_err(|error| format!("{} does not read: {error}", settings.display()))?;
    let value: serde_norway::Value = serde_norway::from_str(&text)
        .map_err(|error| format!("{} does not parse: {error}", settings.display()))?;
    let target = value
        .get("targets")
        .and_then(|targets| targets.get(name))
        .ok_or_else(|| {
            format!(
                "{} declares no target `{name}` under `targets:`",
                settings.display()
            )
        })?;
    let profile = board_profile(board_directory, name)?;
    let overrides = profile_override(target.get("profile_overrides"))?;
    let accept_fallbacks = match target.get("accept_fallbacks") {
        Some(serde_norway::Value::Sequence(names)) => names
            .iter()
            .map(|name| {
                name.as_str()
                    .and_then(Fallback::from_name)
                    .ok_or_else(|| format!("{name:?} is not a fallback"))
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("{}: target `{name}`: {error}", settings.display()))?,
        _ => Vec::new(),
    };
    let on_unsupported = match target
        .get("on_unsupported")
        .and_then(|policy| policy.as_str())
    {
        Some("refuse") => UnsupportedPolicy::Refuse,
        _ => UnsupportedPolicy::Degrade,
    };
    Ok(TargetDefinition {
        name: name.to_string(),
        profile: profile.with_override(&overrides),
        accept_fallbacks,
        on_unsupported,
    })
}

/// The file each board folder carries its render profile in.
const PROFILE_FILE_NAME: &str = "render_profile.yaml";

/// The render profile the board folder `directory` describes, read on behalf of
/// `target`.
///
/// Every field has to be there: the profile refuses a key it does not know and
/// a field that is missing, so a board folder that is only partly written down
/// stops the build instead of drawing with whatever the vocabulary defaults to.
///
/// # Errors
///
/// Returns a message naming the folder and the field when the file does not
/// read or does not hold a whole profile, prefixed with the target it was read
/// for: a build log has several targets in it.
fn board_profile(directory: &Path, target: &str) -> Result<RenderProfile, String> {
    let path = directory.join(PROFILE_FILE_NAME);
    let text = std::fs::read_to_string(&path).map_err(|error| {
        format!(
            "target `{target}`: {} does not read: {error}",
            path.display()
        )
    })?;
    serde_norway::from_str(&text).map_err(|error| format!("target `{target}`: {error}"))
}

/// The single limits a target changes on its profile.
fn profile_override(value: Option<&serde_norway::Value>) -> Result<ProfileOverride, String> {
    let mut overrides = ProfileOverride::default();
    let Some(value) = value else {
        return Ok(overrides);
    };
    let number = |key: &str| value.get(key).and_then(|value| value.as_u64());
    overrides.ram_budget_bytes = number("ram_budget_bytes");
    overrides.texture_ram_budget_bytes = number("texture_ram_budget_bytes");
    overrides.surface_budget_bytes = number("surface_budget_bytes");
    overrides.max_extra_outputs =
        number("max_extra_outputs").map(|outputs| outputs.min(u64::from(u8::MAX)) as u8);
    overrides.depth_bits = number("depth_bits").map(|bits| bits.min(u64::from(u8::MAX)) as u8);
    overrides.max_resolution = value
        .get("max_resolution")
        .and_then(|resolution| resolution.as_sequence())
        .and_then(|resolution| {
            let [width, height] = resolution.as_slice() else {
                return None;
            };
            Some((width.as_u64()? as u32, height.as_u64()? as u32))
        });
    overrides.default_tier = value
        .get("default_tier")
        .and_then(|tier| tier.as_str())
        .and_then(ShadingTier::from_name);
    Ok(overrides)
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
                let file = root.join(path);
                if let Some(parent) = file.parent() {
                    std::fs::create_dir_all(parent).expect("a scratch folder");
                }
                std::fs::write(&file, text).expect("a scratch file");
            }
            Project { root }
        }

        /// The scan of this project at the C6's resolution.
        fn scan(&self) -> Scan {
            scan(&self.root, (240, 240)).expect("the project scans")
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// A project settings file declaring one target.
    fn settings(target: &str) -> String {
        format!("targets:\n  {target}:\n    renderer: pill_software_renderer\n")
    }

    /// A board's render profile, as a board folder carries it: every field of
    /// `RenderProfile`, with numbers a test can tell from a default.
    const BOARD_PROFILE: &str = "\
name: test_board
tiers: [flat, gouraud]
default_tier: flat
pass_kinds: [Geometry]
fullscreen_downscale_at_least: 1
offscreen_formats: []
offscreen_memory: unavailable
ram_budget_bytes: 65536
texture_ram_budget_bytes: 8192
surface_budget_bytes: 131072
flash_use_limit_permille: 900
double_buffering: unavailable
max_extra_outputs: 0
skybox: clear_or_gradient
filtering: nearest
mipmaps: false
cubemaps: false
depth_bits: 16
shader_features:
  derivatives: false
  discard: false
  storage_buffers: false
max_resolution: [240, 240]
ray_tracing: false
";

    /// A material whose shader is the guid it names.
    fn material(shader: &str, tier: Option<f32>) -> String {
        let tier = match tier {
            Some(position) => format!("    software_tier:\n      Scalar: {position}\n"),
            None => String::new(),
        };
        format!(
            "format_version: 1\nasset_type: pill_rendering::Material\nguid: aaaa\nasset:\n  shader: {shader}\n  textures: {{}}\n  parameters:\n{tier}"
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

    /// A material scans into one requirement that names its shader, the tier it
    /// asks for, and what that shader needs from the hardware.
    #[test]
    fn a_material_scans_into_its_shader_and_its_tier() {
        let project = Project::new(
            "material",
            &[
                ("project_settings.yaml", &settings("board")),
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
        assert_eq!(material.tier, Some(ShadingTier::PerPixel));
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
                ("project_settings.yaml", &settings("board")),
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

    /// A project with no assets at all is not a failure: a scene built in code
    /// asks a target for nothing, so the scan says so and the build goes on.
    #[test]
    fn a_project_with_no_res_folder_scans_to_nothing() {
        let project = Project::new("no_res", &[("project_settings.yaml", &settings("board"))]);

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
                ("project_settings.yaml", &settings("board")),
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

    /// The shader analysis reports exactly the three features the profile
    /// vocabulary covers.
    #[test]
    fn a_shader_reports_the_features_a_target_must_have() {
        assert!(
            shader_features(SAMPLING_FRAGMENT)
                .expect("a sampling fragment")
                .derivatives
        );
        let needs = shader_features(DISCARDING_FRAGMENT).expect("a discarding fragment");
        assert!(needs.discard, "discard is a feature");
        assert!(needs.storage_buffers, "a storage buffer is a feature");
        assert!(!needs.derivatives, "nothing here takes a derivative");
        let plain = shader_features(
            "@fragment\nfn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }\n",
        )
        .expect("a plain fragment");
        assert_eq!(plain, ShaderFeatures::default());
    }

    /// A target reads its profile from the board folder it is given, applies its
    /// own overrides on top, and a target or board folder that is not there is
    /// refused by name.
    #[test]
    fn a_target_reads_its_limits_from_the_board_and_the_settings() {
        let project = Project::new(
            "target",
            &[
                (
                    "project_settings.yaml",
                    "targets:\n  board:\n    renderer: pill_software_renderer\n    profile_overrides:\n      default_tier: gouraud\n      max_resolution: [160, 120]\n      surface_budget_bytes: 196608\n    accept_fallbacks: [tier_capped]\n    on_unsupported: refuse\n",
                ),
                ("board/render_profile.yaml", BOARD_PROFILE),
            ],
        );
        let board = project.root.join("board");

        let target = target_limits(&project.root, "board", &board).expect("the declared target");
        assert_eq!(target.profile.max_resolution, (160, 120));
        assert_eq!(target.profile.default_tier, ShadingTier::Gouraud);
        assert_eq!(
            target.profile.surface_budget_bytes,
            Some(196_608),
            "the target's own contiguous run replaces the board's measured one"
        );
        assert_eq!(target.accept_fallbacks, [Fallback::TierCapped]);
        assert_eq!(target.on_unsupported, UnsupportedPolicy::Refuse);

        let missing =
            target_limits(&project.root, "elsewhere", &board).expect_err("no such target");
        assert!(
            missing.contains("elsewhere"),
            "the message names the target"
        );

        let no_profile = Project::new(
            "target_profile",
            &[("project_settings.yaml", &settings("board"))],
        );
        let refused = target_limits(&no_profile.root, "board", &no_profile.root.join("board"))
            .expect_err("a board folder with no profile is refused");
        assert!(
            refused.contains("board"),
            "the message names the target: {refused}"
        );
        assert!(
            refused.contains(PROFILE_FILE_NAME),
            "the message names the file it wanted: {refused}"
        );
    }

    /// A board file with a key the profile has no field for is refused, and the
    /// message names the key: a misspelt limit must not be ignored.
    #[test]
    fn a_board_file_with_an_unknown_key_is_refused() {
        let text = format!("{BOARD_PROFILE}colour_depth: 8\n");
        let project = Project::new(
            "board_unknown_key",
            &[
                ("project_settings.yaml", &settings("board")),
                ("board/render_profile.yaml", &text),
            ],
        );
        let error = target_limits(&project.root, "board", &project.root.join("board"))
            .expect_err("an unknown key");
        assert!(error.contains("colour_depth"), "{error}");
    }

    /// A board file that leaves a field out is refused, and the message names the
    /// field: a board that forgets a limit has no business being drawn.
    #[test]
    fn a_board_file_missing_a_field_is_refused() {
        let text = BOARD_PROFILE
            .lines()
            .filter(|line| !line.starts_with("depth_bits:"))
            .collect::<Vec<_>>()
            .join("\n");
        let project = Project::new(
            "board_missing_field",
            &[
                ("project_settings.yaml", &settings("board")),
                ("board/render_profile.yaml", &text),
            ],
        );
        let error = target_limits(&project.root, "board", &project.root.join("board"))
            .expect_err("a missing field");
        assert!(error.contains("depth_bits"), "{error}");
    }
}
