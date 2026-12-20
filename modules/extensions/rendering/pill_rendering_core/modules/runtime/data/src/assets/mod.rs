//! Game-facing renderer assets stored in the world's `AssetManager`.
//!
//! # Responsibilities
//!
//! - Own the asset types a project draws from - [`Mesh`], [`Texture`],
//!   [`Shader`], [`Material`], [`RenderPass`], [`RenderingPipeline`],
//!   [`PostProcessProfile`] - and re-export them flat, so a game names them
//!   without their submodule.
//! - Carry each type's builder and binding declarations: [`MaterialBuilder`],
//!   [`ShaderBuilder`], the parameter and texture slot types, and
//!   [`slots_by_name`], which keys a list of slots by the name each one
//!   carries.
//! - Register every asset type behind `dyn Asset`, the bound every
//!   `AssetManager` method asks for, so the store holds as many of each as a
//!   game wants.
//! - Provide [`asset_key`], which packs a handle's index and generation into
//!   the `u64` the renderer's caches use as their key.
//!
//! # Design
//!
//! Each asset type is plain data plus a declaration. A game builds it, the
//! `AssetManager` owns it, and the renderer reads it while building a frame.
//! The GPU side - caches, pipelines and bind groups - lives in `pill_renderer`,
//! the renderer crate that links this one. [`asset_key`] puts a handle's
//! generation above its index, so one `u64` tells a cache which asset is meant
//! and which version of it a resource was built from.

mod image_decode;
mod material;
mod mesh;
mod post_process_profile;
mod render_pass;
mod rendering_pipeline;
mod shader;
mod skin;
mod texture;

// External crates
use pill_engine::{Asset, Handle};
// The pass vocabulary belongs to the renderer contract
// (`pill_renderer_api::frame`), which also puts it on the resolved pass the
// frame carries. It is re-exported here so `assets::` reaches it beside the
// types that use it.
pub use pill_renderer_api::frame::{CullMode, MaterialParameter, PassKind, PassTarget};

// Current crate
pub use image_decode::{decode_image, decode_rgba8, DecodedImage};
pub use material::{
    identity_material_parameters, new_material_parameters, Material, MaterialBuilder,
    MaterialDocument, MaterialTexture, CUTOUT_SHADER_GUID, DEFAULT_MATERIAL_PATH,
    TRANSLUCENT_SHADER_GUID,
};
pub use mesh::{Mesh, MeshImportSettings, MeshVertex, PackedVertex};
pub use post_process_profile::{
    PostProcessProfile, PostProcessProfileDocument, ProfileMaterial, ProfileMaterialDocument,
};
pub use render_pass::RenderPass;
pub use render_pass::RenderPassDocument;
pub use rendering_pipeline::{
    PipelinePass, PipelinePassDocument, RenderingPipeline, RenderingPipelineDocument,
};
pub use shader::{slots_by_name, NamedSlot};
pub use shader::{
    Shader, ShaderBuilder, ShaderImportSettings, ShaderParameterSlot, ShaderParameterType,
    ShaderTextureKind, ShaderTextureSlot,
};
pub use skin::{
    AnimationClip, ClipChannel, ClipInterpolation, ClipProperty, Joints, MeshSkin, NodePlace,
    Skeleton, SkeletonNode,
};
#[cfg(feature = "gltf")]
pub(crate) use texture::average_color_of;
pub use texture::{
    cube_face_direction, equirect_direction, equirect_footprint, equirect_footprint_at,
    equirect_uv, expected_byte_count, half_float_bytes, load_shipped_texture,
    project_equirect_to_cubemap, EquirectFootprint, TexelSource, Texture, TextureImportSettings,
    TexturePlacement, TextureType, DEFAULT_COLOR_TEXTURE_PATH, DEFAULT_NORMAL_TEXTURE_PATH,
};

// =============================================================================
// Free Functions
// =============================================================================

/// Turns a typed asset handle into the key the renderer's caches use.
///
/// The generation is packed above the index, so two versions of one asset
/// never share a key.
pub fn asset_key<T: Asset>(asset_handle: Handle<T>) -> u64 {
    (u64::from(asset_handle.generation()) << 32) | u64::from(asset_handle.index())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The shared names of the asset types are a fixed contract. They are what
    /// lets this crate, the renderer and a project share one piece of storage
    /// for a type, so the exact strings are asserted here.
    #[test]
    fn the_asset_types_keep_their_pinned_shared_names() {
        let shared_asset_type_names = [
            Mesh::shared_name(),
            Texture::shared_name(),
            Shader::shared_name(),
            Material::shared_name(),
            RenderPass::shared_name(),
            RenderingPipeline::shared_name(),
            PostProcessProfile::shared_name(),
        ];
        assert_eq!(
            shared_asset_type_names,
            [
                Some("pill_rendering::Mesh"),
                Some("pill_rendering::Texture"),
                Some("pill_rendering::Shader"),
                Some("pill_rendering::Material"),
                Some("pill_rendering::RenderPass"),
                Some("pill_rendering::RenderingPipeline"),
                Some("pill_rendering::PostProcessProfile"),
            ]
        );
    }

    /// Every rendering asset also declares the name it was stored under before
    /// the crate was renamed, so a `.meta` file or a standalone document
    /// written then still loads as the same type.
    #[test]
    fn the_asset_types_declare_the_names_they_were_stored_under() {
        for (declared_former_names, expected_former_name) in [
            (Mesh::former_shared_names(), "pill_master_renderer::Mesh"),
            (
                Texture::former_shared_names(),
                "pill_master_renderer::Texture",
            ),
            (
                Shader::former_shared_names(),
                "pill_master_renderer::Shader",
            ),
            (
                Material::former_shared_names(),
                "pill_master_renderer::Material",
            ),
            (
                RenderPass::former_shared_names(),
                "pill_master_renderer::RenderPass",
            ),
            (
                RenderingPipeline::former_shared_names(),
                "pill_master_renderer::RenderingPipeline",
            ),
        ] {
            assert_eq!(declared_former_names, [expected_former_name]);
        }
        // A type introduced under its own name has none it was stored under.
        assert!(
            PostProcessProfile::former_shared_names().is_empty(),
            "a new asset type declares no former name"
        );
    }

    /// An asset type's identity is the hash of its pinned name, not the
    /// `TypeId` that only means something inside one binary. That is what lets
    /// this crate, the renderer and a project store the six types in shared
    /// storage rather than in one private copy each.
    ///
    /// The attribute that declares the name also stores the hash in a `const`,
    /// so every call returns the same number and nothing is hashed at runtime.
    #[test]
    fn an_asset_identity_is_the_hash_of_its_pinned_name() {
        for (identity, name) in [
            (Mesh::shared_identity(), Mesh::shared_name()),
            (Texture::shared_identity(), Texture::shared_name()),
            (Shader::shared_identity(), Shader::shared_name()),
            (Material::shared_identity(), Material::shared_name()),
            (RenderPass::shared_identity(), RenderPass::shared_name()),
            (
                RenderingPipeline::shared_identity(),
                RenderingPipeline::shared_name(),
            ),
            (
                PostProcessProfile::shared_identity(),
                PostProcessProfile::shared_name(),
            ),
        ] {
            let pinned_name = name.expect("every renderer asset pins a name");
            assert_eq!(
                identity,
                Some(pill_engine::component::shared_component_identity(
                    pinned_name
                )),
                "`{pinned_name}`"
            );
        }
    }
}
