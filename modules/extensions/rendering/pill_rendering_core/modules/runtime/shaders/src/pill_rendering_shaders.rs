//! The HLSL shader sources the engine's shaders are built from, and the cooked
//! WGSL the GPU renderer embeds.
//!
//! # Responsibilities
//!
//! - Own the shader tree under `res/shaders/`: the shared headers, the built-in
//!   material stages, the simple and PBR lit stages, the post-processing stages
//!   and the sky stages.
//! - Declare that root with the asset store, so a built-in shader is imported
//!   by the path it lives at exactly as a project's shader is.
//! - Expose the cooked WGSL the GPU renderer embeds, behind the `wgsl` feature.
//!
//! # Design
//!
//! The `.hlsl` sources are the content and the `.wgsl` beside each one is this
//! crate's build product, written by `build.rs` with the same cooker the
//! development host runs. Neither renderer depends on the other's crate to
//! find its shaders, and the data crate stays free of them: it ships no
//! shaders and never links wgpu.
//!
//! The `wgsl` feature decides whether the tree is cooked and the stages
//! embedded_device: the GPU renderer turns it on, and the development host with it.
//! Without the feature the crate embeds no shader text and needs no `slangc`.
//! The software renderer, which draws the generated Rust shaders from
//! `pill_shader_generated`, does not link this crate at all.
//!
//! The root is declared rather than guessed: `declare_crate_roots` names it
//! and every file this crate promises to ship, so a file that went missing
//! stops the engine where it would otherwise leave a rendering chain unbuilt.

// Standard library
use std::path::{Path, PathBuf};

// =============================================================================
// Constants
// =============================================================================

/// The name the host and the asset store know this crate's content by.
pub const MODULE_NAME: &str = "pill_rendering_shaders";

/// The tree's root directory, `res`, resolved at build time.
const RESOURCES_DIRECTORY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/res");

/// Every source this crate promises to ship, relative to [`resources_directory`].
///
/// The store checks each one while the root is declared, so a missing file is
/// reported by name instead of surfacing later as a shader that will not
/// import.
const REQUIRED_RESOURCE_FILES: &[&str] = &[
    "shaders/ambient_occlusion/ambient_occlusion_compute.hlsl",
    "shaders/common_shaders/default_vertex.hlsl",
    "shaders/common_shaders/gbuffer_prepass_vertex.hlsl",
    "shaders/common_shaders/gbuffer_prepass_fragment.hlsl",
    "shaders/common_shaders/include/common.hlsl",
    "shaders/common_shaders/include/lit_common.hlsl",
    "shaders/common_shaders/include/octahedral.hlsl",
    "shaders/global_illumination/global_illumination_compute.hlsl",
    "shaders/global_illumination/include/probe_view.hlsl",
    "shaders/global_illumination/include/probes.hlsl",
    "shaders/global_illumination/include/triangle_trace.hlsl",
    "shaders/global_illumination/probe_view_fragment.hlsl",
    "shaders/global_illumination/probe_view_vertex.hlsl",
    "shaders/lamp_shadow/empty_tile_vertex.hlsl",
    "shaders/pbr_pipeline/include/clear_coat.hlsl",
    "shaders/pbr_pipeline/include/clustered_lights.hlsl",
    "shaders/pbr_pipeline/include/lamp_shadow.hlsl",
    "shaders/pbr_pipeline/include/pbr_material.hlsl",
    "shaders/pbr_pipeline/include/pbr_material_surface.hlsl",
    "shaders/pbr_pipeline/include/pbr_stage.hlsl",
    "shaders/pbr_pipeline/include/pbr_surface.hlsl",
    "shaders/pbr_pipeline/include/shadow_filter.hlsl",
    "shaders/pbr_pipeline/include/sun_shadow.hlsl",
    "shaders/pbr_pipeline/pbr_cutout_fragment.hlsl",
    "shaders/pbr_pipeline/pbr_cutout_fragment.hlsl.meta",
    "shaders/pbr_pipeline/pbr_fragment.hlsl",
    "shaders/pbr_pipeline/pbr_fragment.hlsl.meta",
    "shaders/pbr_pipeline/pbr_translucent_fragment.hlsl",
    "shaders/pbr_pipeline/pbr_translucent_fragment.hlsl.meta",
    "shaders/pbr_pipeline/shading_view_fragment.hlsl",
    "shaders/pbr_pipeline/surface_fragment.hlsl",
    "shaders/post_processing/bloom_composite_fragment.hlsl",
    "shaders/post_processing/bloom_composite_fragment.hlsl.meta",
    "shaders/post_processing/bloom_prefilter_fragment.hlsl",
    "shaders/post_processing/bloom_prefilter_fragment.hlsl.meta",
    "shaders/post_processing/depth_of_field_fragment.hlsl",
    "shaders/post_processing/exposure_compute.hlsl",
    "shaders/post_processing/fxaa_fragment.hlsl",
    "shaders/post_processing/fullscreen_vertex.hlsl",
    "shaders/post_processing/include/motion.hlsl",
    "shaders/post_processing/include/view_distance.hlsl",
    "shaders/post_processing/lens_fragment.hlsl",
    "shaders/post_processing/lens_fragment.hlsl.meta",
    "shaders/post_processing/motion_blur_fragment.hlsl",
    "shaders/post_processing/motion_fragment.hlsl",
    "shaders/post_processing/moved_mesh_fragment.hlsl",
    "shaders/post_processing/moved_mesh_vertex.hlsl",
    "shaders/post_processing/sharpen_fragment.hlsl",
    "shaders/post_processing/tonemap_fragment.hlsl",
    "shaders/post_processing/tonemap_fragment.hlsl.meta",
    "shaders/reflections/reflections_fragment.hlsl",
    "shaders/simple_pipeline/default_lit_fragment.hlsl",
    "shaders/simple_pipeline/default_lit_fragment.hlsl.meta",
    "shaders/skinning/skinning_compute.hlsl",
    "shaders/sky/environment_compute.hlsl",
    "shaders/sky/include/sky_common.hlsl",
    "shaders/sky/sky_cubemap_fragment.hlsl",
    "shaders/sky/sky_cubemap_fragment.hlsl.meta",
    "shaders/sky/sky_equirect_fragment.hlsl",
    "shaders/sky/sky_equirect_fragment.hlsl.meta",
    "shaders/sky/sky_vertex.hlsl",
    "shaders/sun_shadow/caster_fragment.hlsl",
    "shaders/sun_shadow/caster_vertex.hlsl",
    "shaders/sun_shadow/cutout_caster_fragment.hlsl",
    "shaders/sun_shadow/cutout_caster_vertex.hlsl",
    "shaders/builtin_shaders/include/simple_lighting.hlsl",
    "shaders/builtin_shaders/unlit_fragment.hlsl",
    "shaders/builtin_shaders/unlit_fragment.hlsl.meta",
    "shaders/builtin_shaders/lambert_fragment.hlsl",
    "shaders/builtin_shaders/lambert_fragment.hlsl.meta",
    "shaders/builtin_shaders/toon_fragment.hlsl",
    "shaders/builtin_shaders/toon_fragment.hlsl.meta",
    "materials/pill.unlit.material",
    "materials/pill.lambert.material",
    "materials/pill.toon.material",
    "materials/pill.pbr.material.bloom.prefilter",
    "materials/pill.pbr.material.bloom.composite",
    "materials/pill.pbr.material.tonemap",
    "materials/pill.pbr.material.lens",
    "profiles/pill.pbr.post_profile.default",
];

/// The extension of this crate's build products, hidden from the editor's tree
/// because a person authors the sources, not the cooked stages.
const COOKED_STAGE_EXTENSION: &str = "wgsl";

// =============================================================================
// CookedStage
// =============================================================================

/// One cooked WGSL stage: where it lives relative to `res/`, and its text.
///
/// The path is what the shader hot reload matches an edited file against; the
/// text is the copy this crate's build embedded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CookedStage {
    /// Path relative to this crate's `res/`, which is also the stage's asset
    /// path, e.g. `shaders/pbr_pipeline/pbr_fragment.wgsl`.
    pub relative_path: &'static str,
    /// The file's text as `include_str!` embedded device it when the crate was built.
    ///
    /// The test at the bottom of this file compares it with the file on disk,
    /// so a stale embed does not go unnoticed.
    pub source: &'static str,
}

/// Declares a [`CookedStage`] for a cooked file under `res/`.
///
/// One literal feeds both halves. `include_str!` embeds the file at build time
/// and the same path lets a runtime reload find it again. It has to be a macro
/// because `include_str!` accepts only a literal, never a `const`.
macro_rules! cooked_stage {
    ($(#[$attribute:meta])* $visibility:vis $name:ident, $path:literal) => {
        $(#[$attribute])*
        $visibility const $name: $crate::CookedStage = $crate::CookedStage {
            relative_path: $path,
            source: include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/res/", $path)),
        };
    };
}

#[cfg(feature = "wgsl")]
cooked_stage!(
    /// The vertex stage every lit pass starts from.
    pub DEFAULT_VERTEX, "shaders/common_shaders/default_vertex.wgsl"
);

#[cfg(feature = "wgsl")]
cooked_stage!(
    /// The vertex stage the raster G-buffer prepass draws with.
    pub GBUFFER_PREPASS_VERTEX, "shaders/common_shaders/gbuffer_prepass_vertex.wgsl"
);

#[cfg(feature = "wgsl")]
cooked_stage!(
    /// The fragment stage the raster G-buffer prepass writes its channels with.
    pub GBUFFER_PREPASS_FRAGMENT, "shaders/common_shaders/gbuffer_prepass_fragment.wgsl"
);

#[cfg(feature = "wgsl")]
cooked_stage!(
    /// The PBR frame's geometry fragment stage.
    pub PBR_FRAGMENT, "shaders/pbr_pipeline/pbr_fragment.wgsl"
);

#[cfg(feature = "wgsl")]
cooked_stage!(
    /// The PBR frame's fragment stage for a material with holes or two sides.
    pub PBR_CUTOUT_FRAGMENT, "shaders/pbr_pipeline/pbr_cutout_fragment.wgsl"
);

#[cfg(feature = "wgsl")]
cooked_stage!(
    /// The PBR frame's fragment stage for a material that shows what is behind it.
    pub PBR_TRANSLUCENT_FRAGMENT, "shaders/pbr_pipeline/pbr_translucent_fragment.wgsl"
);

#[cfg(feature = "wgsl")]
cooked_stage!(
    /// The simple pipeline's lit fragment stage.
    pub DEFAULT_LIT_FRAGMENT, "shaders/simple_pipeline/default_lit_fragment.wgsl"
);

#[cfg(feature = "wgsl")]
cooked_stage!(
    /// The vertex stage a fullscreen pass draws its oversized triangle with.
    pub FULLSCREEN_VERTEX, "shaders/post_processing/fullscreen_vertex.wgsl"
);

#[cfg(feature = "wgsl")]
cooked_stage!(
    /// Bloom's prefilter fragment stage.
    pub BLOOM_PREFILTER_FRAGMENT, "shaders/post_processing/bloom_prefilter_fragment.wgsl"
);

#[cfg(feature = "wgsl")]
cooked_stage!(
    /// Bloom's composite fragment stage.
    pub BLOOM_COMPOSITE_FRAGMENT, "shaders/post_processing/bloom_composite_fragment.wgsl"
);

#[cfg(feature = "wgsl")]
cooked_stage!(
    /// The lens (distortion, chromatic aberration and vignette) fragment stage.
    pub LENS_FRAGMENT, "shaders/post_processing/lens_fragment.wgsl"
);

#[cfg(feature = "wgsl")]
cooked_stage!(
    /// The tonemap fragment stage.
    pub TONEMAP_FRAGMENT, "shaders/post_processing/tonemap_fragment.wgsl"
);

#[cfg(feature = "wgsl")]
cooked_stage!(
    /// The sky vertex stage.
    pub SKY_VERTEX, "shaders/sky/sky_vertex.wgsl"
);

#[cfg(feature = "wgsl")]
cooked_stage!(
    /// The cubemap sky fragment stage.
    pub SKY_CUBEMAP_FRAGMENT, "shaders/sky/sky_cubemap_fragment.wgsl"
);

#[cfg(feature = "wgsl")]
cooked_stage!(
    /// The equirectangular sky fragment stage.
    pub SKY_EQUIRECT_FRAGMENT, "shaders/sky/sky_equirect_fragment.wgsl"
);

#[cfg(feature = "wgsl")]
cooked_stage!(
    /// The unlit built-in fragment stage.
    pub UNLIT_FRAGMENT, "shaders/builtin_shaders/unlit_fragment.wgsl"
);

#[cfg(feature = "wgsl")]
cooked_stage!(
    /// The lambert built-in fragment stage.
    pub LAMBERT_FRAGMENT, "shaders/builtin_shaders/lambert_fragment.wgsl"
);

#[cfg(feature = "wgsl")]
cooked_stage!(
    /// The toon built-in fragment stage.
    pub TOON_FRAGMENT, "shaders/builtin_shaders/toon_fragment.wgsl"
);

// =============================================================================
// Modules
// =============================================================================

/// The built-in pipelines' installers and the shaders they import.
#[cfg(feature = "wgsl")]
pub mod pipelines;

/// The uniform-block layouts the shaders read, mirrored from their HLSL
/// headers.
pub mod layouts;

// =============================================================================
// Free Functions
// =============================================================================

/// The `res` directory of this crate, where the sources and the cooked stages
/// live.
///
/// A program or a test that needs a file under `res/` joins it here, so the
/// directory's layout is written once.
pub fn resources_directory() -> PathBuf {
    Path::new(RESOURCES_DIRECTORY).to_path_buf()
}

/// Declares the read-only asset root this crate's shaders live under.
///
/// A renderer calls this while it registers, beside the data crate's own
/// `declare_crate_roots`, so the store answers `shaders/...` by path for the
/// shaders it draws and the host can find the headers a project shader
/// includes. Declaring the same root again is what a reload does, and it
/// changes nothing.
///
/// The rendering chain this crate installs imports the default material the data crate
/// ships, so the data crate's root is declared here too: a caller that declares
/// this crate's root has everything the rendering chain reads.
///
/// # Panics
///
/// Panics when `res` exists but one of the files this crate promises to ship
/// is missing; the message names the module and the path. It passes on the same
/// panic from `pill_rendering::declare_crate_roots` when a file in the data
/// crate's tree is missing.
pub fn declare_crate_roots() {
    let resources_directory = Path::new(RESOURCES_DIRECTORY);
    if resources_directory.is_dir() {
        pill_engine::asset_store::declare_module_root_hiding(
            MODULE_NAME,
            resources_directory,
            REQUIRED_RESOURCE_FILES,
            &[COOKED_STAGE_EXTENSION],
        );
    }
    pill_rendering::declare_crate_roots();
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(all(test, feature = "wgsl"))]
mod tests {
    use super::*;

    /// Every embedded stage is the file it names, so a path typo cannot hide
    /// behind an `include_str!` of some other file.
    #[test]
    fn every_embedded_stage_is_the_file_it_names() {
        let resources_directory = resources_directory();
        for stage in [
            DEFAULT_VERTEX,
            GBUFFER_PREPASS_VERTEX,
            GBUFFER_PREPASS_FRAGMENT,
            PBR_FRAGMENT,
            PBR_CUTOUT_FRAGMENT,
            PBR_TRANSLUCENT_FRAGMENT,
            DEFAULT_LIT_FRAGMENT,
            FULLSCREEN_VERTEX,
            BLOOM_PREFILTER_FRAGMENT,
            BLOOM_COMPOSITE_FRAGMENT,
            LENS_FRAGMENT,
            TONEMAP_FRAGMENT,
            SKY_VERTEX,
            SKY_CUBEMAP_FRAGMENT,
            SKY_EQUIRECT_FRAGMENT,
            UNLIT_FRAGMENT,
            LAMBERT_FRAGMENT,
            TOON_FRAGMENT,
        ] {
            let file_text = std::fs::read_to_string(resources_directory.join(stage.relative_path))
                .unwrap_or_else(|error| panic!("{}: {error}", stage.relative_path));
            assert_eq!(file_text, stage.source, "{}", stage.relative_path);
        }
    }

    /// Every file the root promises is on disk, so declaring the root in a
    /// running engine cannot panic for a reason a test could have caught.
    #[test]
    fn every_required_file_exists() {
        let resources_directory = resources_directory();
        for relative_path in REQUIRED_RESOURCE_FILES {
            assert!(
                resources_directory.join(relative_path).is_file(),
                "{relative_path} is missing"
            );
        }
    }
}
