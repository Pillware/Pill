//! The post-processing half of the PBR frame, from bloom to the lens pass that
//! writes the surface.
//!
//! # Responsibilities
//!
//! - Declare the four fullscreen passes the frame ends with, and the shaders
//!   they draw through ([`install`]).
//! - Ship one default material per shader, and the profile that lists them, so
//!   the rendering chain's look and a scene's are the same kind of value.
//! - Own the offscreen target names the passes hand between each other, and the
//!   generated grain tile the last one samples.
//!
//! # Design
//!
//! Four passes in a row, each reading a target an earlier pass wrote:
//!
//! ```text
//! bloom      reads hdr         → bloom    what is brighter than the threshold, at half size
//! composite  reads hdr, bloom  → lit      bloom added back over the lit image
//! tonemap    reads lit         → ldr      the range brought down for the display
//! lens       reads ldr         → surface  grain, grade and vignette
//! ```
//!
//! The first of them reads [`HDR_TARGET`], which the frame's geometry pass
//! writes. That name is declared here rather than there because the passes that
//! consume it live here, and the geometry pass only writes it.
//!
//! # Where the shaders are
//!
//! In the shared crate's `res/shaders/post_processing/` live the fullscreen
//! vertex stage each pass here draws through, and the four fragment stages. The
//! fragment stages `#include` nothing. The vertex stage includes
//! `common.hlsl`, which lives in `res/shaders/common_shaders/include/` of the
//! same crate.

// Standard library
use std::path::Path;

// External crates
use pill_engine::{AssetGuid, AssetManager, Handle};
use pill_rendering::{
    Material, PassKind, PassTarget, PostProcessProfile, RenderPass, Texture, TextureType,
};

// Current crate
use crate::pipelines::ShaderSourceRecord;

// =============================================================================
// Constants
// =============================================================================

/// Name of the target the frame's geometry pass writes, and the first pass here
/// reads.
pub(super) const HDR_TARGET: &str = "hdr";
/// Target the prefilter writes and the composite reads.
const BLOOM_TARGET: &str = "bloom";
/// Target the composite writes and the tonemap reads.
const LIT_TARGET: &str = "lit";
/// Target the tonemap writes and the lens pass reads.
const LDR_TARGET: &str = "ldr";

/// Asset name of the generated grain tile.
pub const GRAIN_TEXTURE_NAME: &str = "pill.pbr.grain";

/// The cooked fullscreen vertex stage every pass here draws through.
const FULLSCREEN_VERTEX: &str = "shaders/post_processing/fullscreen_vertex.wgsl";

/// The bloom prefilter's fragment stage, named twice. One name is the `.hlsl`
/// source path it is imported from, the other the cooked file beside it.
const PREFILTER_SHADER: &str = "shaders/post_processing/bloom_prefilter_fragment.hlsl";
const PREFILTER_FRAGMENT: &str = "shaders/post_processing/bloom_prefilter_fragment.wgsl";
/// The bloom prefilter shader's guid, which its meta repeats.
const PREFILTER_GUID: AssetGuid = AssetGuid::from_name("pill.pbr.shader.bloom.prefilter");

/// The bloom composite's fragment stage.
const COMPOSITE_SHADER: &str = "shaders/post_processing/bloom_composite_fragment.hlsl";
const COMPOSITE_FRAGMENT: &str = "shaders/post_processing/bloom_composite_fragment.wgsl";
/// The bloom composite shader's guid, which its meta repeats.
const COMPOSITE_GUID: AssetGuid = AssetGuid::from_name("pill.pbr.shader.bloom.composite");

/// The tonemap's fragment stage.
const TONEMAP_SHADER: &str = "shaders/post_processing/tonemap_fragment.hlsl";
const TONEMAP_FRAGMENT: &str = "shaders/post_processing/tonemap_fragment.wgsl";
/// The tonemap shader's guid, which its meta repeats.
const TONEMAP_GUID: AssetGuid = AssetGuid::from_name("pill.pbr.shader.tonemap");

/// The lens pass's fragment stage.
const LENS_SHADER: &str = "shaders/post_processing/lens_fragment.hlsl";
const LENS_FRAGMENT: &str = "shaders/post_processing/lens_fragment.wgsl";
/// The lens shader's guid, which its meta repeats.
const LENS_GUID: AssetGuid = AssetGuid::from_name("pill.pbr.shader.lens");

/// The shader assets [`install`] creates, and the files each is built from.
pub const SHADER_SOURCES: &[ShaderSourceRecord] = &[
    ShaderSourceRecord {
        shader_asset_name: PREFILTER_SHADER,
        vertex_path: FULLSCREEN_VERTEX,
        fragment_path: PREFILTER_FRAGMENT,
    },
    ShaderSourceRecord {
        shader_asset_name: COMPOSITE_SHADER,
        vertex_path: FULLSCREEN_VERTEX,
        fragment_path: COMPOSITE_FRAGMENT,
    },
    ShaderSourceRecord {
        shader_asset_name: TONEMAP_SHADER,
        vertex_path: FULLSCREEN_VERTEX,
        fragment_path: TONEMAP_FRAGMENT,
    },
    ShaderSourceRecord {
        shader_asset_name: LENS_SHADER,
        vertex_path: FULLSCREEN_VERTEX,
        fragment_path: LENS_FRAGMENT,
    },
];

/// Asset name of the bloom prefilter pass.
const BLOOM_PASS: &str = "pill.pbr.pass.bloom";
/// Asset name of the bloom composite pass.
const COMPOSITE_PASS: &str = "pill.pbr.pass.bloom.composite";
/// Asset name of the tonemap pass.
const TONEMAP_PASS: &str = "pill.pbr.pass.tonemap";
/// Asset name of the lens pass.
const LENS_PASS: &str = "pill.pbr.pass.lens";

// =============================================================================
// The Default Materials
// =============================================================================

// Every look value lives in a shipped `.material` file, one per shader, so a
// scene can copy a file, change the numbers in it, and hand the copy to its
// profile. The passes below start from those same materials, so the rendering chain's
// own look and a scene's look are one set of values, not two.

/// The default material the bloom prefilter pass starts from.
pub const BLOOM_PREFILTER_MATERIAL: &str = "materials/pill.pbr.material.bloom.prefilter";
/// The default material the bloom composite pass starts from.
pub const BLOOM_COMPOSITE_MATERIAL: &str = "materials/pill.pbr.material.bloom.composite";
/// The default material the tonemap pass starts from.
pub const TONEMAP_MATERIAL: &str = "materials/pill.pbr.material.tonemap";
/// The default material the lens pass starts from.
pub const LENS_MATERIAL: &str = "materials/pill.pbr.material.lens";

/// The profile that lists those four materials, as a scene's starting look.
pub const DEFAULT_PROFILE: &str = "profiles/pill.pbr.post_profile.default";

/// The guid the shipped profile's header declares.
///
/// A literal, like the sky material's: a guid is an asset's identity, and one
/// derived from a path would follow whatever file took that path later.
pub const DEFAULT_PROFILE_GUID: AssetGuid = AssetGuid::new(0xf5e8abc6b3d45e6f7081920314253647);

/// Edge of the grain tile, in texels.
///
/// The square tile is generated at this size, so one number sets both sides.
/// The lens pass also receives the size as a parameter, so the shader can map
/// screen pixels into the tile without repeating a literal of its own. The
/// shipped lens material carries the same number; a test keeps the two equal.
const GRAIN_TILE_SIZE: u32 = 256;

// =============================================================================
// Installed Post-Processing
// =============================================================================

/// What [`install`] leaves in the store: the frame's passes and the look a
/// scene starts from.
pub struct InstalledPostProcessing {
    /// The passes, in the order the frame runs them.
    pub passes: Vec<Handle<RenderPass>>,
    /// The shipped profile, which names the default material of every pass.
    pub profile: Handle<PostProcessProfile>,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Installs the four post-processing passes and the profile a scene starts
/// from.
///
/// The passes come back in the order the frame runs them, each carrying the
/// values of its shipped default material. The grain tile the last pass samples
/// is not returned, because the lens pass already holds that texture, and a
/// second handle would let the two disagree.
///
/// A store that already holds all four passes gets the same handles back
/// instead of a second copy, so this is safe to call once per generation.
///
/// # Errors
///
/// Returns an error when a name it stores under already belongs to a live
/// asset, when a shader's source or `.hlsl.meta` will not load, or when a
/// shipped material or the profile will not import.
///
/// # Panics
///
/// Panics when a shader's `.hlsl.meta` is missing or does not declare the guid
/// its constant here holds; see
/// [`import_shader`](crate::pipelines::import_shader).
pub fn install(
    assets: &mut AssetManager,
) -> Result<InstalledPostProcessing, Box<dyn std::error::Error>> {
    // Step 1: Import the four shader stages first. A material file names its
    // shader by guid, so a material imported before that shader exists would
    // resolve to no shader at all.
    let prefilter_shader_handle =
        crate::pipelines::create_shader_from_file(assets, PREFILTER_SHADER, PREFILTER_GUID)?;
    let composite_shader_handle =
        crate::pipelines::create_shader_from_file(assets, COMPOSITE_SHADER, COMPOSITE_GUID)?;
    let tonemap_shader_handle =
        crate::pipelines::create_shader_from_file(assets, TONEMAP_SHADER, TONEMAP_GUID)?;
    let lens_shader_handle =
        crate::pipelines::create_shader_from_file(assets, LENS_SHADER, LENS_GUID)?;

    // Step 2: Import the material each pass starts from, then the profile that
    // lists them. Importing is what a project does with a material file of its
    // own, so the rendering chain's look and a scene's are the same kind of value.
    let bloom_prefilter_material = import_material(assets, BLOOM_PREFILTER_MATERIAL)?;
    let bloom_composite_material = import_material(assets, BLOOM_COMPOSITE_MATERIAL)?;
    let tonemap_material = import_material(assets, TONEMAP_MATERIAL)?;
    let lens_material = import_material(assets, LENS_MATERIAL)?;
    let profile = import_profile(assets)?;

    // Step 3: Hand back the passes when the store already holds all four.
    if let (
        Some(bloom_pass_handle),
        Some(composite_pass_handle),
        Some(tonemap_pass_handle),
        Some(lens_pass_handle),
    ) = (
        assets.handle_by_name::<RenderPass>(BLOOM_PASS),
        assets.handle_by_name::<RenderPass>(COMPOSITE_PASS),
        assets.handle_by_name::<RenderPass>(TONEMAP_PASS),
        assets.handle_by_name::<RenderPass>(LENS_PASS),
    ) {
        return Ok(InstalledPostProcessing {
            passes: vec![
                bloom_pass_handle,
                composite_pass_handle,
                tonemap_pass_handle,
                lens_pass_handle,
            ],
            profile,
        });
    }

    // Step 4: Generate the grain tile the lens pass samples. The pattern only
    // has to make neighbouring texels differ, not be random, and generating it
    // keeps a binary out of the repository.
    let grain_texture_handle = assets.add_named(GRAIN_TEXTURE_NAME, grain_texture())?;

    // Step 5: Build the four passes in the order the frame runs them. Each one
    // takes its values from its default material, so a pass that no scene
    // overrides draws exactly what the shipped file says.
    let mut bloom_pass = RenderPass::new(BLOOM_PASS)
        .with_shader(prefilter_shader_handle)
        .with_kind(PassKind::Fullscreen)
        .with_input("hdr", HDR_TARGET)
        .with_target(PassTarget::Offscreen(BLOOM_TARGET.to_owned()))
        // Half the surface on each side costs a quarter of the pixels, and that
        // saving is why a pass can ask for its own target scale.
        .with_target_scale(2)
        .with_order(1);
    apply_material_look(&mut bloom_pass, assets, bloom_prefilter_material)?;
    let bloom_pass_handle =
        assets.add_named_with_guid(BLOOM_PASS, AssetGuid::from_name(BLOOM_PASS), bloom_pass)?;

    let mut composite_pass = RenderPass::new(COMPOSITE_PASS)
        .with_shader(composite_shader_handle)
        .with_kind(PassKind::Fullscreen)
        .with_input("hdr", HDR_TARGET)
        .with_input("bloom", BLOOM_TARGET)
        .with_target(PassTarget::Offscreen(LIT_TARGET.to_owned()))
        .with_order(2);
    apply_material_look(&mut composite_pass, assets, bloom_composite_material)?;
    let composite_pass_handle = assets.add_named_with_guid(
        COMPOSITE_PASS,
        AssetGuid::from_name(COMPOSITE_PASS),
        composite_pass,
    )?;

    let mut tonemap_pass = RenderPass::new(TONEMAP_PASS)
        .with_shader(tonemap_shader_handle)
        .with_kind(PassKind::Fullscreen)
        .with_input("hdr", LIT_TARGET)
        .with_target(PassTarget::Offscreen(LDR_TARGET.to_owned()))
        .with_order(3);
    apply_material_look(&mut tonemap_pass, assets, tonemap_material)?;
    let tonemap_pass_handle = assets.add_named_with_guid(
        TONEMAP_PASS,
        AssetGuid::from_name(TONEMAP_PASS),
        tonemap_pass,
    )?;

    // The last pass writes the surface, so the rendering chain ends here. Its grain tile
    // is the pass's own texture, not the material's: a material supplies the
    // values, and the pass supplies what earlier passes wrote.
    let mut lens_pass = RenderPass::new(LENS_PASS)
        .with_shader(lens_shader_handle)
        .with_kind(PassKind::Fullscreen)
        .with_input("source", LDR_TARGET)
        .with_texture("grain", grain_texture_handle)
        .with_target(PassTarget::Surface)
        .with_order(4);
    apply_material_look(&mut lens_pass, assets, lens_material)?;
    let lens_pass_handle =
        assets.add_named_with_guid(LENS_PASS, AssetGuid::from_name(LENS_PASS), lens_pass)?;

    Ok(InstalledPostProcessing {
        passes: vec![
            bloom_pass_handle,
            composite_pass_handle,
            tonemap_pass_handle,
            lens_pass_handle,
        ],
        profile,
    })
}

/// Imports the material a shipped file names, or hands back the one the store
/// already holds.
fn import_material(
    assets: &mut AssetManager,
    path: &str,
) -> Result<Handle<Material>, Box<dyn std::error::Error>> {
    if let Some(material) = assets.handle_by_name::<Material>(path) {
        return Ok(material);
    }
    Ok(assets
        .import_standalone_asset::<Material>(Path::new(path))
        .map_err(|error| {
            format!(
                "module '{}' requires its resource '{path}', which did not import: {error}",
                crate::MODULE_NAME
            )
        })?
        .handle)
}

/// Imports the profile a scene starts from, or hands back the one the store
/// already holds.
fn import_profile(
    assets: &mut AssetManager,
) -> Result<Handle<PostProcessProfile>, Box<dyn std::error::Error>> {
    if let Some(profile) = assets.handle_by_name::<PostProcessProfile>(DEFAULT_PROFILE) {
        return Ok(profile);
    }
    let imported = assets
        .import_standalone_asset::<PostProcessProfile>(Path::new(DEFAULT_PROFILE))
        .map_err(|error| {
            format!(
                "module '{}' requires its resource '{DEFAULT_PROFILE}', which did not import: {error}",
                crate::MODULE_NAME
            )
        })?;
    Ok(imported.handle)
}

/// Copies a material's values onto the pass that starts from it.
///
/// The pass keeps its own textures: a material supplies what its shader reads,
/// and the pass supplies the pictures earlier passes wrote.
fn apply_material_look(
    pass: &mut RenderPass,
    assets: &AssetManager,
    material: Handle<Material>,
) -> Result<(), Box<dyn std::error::Error>> {
    let material = assets.get(material).ok_or_else(|| {
        format!(
            "pass '{}' needs its default material, which did not import",
            pass.name
        )
    })?;
    pass.parameters = material.parameters.clone();
    Ok(())
}

/// A [`GRAIN_TILE_SIZE`] square grain tile, generated rather than shipped.
///
/// Each texel gets a level from an integer hash. Neighbouring texels only have
/// to differ, not be truly random, so this builds the tile at install time and
/// the crate needs no binary for it.
fn grain_texture() -> Texture {
    const SIZE: u32 = GRAIN_TILE_SIZE;
    let mut rgba_bytes = Vec::with_capacity((SIZE * SIZE * 4) as usize);

    for y in 0..SIZE {
        for x in 0..SIZE {
            // A cheap integer hash standing in for noise.
            let mut hash = x.wrapping_mul(0x9E37_79B9) ^ y.wrapping_mul(0x85EB_CA6B);
            hash ^= hash >> 15;
            hash = hash.wrapping_mul(0x2545_F491);
            hash ^= hash >> 13;
            let noise_level = (hash & 0xFF) as u8;
            rgba_bytes.extend_from_slice(&[noise_level, noise_level, noise_level, 255]);
        }
    }

    Texture::from_rgba(
        GRAIN_TEXTURE_NAME,
        TextureType::Color,
        rgba_bytes,
        SIZE,
        SIZE,
    )
    .expect("the tile is SIZE x SIZE RGBA")
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    use pill_rendering::MaterialParameter;

    /// Every pass starts from its own shipped material: the values and the
    /// shader are the material's, so the rendering chain's look and a scene's look are
    /// one set of values.
    #[test]
    fn every_installed_pass_carries_its_shipped_material() {
        let mut assets = AssetManager::new();
        crate::declare_crate_roots();
        let installed = install(&mut assets).expect("a free name");

        for (pass_handle, material_path) in [
            (installed.passes[0], BLOOM_PREFILTER_MATERIAL),
            (installed.passes[1], BLOOM_COMPOSITE_MATERIAL),
            (installed.passes[2], TONEMAP_MATERIAL),
            (installed.passes[3], LENS_MATERIAL),
        ] {
            let pass = assets.get(pass_handle).expect("the pass");
            let material = assets
                .get_by_name::<Material>(material_path)
                .unwrap_or_else(|| panic!("{material_path} is not installed"));
            assert_eq!(pass.shader, material.shader, "{material_path}");
            assert_eq!(
                pass.parameters, material.parameters,
                "pass '{}' draws with {material_path}'s values",
                pass.name
            );
        }
    }

    /// The tonemap material carries the curve's art-facing values as their own
    /// named slots. The two constants the curve needs are not there: the
    /// fragment stage solves them from these five.
    #[test]
    fn the_tonemap_material_carries_the_values_its_shader_turns_into_a_curve() {
        let mut assets = AssetManager::new();
        crate::declare_crate_roots();
        install(&mut assets).expect("a free name");
        let tonemap = assets
            .get_by_name::<Material>(TONEMAP_MATERIAL)
            .expect("the tonemap material");

        for slot in [
            "contrast",
            "shoulder",
            "hdr_max",
            "mid_grey_in",
            "mid_grey_out",
        ] {
            assert!(
                matches!(
                    tonemap.parameters.get(slot),
                    Some(MaterialParameter::Scalar(_))
                ),
                "`{slot}` is {:?}",
                tonemap.parameters.get(slot)
            );
        }
        assert!(
            !tonemap.parameters.contains_key("b") && !tonemap.parameters.contains_key("c"),
            "the curve's constants are the shader's, not the material's"
        );
    }

    /// The lens material names every value the shader reads, and its grain
    /// tile size is the size of the tile this module generates.
    #[test]
    fn the_lens_material_names_every_value_and_the_tile_it_samples() {
        let mut assets = AssetManager::new();
        crate::declare_crate_roots();
        install(&mut assets).expect("a free name");
        let lens = assets
            .get_by_name::<Material>(LENS_MATERIAL)
            .expect("the lens material");

        for slot in [
            "barrel_k1",
            "vignette_strength",
            "chromatic_aberration",
            "gamma_red",
            "gamma_green",
            "gamma_blue",
            "grade_edge0",
            "grade_edge1",
            "grade_mix",
            "grain_amplitude",
            "grain_pixels_per_texel",
            "grain_tile_size",
        ] {
            assert!(
                matches!(
                    lens.parameters.get(slot),
                    Some(MaterialParameter::Scalar(_))
                ),
                "`{slot}` is {:?}",
                lens.parameters.get(slot)
            );
        }
        assert_eq!(
            lens.parameters.get("grain_tile_size"),
            Some(&MaterialParameter::Scalar(GRAIN_TILE_SIZE as f32)),
            "the material and the generated tile agree on the tile's edge"
        );
    }

    /// The shipped profile lists the four materials, in the order the frame
    /// runs the passes, and answers to the guid its file declares.
    #[test]
    fn the_shipped_profile_lists_the_four_materials() {
        let mut assets = AssetManager::new();
        crate::declare_crate_roots();
        let installed = install(&mut assets).expect("a free name");

        let profile = assets.get(installed.profile).expect("the profile");
        let names: Vec<&str> = profile
            .materials
            .iter()
            .map(|entry| {
                assets
                    .get(entry.material)
                    .unwrap_or_else(|| panic!("{:?} is not installed", entry.material))
                    .name
                    .as_str()
            })
            .collect();
        assert_eq!(
            names,
            vec![
                BLOOM_PREFILTER_MATERIAL,
                BLOOM_COMPOSITE_MATERIAL,
                TONEMAP_MATERIAL,
                LENS_MATERIAL,
            ]
        );
        assert_eq!(
            assets.guid_of(installed.profile),
            Some(DEFAULT_PROFILE_GUID),
            "the guid the profile file's header declares"
        );
    }
}
