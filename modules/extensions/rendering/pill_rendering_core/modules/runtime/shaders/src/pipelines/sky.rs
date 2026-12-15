//! The sky: the two shaders a sky material draws through, and the pass that
//! draws the sky.
//!
//! # Responsibilities
//!
//! - Install the equirect and cubemap sky shaders under fixed names and
//!   guids ([`install_shaders`]), so a `.material` file can name them, and the
//!   sky material this crate ships as a starting point ([`install`]).
//! - Build a sky material in code ([`sky_material`]), the pass that draws one
//!   behind the scene ([`sky_pass`]), and the values its parameters start
//!   from ([`default_sky_material_parameters`]).
//!
//! # Design
//!
//! A sky is a material, not a special asset. An ordinary `.material` file names
//! one of the two shaders here in its shader field, and its `sky` slot holds an
//! [`Equirect`](pill_rendering::TextureType::Equirect) or a
//! [`Cubemap`](pill_rendering::TextureType::Cubemap) texture. The pass is an
//! ordinary [`RenderPass`] of kind [`PassKind::Sky`] that names the shader the
//! rendering chain accepts; the scene's material reaches it through the frame, and a pass
//! that resolves no panorama draws nothing.
//! It draws one fullscreen triangle at the far plane and tests it against the
//! depth the geometry pass wrote, so the sky shows only where no mesh drew.
//!
//! A sky material file names its shader by guid:
//! `79ad2e2929813e8532c45794157f79d4` ([`EQUIRECT_SHADER_GUID`]) or
//! `65967282c05bbcdc38ada97e62daddaf` ([`CUBEMAP_SHADER_GUID`]). A material
//! file looks like this:
//!
//! ```json
//! "asset": {
//!   "shader": "79ad2e2929813e8532c45794157f79d4",
//!   "textures": { "sky": "<guid of an .hdr imported as Equirect>" },
//!   "parameters": {
//!     "sky_tint": { "Color": [1.0, 1.0, 1.0] },
//!     "sky_exposure": { "Scalar": 1.0 },
//!     "sky_rotation": { "Scalar": 0.0 }
//!   }
//! }
//! ```
//!
//! This crate ships that file as `materials/pill.pbr.material.sky`
//! ([`DEFAULT_SKY_MATERIAL_PATH`]), with the equirect shader and no panorama
//! bound, so a scene has a sky to start from; [`sky_material`] builds the same
//! value in code for a project that names its own.
//!
//! The shaders use the camera's inverse view-projection to find the direction
//! each pixel looks along. The equirect shader then turns that direction into
//! a uv with the same rule as [`equirect_uv`](pill_rendering::assets::equirect_uv).

// Standard library
use std::collections::BTreeMap;
use std::path::Path;

// External crates
use pill_engine::{AssetGuid, AssetManager, Handle};
use pill_rendering::{
    Material, MaterialParameter, PassKind, PassTarget, RenderPass, Shader, Texture,
};

// Current crate
use crate::pipelines::ShaderSourceRecord;
pub use crate::{
    SKY_CUBEMAP_FRAGMENT as CUBEMAP_FRAGMENT, SKY_EQUIRECT_FRAGMENT as EQUIRECT_FRAGMENT,
    SKY_VERTEX,
};

// =============================================================================
// Constants
// =============================================================================

/// The asset name of the sky shader that samples an equirectangular
/// panorama. It is the path the shader's `.hlsl` source is imported under.
pub const EQUIRECT_SHADER_PATH: &str = "shaders/sky/sky_equirect_fragment.hlsl";

/// The guid the equirect sky shader is stored under, so a sky material file
/// can name it.
///
/// It is derived from a seed string rather than drawn at random, so every
/// checkout and every run gives the shader the same guid. The `.hlsl.meta`
/// beside the source has to carry this value, and [`install_shaders`] checks
/// that it does.
pub const EQUIRECT_SHADER_GUID: AssetGuid = AssetGuid::from_name("pill.sky.shader.equirect");

/// The asset name of the sky shader that samples a cubemap. It is the path
/// the shader's `.hlsl` source is imported under.
pub const CUBEMAP_SHADER_PATH: &str = "shaders/sky/sky_cubemap_fragment.hlsl";

/// The guid the cubemap sky shader is stored under. See
/// [`EQUIRECT_SHADER_GUID`] for how each of the two is derived.
pub const CUBEMAP_SHADER_GUID: AssetGuid = AssetGuid::from_name("pill.sky.shader.cubemap");

/// The texture slot both sky shaders read the sky from.
pub const SKY_SLOT: &str = "sky";

/// The material file this crate ships as a sky to start from, relative to its
/// `res/`.
///
/// It names the equirect shader, binds no panorama and carries the neutral
/// parameters, so a scene that copies it and adds its own [`SKY_SLOT`] texture
/// stands in a sky. [`sky_material`] builds the same value in code.
pub const DEFAULT_SKY_MATERIAL_PATH: &str = "materials/pill.pbr.material.sky";

/// The guid the shipped sky material's header declares.
///
/// A literal, like the built-in shaders' guids: a guid is an asset's identity,
/// and one derived from a path would follow whatever file took that path later.
/// Changing this value breaks every `.material` file that names it.
pub const DEFAULT_SKY_MATERIAL_GUID: AssetGuid = AssetGuid::new(0x9e5d6a7b8c9d4aeb0c1d2e3f40516273);

/// The shader assets [`install_shaders`] creates, with the cooked files each
/// one was built from.
pub const SHADER_SOURCES: &[ShaderSourceRecord] = &[
    ShaderSourceRecord {
        shader_asset_name: EQUIRECT_SHADER_PATH,
        vertex_path: SKY_VERTEX.relative_path,
        fragment_path: EQUIRECT_FRAGMENT.relative_path,
    },
    ShaderSourceRecord {
        shader_asset_name: CUBEMAP_SHADER_PATH,
        vertex_path: SKY_VERTEX.relative_path,
        fragment_path: CUBEMAP_FRAGMENT.relative_path,
    },
];

// =============================================================================
// Free Functions
// =============================================================================

/// Installs the equirect and the cubemap sky shaders, and returns them in
/// that order.
///
/// Idempotent: a store that already holds them hands the same handles back, so
/// this is safe to call once per generation. It has to run before a sky
/// material file loads, because the file names its shader by guid.
///
/// # Errors
///
/// Returns the store's import error when a source or its meta will not load.
///
/// # Panics
///
/// Panics on the call that imports a shader whose `.hlsl.meta` is missing or
/// names a different guid than the constant here declares. No material file
/// could find such a shader.
pub fn install_shaders(
    assets: &mut AssetManager,
) -> Result<(Handle<Shader>, Handle<Shader>), Box<dyn std::error::Error>> {
    let equirect_shader = crate::pipelines::create_shader_from_file(
        assets,
        EQUIRECT_SHADER_PATH,
        EQUIRECT_SHADER_GUID,
    )?;
    let cubemap_shader = crate::pipelines::create_shader_from_file(
        assets,
        CUBEMAP_SHADER_PATH,
        CUBEMAP_SHADER_GUID,
    )?;
    Ok((equirect_shader, cubemap_shader))
}

/// The shaders and the material [`install`] stores, in that order: the equirect
/// shader, the cubemap shader, and the sky material this crate ships.
pub type InstalledSky = (Handle<Shader>, Handle<Shader>, Handle<Material>);

/// Installs both sky shaders and the sky material this crate ships, and
/// returns them in that order.
///
/// Idempotent, so it is safe to call once per generation. The material is
/// imported after the shaders because its file names one by guid, and a store
/// that already holds it by name is left alone.
///
/// # Errors
///
/// Returns the store's import error when a shader source, a meta or the
/// material file will not load.
///
/// # Panics
///
/// Panics on the same terms as [`install_shaders`], and when the shipped
/// material file names a shader no store can resolve.
pub fn create_default_assets(
    assets: &mut AssetManager,
) -> Result<InstalledSky, Box<dyn std::error::Error>> {
    let (equirect_shader, cubemap_shader) = install_shaders(assets)?;
    let default_sky_material = match assets.handle_by_name::<Material>(DEFAULT_SKY_MATERIAL_PATH) {
        Some(material_handle) => material_handle,
        None => assets
            .import_standalone_asset::<Material>(Path::new(DEFAULT_SKY_MATERIAL_PATH))
            .map_err(|error| {
                format!(
                    "module '{}' requires its resource '{DEFAULT_SKY_MATERIAL_PATH}', which did not import: {error}",
                    crate::MODULE_NAME
                )
            })?
            .handle,
    };
    Ok((equirect_shader, cubemap_shader, default_sky_material))
}

/// Builds the material a sky draws through.
///
/// `shader` is one of the two sky shaders — equirect for a panorama,
/// cubemap for a cubemap image — and `texture` is the image bound in
/// [`SKY_SLOT`]. `exposure` multiplies the image's radiance, `tint` is a linear
/// RGB colour multiplied into it, and `rotation_degrees` turns the image about
/// the vertical axis.
///
/// The result is an ordinary [`Material`]: a project can store it under a name
/// of its own, edit it like any other, or author the same value as a
/// `.material` file.
pub fn sky_material(
    name: impl Into<String>,
    shader: Handle<Shader>,
    texture: Handle<Texture>,
    exposure: f32,
    tint: [f32; 3],
    rotation_degrees: f32,
) -> Material {
    Material::builder(name)
        .shader(&shader)
        .texture(SKY_SLOT, &texture)
        .color_parameter("sky_tint", tint)
        .scalar_parameter("sky_exposure", exposure)
        .scalar_parameter("sky_rotation", rotation_degrees)
        .build()
}

/// Returns the neutral values of a sky material's parameters: a white tint,
/// exposure 1, and no rotation (0 degrees).
pub fn default_sky_material_parameters() -> BTreeMap<String, MaterialParameter> {
    BTreeMap::from([
        (
            "sky_tint".to_owned(),
            MaterialParameter::Color([1.0, 1.0, 1.0]),
        ),
        ("sky_exposure".to_owned(), MaterialParameter::Scalar(1.0)),
        ("sky_rotation".to_owned(), MaterialParameter::Scalar(0.0)),
    ])
}

/// Builds a sky pass named `pass_name` that draws the scene's sky into
/// `target`.
///
/// `pass_order` places the pass among the geometry passes it sits behind. The
/// pass reads the depth those passes wrote, so `target` has to be the target
/// they wrote.
///
/// The pass names no material: its shader names the kind of sky the rendering chain
/// accepts, and the scene's material reaches it through the frame; a pass that
/// resolves no panorama draws nothing and reports nothing.
pub fn sky_pass(pass_name: impl Into<String>, target: PassTarget, pass_order: u8) -> RenderPass {
    RenderPass::new(pass_name)
        .with_kind(PassKind::Sky)
        .with_target(target)
        .with_depth_write(false)
        .with_order(pass_order)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_rendering::ShaderTextureKind;

    /// Sky material files name the shaders by these digits, so the digits may
    /// never change. A seed string above decides each one, and editing a seed
    /// would hand that shader a different guid.
    #[test]
    fn the_shader_guids_are_the_ones_material_files_name() {
        assert_eq!(
            EQUIRECT_SHADER_GUID.to_string(),
            "79ad2e2929813e8532c45794157f79d4"
        );
        assert_eq!(
            CUBEMAP_SHADER_GUID.to_string(),
            "65967282c05bbcdc38ada97e62daddaf"
        );
    }

    #[test]
    fn installing_twice_returns_the_same_shaders() {
        let mut assets = AssetManager::new();
        crate::declare_crate_roots();

        let first_install_shader_handles = install_shaders(&mut assets).expect("free names");
        let second_install_shader_handles =
            install_shaders(&mut assets).expect("already installed");

        assert_eq!(first_install_shader_handles, second_install_shader_handles);
        assert_eq!(
            assets.guid_of(first_install_shader_handles.0),
            Some(EQUIRECT_SHADER_GUID)
        );
        assert_eq!(
            assets.guid_of(first_install_shader_handles.1),
            Some(CUBEMAP_SHADER_GUID)
        );
    }

    /// The shipped material is the file it names: the equirect shader, no
    /// panorama, and the neutral parameters. A second install adds nothing.
    #[test]
    fn the_shipped_sky_material_is_the_file_it_names() {
        let mut assets = AssetManager::new();
        crate::declare_crate_roots();

        let first = create_default_assets(&mut assets).expect("free names");
        let second: (Handle<Shader>, Handle<Shader>, Handle<Material>) =
            create_default_assets(&mut assets).expect("already installed");
        assert_eq!(first, second);

        let material = assets
            .get_by_name::<Material>(DEFAULT_SKY_MATERIAL_PATH)
            .expect("the shipped sky material");
        assert_eq!(material.shader, first.0);
        assert!(material.textures.is_empty(), "the file binds no panorama");
        assert_eq!(material.parameters, default_sky_material_parameters());
        assert_eq!(
            assets.guid_of(first.2),
            Some(DEFAULT_SKY_MATERIAL_GUID),
            "the guid the material file's header declares"
        );
    }

    /// The builder is the code path to the same value: the panorama in the sky
    /// slot and the component's own exposure, tint and rotation.
    #[test]
    fn a_built_sky_material_binds_the_panorama_and_its_parameters() {
        let mut assets = AssetManager::new();
        crate::declare_crate_roots();
        let (equirect_shader, _, _) = create_default_assets(&mut assets).expect("free names");
        let panorama = Handle::INVALID;

        let material = sky_material(
            "pill.sky",
            equirect_shader,
            panorama,
            2.0,
            [0.5, 0.25, 1.0],
            90.0,
        );

        assert_eq!(material.shader, equirect_shader);
        assert_eq!(material.textures[SKY_SLOT].texture, panorama);
        assert_eq!(
            material.parameters["sky_tint"],
            MaterialParameter::Color([0.5, 0.25, 1.0])
        );
        assert_eq!(
            material.parameters["sky_exposure"],
            MaterialParameter::Scalar(2.0)
        );
        assert_eq!(
            material.parameters["sky_rotation"],
            MaterialParameter::Scalar(90.0)
        );
    }

    #[test]
    fn each_shader_declares_its_sky_slot_by_type() {
        let mut assets = AssetManager::new();
        crate::declare_crate_roots();
        let (equirect_shader, cubemap_shader) = install_shaders(&mut assets).expect("free names");

        let slot_kind = |shader_handle| {
            assets.get::<Shader>(shader_handle).unwrap().texture_slots[SKY_SLOT].kind
        };

        assert_eq!(slot_kind(equirect_shader), ShaderTextureKind::Equirect);
        assert_eq!(slot_kind(cubemap_shader), ShaderTextureKind::Cubemap);
    }

    #[test]
    fn the_sky_pass_is_on() {
        let pass = sky_pass("sky", PassTarget::Surface, 0);

        assert_eq!(pass.settings.kind, PassKind::Sky);
        assert!(
            pass.enabled,
            "the pass is installed on; whether a sky is drawn is the frame's decision"
        );
        assert!(!pass.settings.depth_write);
    }
}
