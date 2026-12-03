//! What a target can draw: the profile vocabulary and the built-in profiles.
//!
//! # Responsibilities
//!
//! - Define [`ShadingTier`] and [`RenderProfile`]: the levels the processor
//!   renderer can draw at, and what one target allows.
//! - Define the fixed fallback table ([`Fallback`]), the target's policy for
//!   what it cannot do ([`UnsupportedPolicy`]), and the findings a capability
//!   check reports ([`CapabilityFinding`], [`CapabilityReport`]).
//! - Define the four built-in profiles - `esp32c6`, `esp32s3`,
//!   `esp32s3_psram` and `desktop_reference` - as constructors, so the build,
//!   the editor and every renderer read the same values.
//!
//! # Design
//!
//! A profile is data and nothing else: no device is asked, no adapter is
//! queried. A project names the target it builds, that target names a profile,
//! and the resolved profile is what the bundle bakes and a renderer follows. A
//! renderer loaded as a module builds these values inside its own image, which
//! a reload unmaps, so every field is owned - a `String`, a `Vec`, a number -
//! and never a `&'static str`.
//!
//! The budgets are hardware facts. The RAM and texture budgets come from a
//! heap capture taken on the board with rendering on, so they stay
//! `Option<u64>` until a board has been measured: a budget nobody has measured
//! is not the same number as a budget of zero.
//!
//! A profile never refuses anything itself. It says what it allows, and
//! [`Fallback`] says which substitute each refusal may take; whether a target
//! degrades or refuses is the target's own [`UnsupportedPolicy`].

// Standard library
use core::fmt;

// =============================================================================
// ShadingTier
// =============================================================================

/// How often the processor renderer evaluates a material's fragment shader.
///
/// The variants are declared from the cheapest to the most expensive, so the
/// derived ordering is the cost ordering and capping a request to a profile is
/// a comparison rather than a table.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ShadingTier {
    /// Once per triangle, from the triangle's first corner.
    Flat,
    /// Once per vertex, then interpolated across the triangle.
    Gouraud,
    /// Once per pixel.
    PerPixel,
}

impl ShadingTier {
    /// Every tier, cheapest first.
    pub const ALL: [ShadingTier; 3] = [
        ShadingTier::Flat,
        ShadingTier::Gouraud,
        ShadingTier::PerPixel,
    ];

    /// The name a material's `software_tier` field and the report use.
    pub fn name(self) -> &'static str {
        match self {
            ShadingTier::Flat => "flat",
            ShadingTier::Gouraud => "gouraud",
            ShadingTier::PerPixel => "per_pixel",
        }
    }

    /// The tier this name asks for, or `None` for a name no tier has.
    pub fn from_name(name: &str) -> Option<ShadingTier> {
        ShadingTier::ALL
            .into_iter()
            .find(|tier| tier.name() == name)
    }
}

impl fmt::Display for ShadingTier {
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
/// same thing in the editor, in the build and on the board. Some are allowed by
/// default and some only where a target opts in through its
/// `accept_fallbacks`, because they change the picture more than the rest.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Fallback {
    /// A tier the profile does not allow becomes the highest one it does.
    TierCapped,
    /// A skybox the profile cannot draw per pixel becomes a clear colour.
    SkyboxToClearColour,
    /// Bilinear filtering becomes nearest.
    BilinearToNearest,
    /// A texture's mipmaps are dropped and its base level is used.
    MipmapsDropped,
    /// An HDR offscreen target becomes an RGBA8 one.
    HdrToLdr,
    /// A fullscreen pass the profile cannot run is skipped.
    SkipFullscreenPass,
    /// A material whose shader needs a feature the profile lacks draws with
    /// the default shader.
    DefaultShader,
    /// A project's own shader draws with the default shader until project
    /// shaders are supported on the software renderer.
    ProjectShaderToDefault,
}

impl Fallback {
    /// Every fallback, in name order.
    pub const ALL: [Fallback; 8] = [
        Fallback::TierCapped,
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
            Fallback::TierCapped => "tier_capped",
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
    /// The opt-in ones are refused unless the target names them: they change
    /// how the frame looks, not just how exactly it is filtered.
    pub fn allowed_by_default(self) -> bool {
        match self {
            Fallback::TierCapped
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
    pub fn parse_names(names: &[String]) -> Result<Vec<Fallback>, String> {
        names
            .iter()
            .map(|name| {
                Fallback::from_name(name).ok_or_else(|| {
                    let known: Vec<&str> = Fallback::ALL.iter().map(|item| item.name()).collect();
                    format!(
                        "unknown fallback '{name}'; known names are {}",
                        known.join(", ")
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

/// The RAM a profile must leave free for everything the renderer does not own.
///
/// A heap capture measures the free heap with rendering on; the budget is what
/// is left after this reserve, which covers the panel transfer, the driver's
/// own buffers and the next allocation nobody planned for. It is subtracted
/// once, here, so every target's budget means the same thing.
///
/// Sixteen kilobytes, not sixty-four: the C6 measured 32,928 bytes free with
/// rendering on, so a 64 KiB reserve would leave every board of its size with no
/// budget at all - the reserve would describe a board nobody has rather than
/// protect the one that exists. The reserve's job is the headroom an unexpected
/// allocation needs between frames, and a quarter of what this board has left
/// does that job.
pub const HEAP_RESERVE_BYTES: u64 = 16 * 1024;

/// The free heap the ESP32-C6 reported with rendering on, as its low-water mark.
///
/// Measured on the board: `free_heap_bytes=310912` at panel-ready and
/// `embedded free heap low-water mark | free_bytes=32928` through the run, on the cube
/// with the 240x280 panel, at both tiers. The lowest figure is the one a budget
/// is taken from, because it is the worst moment rather than the best.
pub const C6_MEASURED_FREE_HEAP_BYTES: u64 = 32_928;

/// The largest contiguous run the ESP32-C6 reported with the cube, in bytes.
///
/// Measured at panel readiness, before the renderer asked for its framebuffer:
/// with the cube's mesh baked into the image the board left 278 KB contiguous,
/// which held the two 134,400-byte buffers the 240x280 panel needs. The same
/// board with an OBJ decoded at start-up left a 188 KB block instead and the
/// second buffer could not be found, so this figure belongs to the project that
/// was measured - a project that allocates before the renderer starts declares
/// its own number on top of the profile.
pub const C6_MEASURED_SURFACE_BUDGET_BYTES: u64 = 278 * 1024;

/// The RAM budget a heap capture implies.
///
/// `free_heap_bytes` is what the board reported with rendering on. The answer
/// is what the renderer may keep, and a capture smaller than the reserve leaves
/// nothing rather than wrapping around.
pub fn measured_ram_budget(free_heap_bytes: u64) -> u64 {
    free_heap_bytes.saturating_sub(HEAP_RESERVE_BYTES)
}

// =============================================================================
// Target policy and profile parts
// =============================================================================

/// What a target does with a requirement its profile cannot meet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnsupportedPolicy {
    /// Take every allowed fallback and print each one as a warning, which is
    /// what a board being iterated on wants.
    #[default]
    Degrade,
    /// Refuse everything, for a target that must match the editor exactly.
    Refuse,
}

impl UnsupportedPolicy {
    /// The name a target's `on_unsupported` field and the startup log use.
    pub fn name(self) -> &'static str {
        match self {
            UnsupportedPolicy::Degrade => "degrade",
            UnsupportedPolicy::Refuse => "refuse",
        }
    }
}

/// How a profile samples a texture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Filtering {
    /// The texel the sample lands in.
    #[default]
    Nearest,
    /// A blend of the four texels around the sample.
    Bilinear,
}

/// An offscreen colour format a profile can render into.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum OffscreenFormat {
    /// Eight bits per channel.
    Rgba8,
    /// Eight bits per channel with a floating point range.
    Rgba16f,
}

/// Where a profile keeps the bytes of an offscreen target.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OffscreenMemory {
    /// The profile allows no offscreen target at all.
    #[default]
    Unavailable,
    /// The same internal RAM the framebuffer uses.
    Internal,
    /// External PSRAM, which the framebuffer itself does not use.
    Psram,
}

/// What a profile can do about double buffering the panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DoubleBuffering {
    /// One framebuffer: the draw and the panel's transfer take turns.
    #[default]
    Unavailable,
    /// A second framebuffer in PSRAM, used when the DMA that reads it keeps up
    /// with the panel.
    PsramFramebuffer,
    /// Horizontal strips of a second buffer in internal RAM, sent to the panel
    /// while the next strip is drawn.
    InternalStrips,
}

/// How well a profile can draw a sky.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkyboxSupport {
    /// A clear colour, or a gradient of the sky's own colours.
    #[default]
    ClearOrGradient,
    /// The skybox pass, per pixel.
    PerPixel,
}

/// The shader features a profile's hardware can run.
///
/// A shader that uses a feature its target lacks is what
/// [`Fallback::DefaultShader`] exists for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShaderFeatures {
    /// `dpdx` and `dpdy`, which a 2x2 quad provides and a single-threaded
    /// column-by-column rasterizer does not.
    pub derivatives: bool,
    /// `discard`, which breaks the depth-sorted pixel loop a flat tier relies
    /// on.
    pub discard: bool,
    /// Read-only storage buffers a shader binds besides its uniforms.
    pub storage_buffers: bool,
}

// =============================================================================
// ProfileOverride
// =============================================================================

/// The single limits a target may change on top of its profile.
///
/// A board with more RAM than the profile assumes, or a panel of another size,
/// says so here instead of needing a profile of its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProfileOverride {
    /// The tier a material without its own request draws at.
    pub default_tier: Option<ShadingTier>,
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
    /// How the panel is fed: a second frame, staging bands, or neither.
    pub double_buffering: Option<DoubleBuffering>,
}

impl ProfileOverride {
    /// The override these name-and-value pairs describe.
    ///
    /// Each pair is a limit's name and its value as text, which is how a
    /// shipping bundle carries the `profile_overrides` block of the target it
    /// was generated for: the bundle holds the text the project's settings
    /// wrote, and the renderer resolves it with the same types the capability
    /// check used.
    ///
    /// # Errors
    ///
    /// Returns a message naming the limit when a name is not one of this
    /// type's, or when a value does not parse as the type it belongs to. An
    /// unknown limit is refused rather than skipped: a limit the device never
    /// applies would leave it drawing by numbers nobody chose.
    pub fn from_pairs(pairs: &[(&str, &str)]) -> Result<Self, String> {
        let mut overrides = Self::default();
        for (name, value) in pairs {
            let unparsed = || format!("`{value}` is not a value `{name}` can take");
            match *name {
                "default_tier" => {
                    overrides.default_tier = Some(
                        ShadingTier::from_name(value)
                            .ok_or_else(|| format!("`{value}` is not a shading tier"))?,
                    );
                }
                "ram_budget_bytes" => {
                    overrides.ram_budget_bytes = Some(value.parse().map_err(|_| unparsed())?);
                }
                "texture_ram_budget_bytes" => {
                    overrides.texture_ram_budget_bytes =
                        Some(value.parse().map_err(|_| unparsed())?);
                }
                "surface_budget_bytes" => {
                    overrides.surface_budget_bytes = Some(value.parse().map_err(|_| unparsed())?);
                }
                "max_extra_outputs" => {
                    overrides.max_extra_outputs = Some(value.parse().map_err(|_| unparsed())?);
                }
                "depth_bits" => {
                    overrides.depth_bits = Some(value.parse().map_err(|_| unparsed())?);
                }
                "max_resolution" => {
                    let (width, height) = value
                        .split_once('x')
                        .ok_or_else(|| format!("`{value}` is not a resolution like `240x280`"))?;
                    let size = (
                        width.parse().map_err(|_| unparsed())?,
                        height.parse().map_err(|_| unparsed())?,
                    );
                    overrides.max_resolution = Some(size);
                }
                "double_buffering" => {
                    let buffering = match *value {
                        "psram_framebuffer" => DoubleBuffering::PsramFramebuffer,
                        "internal_strips" => DoubleBuffering::InternalStrips,
                        "unavailable" => DoubleBuffering::Unavailable,
                        other => {
                            return Err(format!("`{other}` is not a way to feed a panel"));
                        }
                    };
                    overrides.double_buffering = Some(buffering);
                }
                unknown => {
                    return Err(format!(
                        "`{unknown}` is not a profile limit a target may override"
                    ));
                }
            }
        }
        Ok(overrides)
    }
}

// =============================================================================
// RenderProfile
// =============================================================================

/// What one target can draw.
///
/// The values are the design's table for each built-in board, resolved from
/// [`built_in`] and then adjusted by the target's [`ProfileOverride`]. A
/// renderer reads them, reports them as its capabilities and follows them; it
/// makes no capability decision of its own.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RenderProfile {
    /// The profile's name, as a project's settings spell it.
    pub name: String,
    /// The tiers the target can draw, cheapest first.
    pub tiers: Vec<ShadingTier>,
    /// The tier a material without its own request draws at.
    pub default_tier: ShadingTier,
    /// The kinds of pass the target can run.
    pub pass_kinds: Vec<crate::frame::PassKind>,
    /// The smallest downscale a fullscreen pass may run at: 1 for any, 2 for
    /// half resolution or less. Ignored when `pass_kinds` has no
    /// [`crate::frame::PassKind::Fullscreen`].
    pub fullscreen_downscale_at_least: u8,
    /// The offscreen colour formats the target can render into, ascending by
    /// precision; empty when it can afford no offscreen target.
    pub offscreen_formats: Vec<OffscreenFormat>,
    /// Where an offscreen target's bytes live.
    pub offscreen_memory: OffscreenMemory,
    /// Free heap for everything the renderer keeps, in bytes, once a board has
    /// been measured.
    pub ram_budget_bytes: Option<u64>,
    /// The part of the RAM budget textures may use, in bytes, once a board has
    /// been measured.
    pub texture_ram_budget_bytes: Option<u64>,
    /// The largest run of free memory the renderer's own surface must fit in, in
    /// bytes, once a board has been measured.
    ///
    /// The surface is two `u16` buffers of [`Self::max_resolution`] - the
    /// framebuffer and the depth buffer - and the renderer takes both at
    /// start-up, so both have to come out of one contiguous run. A capture at
    /// panel readiness, before the renderer asks for either, is what measures
    /// that run; a project that allocates before the renderer starts declares
    /// its own number through [`ProfileOverride::surface_budget_bytes`].
    pub surface_budget_bytes: Option<u64>,
    /// The share of the flash an image may take, in permille of the app
    /// partition: 900 for the 90% gate.
    pub flash_use_limit_permille: u16,
    /// Whether the panel can be fed from a second buffer.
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

impl RenderProfile {
    /// The highest tier this profile allows that is not above `requested`.
    ///
    /// A request the profile meets is answered unchanged. A request above its
    /// limit becomes the limit, which is [`Fallback::TierCapped`]. A request
    /// below every allowed tier becomes the cheapest allowed one, so a profile
    /// that only draws per pixel still draws.
    pub fn tier_within_limit(&self, requested: ShadingTier) -> ShadingTier {
        let mut chosen = self.tiers.iter().copied().min().unwrap_or(requested);
        for tier in self.tiers.iter().copied().filter(|tier| *tier <= requested) {
            if tier > chosen {
                chosen = tier;
            }
        }
        chosen
    }

    /// This profile with the target's single limits applied.
    ///
    /// Only the limits the override names change, and `revision` keeps the
    /// profile's own name: two targets on the same board are the same profile
    /// with different numbers.
    pub fn with_override(&self, overrides: &ProfileOverride) -> RenderProfile {
        let mut profile = self.clone();
        if let Some(tier) = overrides.default_tier {
            profile.default_tier = tier;
        }
        if let Some(budget) = overrides.ram_budget_bytes {
            profile.ram_budget_bytes = Some(budget);
        }
        if let Some(budget) = overrides.texture_ram_budget_bytes {
            profile.texture_ram_budget_bytes = Some(budget);
        }
        if let Some(budget) = overrides.surface_budget_bytes {
            profile.surface_budget_bytes = Some(budget);
        }
        if let Some(outputs) = overrides.max_extra_outputs {
            profile.max_extra_outputs = outputs;
        }
        if let Some(bits) = overrides.depth_bits {
            profile.depth_bits = bits;
        }
        if let Some(size) = overrides.max_resolution {
            profile.max_resolution = size;
        }
        if let Some(buffering) = overrides.double_buffering {
            profile.double_buffering = buffering;
        }
        profile
    }
}

// =============================================================================
// Built-in profiles
// =============================================================================

/// The names of the profiles this crate ships.
pub const BUILT_IN_PROFILE_NAMES: [&str; 4] =
    ["esp32c6", "esp32s3", "esp32s3_psram", "desktop_reference"];

/// The built-in profile with this name, or `None` when no built-in has it.
///
/// An unknown name is answered with `None` rather than a default profile: a
/// target that spells its profile wrong must be refused, not quietly drawn
/// with another board's limits.
pub fn built_in(name: &str) -> Option<RenderProfile> {
    match name {
        "esp32c6" => Some(esp32c6()),
        "esp32s3" => Some(esp32s3()),
        "esp32s3_psram" => Some(esp32s3_psram()),
        "desktop_reference" => Some(desktop_reference()),
        _ => None,
    }
}

/// The ESP32-C6: no FPU, 512 KB of RAM, and no RAM left for an offscreen
/// target once the framebuffer and the depth buffer have theirs.
///
/// Its RAM budget is the measured capture
/// ([`C6_MEASURED_FREE_HEAP_BYTES`]) with the reserve taken out, so it is a
/// number a board reported rather than one this profile guessed. The texture
/// slice of it is small on purpose: a 240x280 RGB565 texture is 134 KB, more
/// than this board has left, so textures are drawn from flash here (the
/// placement stage's own fallback) and RAM holds only what a frame packs.
pub fn esp32c6() -> RenderProfile {
    RenderProfile {
        name: "esp32c6".to_string(),
        tiers: vec![ShadingTier::Flat, ShadingTier::Gouraud],
        default_tier: ShadingTier::Flat,
        pass_kinds: vec![crate::frame::PassKind::Geometry],
        fullscreen_downscale_at_least: 1,
        offscreen_formats: Vec::new(),
        offscreen_memory: OffscreenMemory::Unavailable,
        ram_budget_bytes: Some(measured_ram_budget(C6_MEASURED_FREE_HEAP_BYTES)),
        texture_ram_budget_bytes: Some(8 * 1024),
        surface_budget_bytes: Some(C6_MEASURED_SURFACE_BUDGET_BYTES),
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

/// The ESP32-S3 without PSRAM: the C6's limits plus an FPU, so it can draw per
/// pixel when asked, and bilinear filtering.
pub fn esp32s3() -> RenderProfile {
    RenderProfile {
        name: "esp32s3".to_string(),
        tiers: ShadingTier::ALL.to_vec(),
        default_tier: ShadingTier::Gouraud,
        filtering: Filtering::Bilinear,
        // No PSRAM to hold a second frame, so the overlap this board can have is
        // the banded one: the frame is copied into two strip buffers and the
        // panel drains one while the next is filled. A board that measures
        // otherwise says so here.
        double_buffering: DoubleBuffering::InternalStrips,
        // The S3 is a different board from the C6, so nothing the C6's capture
        // measured carries over: its budgets stay unmeasured until its own
        // board reports them.
        ram_budget_bytes: None,
        texture_ram_budget_bytes: None,
        surface_budget_bytes: None,
        ..esp32c6()
    }
}

/// The ESP32-S3 with PSRAM: an offscreen target, a second framebuffer and
/// textures may live outside internal RAM, and derivatives work.
///
/// Whether the second framebuffer sits in PSRAM or in strips of internal RAM
/// depends on the rate the DMA that feeds the panel sustains, which a board
/// measures; [`DoubleBuffering::PsramFramebuffer`] is the first choice and the
/// measurement may replace it.
pub fn esp32s3_psram() -> RenderProfile {
    RenderProfile {
        name: "esp32s3_psram".to_string(),
        pass_kinds: vec![
            crate::frame::PassKind::Geometry,
            crate::frame::PassKind::Fullscreen,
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
        ..esp32s3()
    }
}

/// The desktop's processor renderer: every tier, every pass kind, an offscreen
/// target in either format, and the widest surface the renderer targets.
///
/// It draws on one thread and holds no ray tracing, so it is a device preview
/// and a reference for image comparisons rather than a shippable desktop
/// renderer.
pub fn desktop_reference() -> RenderProfile {
    RenderProfile {
        name: "desktop_reference".to_string(),
        tiers: ShadingTier::ALL.to_vec(),
        default_tier: ShadingTier::PerPixel,
        pass_kinds: vec![
            crate::frame::PassKind::Geometry,
            crate::frame::PassKind::Fullscreen,
            crate::frame::PassKind::Skybox,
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

/// One target's findings, in the order the check walked the project.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CapabilityReport {
    /// The target's name, as the project's settings spell it.
    pub target: String,
    /// The profile that target resolved to.
    pub profile: String,
    /// One finding per requirement.
    pub findings: Vec<CapabilityFinding>,
}

impl CapabilityReport {
    /// An empty report for one target and its profile.
    pub fn for_target(target: &str, profile: &RenderProfile) -> Self {
        Self {
            target: target.to_string(),
            profile: profile.name.clone(),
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
    /// Prints the report as the editor and the build read it: the target and
    /// its profile, one aligned line per finding, and, when something was
    /// refused, the count and the fact that the build stopped.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            formatter,
            "target {} (profile {})",
            self.target, self.profile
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
        let refused = self.refused_count();
        if refused > 0 {
            write!(formatter, "{refused} refused: build stopped")?;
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
        let per_pixel = match self.format {
            OffscreenFormat::Rgba8 => 4,
            OffscreenFormat::Rgba16f => 8,
        };
        u64::from(self.width) * u64::from(self.height) * per_pixel
    }
}

/// A pass a project's pipelines run.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PassRequirement {
    /// The pass, as a project-relative path.
    pub asset: String,
    /// What it draws.
    pub kind: crate::frame::PassKind,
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
    /// The tier it asks for, or `None` for the profile's default.
    pub tier: Option<ShadingTier>,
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
    /// Eight bits per channel, for a texture a board's packed formats cannot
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

/// One thing a project uses, in the vocabulary the fallback table covers.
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
    /// It is replaced by a clear colour, which is what a sky the profile
    /// cannot draw leaves.
    SkyboxToClearColour,
}

/// The tier one material draws at.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PlannedMaterial {
    /// The material, as a project-relative path.
    pub asset: String,
    /// The tier it draws at on this target.
    pub tier: ShadingTier,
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

/// What the target draws, decided once and followed by everything: the tier of
/// each material, what each pass does, how each texture is stored, and the
/// shaders to generate code for.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ResolvedPlan {
    /// The target's name.
    pub target: String,
    /// The profile it resolved to.
    pub profile: String,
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

/// One target's answer to what a project uses: the profile, the fallbacks it
/// accepts beyond the defaults, and what it does with the rest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetLimits {
    /// What the target can do.
    pub profile: RenderProfile,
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
    let pixels = u64::from(width) * u64::from(height);
    // Two buffers of one u16 per pixel.
    pixels * 4
}

impl TargetLimits {
    /// A target that takes every fallback allowed by default and warns.
    pub fn new(profile: RenderProfile) -> Self {
        Self {
            profile,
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

    /// Whether this target may take a fallback further than its default.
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
    /// Answers every requirement, in the order they were given, and produces
    /// the plan from the same walk so the two can never disagree.
    pub fn check(&self, target: &str, requirements: &[Requirement]) -> CheckResult {
        let mut report = CapabilityReport::for_target(target, &self.profile);
        let mut plan = ResolvedPlan {
            target: target.to_string(),
            profile: self.profile.name.clone(),
            ..ResolvedPlan::default()
        };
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
        self.check_surface(&mut report);
        CheckResult { report, plan }
    }

    /// The surface the target draws at: its two frame-sized buffers against the
    /// profile's surface budget.
    ///
    /// The renderer takes a framebuffer and a depth buffer, one packed RGB565
    /// `u16` and one depth `u16` per pixel, and both at start-up - so both have
    /// to come out of one contiguous run of free memory. The budget is the
    /// largest such run a board measured before the renderer asked for either,
    /// and a profile nobody has measured carries none: the bytes are reported,
    /// and nothing is refused.
    ///
    /// The rule is conservative on purpose. Two allocations can sometimes share
    /// a fragmented heap that no single run could hold whole, so this refuses a
    /// project that might have run; it never passes one that cannot.
    fn check_surface(&self, report: &mut CapabilityReport) {
        let (width, height) = self.profile.max_resolution;
        let bytes = surface_bytes(width, height);
        let detail =
            format!("{width}x{height} needs {bytes} bytes for its framebuffer and depth buffer");
        let Some(budget) = self.profile.surface_budget_bytes else {
            report.push(
                "surface",
                CapabilityOutcome::Supported,
                format!("{detail}; the profile has no contiguous run measured"),
            );
            return;
        };
        if bytes > budget {
            report.push(
                "surface",
                CapabilityOutcome::Refused,
                format!("{detail}; the profile's largest run is {budget}"),
            );
            return;
        }
        report.push(
            "surface",
            CapabilityOutcome::Supported,
            format!("{detail}; the profile's largest run is {budget}"),
        );
    }

    /// One pass: its kind, its offscreen target and how much of it the profile
    /// can hold.
    fn check_pass(
        &self,
        pass: &PassRequirement,
        report: &mut CapabilityReport,
        plan: &mut ResolvedPlan,
    ) {
        let kind_allowed = self.profile.pass_kinds.contains(&pass.kind);
        if pass.kind == crate::frame::PassKind::Skybox
            && (self.profile.skybox != SkyboxSupport::PerPixel || !kind_allowed)
        {
            let outcome = self.outcome_for(Fallback::SkyboxToClearColour);
            let passed = outcome == CapabilityOutcome::Degraded(Fallback::SkyboxToClearColour);
            plan.passes.push(PlannedPass {
                asset: pass.asset.clone(),
                outcome: if passed {
                    PassOutcome::SkyboxToClearColour
                } else {
                    PassOutcome::Skipped
                },
            });
            report.push(
                &pass.asset,
                outcome,
                "skybox pass -> clear colour (profile draws no sky per pixel)".to_string(),
            );
            return;
        }
        if pass.kind == crate::frame::PassKind::Fullscreen {
            let scale_ok =
                pass.scale <= 1.0 / f32::from(self.profile.fullscreen_downscale_at_least.max(1));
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
                        "fullscreen pass at scale {:.2}; the profile runs {}",
                        pass.scale,
                        if kind_allowed {
                            format!(
                                "them at 1/{} or less",
                                self.profile.fullscreen_downscale_at_least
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
                    "{kind:?} pass, which the profile does not run",
                    kind = pass.kind
                ),
            );
            return;
        }
        if pass.extra_outputs > self.profile.max_extra_outputs {
            plan.passes.push(PlannedPass {
                asset: pass.asset.clone(),
                outcome: PassOutcome::Skipped,
            });
            report.push(
                &pass.asset,
                CapabilityOutcome::Refused,
                format!(
                    "{} extra outputs, limit {}",
                    pass.extra_outputs, self.profile.max_extra_outputs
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

    /// An offscreen target: its format against the profile's, and its bytes
    /// against the target's RAM budget.
    fn check_offscreen(
        &self,
        target: &OffscreenTarget,
    ) -> Result<CapabilityOutcome, (CapabilityOutcome, String)> {
        let detail = format!(
            "offscreen \"{}\" {} {}x{} = {} KB",
            target.name,
            format_name(target.format),
            target.width,
            target.height,
            target.bytes() / 1024
        );
        if self.profile.offscreen_memory == OffscreenMemory::Unavailable {
            return Err((
                CapabilityOutcome::Refused,
                format!("{detail}; the profile has no offscreen memory"),
            ));
        }
        let format_allowed = self.profile.offscreen_formats.contains(&target.format);
        let mut outcome = CapabilityOutcome::Supported;
        if !format_allowed {
            if target.format == OffscreenFormat::Rgba16f
                && self
                    .profile
                    .offscreen_formats
                    .contains(&OffscreenFormat::Rgba8)
            {
                outcome = self.outcome_for(Fallback::HdrToLdr);
                if outcome == CapabilityOutcome::Refused {
                    return Err((
                        outcome,
                        format!(
                            "{detail}; the profile has no HDR target and {detail} is not accepted",
                            detail = "hdr_to_ldr"
                        ),
                    ));
                }
            } else {
                return Err((
                    CapabilityOutcome::Refused,
                    format!("{detail}; the profile allows no such format"),
                ));
            }
        }
        if let Some(budget) = self.profile.ram_budget_bytes {
            if target.bytes() > budget {
                return Err((
                    CapabilityOutcome::Refused,
                    format!("{detail}, budget {} KB", budget / 1024),
                ));
            }
        }
        Ok(outcome)
    }

    /// One material: the tier it asks for, the shader features it needs and
    /// whether its shader is the project's own.
    fn check_material(
        &self,
        material: &MaterialRequirement,
        report: &mut CapabilityReport,
        plan: &mut ResolvedPlan,
    ) {
        let mut degradations: Vec<Fallback> = Vec::new();
        let mut refused = false;
        let requested = material.tier.unwrap_or(self.profile.default_tier);
        let tier = self.profile.tier_within_limit(requested);
        if tier != requested {
            let outcome = self.outcome_for(Fallback::TierCapped);
            if outcome == CapabilityOutcome::Degraded(Fallback::TierCapped) {
                degradations.push(Fallback::TierCapped);
            } else {
                refused = true;
            }
        }
        let mut draws_with_default_shader = material.project_shader;
        if material.project_shader {
            let outcome = self.outcome_for(Fallback::ProjectShaderToDefault);
            if outcome == CapabilityOutcome::Degraded(Fallback::ProjectShaderToDefault) {
                degradations.push(Fallback::ProjectShaderToDefault);
            } else {
                refused = true;
            }
        }
        let features = &material.shader_features;
        let lacks_feature = (features.derivatives && !self.profile.shader_features.derivatives)
            || (features.discard && !self.profile.shader_features.discard)
            || (features.storage_buffers && !self.profile.shader_features.storage_buffers);
        if lacks_feature {
            let outcome = self.outcome_for(Fallback::DefaultShader);
            if outcome == CapabilityOutcome::Degraded(Fallback::DefaultShader) {
                degradations.push(Fallback::DefaultShader);
                draws_with_default_shader = true;
            } else {
                refused = true;
            }
        }
        let detail = if refused {
            format!("asks for {requested}, which this target cannot draw (profile limit {tier})")
        } else if degradations.is_empty() {
            format!("draws at {tier} as asked")
        } else {
            let applied: Vec<&str> = degradations.iter().map(|item| item.name()).collect();
            if degradations.contains(&Fallback::TierCapped) {
                format!(
                    "asks for {requested}, capped to {tier} ({})",
                    applied.join(", ")
                )
            } else {
                format!("draws at {tier} with {}", applied.join(", "))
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
            tier,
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
        if texture.filtering == Filtering::Bilinear && self.profile.filtering == Filtering::Nearest
        {
            let outcome = self.outcome_for(Fallback::BilinearToNearest);
            if outcome == CapabilityOutcome::Degraded(Fallback::BilinearToNearest) {
                filtering = Filtering::Nearest;
                degradations.push(Fallback::BilinearToNearest);
            }
        }
        let mut mipmaps = texture.mipmaps;
        if texture.mipmaps && !self.profile.mipmaps {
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
        if texture.cubemap && !self.profile.cubemaps {
            report.push(
                &texture.asset,
                CapabilityOutcome::Refused,
                "sampled as a cubemap, which the profile cannot sample".to_string(),
            );
            return;
        }
        let outcome = if degradations.is_empty() {
            CapabilityOutcome::Supported
        } else {
            // The first degradation names the finding; the others are in its
            // detail, so one texture is one line.
            CapabilityOutcome::Degraded(degradations[0])
        };
        let detail = if degradations.is_empty() {
            format!(
                "{} KB, {} as asked",
                texture.bytes / 1024,
                format_name_filtering(texture.filtering)
            )
        } else {
            let applied: Vec<&str> = degradations.iter().map(|item| item.name()).collect();
            format!("{} KB, {}", texture.bytes / 1024, applied.join(", "))
        };
        report.push(&texture.asset, outcome, detail);
    }

    /// One scene: its lights, its sky and whether it asks the target to trace
    /// rays.
    fn check_scene(&self, scene: &SceneRequirement, report: &mut CapabilityReport) {
        if scene.traced_shadows && !self.profile.ray_tracing {
            report.push(
                &scene.asset,
                CapabilityOutcome::Refused,
                "asks for traced shadows, which the profile has no ray tracing for".to_string(),
            );
            return;
        }
        if scene.traced_reflections && !self.profile.ray_tracing {
            report.push(
                &scene.asset,
                CapabilityOutcome::Refused,
                "asks for traced reflections, which the profile has no ray tracing for".to_string(),
            );
            return;
        }
        if scene.directional_lights > crate::lights::DIRECTIONAL_LIGHT_CAPACITY {
            report.push(
                &scene.asset,
                CapabilityOutcome::Refused,
                format!(
                    "{} directional lights, capacity {}",
                    scene.directional_lights,
                    crate::lights::DIRECTIONAL_LIGHT_CAPACITY
                ),
            );
            return;
        }
        if scene.skybox && self.profile.skybox != SkyboxSupport::PerPixel {
            let outcome = self.outcome_for(Fallback::SkyboxToClearColour);
            report.push(
                &scene.asset,
                outcome,
                "skybox -> clear colour (profile draws no sky per pixel)".to_string(),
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
fn format_name_filtering(filtering: Filtering) -> &'static str {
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

    /// A target's overrides are read from the pairs a bundle carries: a tier,
    /// a resolution written `WxH`, and byte counts, with an unknown limit or a
    /// value of the wrong shape refused by name.
    #[test]
    fn a_targets_overrides_are_read_from_the_pairs_a_bundle_carries() {
        let overrides = ProfileOverride::from_pairs(&[
            ("default_tier", "gouraud"),
            ("max_resolution", "240x280"),
            ("texture_ram_budget_bytes", "65536"),
            ("surface_budget_bytes", "196608"),
            ("double_buffering", "internal_strips"),
        ])
        .expect("the pairs a bundle writes");

        assert_eq!(overrides.default_tier, Some(ShadingTier::Gouraud));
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
            "a target may choose how its panel is fed, which is the measurement's answer"
        );
        assert_eq!(overrides.ram_budget_bytes, None, "unmentioned stays unset");

        let unknown = ProfileOverride::from_pairs(&[("colour_depth", "8")])
            .expect_err("a limit nothing applies is refused");
        assert!(unknown.contains("colour_depth"), "{unknown}");
        assert!(
            ProfileOverride::from_pairs(&[("default_tier", "sketchy")]).is_err(),
            "a tier that does not exist is refused"
        );
        assert!(
            ProfileOverride::from_pairs(&[("max_resolution", "240")]).is_err(),
            "a resolution needs both sides"
        );
    }

    /// The four profiles state the values the design fixes for the boards.
    #[test]
    fn the_built_in_profiles_state_what_the_design_says() {
        let c6 = esp32c6();
        assert_eq!(c6.tiers, [ShadingTier::Flat, ShadingTier::Gouraud]);
        assert_eq!(c6.default_tier, ShadingTier::Flat);
        assert!(c6.offscreen_formats.is_empty());
        assert_eq!(c6.offscreen_memory, OffscreenMemory::Unavailable);
        assert_eq!(c6.double_buffering, DoubleBuffering::Unavailable);
        assert_eq!(c6.max_extra_outputs, 0);
        assert_eq!(c6.filtering, Filtering::Nearest);
        assert!(!c6.mipmaps && !c6.cubemaps);
        assert!(!c6.shader_features.derivatives);
        assert_eq!(c6.depth_bits, 16);
        assert!(!c6.ray_tracing);

        let s3 = esp32s3();
        assert_eq!(s3.tiers, ShadingTier::ALL);
        assert_eq!(s3.default_tier, ShadingTier::Gouraud);
        assert_eq!(s3.filtering, Filtering::Bilinear);
        assert!(s3.offscreen_formats.is_empty());
        // No PSRAM for a second frame, so what the board overlaps with is the
        // banded copy of one: the panel drains a strip while the next fills.
        assert_eq!(s3.double_buffering, DoubleBuffering::InternalStrips);

        let psram = esp32s3_psram();
        assert_eq!(psram.offscreen_formats, [OffscreenFormat::Rgba8]);
        assert_eq!(psram.offscreen_memory, OffscreenMemory::Psram);
        assert_eq!(psram.double_buffering, DoubleBuffering::PsramFramebuffer);
        assert_eq!(psram.fullscreen_downscale_at_least, 2);
        assert_eq!(psram.max_extra_outputs, 2);
        assert_eq!(psram.skybox, SkyboxSupport::PerPixel);
        assert!(psram.mipmaps && psram.cubemaps);
        assert!(psram.shader_features.derivatives);

        let desktop = desktop_reference();
        assert_eq!(desktop.tiers, ShadingTier::ALL);
        assert_eq!(desktop.default_tier, ShadingTier::PerPixel);
        assert_eq!(
            desktop.offscreen_formats,
            [OffscreenFormat::Rgba8, OffscreenFormat::Rgba16f]
        );
        assert_eq!(desktop.offscreen_memory, OffscreenMemory::Internal);
        assert_eq!(desktop.max_extra_outputs, 4);
        assert_eq!(desktop.depth_bits, 32);
        assert_eq!(desktop.max_resolution, (640, 480));
        assert!(!desktop.ray_tracing);
    }

    /// Every built-in profile lists its tiers cheapest first and names a
    /// default it allows.
    /// A heap capture becomes a budget by losing the reserve, and a capture
    /// smaller than the reserve leaves no budget rather than wrapping.
    #[test]
    fn a_heap_capture_becomes_a_budget_by_losing_the_reserve() {
        assert_eq!(
            measured_ram_budget(HEAP_RESERVE_BYTES + 4096),
            4096,
            "the reserve is what a capture loses, and nothing else"
        );
        assert_eq!(
            measured_ram_budget(HEAP_RESERVE_BYTES),
            0,
            "a capture of exactly the reserve leaves nothing"
        );
        assert_eq!(
            measured_ram_budget(1024),
            0,
            "a capture under the reserve is not a negative budget"
        );
    }

    /// The C6's budgets are the numbers its own board reported: the capture
    /// minus the reserve, with a texture slice of it carved out and no larger
    /// than the whole.
    #[test]
    fn the_c6s_budgets_are_its_measured_capture() {
        let c6 = esp32c6();
        assert_eq!(
            c6.ram_budget_bytes,
            Some(C6_MEASURED_FREE_HEAP_BYTES - HEAP_RESERVE_BYTES)
        );
        assert_eq!(c6.ram_budget_bytes, Some(measured_ram_budget(32_928)));
        let texture_slice = c6.texture_ram_budget_bytes.expect("a texture slice");
        assert!(
            texture_slice <= c6.ram_budget_bytes.expect("a budget"),
            "the texture slice is part of the budget, not a second one"
        );
        assert!(
            texture_slice > 0,
            "a board whose textures are all drawn from flash still packs some texels"
        );
    }

    /// The C6's surface budget is the contiguous run its own board reported, and
    /// it holds the surface of the panel that board draws on.
    #[test]
    fn the_c6s_surface_budget_is_the_run_its_board_reported() {
        let c6 = esp32c6();
        assert_eq!(
            c6.surface_budget_bytes,
            Some(C6_MEASURED_SURFACE_BUDGET_BYTES)
        );
        // The two u16 buffers the renderer takes at start-up, at the cube's
        // 240x280 panel.
        let cube_surface: u64 = 240 * 280 * 2 * 2;
        assert!(
            C6_MEASURED_SURFACE_BUDGET_BYTES >= cube_surface,
            "the cube's {cube_surface} bytes did not fit the run {}",
            C6_MEASURED_SURFACE_BUDGET_BYTES
        );
        assert_eq!(
            desktop_reference().surface_budget_bytes,
            None,
            "a machine nobody has measured carries no contiguous run"
        );
    }

    /// A board's measured budgets stay on that board: the S3 profiles build on
    /// the C6's vocabulary but not on its capture, so they carry no budgets
    /// until an S3 reports them.
    #[test]
    fn another_boards_measurement_is_not_the_s3s() {
        for name in ["esp32s3", "esp32s3_psram"] {
            let profile = built_in(name).expect("a built-in profile");
            assert_eq!(profile.ram_budget_bytes, None, "{name} inherited a budget");
            assert_eq!(
                profile.texture_ram_budget_bytes, None,
                "{name} inherited a texture budget"
            );
            assert_eq!(
                profile.surface_budget_bytes, None,
                "{name} inherited the C6's contiguous run"
            );
        }
    }

    /// The surface the target draws at is weighed against the profile's
    /// contiguous run, so the pair of buffers that aborted a board is refused
    /// before the build instead of on the device.
    #[test]
    fn a_surface_that_cannot_fit_its_profiles_run_is_refused() {
        let recorded = RenderProfile {
            max_resolution: (240, 280),
            surface_budget_bytes: Some(188 * 1024),
            ..esp32c6()
        };
        let result = TargetLimits::new(recorded).check("board_c6", &[]);
        let finding = result.report.findings.last().expect("the surface finding");

        assert_eq!(finding.asset, "surface");
        assert_eq!(finding.outcome, CapabilityOutcome::Refused);
        assert!(
            finding.detail.contains("268800") && finding.detail.contains("192512"),
            "the finding names the bytes and the run: {}",
            finding.detail
        );
        assert!(
            result.report.is_refused(),
            "a surface that cannot fit stops the build"
        );

        let cube = RenderProfile {
            max_resolution: (240, 280),
            ..esp32c6()
        };
        let fits = TargetLimits::new(cube).check("board_c6", &[]);
        assert_eq!(
            fits.report.findings[0].outcome,
            CapabilityOutcome::Supported,
            "the panel the C6 board really draws fitted: {}",
            fits.report.findings[0].detail
        );
    }

    /// A profile nobody has measured has no run to weigh the surface against: the
    /// bytes are reported and nothing is refused.
    #[test]
    fn an_unmeasured_profile_reports_the_surface_and_refuses_nothing() {
        let result = TargetLimits::new(desktop_reference()).check("desktop", &[]);
        let finding = &result.report.findings[0];

        assert_eq!(finding.asset, "surface");
        assert_eq!(finding.outcome, CapabilityOutcome::Supported);
        assert!(
            finding.detail.contains("640x480") && finding.detail.contains("no contiguous run"),
            "the finding says what the surface needs and that nothing measured it: {}",
            finding.detail
        );
        assert!(!result.report.is_refused());
    }

    /// The surface is the last finding, so every requirement keeps the place it
    /// was given in and a report reads asset by asset.
    #[test]
    fn the_surface_finding_follows_the_requirements() {
        let result = TargetLimits::new(esp32c6()).check(
            "board_c6",
            &[Requirement::Scene(SceneRequirement {
                asset: "scenes/lit.scene".to_string(),
                directional_lights: 1,
                skybox: false,
                traced_shadows: false,
                traced_reflections: false,
            })],
        );

        let assets: Vec<&str> = result
            .report
            .findings
            .iter()
            .map(|finding| finding.asset.as_str())
            .collect();
        assert_eq!(assets, ["scenes/lit.scene", "surface"]);
    }

    #[test]
    fn every_built_in_profile_can_draw_its_default_tier() {
        for name in BUILT_IN_PROFILE_NAMES {
            let profile = built_in(name).expect("a built-in profile");
            assert!(
                profile.tiers.windows(2).all(|pair| pair[0] < pair[1]),
                "{} lists its tiers out of order",
                profile.name
            );
            assert!(
                profile.tiers.contains(&profile.default_tier),
                "{} default is not among its tiers",
                profile.name
            );
        }
        assert_eq!(built_in("esp32c3"), None);
    }

    /// A request is capped to the highest tier the profile allows.
    #[test]
    fn a_requested_tier_is_capped_to_the_highest_the_profile_allows() {
        for name in BUILT_IN_PROFILE_NAMES {
            let profile = built_in(name).expect("a built-in profile");
            for requested in ShadingTier::ALL {
                let chosen = profile.tier_within_limit(requested);
                assert!(
                    profile.tiers.contains(&chosen),
                    "{} answered {chosen} for {requested}, which it does not allow",
                    profile.name
                );
                if profile.tiers.contains(&requested) {
                    assert_eq!(
                        chosen, requested,
                        "{} capped a request it allows",
                        profile.name
                    );
                } else {
                    assert!(
                        chosen < requested,
                        "{} did not cap {requested}",
                        profile.name
                    );
                }
            }
        }
        assert_eq!(
            esp32c6().tier_within_limit(ShadingTier::PerPixel),
            ShadingTier::Gouraud
        );
        assert_eq!(
            esp32c6().tier_within_limit(ShadingTier::Flat),
            ShadingTier::Flat
        );
    }

    /// Every fallback answers to its own name, and an unknown name is refused
    /// with the name that was written.
    #[test]
    fn an_unknown_fallback_name_is_refused_with_its_name() {
        for fallback in Fallback::ALL {
            assert_eq!(Fallback::from_name(fallback.name()), Some(fallback));
        }
        let accepted =
            Fallback::parse_names(&["hdr_to_ldr".to_string(), "default_shader".to_string()])
                .expect("two known names");
        assert_eq!(accepted, [Fallback::HdrToLdr, Fallback::DefaultShader]);

        let refused = Fallback::parse_names(&["hdr_to_ldr".to_string(), "bloom".to_string()])
            .expect_err("an unknown name");
        assert!(refused.contains("bloom"), "{refused}");
        assert!(refused.contains("hdr_to_ldr"), "{refused}");
    }

    /// The opt-in fallbacks are the ones a target must name.
    #[test]
    fn the_fallbacks_that_change_the_picture_need_an_opt_in() {
        let opt_in: Vec<&str> = Fallback::ALL
            .iter()
            .filter(|fallback| !fallback.allowed_by_default())
            .map(|fallback| fallback.name())
            .collect();
        assert_eq!(
            opt_in,
            ["hdr_to_ldr", "skip_fullscreen_pass", "default_shader"]
        );
    }

    /// An override replaces the limits it names and leaves the rest alone.
    #[test]
    fn an_override_replaces_only_the_limits_it_names() {
        let c6 = esp32c6();
        let overridden = c6.with_override(&ProfileOverride {
            default_tier: Some(ShadingTier::Gouraud),
            ram_budget_bytes: Some(200 * 1024),
            ..ProfileOverride::default()
        });
        assert_eq!(overridden.default_tier, ShadingTier::Gouraud);
        assert_eq!(overridden.ram_budget_bytes, Some(200 * 1024));
        assert_eq!(overridden.tiers, c6.tiers);
        assert_eq!(overridden.name, "esp32c6");
        assert_eq!(overridden.depth_bits, c6.depth_bits);
        assert_eq!(c6.with_override(&ProfileOverride::default()), c6);
    }

    /// The report prints the target, one aligned line per finding and the
    /// refusal count.
    #[test]
    fn the_report_lists_every_finding_and_counts_its_refusals() {
        let mut report = CapabilityReport::for_target("board_c6", &esp32c6());
        report.push(
            "passes/bloom_prefilter.render_pass",
            CapabilityOutcome::Refused,
            "offscreen \"bloom_half\" RGBA16F 120x140 = 134 KB, budget 0 KB".to_string(),
        );
        report.push(
            "materials/rock.material",
            CapabilityOutcome::Degraded(Fallback::TierCapped),
            "asks for per_pixel, capped to gouraud (profile limit)".to_string(),
        );
        report.push(
            "shaders/lambert_fragment.hlsl",
            CapabilityOutcome::Supported,
            "flat tier exact on flat faces, 21 float ops per pixel".to_string(),
        );
        assert_eq!(report.refused_count(), 1);
        assert!(report.is_refused());

        let printed = report.to_string();
        let lines: Vec<&str> = printed.lines().collect();
        assert_eq!(lines[0], "target board_c6 (profile esp32c6)");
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
                "  degraded  {:<36}asks for per_pixel, capped to gouraud (profile limit)",
                "materials/rock.material"
            )
        );
        assert_eq!(
            lines[3],
            format!(
                "  ok        {:<36}flat tier exact on flat faces, 21 float ops per pixel",
                "shaders/lambert_fragment.hlsl"
            )
        );
        assert_eq!(lines[4], "1 refused: build stopped");

        let clean = CapabilityReport::for_target("desktop", &desktop_reference());
        assert!(!clean.is_refused());
        assert_eq!(
            clean.to_string(),
            "target desktop (profile desktop_reference)\n"
        );
    }

    /// A tier above the profile's limit is capped, and the plan draws at the
    /// capped tier.
    #[test]
    fn a_tier_above_the_profile_is_capped_in_the_plan() {
        let result = TargetLimits::new(esp32c6()).check(
            "board_c6",
            &[Requirement::Material(MaterialRequirement {
                asset: "materials/rock.material".to_string(),
                tier: Some(ShadingTier::PerPixel),
                shader_features: ShaderFeatures::default(),
                project_shader: false,
                shader: Some("shaders/lambert_fragment.hlsl".to_string()),
            })],
        );
        assert_eq!(
            result.report.findings[0].outcome,
            CapabilityOutcome::Degraded(Fallback::TierCapped)
        );
        assert!(result.report.findings[0]
            .detail
            .contains("capped to gouraud"));
        assert_eq!(result.plan.materials[0].tier, ShadingTier::Gouraud);
        assert_eq!(
            result.plan.shaders,
            ["shaders/lambert_fragment.hlsl".to_string()]
        );
    }

    /// A material that asks for nothing draws at the profile's default.
    #[test]
    fn a_material_that_asks_for_nothing_draws_at_the_profile_default() {
        let result = TargetLimits::new(esp32c6()).check(
            "board_c6",
            &[Requirement::Material(MaterialRequirement {
                asset: "materials/plain.material".to_string(),
                tier: None,
                shader_features: ShaderFeatures::default(),
                project_shader: false,
                shader: None,
            })],
        );
        assert_eq!(
            result.report.findings[0].outcome,
            CapabilityOutcome::Supported
        );
        assert_eq!(result.plan.materials[0].tier, ShadingTier::Flat);
        assert!(result.plan.shaders.is_empty());
    }

    /// A skybox the profile cannot draw per pixel becomes a clear colour.
    #[test]
    fn a_skybox_a_profile_cannot_draw_becomes_a_clear_colour() {
        let pass = Requirement::Pass(PassRequirement {
            asset: "passes/sky.render_pass".to_string(),
            kind: crate::frame::PassKind::Skybox,
            target: None,
            scale: 1.0,
            extra_outputs: 0,
        });
        let c6 = TargetLimits::new(esp32c6()).check("board_c6", std::slice::from_ref(&pass));
        assert_eq!(
            c6.report.findings[0].outcome,
            CapabilityOutcome::Degraded(Fallback::SkyboxToClearColour)
        );
        assert_eq!(c6.plan.passes[0].outcome, PassOutcome::SkyboxToClearColour);

        let desktop =
            TargetLimits::new(desktop_reference()).check("desktop", std::slice::from_ref(&pass));
        assert_eq!(
            desktop.report.findings[0].outcome,
            CapabilityOutcome::Supported
        );
        assert_eq!(desktop.plan.passes[0].outcome, PassOutcome::Runs);
    }

    /// A fullscreen pass the profile cannot run needs an opt-in to be skipped.
    #[test]
    fn a_fullscreen_pass_needs_an_opt_in_to_be_skipped() {
        let pass = Requirement::Pass(PassRequirement {
            asset: "passes/tonemap.render_pass".to_string(),
            kind: crate::frame::PassKind::Fullscreen,
            target: None,
            scale: 1.0,
            extra_outputs: 0,
        });
        let refused = TargetLimits::new(esp32c6()).check("board_c6", std::slice::from_ref(&pass));
        assert_eq!(
            refused.report.findings[0].outcome,
            CapabilityOutcome::Refused
        );
        assert!(refused.report.is_refused());

        let accepted = TargetLimits::new(esp32c6())
            .accepting(vec![Fallback::SkipFullscreenPass])
            .check("board_c6", std::slice::from_ref(&pass));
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
        let profile = RenderProfile {
            ram_budget_bytes: Some(64 * 1024),
            ..desktop_reference()
        };
        let result = TargetLimits::new(profile).check(
            "desktop",
            &[Requirement::Pass(PassRequirement {
                asset: "passes/bloom_prefilter.render_pass".to_string(),
                kind: crate::frame::PassKind::Fullscreen,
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

    /// An HDR target needs an opt-in and becomes RGBA8 when the profile has it.
    #[test]
    fn an_hdr_target_needs_an_opt_in() {
        let pass = Requirement::Pass(PassRequirement {
            asset: "passes/bloom.render_pass".to_string(),
            kind: crate::frame::PassKind::Fullscreen,
            target: Some(OffscreenTarget {
                name: "bloom".to_string(),
                format: OffscreenFormat::Rgba16f,
                width: 120,
                height: 120,
            }),
            scale: 0.5,
            extra_outputs: 0,
        });
        let profile = esp32s3_psram();
        let refused = TargetLimits::new(profile).check("board_s3", std::slice::from_ref(&pass));
        assert_eq!(
            refused.report.findings[0].outcome,
            CapabilityOutcome::Refused
        );

        let accepted = TargetLimits::new(esp32s3_psram())
            .accepting(vec![Fallback::HdrToLdr])
            .check("board_s3", std::slice::from_ref(&pass));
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
        let result = TargetLimits::new(esp32c6()).check(
            "board_c6",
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

    /// A shader feature the profile lacks needs an opt-in to fall back to the
    /// default shader.
    #[test]
    fn a_shader_feature_the_profile_lacks_needs_an_opt_in() {
        let material = Requirement::Material(MaterialRequirement {
            asset: "materials/glass.material".to_string(),
            tier: Some(ShadingTier::Flat),
            shader_features: ShaderFeatures {
                derivatives: true,
                ..ShaderFeatures::default()
            },
            project_shader: false,
            shader: Some("shaders/glass_fragment.hlsl".to_string()),
        });
        let refused =
            TargetLimits::new(esp32c6()).check("board_c6", std::slice::from_ref(&material));
        assert_eq!(
            refused.report.findings[0].outcome,
            CapabilityOutcome::Refused
        );

        let accepted = TargetLimits::new(esp32c6())
            .accepting(vec![Fallback::DefaultShader])
            .check("board_c6", std::slice::from_ref(&material));
        assert_eq!(
            accepted.report.findings[0].outcome,
            CapabilityOutcome::Degraded(Fallback::DefaultShader)
        );
        assert!(
            accepted.plan.shaders.is_empty(),
            "a material drawing with the default shader generates none"
        );
    }

    /// A project's own shader falls back to the default shader with a warning.
    #[test]
    fn a_project_shader_falls_back_with_a_warning() {
        let result = TargetLimits::new(esp32c6()).check(
            "board_c6",
            &[Requirement::Material(MaterialRequirement {
                asset: "materials/custom.material".to_string(),
                tier: None,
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
        let result = TargetLimits::new(esp32c6()).check(
            "board_c6",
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
                    kind: crate::frame::PassKind::Geometry,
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
        let result = TargetLimits::new(desktop_reference()).check(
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
        let result = TargetLimits::new(esp32c6())
            .with_policy(UnsupportedPolicy::Refuse)
            .check(
                "board_c6",
                &[Requirement::Material(MaterialRequirement {
                    asset: "materials/rock.material".to_string(),
                    tier: Some(ShadingTier::PerPixel),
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
            result.plan.materials[0].tier,
            ShadingTier::Gouraud,
            "the plan still says what the target would draw"
        );
    }
}
