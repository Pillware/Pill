//! # Responsibilities
//! - Imports what a project's files can name by guid. The passes are in `default_pipeline`.

// Standard library
use std::collections::BTreeMap;

// External crates
use pill_engine::{AssetGuid, AssetManager, Handle};
use pill_rendering::{MaterialParameter, Shader};

// Current crate
use crate::pipelines::{
    create_shader_from_file, import_material, post_processing, sky, ShaderSourceRecord,
};
pub use crate::{DEFAULT_VERTEX, PBR_CUTOUT_FRAGMENT, PBR_FRAGMENT, PBR_TRANSLUCENT_FRAGMENT};
pub use pill_rendering::{CUTOUT_SHADER_GUID, TRANSLUCENT_SHADER_GUID};

// =============================================================================
// Constants
// =============================================================================

/// The shader assets [`install`] creates, and the files each is built from.
pub const SHADER_SOURCES: &[ShaderSourceRecord] = &[
    ShaderSourceRecord {
        shader_asset_name: SHADER_PATH,
        vertex_path: DEFAULT_VERTEX.relative_path,
        fragment_path: PBR_FRAGMENT.relative_path,
    },
    ShaderSourceRecord {
        shader_asset_name: CUTOUT_SHADER_PATH,
        vertex_path: DEFAULT_VERTEX.relative_path,
        fragment_path: PBR_CUTOUT_FRAGMENT.relative_path,
    },
    ShaderSourceRecord {
        shader_asset_name: TRANSLUCENT_SHADER_PATH,
        vertex_path: DEFAULT_VERTEX.relative_path,
        fragment_path: PBR_TRANSLUCENT_FRAGMENT.relative_path,
    },
];

/// The lit shader. This is the path its `.hlsl` source is imported under, and
/// an imported asset is named by the path it came from.
pub const SHADER_PATH: &str = "shaders/pbr_pipeline/pbr_fragment.hlsl";

/// The lit shader of a material with holes or two sides, stored under [`CUTOUT_SHADER_GUID`].
pub const CUTOUT_SHADER_PATH: &str = "shaders/pbr_pipeline/pbr_cutout_fragment.hlsl";

/// The lit shader of a material that shows what is behind it, stored under
/// [`TRANSLUCENT_SHADER_GUID`].
pub const TRANSLUCENT_SHADER_PATH: &str = "shaders/pbr_pipeline/pbr_translucent_fragment.hlsl";

/// The guid the PBR shader is stored under, so a material file can name it.
pub const SHADER_GUID: AssetGuid = AssetGuid::from_name(SHADER_GUID_NAME);

/// The default material's file. The editor lists it read-only under the `extensions` root. It
/// names no shader, so any renderer can draw it.
pub const DEFAULT_MATERIAL_PATH: &str = pill_rendering::DEFAULT_MATERIAL_PATH;

/// The name the PBR shader's guid is derived from.
///
/// The guid comes from this string instead of being drawn at random, so every
/// checkout and every run gives the shader the same one. The shader's
/// `.hlsl.meta` carries that guid, and the examples' materials name it.
const SHADER_GUID_NAME: &str = "pill.pbr.shader";

// =============================================================================
// Free Functions
// =============================================================================

/// The PBR shader's parameters at the values that leave a bound map unchanged. A new material
/// starts from [`new_material_parameters`](pill_rendering::new_material_parameters) instead.
pub fn neutral_parameters() -> BTreeMap<String, MaterialParameter> {
    pill_rendering::identity_material_parameters()
}

/// Imports every asset of the default picture that the store does not hold yet. The shaders come
/// first, because a material file names its shader by guid.
pub fn install(assets: &mut AssetManager) -> Result<(), Box<dyn std::error::Error>> {
    install_pbr_shader(assets)?;
    create_shader_from_file(assets, CUTOUT_SHADER_PATH, CUTOUT_SHADER_GUID)?;
    create_shader_from_file(assets, TRANSLUCENT_SHADER_PATH, TRANSLUCENT_SHADER_GUID)?;
    sky::create_default_assets(assets)?;
    import_material(assets, DEFAULT_MATERIAL_PATH)?;
    post_processing::install(assets)?;
    Ok(())
}

/// Imports the lit shader, or returns the one the store already holds.
fn install_pbr_shader(
    assets: &mut AssetManager,
) -> Result<Handle<Shader>, Box<dyn std::error::Error>> {
    create_shader_from_file(assets, SHADER_PATH, SHADER_GUID)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_rendering::Material;

    /// Any renderer can draw the file, because each puts its own lit shader in place of the
    /// one it leaves out.
    #[test]
    fn the_default_material_is_the_data_crate_file_with_no_shader() {
        let mut assets = AssetManager::new();
        crate::declare_crate_roots();
        install(&mut assets).expect("a free name");

        let material = assets
            .get_by_name::<Material>(DEFAULT_MATERIAL_PATH)
            .expect("the default material");

        assert_eq!(
            material.shader,
            Handle::INVALID,
            "the shipped default names no shader"
        );
        assert_eq!(material.parameters, neutral_parameters());
        assert!(material.textures.is_empty());
        assert_eq!(material.rendering_order, u8::MAX);
    }

    #[test]
    fn installing_twice_adds_nothing() {
        let mut assets = AssetManager::new();
        crate::declare_crate_roots();
        install(&mut assets).expect("a free name");
        let shaders = assets.iter::<Shader>().count();
        let materials = assets.iter::<Material>().count();

        install(&mut assets).expect("the same content");

        assert_eq!(assets.iter::<Shader>().count(), shaders);
        assert_eq!(assets.iter::<Material>().count(), materials);
    }

    /// The meta beside each shader source carries the guid materials name it by.
    #[test]
    fn the_shader_files_carry_the_guids_their_materials_name() {
        for (path, guid) in [
            (SHADER_PATH, SHADER_GUID),
            (CUTOUT_SHADER_PATH, CUTOUT_SHADER_GUID),
            (TRANSLUCENT_SHADER_PATH, TRANSLUCENT_SHADER_GUID),
        ] {
            let meta_text =
                std::fs::read_to_string(crate::resources_directory().join(format!("{path}.meta")))
                    .expect("the shipped meta is in the shader crate");
            let meta_document =
                pill_engine::asset_document::parse(meta_text.as_bytes()).expect("the meta parses");
            assert_eq!(
                meta_document["guid"].as_str(),
                Some(guid.to_string().as_str()),
                "`{path}.meta` must carry the guid every material names"
            );
            assert_eq!(
                meta_document["asset_type"].as_str(),
                Some(<Shader as pill_engine::ImportedAsset>::metadata_type_name()),
                "the meta must describe a shader"
            );
        }
    }

    /// The cooked fragment keeps the shading as a function of its own and its
    /// entry point calls it, which is the shape a WGSL reader looks for.
    #[test]
    fn the_cooked_fragment_shades_through_its_own_function() {
        let cooked_fragment_text = PBR_FRAGMENT.source;
        assert!(
            cooked_fragment_text.contains("struct PbrSurface_0"),
            "the cooked fragment declares the surface struct"
        );
        let shading_offset = cooked_fragment_text
            .find("fn shade_pbr_surface_0")
            .expect("the cook keeps shade_pbr_surface as its own function");
        let entry_offset = cooked_fragment_text
            .find("fn fs_main")
            .expect("the cooked fragment keeps its entry point");
        assert!(
            shading_offset < entry_offset,
            "the shading function precedes the entry point"
        );
        assert!(
            cooked_fragment_text[entry_offset..].contains("shade_pbr_surface_0("),
            "the entry point calls the shading function"
        );
    }
}
