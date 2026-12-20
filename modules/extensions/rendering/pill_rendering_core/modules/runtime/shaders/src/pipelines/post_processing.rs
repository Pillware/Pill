//! # Responsibilities
//! - Imports the post-processing shaders, and the materials a scene changes their values by.

// Standard library
use std::path::Path;

// External crates
use pill_engine::{AssetGuid, AssetManager, Handle};
use pill_rendering::PostProcessProfile;

// Current crate
use crate::pipelines::{create_shader_from_file, import_material, ShaderSourceRecord};

// =============================================================================
// Constants
// =============================================================================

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

// =============================================================================
// The Default Materials
// =============================================================================

/// The default values of the bloom's bright part.
pub const BLOOM_PREFILTER_MATERIAL: &str = "materials/pill.pbr.material.bloom.prefilter";
/// The default values of the bloom's mix.
pub const BLOOM_COMPOSITE_MATERIAL: &str = "materials/pill.pbr.material.bloom.composite";
/// The default values of the tonemap.
pub const TONEMAP_MATERIAL: &str = "materials/pill.pbr.material.tonemap";
/// The default values of the lens.
pub const LENS_MATERIAL: &str = "materials/pill.pbr.material.lens";

/// The profile that lists those four materials, as a scene's starting look.
pub const DEFAULT_PROFILE: &str = "profiles/pill.pbr.post_profile.default";

/// The guid the shipped profile's header declares.
///
/// A literal, like the sky material's: a guid is an asset's identity, and one
/// derived from a path would follow whatever file took that path later.
pub const DEFAULT_PROFILE_GUID: AssetGuid = AssetGuid::new(0xf5e8abc6b3d45e6f7081920314253647);

// =============================================================================
// Free Functions
// =============================================================================

/// Imports the shaders, the materials and the profile the store does not hold yet, and returns
/// the profile.
pub fn install(
    assets: &mut AssetManager,
) -> Result<Handle<PostProcessProfile>, Box<dyn std::error::Error>> {
    create_shader_from_file(assets, PREFILTER_SHADER, PREFILTER_GUID)?;
    create_shader_from_file(assets, COMPOSITE_SHADER, COMPOSITE_GUID)?;
    create_shader_from_file(assets, TONEMAP_SHADER, TONEMAP_GUID)?;
    create_shader_from_file(assets, LENS_SHADER, LENS_GUID)?;
    for material in [
        BLOOM_PREFILTER_MATERIAL,
        BLOOM_COMPOSITE_MATERIAL,
        TONEMAP_MATERIAL,
        LENS_MATERIAL,
    ] {
        import_material(assets, material)?;
    }
    import_profile(assets)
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

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    use pill_rendering::{Material, MaterialParameter};

    /// A scene that names no profile gets the Khronos neutral curve, a bloom that only spreads
    /// light, and no lens effects.
    #[test]
    fn the_shipped_values_are_physically_neutral() {
        let mut assets = AssetManager::new();
        crate::declare_crate_roots();
        install(&mut assets).expect("a free name");
        let expected = [
            (BLOOM_PREFILTER_MATERIAL, "threshold", 0.0),
            (BLOOM_PREFILTER_MATERIAL, "knee", 0.0),
            (BLOOM_COMPOSITE_MATERIAL, "strength", 0.04),
            (TONEMAP_MATERIAL, "highlight_start", 0.8),
            (TONEMAP_MATERIAL, "highlight_desaturation", 0.15),
            (TONEMAP_MATERIAL, "exposure", 0.0),
            (TONEMAP_MATERIAL, "curve", 0.0),
            (LENS_MATERIAL, "barrel_k1", 0.0),
            (LENS_MATERIAL, "vignette_strength", 0.0),
            (LENS_MATERIAL, "chromatic_aberration", 0.0),
            (LENS_MATERIAL, "grade_mix", 0.0),
            (LENS_MATERIAL, "grain_amplitude", 0.0),
        ];
        for (material, slot, value) in expected {
            assert_eq!(
                assets.get_by_name::<Material>(material).unwrap().parameters[slot],
                MaterialParameter::Scalar(value),
                "{material}: {slot}"
            );
        }
    }

    /// 256 is the edge of the tile the lens pass generates.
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
            "grain_size",
            "grain_frames_per_second",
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
            Some(&MaterialParameter::Scalar(256.0)),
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

        let profile = assets.get(installed).expect("the profile");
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
            assets.guid_of(installed),
            Some(DEFAULT_PROFILE_GUID),
            "the guid the profile file's header declares"
        );
    }
}
