//! Test-only fixtures: the configs the renderer's tests draw under.
//!
//! # Responsibilities
//!
//! - Provide one config for each embedded device config shape the renderer must handle: an
//!   embedded device that can barely draw, one with a floating point unit, and
//!   one with PSRAM.
//! - Provide [`desktop_reference`], a config with every shading method, every
//!   pass kind and no measured budget, so a test can exercise the renderer
//!   without the embedded device's limits getting in the way.
//!
//! # Design
//!
//! An embedded device config's numbers live in its `pill_software_renderer.yaml`,
//! because an embedded device is what they describe. The desktop reference belongs to no embedded device: no
//! embedded device config folder carries it and no build ships it, so it lives here
//! beside the tests that need a target that refuses nothing. Its numbers allow
//! every shading method, every pass kind and an offscreen target in either format.

// External crates
use pill_software_renderer_config::{
    DoubleBuffering, Filtering, OffscreenFormat, OffscreenMemory, ShaderFeatures, ShadingMethod,
    SkyboxSupport, SoftwareRendererConfig,
};

// =============================================================================
// Fixtures
// =============================================================================

/// An embedded device with no floating point unit: flat and Gouraud shading, geometry
/// passes only, no offscreen target, and budgets no embedded device was measured for.
///
/// The narrow embedded device describes one shape the renderer must handle, the one that
/// can barely draw. Its numbers are round on purpose, because what a real embedded device
/// draws with lives in its own `pill_software_renderer.yaml`, not in a test.
pub(crate) fn narrow_config() -> SoftwareRendererConfig {
    SoftwareRendererConfig {
        name: "narrow".to_string(),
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

/// The narrow embedded device plus a floating point unit: every shading method, bilinear
/// filtering, a second framebuffer in horizontal strips of internal RAM, and no
/// measured budget.
pub(crate) fn floating_point_config() -> SoftwareRendererConfig {
    SoftwareRendererConfig {
        name: "floating_point".to_string(),
        shading_methods: ShadingMethod::ALL.to_vec(),
        default_shading_method: ShadingMethod::Gouraud,
        filtering: Filtering::Bilinear,
        double_buffering: DoubleBuffering::InternalStrips,
        ram_budget_bytes: None,
        texture_ram_budget_bytes: None,
        surface_budget_bytes: None,
        ..narrow_config()
    }
}

/// An embedded device with PSRAM: an RGBA8 offscreen target in PSRAM, a second framebuffer
/// there, mipmaps, cubemaps, and the three shader features (derivatives, discard
/// and storage buffers).
pub(crate) fn psram_config() -> SoftwareRendererConfig {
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

/// The desktop's processor renderer: every shading method, every pass kind, an
/// offscreen target in either format, and the widest surface the renderer
/// targets.
///
/// It draws on one thread and does no ray tracing, so it serves as a preview of
/// the target device and as a reference for image comparisons, not as a desktop
/// renderer to ship.
pub(crate) fn desktop_reference() -> SoftwareRendererConfig {
    SoftwareRendererConfig {
        name: "desktop_reference".to_string(),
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
