//! The software renderer config the processor renderer draws under, and the checker
//! that decides what one target may run.
//!
//! # Responsibilities
//!
//! - Define [`ShadingMethod`] and [`SoftwareRendererConfig`]: the shading methods the
//!   processor renderer can draw with, and what one target allows.
//! - Define the fixed fallback table ([`Fallback`]), the target's policy for
//!   what it cannot do ([`UnsupportedPolicy`]), and the findings a capability
//!   check reports ([`CapabilityFinding`], [`CapabilityReport`]).
//! - Turn what a project uses into the plan one target follows
//!   ([`TargetLimits::check`], [`ResolvedPlan`]).
//!
//! # Design
//!
//! The config belongs to the renderer that draws under it, not to the contract
//! every renderer implements. That contract carries the frame and the frame's
//! vocabulary. This crate carries what the processor renderer may draw with. A
//! renderer reads its config inside its own image, and the frontend never names
//! one.
//!
//! A config is only data: no device is asked, no adapter is queried. The
//! numbers are not in this crate. Each embedded device config folder holds the
//! whole config of its embedded device, taken from that embedded device
//! config's settings. The build and the host read it from there, and a bundle
//! hands the resolved config to the renderer it links. So no embedded device
//! config's limits are written twice, and no crate has to look a config up by
//! name.
//!
//! A renderer loaded as a module builds these values inside its own image, and
//! a reload unmaps that image. So every field is owned - a `String`, a `Vec`, a
//! number - and never a `&'static str`.

// Standard library
use core::fmt;

// =============================================================================
// ShadingMethod
// =============================================================================

/// How often the processor renderer evaluates a material's fragment shader.
///
/// The variants are declared from the cheapest to the most expensive, so their
/// order is the cost order. That lets the check cap a request to a software renderer config with
/// a comparison instead of a table.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ShadingMethod {
    /// Once per triangle, from the triangle's first corner.
    Flat,
    /// Once per vertex, then interpolated across the triangle.
    Gouraud,
    /// Once per pixel.
    PerPixel,
}

impl ShadingMethod {
    /// Every shading method, cheapest first.
    pub const ALL: [ShadingMethod; 3] = [
        ShadingMethod::Flat,
        ShadingMethod::Gouraud,
        ShadingMethod::PerPixel,
    ];

    /// The name this shading method answers to in a report and in a software renderer config override's
    /// `default_shading_method`.
    pub fn name(self) -> &'static str {
        match self {
            ShadingMethod::Flat => "flat",
            ShadingMethod::Gouraud => "gouraud",
            ShadingMethod::PerPixel => "per_pixel",
        }
    }

    /// The shading method this name asks for, or `None` for a name no shading method has.
    pub fn from_name(name: &str) -> Option<ShadingMethod> {
        ShadingMethod::ALL
            .into_iter()
            .find(|shading_method| shading_method.name() == name)
    }
}

impl fmt::Display for ShadingMethod {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

// =============================================================================
// Fallback
// =============================================================================

/// The fixed substitutes a target may take instead of refusing a requirement.
///
/// Every degradation a check reports is one of these, so "degraded" means the
/// same thing in the editor, in the build and on the embedded device. Some are allowed by
/// default and some only where a target opts in through its
/// `accept_fallbacks`, because they change the picture more than the rest.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Fallback {
    /// A shading method the software renderer config does not allow becomes the closest one it does.
    ShadingMethodCapped,
    /// A skybox the software renderer config cannot draw per pixel becomes a clear colour.
    SkyboxToClearColour,
    /// Bilinear filtering becomes nearest.
    BilinearToNearest,
    /// A texture's mipmaps are dropped and its base level is used.
    MipmapsDropped,
    /// An HDR offscreen target becomes an RGBA8 one.
    HdrToLdr,
    /// A fullscreen pass the software renderer config cannot run is skipped.
    SkipFullscreenPass,
    /// A material whose shader needs a feature the software renderer config lacks draws with
    /// the default shader.
    DefaultShader,
    /// A project's own shader draws with the default shader until project
    /// shaders are supported on the software renderer.
    ProjectShaderToDefault,
}

impl Fallback {
    /// Every fallback, in declaration order.
    pub const ALL: [Fallback; 8] = [
        Fallback::ShadingMethodCapped,
        Fallback::SkyboxToClearColour,
        Fallback::BilinearToNearest,
        Fallback::MipmapsDropped,
        Fallback::HdrToLdr,
        Fallback::SkipFullscreenPass,
        Fallback::DefaultShader,
        Fallback::ProjectShaderToDefault,
    ];

    /// The name this fallback answers to in a target's `accept_fallbacks` and
    /// in a report.
    pub fn name(self) -> &'static str {
        match self {
            Fallback::ShadingMethodCapped => "shading_method_capped",
            Fallback::SkyboxToClearColour => "skybox_to_clear_colour",
            Fallback::BilinearToNearest => "bilinear_to_nearest",
            Fallback::MipmapsDropped => "mipmaps_dropped",
            Fallback::HdrToLdr => "hdr_to_ldr",
            Fallback::SkipFullscreenPass => "skip_fullscreen_pass",
            Fallback::DefaultShader => "default_shader",
            Fallback::ProjectShaderToDefault => "project_shader_to_default",
        }
    }

    /// Whether a target may take this fallback without opting in.
    ///
    /// A fallback that needs an opt-in is refused unless the target names it.
    /// Those fallbacks change how the frame looks, not just how closely it is
    /// filtered.
    pub fn allowed_by_default(self) -> bool {
        match self {
            Fallback::ShadingMethodCapped
            | Fallback::SkyboxToClearColour
            | Fallback::BilinearToNearest
            | Fallback::MipmapsDropped
            | Fallback::ProjectShaderToDefault => true,
            Fallback::HdrToLdr | Fallback::SkipFullscreenPass | Fallback::DefaultShader => false,
        }
    }

    /// The fallback this name means, or `None` for a name no fallback has.
    pub fn from_name(name: &str) -> Option<Fallback> {
        Fallback::ALL
            .into_iter()
            .find(|fallback| fallback.name() == name)
    }

    /// Reads a target's `accept_fallbacks`, in the order it lists them.
    ///
    /// # Errors
    ///
    /// Returns a message naming the first unknown entry and listing the names
    /// that exist, so a typo in a project's settings says what to write.
    pub fn parse_names(accept_fallback_names: &[String]) -> Result<Vec<Fallback>, String> {
        accept_fallback_names
            .iter()
            .map(|name| {
                Fallback::from_name(name).ok_or_else(|| {
                    let known_names: Vec<&str> =
                        Fallback::ALL.iter().map(|item| item.name()).collect();
                    format!(
                        "unknown fallback '{name}'; known names are {}",
                        known_names.join(", ")
                    )
                })
            })
            .collect()
    }
}

impl fmt::Display for Fallback {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

// =============================================================================
// Target policy and software renderer config parts
// =============================================================================

/// What a target does with a requirement its software renderer config cannot meet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnsupportedPolicy {
    /// Take every allowed fallback and record each one as a degraded finding.
    /// An embedded device still being tuned wants that.
    #[default]
    Degrade,
    /// Refuse everything, for a target that must match the editor exactly.
    Refuse,
}

impl UnsupportedPolicy {
    /// The name a target's `on_unsupported` setting is written with.
    pub fn name(self) -> &'static str {
        match self {
            UnsupportedPolicy::Degrade => "degrade",
            UnsupportedPolicy::Refuse => "refuse",
        }
    }
}

/// How a software renderer config samples a texture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Filtering {
    /// The one texel the sample point falls inside.
    #[default]
    Nearest,
    /// A blend of the four texels around the sample.
    Bilinear,
}

/// An offscreen colour format a software renderer config can render into.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum OffscreenFormat {
    /// Eight bits per channel.
    Rgba8,
    /// Sixteen bits per channel, as half floats.
    Rgba16f,
}

/// Where a software renderer config keeps the bytes of an offscreen target.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OffscreenMemory {
    /// The software renderer config allows no offscreen target at all.
    #[default]
    Unavailable,
    /// The same internal RAM the framebuffer uses.
    Internal,
    /// External PSRAM, which the framebuffer itself does not use.
    Psram,
}

/// What a software renderer config can do about double buffering the display.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DoubleBuffering {
    /// One framebuffer: the draw and the display's transfer take turns.
    #[default]
    Unavailable,
    /// A second framebuffer in PSRAM. It is used when the DMA controller that
    /// streams it to the display is fast enough for the display's refresh rate.
    PsramFramebuffer,
    /// Horizontal strips of a second buffer in internal RAM, sent to the display
    /// while the next strip is drawn.
    InternalStrips,
}

/// How well a software renderer config can draw a sky.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkyboxSupport {
    /// A clear colour, or a gradient of the sky's own colours.
    #[default]
    ClearOrGradient,
    /// The skybox pass, per pixel.
    PerPixel,
}

/// The shader features a software renderer config's hardware can run.
///
/// A shader that uses a feature its target lacks is what
/// [`Fallback::DefaultShader`] exists for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShaderFeatures {
    /// `dpdx` and `dpdy` (how fast a value changes from one pixel to the next).
    /// They need a 2x2 block of pixels shaded together, which the
    /// single-threaded scanline rasterizer does not have.
    pub derivatives: bool,
    /// `discard` (throwing a pixel away inside the shader), which the flat shading method
    /// cannot run: its loop drops pixels only when they fail the depth test.
    pub discard: bool,
    /// Read-only storage buffers a shader binds besides its uniforms.
    pub storage_buffers: bool,
}

// =============================================================================
// SoftwareRendererConfigOverride
// =============================================================================

/// The individual limits a target may change on top of its software renderer config.
///
/// An embedded device with more RAM than the software renderer config assumes, or a display of another size,
/// says so here instead of needing a software renderer config of its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SoftwareRendererConfigOverride {
    /// The shading method a material without its own request draws at.
    pub default_shading_method: Option<ShadingMethod>,
    /// Free heap for everything the renderer keeps, in bytes.
    pub ram_budget_bytes: Option<u64>,
    /// The part of the RAM budget textures may use, in bytes.
    pub texture_ram_budget_bytes: Option<u64>,
    /// The largest run of free memory the renderer's own surface must fit in,
    /// in bytes.
    pub surface_budget_bytes: Option<u64>,
    /// How many colour outputs a pass may write beside its target.
    pub max_extra_outputs: Option<u8>,
    /// How many bits the depth buffer has.
    pub depth_bits: Option<u8>,
    /// The largest surface the target draws, in pixels.
    pub max_resolution: Option<(u32, u32)>,
    /// How the display is fed: a second frame, staging bands, or neither.
    pub double_buffering: Option<DoubleBuffering>,
}

impl SoftwareRendererConfigOverride {
    /// Builds the override these name-and-value pairs describe.
    ///
    /// Each pair holds one of this type's limits and its value as text. The
    /// name is the one the renderer's settings use for that limit. The value is
    /// a shading method's name, a byte count, `WxH` for a resolution, or a
    /// double-buffering mode's name.
    ///
    /// # Errors
    ///
    /// Returns a message naming the limit when a name is not one of this
    /// type's, or when a value does not parse as the type it belongs to. An
    /// unknown limit is refused rather than skipped: skipping it would leave
    /// the device drawing by numbers nobody chose.
    pub fn from_pairs(pairs: &[(&str, &str)]) -> Result<Self, String> {
        let mut overrides = Self::default();
        for (name, value) in pairs {
            let unparsable_value_error = || format!("`{value}` is not a value `{name}` can take");
            match *name {
                "default_shading_method" => {
                    overrides.default_shading_method = Some(
                        ShadingMethod::from_name(value)
                            .ok_or_else(|| format!("`{value}` is not a shading method"))?,
                    );
                }
                "ram_budget_bytes" => {
                    overrides.ram_budget_bytes =
                        Some(value.parse().map_err(|_| unparsable_value_error())?);
                }
                "texture_ram_budget_bytes" => {
                    overrides.texture_ram_budget_bytes =
                        Some(value.parse().map_err(|_| unparsable_value_error())?);
                }
                "surface_budget_bytes" => {
                    overrides.surface_budget_bytes =
                        Some(value.parse().map_err(|_| unparsable_value_error())?);
                }
                "max_extra_outputs" => {
                    overrides.max_extra_outputs =
                        Some(value.parse().map_err(|_| unparsable_value_error())?);
                }
                "depth_bits" => {
                    overrides.depth_bits =
                        Some(value.parse().map_err(|_| unparsable_value_error())?);
                }
                "max_resolution" => {
                    let (width, height) = value
                        .split_once('x')
                        .ok_or_else(|| format!("`{value}` is not a resolution like `240x280`"))?;
                    let resolution = (
                        width.parse().map_err(|_| unparsable_value_error())?,
                        height.parse().map_err(|_| unparsable_value_error())?,
                    );
                    overrides.max_resolution = Some(resolution);
                }
                "double_buffering" => {
                    let buffering = match *value {
                        "psram_framebuffer" => DoubleBuffering::PsramFramebuffer,
                        "internal_strips" => DoubleBuffering::InternalStrips,
                        "unavailable" => DoubleBuffering::Unavailable,
                        other => {
                            return Err(format!("`{other}` is not a way to feed a display"));
                        }
                    };
                    overrides.double_buffering = Some(buffering);
                }
                unknown => {
                    return Err(format!(
                        "`{unknown}` is not a software renderer config limit a target may override"
                    ));
                }
            }
        }
        Ok(overrides)
    }
}

// =============================================================================
// SoftwareRendererConfig
// =============================================================================

/// What one target can draw.
///
/// A device build's config is its embedded device config's renderer settings
/// with the target's [`SoftwareRendererConfigOverride`] applied. A target with
/// no embedded device config keeps the renderer's own defaults. The renderer
/// reads these values, reports them as its capabilities and follows them. It
/// makes no capability decision of its own.
///
/// The serde form is the resolved config the settings tool writes. Every field
/// is required and no other key is allowed, so a config that is missing a
/// field, or that names an unknown one, fails to read.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoftwareRendererConfig {
    /// The config's name, as a project's settings spell it.
    pub name: String,
    /// The shading methods the target can draw, cheapest first.
    pub shading_methods: Vec<ShadingMethod>,
    /// The shading method a material without its own request draws at.
    pub default_shading_method: ShadingMethod,
    /// The kinds of pass the target can run.
    pub pass_kinds: Vec<pill_renderer_api::frame::PassKind>,
    /// How far a fullscreen pass may be downscaled, written as the divisor of
    /// its scale: `1` allows every scale, `2` makes the scale half or less.
    /// Ignored when `pass_kinds` has no
    /// [`pill_renderer_api::frame::PassKind::Fullscreen`].
    pub fullscreen_downscale_at_least: u8,
    /// The offscreen colour formats the target can render into, ascending by
    /// precision; empty when it can afford no offscreen target.
    pub offscreen_formats: Vec<OffscreenFormat>,
    /// Where an offscreen target's bytes live.
    pub offscreen_memory: OffscreenMemory,
    /// Free heap for everything the renderer keeps, in bytes, once an embedded device has
    /// been measured.
    pub ram_budget_bytes: Option<u64>,
    /// The part of the RAM budget textures may use, in bytes, once an embedded device has
    /// been measured.
    pub texture_ram_budget_bytes: Option<u64>,
    /// The largest single run of free memory the renderer's own surface must
    /// fit in, in bytes, once an embedded device has been measured.
    ///
    /// The surface is two `u16` buffers of [`Self::max_resolution`], one for
    /// colour and one for depth. The renderer asks for both at start-up, so
    /// both must fit in one unbroken run of memory. That run is measured from a
    /// memory capture taken when the display is ready, before the renderer asks
    /// for anything. A project that allocates memory before the renderer starts
    /// declares its own number through
    /// [`SoftwareRendererConfigOverride::surface_budget_bytes`].
    pub surface_budget_bytes: Option<u64>,
    /// The share of the flash an image may take, in permille of the app
    /// partition: 900 for the 90% gate.
    pub flash_use_limit_permille: u16,
    /// Whether the display can be fed from a second buffer.
    pub double_buffering: DoubleBuffering,
    /// How many colour outputs a pass may write beside its target.
    pub max_extra_outputs: u8,
    /// How well the sky is drawn.
    pub skybox: SkyboxSupport,
    /// How textures are sampled.
    pub filtering: Filtering,
    /// Whether mipmaps are kept and sampled.
    pub mipmaps: bool,
    /// Whether a cubemap may be sampled.
    pub cubemaps: bool,
    /// How many bits the depth buffer has.
    pub depth_bits: u8,
    /// The shader features the hardware runs.
    pub shader_features: ShaderFeatures,
    /// The largest surface the target draws, in pixels.
    pub max_resolution: (u32, u32),
    /// Whether the target traces rays.
    pub ray_tracing: bool,
}

impl SoftwareRendererConfig {
    /// Returns the shading method this config allows that is nearest to
    /// `requested`.
    ///
    /// A request the config meets is answered unchanged. A request above its
    /// limit becomes the limit, which is [`Fallback::ShadingMethodCapped`]. A
    /// request below every allowed shading method becomes the cheapest allowed
    /// one, so a config that only draws per pixel still draws.
    pub fn method_within_limit(&self, requested: ShadingMethod) -> ShadingMethod {
        let mut chosen = self
            .shading_methods
            .iter()
            .copied()
            .min()
            .unwrap_or(requested);
        for shading_method in self
            .shading_methods
            .iter()
            .copied()
            .filter(|shading_method| *shading_method <= requested)
        {
            if shading_method > chosen {
                chosen = shading_method;
            }
        }
        chosen
    }

    /// Returns this config with the override's limits applied.
    ///
    /// Only the limits the override names change. The copy keeps the config's
    /// own name, because two targets on one embedded device config are the same
    /// config with different numbers.
    pub fn with_override(
        &self,
        overrides: &SoftwareRendererConfigOverride,
    ) -> SoftwareRendererConfig {
        let mut software_renderer_config = self.clone();
        if let Some(shading_method) = overrides.default_shading_method {
            software_renderer_config.default_shading_method = shading_method;
        }
        if let Some(budget) = overrides.ram_budget_bytes {
            software_renderer_config.ram_budget_bytes = Some(budget);
        }
        if let Some(budget) = overrides.texture_ram_budget_bytes {
            software_renderer_config.texture_ram_budget_bytes = Some(budget);
        }
        if let Some(budget) = overrides.surface_budget_bytes {
            software_renderer_config.surface_budget_bytes = Some(budget);
        }
        if let Some(outputs) = overrides.max_extra_outputs {
            software_renderer_config.max_extra_outputs = outputs;
        }
        if let Some(bits) = overrides.depth_bits {
            software_renderer_config.depth_bits = bits;
        }
        if let Some(size) = overrides.max_resolution {
            software_renderer_config.max_resolution = size;
        }
        if let Some(buffering) = overrides.double_buffering {
            software_renderer_config.double_buffering = buffering;
        }
        software_renderer_config
    }
}

// =============================================================================
// Findings and the report
// =============================================================================

/// What a capability check decided about one requirement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityOutcome {
    /// The target runs the requirement as written.
    Supported,
    /// The target takes this fallback instead.
    Degraded(Fallback),
    /// The target cannot run the requirement and has no fallback for it.
    Refused,
}

impl CapabilityOutcome {
    /// The word the report prints for this outcome.
    pub fn label(self) -> &'static str {
        match self {
            CapabilityOutcome::Supported => "ok",
            CapabilityOutcome::Degraded(_) => "degraded",
            CapabilityOutcome::Refused => "refused",
        }
    }
}

/// One requirement's answer, naming the asset it came from.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CapabilityFinding {
    /// The asset, as a project-relative path, for example
    /// `materials/rock.material`.
    pub asset: String,
    /// What the asset asks for and what the target answered, in a sentence
    /// that reads on its own in the report.
    pub detail: String,
    /// The answer itself.
    pub outcome: CapabilityOutcome,
}

/// One target's findings, in the order the check reached each requirement.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CapabilityReport {
    /// The target's name, as the project's settings spell it.
    pub target: String,
    /// The software renderer config that target resolved to.
    pub software_renderer_config: String,
    /// One finding per requirement, and one for the surface.
    pub findings: Vec<CapabilityFinding>,
}

impl CapabilityReport {
    /// An empty report for one target and its software renderer config.
    pub fn for_target(target: &str, software_renderer_config: &SoftwareRendererConfig) -> Self {
        Self {
            target: target.to_string(),
            software_renderer_config: software_renderer_config.name.clone(),
            findings: Vec::new(),
        }
    }

    /// Records one finding.
    pub fn push(&mut self, asset: &str, outcome: CapabilityOutcome, detail: String) {
        self.findings.push(CapabilityFinding {
            asset: asset.to_string(),
            detail,
            outcome,
        });
    }

    /// How many requirements the target refused.
    pub fn refused_count(&self) -> usize {
        self.findings
            .iter()
            .filter(|finding| finding.outcome == CapabilityOutcome::Refused)
            .count()
    }

    /// Whether the target refused anything, which stops a shipping build.
    pub fn is_refused(&self) -> bool {
        self.refused_count() > 0
    }
}

impl fmt::Display for CapabilityReport {
    /// Prints the report the way the editor and the build read it. The first
    /// line names the target and its software renderer config, each finding gets one aligned
    /// line, and a target that refused something ends with the count and a
    /// note that the build stopped.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            formatter,
            "target {} (config {})",
            self.target, self.software_renderer_config
        )?;
        let asset_width = self
            .findings
            .iter()
            .map(|finding| finding.asset.len())
            .max()
            .unwrap_or(0);
        for finding in &self.findings {
            writeln!(
                formatter,
                "  {:<9} {:<width$}{}",
                finding.outcome.label(),
                finding.asset,
                finding.detail,
                width = asset_width + 2
            )?;
        }
        let refused_count = self.refused_count();
        if refused_count > 0 {
            write!(formatter, "{refused_count} refused: build stopped")?;
        }
        Ok(())
    }
}

// =============================================================================
// Requirements
// =============================================================================

/// A colour target a pass renders into off screen.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OffscreenTarget {
    /// The target's name in its pass, for the report.
    pub name: String,
    /// The format it asks for.
    pub format: OffscreenFormat,
    /// Its width in pixels at the target's resolution.
    pub width: u32,
    /// Its height in pixels at the target's resolution.
    pub height: u32,
}

impl OffscreenTarget {
    /// How many bytes the target holds.
    pub fn bytes(&self) -> u64 {
        let bytes_per_pixel = match self.format {
            OffscreenFormat::Rgba8 => 4,
            OffscreenFormat::Rgba16f => 8,
        };
        u64::from(self.width) * u64::from(self.height) * bytes_per_pixel
    }
}

/// A pass a project's pipelines run.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PassRequirement {
    /// The pass, as a project-relative path.
    pub asset: String,
    /// What it draws.
    pub kind: pill_renderer_api::frame::PassKind,
    /// The colour target it renders into, if it renders off screen.
    pub target: Option<OffscreenTarget>,
    /// The scale it renders at, relative to the target surface; 1 is full
    /// resolution.
    pub scale: f32,
    /// How many colour outputs it writes beside its target.
    pub extra_outputs: u8,
}

/// A material the project draws with.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MaterialRequirement {
    /// The material, as a project-relative path.
    pub asset: String,
    /// The shading method it asks for, or `None` for the software renderer config's default.
    pub shading_method: Option<ShadingMethod>,
    /// The shader features its shader needs.
    pub shader_features: ShaderFeatures,
    /// Whether its shader is the project's own, which the software renderer
    /// does not run yet.
    pub project_shader: bool,
    /// The shader to generate code for, when the material keeps one.
    pub shader: Option<String>,
}

/// A texture's stored format, as the import decided it from the source's alpha
/// channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoredTextureFormat {
    /// Opaque: sixteen bits, five or six per channel.
    Rgb565,
    /// Cut-out alpha.
    Rgba5551,
    /// Smooth alpha.
    Rgba4444,
    /// Eight bits per channel, for a texture an embedded device's packed formats cannot
    /// hold.
    Rgba8,
}

/// A texture the project binds.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TextureRequirement {
    /// The texture, as a project-relative path.
    pub asset: String,
    /// The format the import stored it in.
    pub format: StoredTextureFormat,
    /// How many bytes it takes stored.
    pub bytes: u64,
    /// Whether it has mipmaps.
    pub mipmaps: bool,
    /// Whether it is sampled as a cubemap.
    pub cubemap: bool,
    /// How the material asks for it to be sampled.
    pub filtering: Filtering,
}

/// A scene the project loads.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SceneRequirement {
    /// The scene, as a project-relative path.
    pub asset: String,
    /// How many directional lights it declares.
    pub directional_lights: usize,
    /// Whether it asks for a skybox.
    pub skybox: bool,
    /// Whether it asks for ray-traced shadows.
    pub traced_shadows: bool,
    /// Whether it asks for ray-traced reflections.
    pub traced_reflections: bool,
}

/// One thing a project uses that the check can answer for.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Requirement {
    /// A pass one of its pipelines runs.
    Pass(PassRequirement),
    /// A material it draws with.
    Material(MaterialRequirement),
    /// A texture it binds.
    Texture(TextureRequirement),
    /// A scene it loads.
    Scene(SceneRequirement),
}

impl Requirement {
    /// The asset this requirement came from, for the report.
    pub fn asset(&self) -> &str {
        match self {
            Requirement::Pass(pass) => &pass.asset,
            Requirement::Material(material) => &material.asset,
            Requirement::Texture(texture) => &texture.asset,
            Requirement::Scene(scene) => &scene.asset,
        }
    }
}

// =============================================================================
// The resolved plan
// =============================================================================

/// What a pass does once the check has run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PassOutcome {
    /// It runs as written.
    Runs,
    /// It is skipped.
    Skipped,
    /// It is replaced by a clear colour, which is all that is left of a sky the
    /// software renderer config cannot draw.
    SkyboxToClearColour,
}

/// The shading method one material draws at.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PlannedMaterial {
    /// The material, as a project-relative path.
    pub asset: String,
    /// The shading method it draws at on this target.
    pub shading_method: ShadingMethod,
}

/// What one pass does.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PlannedPass {
    /// The pass, as a project-relative path.
    pub asset: String,
    /// What it does.
    pub outcome: PassOutcome,
}

/// How one texture is stored and sampled.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PlannedTexture {
    /// The texture, as a project-relative path.
    pub asset: String,
    /// The format it is stored in.
    pub format: StoredTextureFormat,
    /// Whether its mipmaps are kept.
    pub mipmaps: bool,
    /// How it is sampled.
    pub filtering: Filtering,
}

/// What the target draws, decided once and followed by everything downstream.
///
/// It records the shading method of each material, what each pass does, how each texture
/// is stored, and which shaders to generate code for.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ResolvedPlan {
    /// The target's name.
    pub target: String,
    /// The software renderer config it resolved to, with the target's own limits already
    /// applied.
    ///
    /// The software renderer config is stored here as a value, not as a name. A renderer that
    /// follows the plan therefore draws with the numbers the check agreed to,
    /// and a target that overrode a limit keeps that limit.
    pub software_renderer_config: SoftwareRendererConfig,
    /// One entry per material.
    pub materials: Vec<PlannedMaterial>,
    /// One entry per pass.
    pub passes: Vec<PlannedPass>,
    /// One entry per texture.
    pub textures: Vec<PlannedTexture>,
    /// The shaders to generate code for.
    pub shaders: Vec<String>,
}

// =============================================================================
// The check
// =============================================================================

/// One target's answer to what a project uses: the software renderer config, the fallbacks it
/// accepts beyond the defaults, and what it does with the rest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetLimits {
    /// What the target can do.
    pub software_renderer_config: SoftwareRendererConfig,
    /// The fallbacks it accepts although they change the picture.
    pub accept_fallbacks: Vec<Fallback>,
    /// What it does with a requirement it cannot meet.
    pub on_unsupported: UnsupportedPolicy,
}

/// What one target's check produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckResult {
    /// One finding per requirement, in the order they were given.
    pub report: CapabilityReport,
    /// What the target draws, which everything downstream follows.
    pub plan: ResolvedPlan,
}

/// How many bytes the renderer's own surface takes at a pixel size.
///
/// Two `u16` per pixel: the packed RGB565 colour buffer and the depth buffer
/// that goes with it. Both are taken at start-up, which is why they are weighed
/// together against one contiguous run rather than as separate limits.
fn surface_bytes(width: u32, height: u32) -> u64 {
    let pixel_count = u64::from(width) * u64::from(height);
    // Two buffers of one u16 per pixel.
    pixel_count * 4
}

impl TargetLimits {
    /// A target that takes every fallback allowed by default and records each
    /// one as a degraded finding.
    pub fn new(software_renderer_config: SoftwareRendererConfig) -> Self {
        Self {
            software_renderer_config,
            accept_fallbacks: Vec::new(),
            on_unsupported: UnsupportedPolicy::Degrade,
        }
    }

    /// This target with the fallbacks a project's settings let it take.
    pub fn accepting(mut self, fallbacks: Vec<Fallback>) -> Self {
        self.accept_fallbacks = fallbacks;
        self
    }

    /// This target with the policy a project's settings give it.
    pub fn with_policy(mut self, policy: UnsupportedPolicy) -> Self {
        self.on_unsupported = policy;
        self
    }

    /// Whether this target accepts a fallback, by the default table or by an
    /// opt-in.
    fn accepts(&self, fallback: Fallback) -> bool {
        fallback.allowed_by_default() || self.accept_fallbacks.contains(&fallback)
    }

    /// What this target answers when it cannot meet a requirement.
    ///
    /// A target that refuses everything, or that has not opted in to a fallback
    /// that changes the picture, refuses.
    fn outcome_for(&self, fallback: Fallback) -> CapabilityOutcome {
        if self.on_unsupported == UnsupportedPolicy::Refuse || !self.accepts(fallback) {
            CapabilityOutcome::Refused
        } else {
            CapabilityOutcome::Degraded(fallback)
        }
    }

    /// Compares what a project uses with what this target allows.
    ///
    /// Answers every requirement, in the order they were given. It builds the
    /// plan during the same pass over them, so the report and the plan can
    /// never disagree.
    pub fn check(&self, target: &str, requirements: &[Requirement]) -> CheckResult {
        let mut report = CapabilityReport::for_target(target, &self.software_renderer_config);
        let mut plan = ResolvedPlan {
            target: target.to_string(),
            software_renderer_config: self.software_renderer_config.clone(),
            materials: Vec::new(),
            passes: Vec::new(),
            textures: Vec::new(),
            shaders: Vec::new(),
        };
        // Step 1: answer every requirement, filling the plan as we go.
        for requirement in requirements {
            match requirement {
                Requirement::Pass(pass) => self.check_pass(pass, &mut report, &mut plan),
                Requirement::Material(material) => {
                    self.check_material(material, &mut report, &mut plan)
                }
                Requirement::Texture(texture) => {
                    self.check_texture(texture, &mut report, &mut plan)
                }
                Requirement::Scene(scene) => self.check_scene(scene, &mut report),
            }
        }
        // Step 2: check the surface the whole frame draws at.
        self.check_surface(&mut report);
        CheckResult { report, plan }
    }

    /// Checks the surface the target draws: its two frame-sized buffers against
    /// the software renderer config's surface budget.
    ///
    /// The renderer needs one packed RGB565 `u16` and one depth `u16` per
    /// pixel, and it allocates both at start-up. Both must therefore fit in one
    /// unbroken run of free memory. The budget is the largest such run an
    /// embedded device measured before the renderer asked for anything. A software renderer config nobody has
    /// measured carries none: the bytes are reported and nothing is refused.
    ///
    /// The rule errs on the safe side. Two separate allocations can sometimes
    /// fit in a fragmented heap that no single run could hold, so this can
    /// refuse a project that would have run. It never passes one that cannot.
    fn check_surface(&self, report: &mut CapabilityReport) {
        let (width, height) = self.software_renderer_config.max_resolution;
        let bytes = surface_bytes(width, height);
        let detail =
            format!("{width}x{height} needs {bytes} bytes for its framebuffer and depth buffer");
        let Some(budget) = self.software_renderer_config.surface_budget_bytes else {
            report.push(
                "surface",
                CapabilityOutcome::Supported,
                format!("{detail}; the software renderer config has no contiguous run measured"),
            );
            return;
        };
        if bytes > budget {
            report.push(
                "surface",
                CapabilityOutcome::Refused,
                format!("{detail}; the software renderer config's largest run is {budget}"),
            );
            return;
        }
        report.push(
            "surface",
            CapabilityOutcome::Supported,
            format!("{detail}; the software renderer config's largest run is {budget}"),
        );
    }

    /// One pass: its kind, its offscreen target and how much of it the software renderer config
    /// can hold.
    fn check_pass(
        &self,
        pass: &PassRequirement,
        report: &mut CapabilityReport,
        plan: &mut ResolvedPlan,
    ) {
        let kind_allowed = self
            .software_renderer_config
            .pass_kinds
            .contains(&pass.kind);
        if pass.kind == pill_renderer_api::frame::PassKind::Skybox
            && (self.software_renderer_config.skybox != SkyboxSupport::PerPixel || !kind_allowed)
        {
            let outcome = self.outcome_for(Fallback::SkyboxToClearColour);
            let fallback_taken =
                outcome == CapabilityOutcome::Degraded(Fallback::SkyboxToClearColour);
            plan.passes.push(PlannedPass {
                asset: pass.asset.clone(),
                outcome: if fallback_taken {
                    PassOutcome::SkyboxToClearColour
                } else {
                    PassOutcome::Skipped
                },
            });
            report.push(
                &pass.asset,
                outcome,
                "skybox pass -> clear colour (software renderer config draws no sky per pixel)"
                    .to_string(),
            );
            return;
        }
        if pass.kind == pill_renderer_api::frame::PassKind::Fullscreen {
            let scale_ok = pass.scale
                <= 1.0
                    / f32::from(
                        self.software_renderer_config
                            .fullscreen_downscale_at_least
                            .max(1),
                    );
            if !kind_allowed || !scale_ok {
                let outcome = self.outcome_for(Fallback::SkipFullscreenPass);
                let skipped = outcome == CapabilityOutcome::Degraded(Fallback::SkipFullscreenPass);
                plan.passes.push(PlannedPass {
                    asset: pass.asset.clone(),
                    outcome: if skipped {
                        PassOutcome::Skipped
                    } else {
                        PassOutcome::Runs
                    },
                });
                report.push(
                    &pass.asset,
                    outcome,
                    format!(
                        "fullscreen pass at scale {:.2}; the software renderer config runs {}",
                        pass.scale,
                        if kind_allowed {
                            format!(
                                "them at 1/{} or less",
                                self.software_renderer_config.fullscreen_downscale_at_least
                            )
                        } else {
                            "no fullscreen pass".to_string()
                        }
                    ),
                );
                return;
            }
        }
        if !kind_allowed {
            plan.passes.push(PlannedPass {
                asset: pass.asset.clone(),
                outcome: PassOutcome::Skipped,
            });
            report.push(
                &pass.asset,
                CapabilityOutcome::Refused,
                format!(
                    "{kind:?} pass, which the software renderer config does not run",
                    kind = pass.kind
                ),
            );
            return;
        }
        if pass.extra_outputs > self.software_renderer_config.max_extra_outputs {
            plan.passes.push(PlannedPass {
                asset: pass.asset.clone(),
                outcome: PassOutcome::Skipped,
            });
            report.push(
                &pass.asset,
                CapabilityOutcome::Refused,
                format!(
                    "{} extra outputs, limit {}",
                    pass.extra_outputs, self.software_renderer_config.max_extra_outputs
                ),
            );
            return;
        }
        if let Some(target) = &pass.target {
            match self.check_offscreen(target) {
                Ok(outcome) => {
                    plan.passes.push(PlannedPass {
                        asset: pass.asset.clone(),
                        outcome: PassOutcome::Runs,
                    });
                    report.push(
                        &pass.asset,
                        outcome,
                        format!(
                            "offscreen \"{}\" {} {}x{} = {} KB",
                            target.name,
                            format_name(target.format),
                            target.width,
                            target.height,
                            target.bytes() / 1024
                        ),
                    );
                }
                Err((outcome, detail)) => {
                    plan.passes.push(PlannedPass {
                        asset: pass.asset.clone(),
                        outcome: PassOutcome::Skipped,
                    });
                    report.push(&pass.asset, outcome, detail);
                }
            }
            return;
        }
        plan.passes.push(PlannedPass {
            asset: pass.asset.clone(),
            outcome: PassOutcome::Runs,
        });
        report.push(
            &pass.asset,
            CapabilityOutcome::Supported,
            "pass runs as written".to_string(),
        );
    }

    /// An offscreen target: its format against the software renderer config's, and its bytes
    /// against the target's RAM budget.
    fn check_offscreen(
        &self,
        offscreen_target: &OffscreenTarget,
    ) -> Result<CapabilityOutcome, (CapabilityOutcome, String)> {
        let detail = format!(
            "offscreen \"{}\" {} {}x{} = {} KB",
            offscreen_target.name,
            format_name(offscreen_target.format),
            offscreen_target.width,
            offscreen_target.height,
            offscreen_target.bytes() / 1024
        );
        if self.software_renderer_config.offscreen_memory == OffscreenMemory::Unavailable {
            return Err((
                CapabilityOutcome::Refused,
                format!("{detail}; the software renderer config has no offscreen memory"),
            ));
        }
        let format_allowed = self
            .software_renderer_config
            .offscreen_formats
            .contains(&offscreen_target.format);
        let mut outcome = CapabilityOutcome::Supported;
        if !format_allowed {
            if offscreen_target.format == OffscreenFormat::Rgba16f
                && self
                    .software_renderer_config
                    .offscreen_formats
                    .contains(&OffscreenFormat::Rgba8)
            {
                outcome = self.outcome_for(Fallback::HdrToLdr);
                if outcome == CapabilityOutcome::Refused {
                    return Err((
                        outcome,
                        format!(
                            "{detail}; the software renderer config has no HDR target and {detail} is not accepted",
                            detail = "hdr_to_ldr"
                        ),
                    ));
                }
            } else {
                return Err((
                    CapabilityOutcome::Refused,
                    format!("{detail}; the software renderer config allows no such format"),
                ));
            }
        }
        if let Some(budget) = self.software_renderer_config.ram_budget_bytes {
            if offscreen_target.bytes() > budget {
                return Err((
                    CapabilityOutcome::Refused,
                    format!("{detail}, budget {} KB", budget / 1024),
                ));
            }
        }
        Ok(outcome)
    }

    /// One material: the shading method it asks for, the shader features it needs and
    /// whether its shader is the project's own.
    fn check_material(
        &self,
        material: &MaterialRequirement,
        report: &mut CapabilityReport,
        plan: &mut ResolvedPlan,
    ) {
        let mut degradations: Vec<Fallback> = Vec::new();
        let mut refused = false;

        // Step 1: the shading method the material asks for.
        let requested = material
            .shading_method
            .unwrap_or(self.software_renderer_config.default_shading_method);
        let shading_method = self.software_renderer_config.method_within_limit(requested);
        if shading_method != requested {
            let outcome = self.outcome_for(Fallback::ShadingMethodCapped);
            if outcome == CapabilityOutcome::Degraded(Fallback::ShadingMethodCapped) {
                degradations.push(Fallback::ShadingMethodCapped);
            } else {
                refused = true;
            }
        }
        // Step 2: whether the material keeps its own shader.
        let mut draws_with_default_shader = material.project_shader;
        if material.project_shader {
            let outcome = self.outcome_for(Fallback::ProjectShaderToDefault);
            if outcome == CapabilityOutcome::Degraded(Fallback::ProjectShaderToDefault) {
                degradations.push(Fallback::ProjectShaderToDefault);
            } else {
                refused = true;
            }
        }
        // Step 3: the shader features the material needs.
        let shader_features = &material.shader_features;
        let lacks_feature = (shader_features.derivatives
            && !self.software_renderer_config.shader_features.derivatives)
            || (shader_features.discard && !self.software_renderer_config.shader_features.discard)
            || (shader_features.storage_buffers
                && !self
                    .software_renderer_config
                    .shader_features
                    .storage_buffers);
        if lacks_feature {
            let outcome = self.outcome_for(Fallback::DefaultShader);
            if outcome == CapabilityOutcome::Degraded(Fallback::DefaultShader) {
                degradations.push(Fallback::DefaultShader);
                draws_with_default_shader = true;
            } else {
                refused = true;
            }
        }
        // Step 4: report what the target will draw, and plan for it.
        let detail = if refused {
            format!("asks for {requested}, which this target cannot draw (software renderer config limit {shading_method})")
        } else if degradations.is_empty() {
            format!("draws at {shading_method} as asked")
        } else {
            let applied_names: Vec<&str> = degradations.iter().map(|item| item.name()).collect();
            if degradations.contains(&Fallback::ShadingMethodCapped) {
                format!(
                    "asks for {requested}, capped to {shading_method} ({})",
                    applied_names.join(", ")
                )
            } else {
                format!(
                    "draws at {shading_method} with {}",
                    applied_names.join(", ")
                )
            }
        };
        let outcome = if refused {
            CapabilityOutcome::Refused
        } else {
            match degradations.first() {
                Some(fallback) => CapabilityOutcome::Degraded(*fallback),
                None => CapabilityOutcome::Supported,
            }
        };
        plan.materials.push(PlannedMaterial {
            asset: material.asset.clone(),
            shading_method,
        });
        if !draws_with_default_shader {
            if let Some(shader) = &material.shader {
                if !plan.shaders.contains(shader) {
                    plan.shaders.push(shader.clone());
                }
            }
        }
        report.push(&material.asset, outcome, detail);
    }

    /// One texture: its mipmaps, its cubemap flag and how it is sampled.
    fn check_texture(
        &self,
        texture: &TextureRequirement,
        report: &mut CapabilityReport,
        plan: &mut ResolvedPlan,
    ) {
        let mut degradations: Vec<Fallback> = Vec::new();
        let mut filtering = texture.filtering;
        if texture.filtering == Filtering::Bilinear
            && self.software_renderer_config.filtering == Filtering::Nearest
        {
            let outcome = self.outcome_for(Fallback::BilinearToNearest);
            if outcome == CapabilityOutcome::Degraded(Fallback::BilinearToNearest) {
                filtering = Filtering::Nearest;
                degradations.push(Fallback::BilinearToNearest);
            }
        }
        let mut mipmaps = texture.mipmaps;
        if texture.mipmaps && !self.software_renderer_config.mipmaps {
            let outcome = self.outcome_for(Fallback::MipmapsDropped);
            if outcome == CapabilityOutcome::Degraded(Fallback::MipmapsDropped) {
                mipmaps = false;
                degradations.push(Fallback::MipmapsDropped);
            }
        }
        plan.textures.push(PlannedTexture {
            asset: texture.asset.clone(),
            format: texture.format,
            mipmaps,
            filtering,
        });
        if texture.cubemap && !self.software_renderer_config.cubemaps {
            report.push(
                &texture.asset,
                CapabilityOutcome::Refused,
                "sampled as a cubemap, which the software renderer config cannot sample"
                    .to_string(),
            );
            return;
        }
        let outcome = if degradations.is_empty() {
            CapabilityOutcome::Supported
        } else {
            // The first degradation is the finding's outcome. The others are
            // listed in its detail, so one texture still gets one line.
            CapabilityOutcome::Degraded(degradations[0])
        };
        let detail = if degradations.is_empty() {
            format!(
                "{} KB, {} as asked",
                texture.bytes / 1024,
                filtering_name(texture.filtering)
            )
        } else {
            let applied_names: Vec<&str> = degradations.iter().map(|item| item.name()).collect();
            format!("{} KB, {}", texture.bytes / 1024, applied_names.join(", "))
        };
        report.push(&texture.asset, outcome, detail);
    }

    /// One scene: its lights, its sky and whether it asks the target to trace
    /// rays.
    fn check_scene(&self, scene: &SceneRequirement, report: &mut CapabilityReport) {
        if scene.traced_shadows && !self.software_renderer_config.ray_tracing {
            report.push(
                &scene.asset,
                CapabilityOutcome::Refused,
                "asks for traced shadows, which the software renderer config has no ray tracing for".to_string(),
            );
            return;
        }
        if scene.traced_reflections && !self.software_renderer_config.ray_tracing {
            report.push(
                &scene.asset,
                CapabilityOutcome::Refused,
                "asks for traced reflections, which the software renderer config has no ray tracing for".to_string(),
            );
            return;
        }
        if scene.directional_lights > pill_renderer_api::lights::DIRECTIONAL_LIGHT_CAPACITY {
            report.push(
                &scene.asset,
                CapabilityOutcome::Refused,
                format!(
                    "{} directional lights, capacity {}",
                    scene.directional_lights,
                    pill_renderer_api::lights::DIRECTIONAL_LIGHT_CAPACITY
                ),
            );
            return;
        }
        if scene.skybox && self.software_renderer_config.skybox != SkyboxSupport::PerPixel {
            let outcome = self.outcome_for(Fallback::SkyboxToClearColour);
            report.push(
                &scene.asset,
                outcome,
                "skybox -> clear colour (software renderer config draws no sky per pixel)"
                    .to_string(),
            );
            return;
        }
        report.push(
            &scene.asset,
            CapabilityOutcome::Supported,
            format!(
                "{} directional lights, as declared",
                scene.directional_lights
            ),
        );
    }
}

/// A format's name, as a report spells it.
fn format_name(format: OffscreenFormat) -> &'static str {
    match format {
        OffscreenFormat::Rgba8 => "RGBA8",
        OffscreenFormat::Rgba16f => "RGBA16F",
    }
}

/// A filtering mode's name, as a report spells it.
fn filtering_name(filtering: Filtering) -> &'static str {
    match filtering {
        Filtering::Nearest => "nearest",
        Filtering::Bilinear => "bilinear",
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// An embedded device with no floating point unit: flat and Gouraud shading, geometry
    /// passes only, no offscreen target and small measured budgets.
    fn limited_config() -> SoftwareRendererConfig {
        SoftwareRendererConfig {
            name: "limited".to_string(),
            shading_methods: vec![ShadingMethod::Flat, ShadingMethod::Gouraud],
            default_shading_method: ShadingMethod::Flat,
            pass_kinds: vec![pill_renderer_api::frame::PassKind::Geometry],
            fullscreen_downscale_at_least: 1,
            offscreen_formats: Vec::new(),
            offscreen_memory: OffscreenMemory::Unavailable,
            ram_budget_bytes: Some(24 * 1024),
            texture_ram_budget_bytes: Some(8 * 1024),
            surface_budget_bytes: Some(256 * 1024),
            flash_use_limit_permille: 900,
            double_buffering: DoubleBuffering::Unavailable,
            max_extra_outputs: 0,
            skybox: SkyboxSupport::ClearOrGradient,
            filtering: Filtering::Nearest,
            mipmaps: false,
            cubemaps: false,
            depth_bits: 16,
            shader_features: ShaderFeatures::default(),
            max_resolution: (240, 240),
            ray_tracing: false,
        }
    }

    /// The limited embedded device with a floating point unit: every shading method, bilinear
    /// filtering, a second frame sent in bands of internal RAM and no measured
    /// budget. Nobody has captured this embedded device config yet.
    fn floating_point_config() -> SoftwareRendererConfig {
        SoftwareRendererConfig {
            name: "floating_point".to_string(),
            shading_methods: ShadingMethod::ALL.to_vec(),
            default_shading_method: ShadingMethod::Gouraud,
            filtering: Filtering::Bilinear,
            double_buffering: DoubleBuffering::InternalStrips,
            ram_budget_bytes: None,
            texture_ram_budget_bytes: None,
            surface_budget_bytes: None,
            ..limited_config()
        }
    }

    /// An embedded device with PSRAM: an RGBA8 offscreen target in PSRAM, mipmaps, cubemaps
    /// and the three shader features.
    fn psram_config() -> SoftwareRendererConfig {
        SoftwareRendererConfig {
            name: "psram".to_string(),
            pass_kinds: vec![
                pill_renderer_api::frame::PassKind::Geometry,
                pill_renderer_api::frame::PassKind::Fullscreen,
            ],
            fullscreen_downscale_at_least: 2,
            offscreen_formats: vec![OffscreenFormat::Rgba8],
            offscreen_memory: OffscreenMemory::Psram,
            double_buffering: DoubleBuffering::PsramFramebuffer,
            max_extra_outputs: 2,
            skybox: SkyboxSupport::PerPixel,
            mipmaps: true,
            cubemaps: true,
            shader_features: ShaderFeatures {
                derivatives: true,
                discard: true,
                storage_buffers: true,
            },
            ..floating_point_config()
        }
    }

    /// A generous software_renderer_config: every shading method, every pass kind, both offscreen
    /// formats, four extra outputs and a per-pixel sky.
    ///
    /// The checker's tests need a target that degrades nothing. No embedded device config folder
    /// carries this software_renderer_config: an embedded device config's numbers come from measuring a real
    /// machine, and nobody measured this one. So the fixture lives here beside
    /// the tests.
    fn permissive_config() -> SoftwareRendererConfig {
        SoftwareRendererConfig {
            name: "permissive".to_string(),
            shading_methods: ShadingMethod::ALL.to_vec(),
            default_shading_method: ShadingMethod::PerPixel,
            pass_kinds: vec![
                pill_renderer_api::frame::PassKind::Geometry,
                pill_renderer_api::frame::PassKind::Fullscreen,
                pill_renderer_api::frame::PassKind::Skybox,
            ],
            fullscreen_downscale_at_least: 1,
            offscreen_formats: vec![OffscreenFormat::Rgba8, OffscreenFormat::Rgba16f],
            offscreen_memory: OffscreenMemory::Internal,
            ram_budget_bytes: None,
            texture_ram_budget_bytes: None,
            surface_budget_bytes: None,
            flash_use_limit_permille: 900,
            double_buffering: DoubleBuffering::Unavailable,
            max_extra_outputs: 4,
            skybox: SkyboxSupport::PerPixel,
            filtering: Filtering::Bilinear,
            mipmaps: true,
            cubemaps: true,
            depth_bits: 32,
            shader_features: ShaderFeatures {
                derivatives: true,
                discard: true,
                storage_buffers: true,
            },
            max_resolution: (640, 480),
            ray_tracing: false,
        }
    }

    /// A target's overrides are read from name-and-value pairs: a shading method, a
    /// resolution written `WxH`, and byte counts. An unknown limit, or a value
    /// of the wrong shape, is refused by name.
    #[test]
    fn a_targets_overrides_are_read_from_name_and_value_pairs() {
        let overrides = SoftwareRendererConfigOverride::from_pairs(&[
            ("default_shading_method", "gouraud"),
            ("max_resolution", "240x280"),
            ("texture_ram_budget_bytes", "65536"),
            ("surface_budget_bytes", "196608"),
            ("double_buffering", "internal_strips"),
        ])
        .expect("the pairs a bundle writes");

        assert_eq!(
            overrides.default_shading_method,
            Some(ShadingMethod::Gouraud)
        );
        assert_eq!(overrides.max_resolution, Some((240, 280)));
        assert_eq!(overrides.texture_ram_budget_bytes, Some(65_536));
        assert_eq!(
            overrides.surface_budget_bytes,
            Some(196_608),
            "a project that allocates before the renderer says what its surface has left"
        );
        assert_eq!(
            overrides.double_buffering,
            Some(DoubleBuffering::InternalStrips),
            "a target may choose how its display is fed, which is the measurement's answer"
        );
        assert_eq!(overrides.ram_budget_bytes, None, "unmentioned stays unset");

        let unknown_limit_error =
            SoftwareRendererConfigOverride::from_pairs(&[("colour_depth", "8")])
                .expect_err("a limit nothing applies is refused");
        assert!(
            unknown_limit_error.contains("colour_depth"),
            "{unknown_limit_error}"
        );
        assert!(
            SoftwareRendererConfigOverride::from_pairs(&[("default_shading_method", "sketchy")])
                .is_err(),
            "a shading method that does not exist is refused"
        );
        assert!(
            SoftwareRendererConfigOverride::from_pairs(&[("max_resolution", "240")]).is_err(),
            "a resolution needs both sides"
        );
    }

    /// Every software renderer config lists its shading methods cheapest first and names a default it
    /// allows, which is what makes capping a request a comparison.
    #[test]
    fn a_requested_shading_method_is_capped_to_the_highest_the_config_allows() {
        for software_renderer_config in [
            limited_config(),
            floating_point_config(),
            psram_config(),
            permissive_config(),
        ] {
            assert!(
                software_renderer_config
                    .shading_methods
                    .windows(2)
                    .all(|pair| pair[0] < pair[1]),
                "{} lists its shading methods out of order",
                software_renderer_config.name
            );
            assert!(
                software_renderer_config
                    .shading_methods
                    .contains(&software_renderer_config.default_shading_method),
                "{} default is not among its shading methods",
                software_renderer_config.name
            );
            for requested in ShadingMethod::ALL {
                let chosen = software_renderer_config.method_within_limit(requested);
                assert!(
                    software_renderer_config.shading_methods.contains(&chosen),
                    "{} answered {chosen} for {requested}, which it does not allow",
                    software_renderer_config.name
                );
                if software_renderer_config
                    .shading_methods
                    .contains(&requested)
                {
                    assert_eq!(
                        chosen, requested,
                        "{} capped a request it allows",
                        software_renderer_config.name
                    );
                } else {
                    assert!(
                        chosen < requested,
                        "{} did not cap {requested}",
                        software_renderer_config.name
                    );
                }
            }
        }
        assert_eq!(
            limited_config().method_within_limit(ShadingMethod::PerPixel),
            ShadingMethod::Gouraud
        );
        assert_eq!(
            limited_config().method_within_limit(ShadingMethod::Flat),
            ShadingMethod::Flat
        );
    }

    /// Every fallback answers to its own name, and an unknown name is refused
    /// with the name that was written.
    #[test]
    fn an_unknown_fallback_name_is_refused_with_its_name() {
        for fallback in Fallback::ALL {
            assert_eq!(Fallback::from_name(fallback.name()), Some(fallback));
        }
        let accepted_fallbacks =
            Fallback::parse_names(&["hdr_to_ldr".to_string(), "default_shader".to_string()])
                .expect("two known names");
        assert_eq!(
            accepted_fallbacks,
            [Fallback::HdrToLdr, Fallback::DefaultShader]
        );

        let refusal_message =
            Fallback::parse_names(&["hdr_to_ldr".to_string(), "bloom".to_string()])
                .expect_err("an unknown name");
        assert!(refusal_message.contains("bloom"), "{refusal_message}");
        assert!(refusal_message.contains("hdr_to_ldr"), "{refusal_message}");
    }

    /// The opt-in fallbacks are the ones a target must name.
    #[test]
    fn the_fallbacks_that_change_the_picture_need_an_opt_in() {
        let opt_in_names: Vec<&str> = Fallback::ALL
            .iter()
            .filter(|fallback| !fallback.allowed_by_default())
            .map(|fallback| fallback.name())
            .collect();
        assert_eq!(
            opt_in_names,
            ["hdr_to_ldr", "skip_fullscreen_pass", "default_shader"]
        );
    }

    /// An override replaces the limits it names and leaves the rest alone.
    #[test]
    fn an_override_replaces_only_the_limits_it_names() {
        let limited_embedded_device = limited_config();
        let overridden = limited_embedded_device.with_override(&SoftwareRendererConfigOverride {
            default_shading_method: Some(ShadingMethod::Gouraud),
            ram_budget_bytes: Some(200 * 1024),
            ..SoftwareRendererConfigOverride::default()
        });
        assert_eq!(overridden.default_shading_method, ShadingMethod::Gouraud);
        assert_eq!(overridden.ram_budget_bytes, Some(200 * 1024));
        assert_eq!(
            overridden.shading_methods,
            limited_embedded_device.shading_methods
        );
        assert_eq!(overridden.name, "limited");
        assert_eq!(overridden.depth_bits, limited_embedded_device.depth_bits);
        assert_eq!(
            limited_embedded_device.with_override(&SoftwareRendererConfigOverride::default()),
            limited_embedded_device
        );
    }

    /// The report prints the target, one aligned line per finding and the
    /// refusal count.
    #[test]
    fn the_report_lists_every_finding_and_counts_its_refusals() {
        let mut report = CapabilityReport::for_target("esp32_c6", &limited_config());
        report.push(
            "passes/bloom_prefilter.render_pass",
            CapabilityOutcome::Refused,
            "offscreen \"bloom_half\" RGBA16F 120x140 = 134 KB, budget 0 KB".to_string(),
        );
        report.push(
            "materials/rock.material",
            CapabilityOutcome::Degraded(Fallback::ShadingMethodCapped),
            "asks for per_pixel, capped to gouraud (software renderer config limit)".to_string(),
        );
        report.push(
            "shaders/lambert_fragment.hlsl",
            CapabilityOutcome::Supported,
            "flat shading method exact on flat faces, 21 float ops per pixel".to_string(),
        );
        assert_eq!(report.refused_count(), 1);
        assert!(report.is_refused());

        let printed = report.to_string();
        let lines: Vec<&str> = printed.lines().collect();
        assert_eq!(lines[0], "target esp32_c6 (config limited)");
        assert_eq!(
            lines[1],
            format!(
                "  refused   {:<36}offscreen \"bloom_half\" RGBA16F 120x140 = 134 KB, budget 0 KB",
                "passes/bloom_prefilter.render_pass"
            )
        );
        assert_eq!(
            lines[2],
            format!(
                "  degraded  {:<36}asks for per_pixel, capped to gouraud (software renderer config limit)",
                "materials/rock.material"
            )
        );
        assert_eq!(
            lines[3],
            format!(
                "  ok        {:<36}flat shading method exact on flat faces, 21 float ops per pixel",
                "shaders/lambert_fragment.hlsl"
            )
        );
        assert_eq!(lines[4], "1 refused: build stopped");

        let clean = CapabilityReport::for_target("desktop", &permissive_config());
        assert!(!clean.is_refused());
        assert_eq!(
            clean.to_string(),
            "target desktop (software renderer config permissive)\n"
        );
    }

    /// A shading method above the software renderer config's limit is capped, and the plan draws at the
    /// capped shading method.
    #[test]
    fn a_shading_method_above_the_config_is_capped_in_the_plan() {
        let result = TargetLimits::new(limited_config()).check(
            "esp32_c6",
            &[Requirement::Material(MaterialRequirement {
                asset: "materials/rock.material".to_string(),
                shading_method: Some(ShadingMethod::PerPixel),
                shader_features: ShaderFeatures::default(),
                project_shader: false,
                shader: Some("shaders/lambert_fragment.hlsl".to_string()),
            })],
        );
        assert_eq!(
            result.report.findings[0].outcome,
            CapabilityOutcome::Degraded(Fallback::ShadingMethodCapped)
        );
        assert!(result.report.findings[0]
            .detail
            .contains("capped to gouraud"));
        assert_eq!(
            result.plan.materials[0].shading_method,
            ShadingMethod::Gouraud
        );
        assert_eq!(
            result.plan.shaders,
            ["shaders/lambert_fragment.hlsl".to_string()]
        );
    }

    /// A material that asks for nothing draws at the software renderer config's default.
    #[test]
    fn a_material_that_asks_for_nothing_draws_at_the_config_default() {
        let result = TargetLimits::new(limited_config()).check(
            "esp32_c6",
            &[Requirement::Material(MaterialRequirement {
                asset: "materials/plain.material".to_string(),
                shading_method: None,
                shader_features: ShaderFeatures::default(),
                project_shader: false,
                shader: None,
            })],
        );
        assert_eq!(
            result.report.findings[0].outcome,
            CapabilityOutcome::Supported
        );
        assert_eq!(result.plan.materials[0].shading_method, ShadingMethod::Flat);
        assert!(result.plan.shaders.is_empty());
    }

    /// A skybox the software renderer config cannot draw per pixel becomes a clear colour.
    #[test]
    fn a_skybox_a_config_cannot_draw_becomes_a_clear_colour() {
        let pass = Requirement::Pass(PassRequirement {
            asset: "passes/sky.render_pass".to_string(),
            kind: pill_renderer_api::frame::PassKind::Skybox,
            target: None,
            scale: 1.0,
            extra_outputs: 0,
        });
        let esp32_c6 =
            TargetLimits::new(limited_config()).check("esp32_c6", std::slice::from_ref(&pass));
        assert_eq!(
            esp32_c6.report.findings[0].outcome,
            CapabilityOutcome::Degraded(Fallback::SkyboxToClearColour)
        );
        assert_eq!(
            esp32_c6.plan.passes[0].outcome,
            PassOutcome::SkyboxToClearColour
        );

        let desktop =
            TargetLimits::new(permissive_config()).check("desktop", std::slice::from_ref(&pass));
        assert_eq!(
            desktop.report.findings[0].outcome,
            CapabilityOutcome::Supported
        );
        assert_eq!(desktop.plan.passes[0].outcome, PassOutcome::Runs);
    }

    /// A fullscreen pass the software renderer config cannot run needs an opt-in to be skipped.
    #[test]
    fn a_fullscreen_pass_needs_an_opt_in_to_be_skipped() {
        let pass = Requirement::Pass(PassRequirement {
            asset: "passes/tonemap.render_pass".to_string(),
            kind: pill_renderer_api::frame::PassKind::Fullscreen,
            target: None,
            scale: 1.0,
            extra_outputs: 0,
        });
        let refused =
            TargetLimits::new(limited_config()).check("esp32_c6", std::slice::from_ref(&pass));
        assert_eq!(
            refused.report.findings[0].outcome,
            CapabilityOutcome::Refused
        );
        assert!(refused.report.is_refused());

        let accepted = TargetLimits::new(limited_config())
            .accepting(vec![Fallback::SkipFullscreenPass])
            .check("esp32_c6", std::slice::from_ref(&pass));
        assert_eq!(
            accepted.report.findings[0].outcome,
            CapabilityOutcome::Degraded(Fallback::SkipFullscreenPass)
        );
        assert_eq!(accepted.plan.passes[0].outcome, PassOutcome::Skipped);
    }

    /// An offscreen target over the RAM budget is refused, naming the bytes and
    /// the budget.
    #[test]
    fn an_offscreen_target_over_the_ram_budget_is_refused() {
        let software_renderer_config = SoftwareRendererConfig {
            ram_budget_bytes: Some(64 * 1024),
            ..permissive_config()
        };
        let result = TargetLimits::new(software_renderer_config).check(
            "desktop",
            &[Requirement::Pass(PassRequirement {
                asset: "passes/bloom_prefilter.render_pass".to_string(),
                kind: pill_renderer_api::frame::PassKind::Fullscreen,
                target: Some(OffscreenTarget {
                    name: "bloom_half".to_string(),
                    format: OffscreenFormat::Rgba8,
                    width: 120,
                    height: 140,
                }),
                scale: 0.5,
                extra_outputs: 0,
            })],
        );
        assert_eq!(
            result.report.findings[0].outcome,
            CapabilityOutcome::Refused
        );
        assert!(
            result.report.findings[0].detail.contains("budget 64 KB"),
            "{}",
            result.report.findings[0].detail
        );
        assert_eq!(result.plan.passes[0].outcome, PassOutcome::Skipped);
    }

    /// An HDR target needs an opt-in and becomes RGBA8 when the software renderer config has it.
    #[test]
    fn an_hdr_target_needs_an_opt_in() {
        let pass = Requirement::Pass(PassRequirement {
            asset: "passes/bloom.render_pass".to_string(),
            kind: pill_renderer_api::frame::PassKind::Fullscreen,
            target: Some(OffscreenTarget {
                name: "bloom".to_string(),
                format: OffscreenFormat::Rgba16f,
                width: 120,
                height: 120,
            }),
            scale: 0.5,
            extra_outputs: 0,
        });
        let software_renderer_config = psram_config();
        let refused = TargetLimits::new(software_renderer_config)
            .check("esp32_s3", std::slice::from_ref(&pass));
        assert_eq!(
            refused.report.findings[0].outcome,
            CapabilityOutcome::Refused
        );

        let accepted = TargetLimits::new(psram_config())
            .accepting(vec![Fallback::HdrToLdr])
            .check("esp32_s3", std::slice::from_ref(&pass));
        assert_eq!(
            accepted.report.findings[0].outcome,
            CapabilityOutcome::Degraded(Fallback::HdrToLdr)
        );
        assert_eq!(accepted.plan.passes[0].outcome, PassOutcome::Runs);
    }

    /// Bilinear sampling becomes nearest and mipmaps are dropped on a target
    /// that has neither.
    #[test]
    fn bilinear_and_mipmaps_degrade_together_on_one_line() {
        let result = TargetLimits::new(limited_config()).check(
            "esp32_c6",
            &[Requirement::Texture(TextureRequirement {
                asset: "textures/rock.png".to_string(),
                format: StoredTextureFormat::Rgb565,
                bytes: 40 * 1024,
                mipmaps: true,
                cubemap: false,
                filtering: Filtering::Bilinear,
            })],
        );
        let finding = &result.report.findings[0];
        assert_eq!(
            finding.outcome,
            CapabilityOutcome::Degraded(Fallback::BilinearToNearest)
        );
        assert!(finding.detail.contains("bilinear_to_nearest"));
        assert!(finding.detail.contains("mipmaps_dropped"));
        assert_eq!(result.plan.textures[0].filtering, Filtering::Nearest);
        assert!(!result.plan.textures[0].mipmaps);
        assert_eq!(result.plan.textures[0].format, StoredTextureFormat::Rgb565);
    }

    /// A shader feature the software renderer config lacks needs an opt-in to fall back to the
    /// default shader.
    #[test]
    fn a_shader_feature_the_config_lacks_needs_an_opt_in() {
        let material = Requirement::Material(MaterialRequirement {
            asset: "materials/glass.material".to_string(),
            shading_method: Some(ShadingMethod::Flat),
            shader_features: ShaderFeatures {
                derivatives: true,
                ..ShaderFeatures::default()
            },
            project_shader: false,
            shader: Some("shaders/glass_fragment.hlsl".to_string()),
        });
        let refused =
            TargetLimits::new(limited_config()).check("esp32_c6", std::slice::from_ref(&material));
        assert_eq!(
            refused.report.findings[0].outcome,
            CapabilityOutcome::Refused
        );

        let accepted = TargetLimits::new(limited_config())
            .accepting(vec![Fallback::DefaultShader])
            .check("esp32_c6", std::slice::from_ref(&material));
        assert_eq!(
            accepted.report.findings[0].outcome,
            CapabilityOutcome::Degraded(Fallback::DefaultShader)
        );
        assert!(
            accepted.plan.shaders.is_empty(),
            "a material drawing with the default shader generates none"
        );
    }

    /// A project's own shader falls back to the default shader, and the finding
    /// names that fallback.
    #[test]
    fn a_project_shader_falls_back_with_a_warning() {
        let result = TargetLimits::new(limited_config()).check(
            "esp32_c6",
            &[Requirement::Material(MaterialRequirement {
                asset: "materials/custom.material".to_string(),
                shading_method: None,
                shader_features: ShaderFeatures::default(),
                project_shader: true,
                shader: Some("shaders/custom_fragment.hlsl".to_string()),
            })],
        );
        assert_eq!(
            result.report.findings[0].outcome,
            CapabilityOutcome::Degraded(Fallback::ProjectShaderToDefault)
        );
        assert!(result.plan.shaders.is_empty());
    }

    /// A cubemap and an extra output beyond the limit have no fallback.
    #[test]
    fn a_cubemap_and_extra_outputs_are_refused() {
        let result = TargetLimits::new(limited_config()).check(
            "esp32_c6",
            &[
                Requirement::Texture(TextureRequirement {
                    asset: "textures/sky.cubemap".to_string(),
                    format: StoredTextureFormat::Rgb565,
                    bytes: 512 * 1024,
                    mipmaps: false,
                    cubemap: true,
                    filtering: Filtering::Nearest,
                }),
                Requirement::Pass(PassRequirement {
                    asset: "passes/mrt.render_pass".to_string(),
                    kind: pill_renderer_api::frame::PassKind::Geometry,
                    target: None,
                    scale: 1.0,
                    extra_outputs: 2,
                }),
            ],
        );
        assert_eq!(
            result.report.findings[0].outcome,
            CapabilityOutcome::Refused
        );
        assert!(result.report.findings[0].detail.contains("cubemap"));
        assert_eq!(
            result.report.findings[1].outcome,
            CapabilityOutcome::Refused
        );
        assert!(result.report.findings[1].detail.contains("extra outputs"));
    }

    /// A scene asks for traced shadows and for more lights than a frame holds.
    #[test]
    fn a_scene_is_refused_for_rays_and_for_too_many_lights() {
        let result = TargetLimits::new(permissive_config()).check(
            "desktop",
            &[
                Requirement::Scene(SceneRequirement {
                    asset: "scenes/lit.scene".to_string(),
                    directional_lights: 2,
                    skybox: false,
                    traced_shadows: false,
                    traced_reflections: false,
                }),
                Requirement::Scene(SceneRequirement {
                    asset: "scenes/shadowed.scene".to_string(),
                    directional_lights: 1,
                    skybox: false,
                    traced_shadows: true,
                    traced_reflections: false,
                }),
                Requirement::Scene(SceneRequirement {
                    asset: "scenes/row.scene".to_string(),
                    directional_lights: 9,
                    skybox: false,
                    traced_shadows: false,
                    traced_reflections: false,
                }),
            ],
        );
        assert_eq!(
            result.report.findings[0].outcome,
            CapabilityOutcome::Supported
        );
        assert_eq!(
            result.report.findings[1].outcome,
            CapabilityOutcome::Refused
        );
        assert!(result.report.findings[1].detail.contains("traced shadows"));
        assert_eq!(
            result.report.findings[2].outcome,
            CapabilityOutcome::Refused
        );
        assert_eq!(result.report.refused_count(), 2);
    }

    /// A target set to refuse turns every degradation into a refusal.
    #[test]
    fn a_target_that_refuses_turns_degrades_into_refusals() {
        let result = TargetLimits::new(limited_config())
            .with_policy(UnsupportedPolicy::Refuse)
            .check(
                "esp32_c6",
                &[Requirement::Material(MaterialRequirement {
                    asset: "materials/rock.material".to_string(),
                    shading_method: Some(ShadingMethod::PerPixel),
                    shader_features: ShaderFeatures::default(),
                    project_shader: false,
                    shader: None,
                })],
            );
        assert_eq!(
            result.report.findings[0].outcome,
            CapabilityOutcome::Refused
        );
        assert!(result.report.is_refused());
        assert_eq!(
            result.plan.materials[0].shading_method,
            ShadingMethod::Gouraud,
            "the plan still says what the target would draw"
        );
    }

    /// A plan carries the software renderer config the target resolved, limits and all, so a
    /// renderer that follows it draws with the target's numbers rather than
    /// with the software renderer config as it ships.
    #[test]
    fn a_plan_carries_the_config_the_target_resolved() {
        let overridden = limited_config().with_override(&SoftwareRendererConfigOverride {
            max_resolution: Some((320, 240)),
            surface_budget_bytes: Some(196_608),
            ..SoftwareRendererConfigOverride::default()
        });

        let result = TargetLimits::new(overridden.clone()).check("esp32_c6", &[]);

        assert_eq!(result.plan.software_renderer_config, overridden);
        assert_eq!(
            result.plan.software_renderer_config.max_resolution,
            (320, 240),
            "the target's own surface size is what the plan carries"
        );
        assert_eq!(
            result.plan.software_renderer_config.surface_budget_bytes,
            Some(196_608),
            "the target's contiguous run replaces the software renderer config's"
        );
    }

    /// A plan survives a round trip through its serialized form with the whole
    /// software renderer config intact: that is how a bundle carries what the check decided.
    #[test]
    fn a_plan_survives_a_round_trip_with_its_config() {
        let software_renderer_config =
            psram_config().with_override(&SoftwareRendererConfigOverride {
                default_shading_method: Some(ShadingMethod::Flat),
                ..SoftwareRendererConfigOverride::default()
            });
        let plan = TargetLimits::new(software_renderer_config)
            .check("esp32_s3", &[])
            .plan;

        let json = serde_json::to_string(&plan).expect("a plan as JSON");
        let restored_plan: ResolvedPlan = serde_json::from_str(&json).expect("the plan back");

        assert_eq!(restored_plan, plan);
        assert_eq!(restored_plan.software_renderer_config.name, "psram");
        assert_eq!(
            restored_plan
                .software_renderer_config
                .default_shading_method,
            ShadingMethod::Flat
        );
    }
}
