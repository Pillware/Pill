//! The software renderer's settings: what a build declares about the device it
//! draws on, and what a project may choose.
//!
//! # Responsibilities
//!
//! - Declare [`SOFTWARE_RENDERER_SETTINGS`], the entry
//!   `modules.pill_software_renderer` in a project's settings file, as one
//!   [`ModuleSettingsSchema`].
//! - Split the entry into the choices a project may make and the capabilities
//!   only an embedded device config may state.
//!
//! # Design
//!
//! An embedded device config folder holds its renderer's numbers in `pill_software_renderer.yaml`.
//! Every key in that file is one flat setting here, so an embedded device config, a project and a
//! build target write the same names, and one resolution reads them.
//!
//! The entry is written as a constant rather than derived, because the derive
//! spells one scalar per field and a config has lists and a table. Every row
//! applies at build time. These values decide what the renderer compiles and
//! what a bundle bakes; a running frame never changes them.
//!
//! A capability is what the hardware can do. Only an embedded device may state one, so a
//! project that writes one is refused, because a project cannot give a chip a
//! feature it does not have. A choice is a value a project or a build target
//! may set to make the same embedded device draw differently.

// External crates
use pill_engine::{ModuleSettingsSchema, SettingDefault, SettingSpec};

// =============================================================================
// Constants
// =============================================================================

/// The name of the entry these settings sit in.
pub const MODULE: &str = "pill_software_renderer";

/// The default for `on_unsupported`: what a build does with something the
/// embedded device cannot draw, when neither it nor the project says.
pub const DEFAULT_ON_UNSUPPORTED: &str = "degrade";

/// The software renderer's settings, as a project's file and an embedded device config folder
/// write them.
///
/// The entry's name is written out here rather than taken from [`MODULE`]
/// because the settings index reads a schema's name from the literal. A scan of
/// the sources cannot evaluate a constant, and a schema whose name it could not
/// read would leave these settings out of the index.
pub const SOFTWARE_RENDERER_SETTINGS: ModuleSettingsSchema = ModuleSettingsSchema::new(
    "pill_software_renderer",
    &[
        SettingSpec::enabled(),
        // ---------------------------------------------------------------
        // Choices: what a project or a build target may set.
        // ---------------------------------------------------------------
        SettingSpec::new(
            "",
            "default_shading_method",
            SettingDefault::Text("flat"),
            "The shading method a material without its own request draws at: `flat`, `gouraud` or `per_pixel`.",
        )
        .with_timing(pill_engine::ApplyTiming::Build),
        SettingSpec::new(
            "",
            "max_resolution",
            SettingDefault::List(&[]),
            "The largest surface the renderer draws, as `[width, height]`. Empty takes the display's own size.",
        )
        .with_timing(pill_engine::ApplyTiming::Build),
        SettingSpec::new(
            "",
            "ram_budget_bytes",
            SettingDefault::Integer(0),
            "Free heap for everything the renderer keeps, in bytes, once an embedded device has been measured; 0 means unmeasured.",
        )
        .with_timing(pill_engine::ApplyTiming::Build),
        SettingSpec::new(
            "",
            "texture_ram_budget_bytes",
            SettingDefault::Integer(0),
            "The part of the RAM budget textures may use, in bytes; 0 means unmeasured.",
        )
        .with_timing(pill_engine::ApplyTiming::Build),
        SettingSpec::new(
            "",
            "surface_budget_bytes",
            SettingDefault::Integer(0),
            "The largest run of free memory the renderer's own surface must fit in, in bytes; 0 means unmeasured.",
        )
        .with_timing(pill_engine::ApplyTiming::Build),
        SettingSpec::new(
            "",
            "double_buffering",
            SettingDefault::Text("unavailable"),
            "How the display is fed: `psram_framebuffer` for a second whole frame, `internal_strips` for staging bands, or `unavailable`.",
        )
        .with_timing(pill_engine::ApplyTiming::Build),
        SettingSpec::new(
            "",
            "max_extra_outputs",
            SettingDefault::Integer(0),
            "How many colour outputs one pass may write beside its target.",
        )
        .with_timing(pill_engine::ApplyTiming::Build),
        SettingSpec::new(
            "",
            "depth_bits",
            SettingDefault::Integer(16),
            "How many bits the depth buffer has.",
        )
        .with_timing(pill_engine::ApplyTiming::Build),
        SettingSpec::new(
            "",
            "on_unsupported",
            SettingDefault::Text(DEFAULT_ON_UNSUPPORTED),
            "What a build does with something the embedded device cannot draw: `degrade` to a fallback, or `refuse` the build.",
        )
        .with_timing(pill_engine::ApplyTiming::Build),
        SettingSpec::new(
            "",
            "accept_fallbacks",
            SettingDefault::List(&[]),
            "The fallbacks this build accepts beyond the ones allowed by default, by name.",
        )
        .with_timing(pill_engine::ApplyTiming::Build),
        // ---------------------------------------------------------------
        // Capabilities: what the embedded device can do.
        // ---------------------------------------------------------------
        SettingSpec::new(
            "",
            "shading_methods",
            SettingDefault::List(&["flat"]),
            "The shading methods the hardware can draw, cheapest first.",
        )
        .with_embedded_device_only()
        .with_timing(pill_engine::ApplyTiming::Build),
        SettingSpec::new(
            "",
            "pass_kinds",
            SettingDefault::List(&["Geometry"]),
            "The kinds of pass the hardware can run: `Geometry`, `Fullscreen` or `Skybox`.",
        )
        .with_embedded_device_only()
        .with_timing(pill_engine::ApplyTiming::Build),
        SettingSpec::new(
            "",
            "offscreen_formats",
            SettingDefault::List(&[]),
            "The offscreen colour formats the hardware can render into, ascending by precision: `rgba8` or `rgba16f`.",
        )
        .with_embedded_device_only()
        .with_timing(pill_engine::ApplyTiming::Build),
        SettingSpec::new(
            "",
            "offscreen_memory",
            SettingDefault::Text("unavailable"),
            "Where an offscreen target's bytes live, once the embedded device has room for one.",
        )
        .with_embedded_device_only()
        .with_timing(pill_engine::ApplyTiming::Build),
        SettingSpec::new(
            "",
            "filtering",
            SettingDefault::Text("nearest"),
            "How textures are sampled: `nearest` or `bilinear`.",
        )
        .with_embedded_device_only()
        .with_timing(pill_engine::ApplyTiming::Build),
        SettingSpec::new(
            "",
            "mipmaps",
            SettingDefault::Bool(false),
            "Whether mipmaps are kept and sampled.",
        )
        .with_embedded_device_only()
        .with_timing(pill_engine::ApplyTiming::Build),
        SettingSpec::new(
            "",
            "cubemaps",
            SettingDefault::Bool(false),
            "Whether a cubemap may be sampled.",
        )
        .with_embedded_device_only()
        .with_timing(pill_engine::ApplyTiming::Build),
        SettingSpec::new(
            "",
            "skybox",
            SettingDefault::Text("clear_or_gradient"),
            "How well the sky is drawn: `clear_or_gradient` or `per_pixel`.",
        )
        .with_embedded_device_only()
        .with_timing(pill_engine::ApplyTiming::Build),
        SettingSpec::new(
            "",
            "fullscreen_downscale_at_least",
            SettingDefault::Integer(1),
            "The smallest downscale a fullscreen pass may run at: 1 for any, 2 for half resolution or less.",
        )
        .with_embedded_device_only()
        .with_timing(pill_engine::ApplyTiming::Build),
        SettingSpec::new(
            "",
            "ray_tracing",
            SettingDefault::Bool(false),
            "Whether the hardware traces rays.",
        )
        .with_embedded_device_only()
        .with_timing(pill_engine::ApplyTiming::Build),
        SettingSpec::new(
            "",
            "shader_features",
            SettingDefault::EmptyTable,
            "The shader features the hardware runs: `derivatives`, `discard` and `storage_buffers`.",
        )
        .with_embedded_device_only()
        .with_timing(pill_engine::ApplyTiming::Build),
    ],
);
