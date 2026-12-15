//! The PBR frame: a lit geometry pass into a half-float target, and the
//! post-processing rendering chain that brings it to the surface.
//!
//! # Responsibilities
//!
//! - Install the half of the frame that draws geometry ([`install`]). That
//!   half is the lit pass, the shader it draws through, the offscreen target it
//!   writes, and the neutral material the rendering chain imports as a file
//!   ([`DEFAULT_MATERIAL_PATH`]).
//! - Compose that pass with the post-processing half
//!   ([`super::post_processing`]) into one pipeline asset. Between them sits an
//!   enabled sky pass that names the kind of sky the rendering chain draws; the scene
//!   supplies the material, and the frame decides whether the pass draws it.
//!
//! # Design
//!
//! A frame written as data, exactly as a project would write it. The lit pass is
//! a `RenderPass` asset and the rendering chain is a `RenderingPipeline` asset, so nothing
//! here needs an API a project cannot reach. The crate adds only this. The
//! assets exist without anyone declaring them, and the renderer's manager is
//! pointed at the result.
//!
//! ```text
//! pill.pbr.pass.opaque   geometry → hdr    the lit surface, in the range lighting produces
//! pill.pbr.pass.sky   sky   → hdr    the sky, where the lit pass drew nothing
//! ─── the four post-processing passes, declared in `super::post_processing` ───
//! ```
//!
//! The sky pass is installed on and names only the equirect sky shader: the
//! frame hands the renderer the scene's material when the two name the same
//! shader, and a scene that declares no sky draws none. Nothing writes the
//! rendering chain at runtime.
//!
//! The shaders are cooked from HLSL to WGSL when `pill_rendering_shaders` is
//! built and embedded. Installing the rendering chain still imports each one from its
//! `.hlsl` source through the store, the way a project's shader is imported.
//! The geometry fragment stage is `pbr_fragment.hlsl`, under the shared crate's
//! `res/shaders/pbr_pipeline/`, and includes the shared header.
//!
//! The vertex stage is the shared `shaders/common_shaders/default_vertex.wgsl`.
//! Each shader's `.hlsl.meta` names it from the shared crate's `res` root,
//! because every lit pass in the crate starts from the same instance layout.
//! The four post-processing stages are under the shared crate's
//! `res/shaders/post_processing/`.

// Standard library
use std::collections::BTreeMap;
use std::path::Path;

// External crates
use pill_engine::{AssetGuid, AssetManager, Handle};
use pill_rendering::{
    Material, MaterialParameter, PassKind, PassTarget, RenderPass, RenderingPipeline, Shader,
};

// Current crate
use crate::pipelines::post_processing::{self, HDR_TARGET};
use crate::pipelines::{sky, ShaderSourceRecord};
pub use crate::{DEFAULT_VERTEX, PBR_FRAGMENT};

// =============================================================================
// Constants
// =============================================================================

/// The shader assets [`install`] creates, and the files each is built from.
pub const SHADER_SOURCES: &[ShaderSourceRecord] = &[ShaderSourceRecord {
    shader_asset_name: SHADER_PATH,
    vertex_path: DEFAULT_VERTEX.relative_path,
    fragment_path: PBR_FRAGMENT.relative_path,
}];

/// Asset name the installed rendering chain is stored under.
pub const PIPELINE_NAME: &str = "pill.pbr.pipeline";

/// The shader the geometry pass draws through. This is the path its `.hlsl`
/// source is imported under, and an imported asset is named by the path it came
/// from.
pub const SHADER_PATH: &str = "shaders/pbr_pipeline/pbr_fragment.hlsl";

/// The guid the PBR shader is stored under, so a material file can name it.
pub const SHADER_GUID: AssetGuid = AssetGuid::from_name(SHADER_GUID_NAME);

/// The material file the rendering chain's default material is imported from.
///
/// `pill_rendering` ships the rendering chain's default material as content, not code, and
/// installing the rendering chain imports it into the store so a project can ask for this
/// path. The editor lists it read-only under the `extensions` root. The asset is
/// named by this path and keyed by the guid in its own header, so a reference to
/// it survives the file being renamed. Its shader is unset, so any renderer can
/// draw it.
pub const DEFAULT_MATERIAL_PATH: &str = pill_rendering::DEFAULT_MATERIAL_PATH;

/// Asset name of the sky pass, which the scene's sky is drawn by.
pub const SKY_PASS: &str = "pill.pbr.pass.sky";

/// The name the PBR shader's guid is derived from.
///
/// The guid comes from this string instead of being drawn at random, so every
/// checkout and every run gives the shader the same one. The shader's
/// `.hlsl.meta` carries that guid, and the examples' materials name it.
const SHADER_GUID_NAME: &str = "pill.pbr.shader";

/// Asset name of the lit pass.
pub(crate) const OPAQUE_PASS: &str = "pill.pbr.pass.opaque";

// =============================================================================
// Free Functions
// =============================================================================

/// The PBR shader's parameters at their neutral values, by slot name.
///
/// Each factor multiplies the map bound to its slot, so these values leave a
/// bound map unchanged. A slot with no map bound falls back to the renderer's
/// default texture for the slot's type.
///
/// The values are `pill_rendering`'s neutral set, which the rendering chain's default
/// material carries so that any renderer can draw the same file. A material a
/// person creates starts from
/// [`new_material_parameters`](pill_rendering::new_material_parameters) instead.
/// With nothing bound, the neutral set draws as a metallic white surface that
/// gives off white light.
pub fn neutral_parameters() -> BTreeMap<String, MaterialParameter> {
    pill_rendering::identity_material_parameters()
}

/// Imports the rendering chain's shader from its source, or returns the one the store
/// already holds.
///
/// The source lives under this module's `res` root, which
/// [`declare_crate_roots`](crate::declare_crate_roots) declares. The
/// `.hlsl.meta` beside it carries the guid the materials that draw through it
/// name and the slots the pass reads.
///
/// The renderer imports it on every registration, even when a project brought a
/// rendering chain of its own. A material created in the editor then names a shader the
/// store can resolve.
///
/// # Errors
///
/// Returns the store's import error when the source or its `.hlsl.meta` will not
/// load.
///
/// # Panics
///
/// Panics when the imported shader does not carry [`SHADER_GUID`], which happens
/// when the meta is missing or names another guid.
pub fn install_pbr_shader(
    assets: &mut AssetManager,
) -> Result<Handle<Shader>, Box<dyn std::error::Error>> {
    crate::pipelines::create_shader_from_file(assets, SHADER_PATH, SHADER_GUID)
}

/// Installs the PBR rendering chain, and returns the pipeline asset.
///
/// The shader the geometry pass draws through is stored under [`SHADER_PATH`],
/// which is how a caller that wants it finds it. The pass carries the same
/// handle, and the store is the index for the name.
///
/// Idempotent: a store that already holds the rendering chain gets the same handle back
/// rather than a second copy of it. This is safe to call once per generation,
/// which is what the renderer's registration does.
///
/// # Errors
///
/// Returns an error when a name this rendering chain owns is already taken by an asset of
/// another type. It also fails when a shader's source or `.hlsl.meta` will not
/// load, or when the default material's file will not parse.
///
/// # Panics
///
/// Panics when one of the rendering chain's shaders does not carry the guid its module
/// declares; see `install_pbr_shader`.
pub fn install(
    assets: &mut AssetManager,
) -> Result<Handle<RenderingPipeline>, Box<dyn std::error::Error>> {
    // Step 1: Install the sky shaders and the sky material this crate ships,
    // then hand back the rendering chain when the store already holds it. The shaders come
    // first because a sky material file names them by guid and can load before
    // this call.
    let (equirect_sky_shader, _cubemap_sky_shader, _shipped_sky_material) =
        sky::create_default_assets(assets)?;
    if let Some(pipeline) = assets.handle_by_name::<RenderingPipeline>(PIPELINE_NAME) {
        return Ok(pipeline);
    }

    // Step 2: Import the pass's shader. It is the `.hlsl` this crate cooks,
    // imported with the `.hlsl.meta` beside it. The meta declares the four maps
    // the shader reads, the engine and camera groups it binds, and the guid the
    // materials that draw through it name.
    let pbr_shader_handle =
        crate::pipelines::create_shader_from_file(assets, SHADER_PATH, SHADER_GUID)?;

    // Step 3: Import the default material, the way every other `.material` is
    // imported: named by its path and keyed by the guid in its header. Each
    // neutral factor leaves a bound map unchanged, and a slot left unbound falls
    // back to the renderer's default texture, so the material works before anyone
    // has supplied a map. A project that wants it asks the store for that path.
    assets
        .import_standalone_asset::<Material>(Path::new(DEFAULT_MATERIAL_PATH))
        .map_err(|error| {
            format!(
                "module '{}' requires its resource '{DEFAULT_MATERIAL_PATH}', which did not import: {error}",
                crate::MODULE_NAME
            )
        })?;

    // Step 4: Build the passes and store the rendering chain. The lit pass writes a target
    // that can hold the range the lighting produces.
    let opaque_pass = RenderPass::new(OPAQUE_PASS)
        .with_shader(pbr_shader_handle)
        .with_kind(PassKind::Geometry)
        .with_target(PassTarget::Offscreen(HDR_TARGET.to_owned()))
        .with_order(0);
    let opaque_pass_handle = assets.add_named_with_guid(
        OPAQUE_PASS,
        pill_engine::AssetGuid::from_name(OPAQUE_PASS),
        opaque_pass,
    )?;

    // The sky draws behind the lit surface and into the same target, so it reads
    // the depth the lit pass left. It is installed on: whether it draws is the
    // scene's decision, made from the material the scene names. It carries a
    // guid derived from its name, so a rendering chain file a project authors can name it
    // the way it names the lit pass.
    let sky_pass = sky::sky_pass(SKY_PASS, PassTarget::Offscreen(HDR_TARGET.to_owned()), 0)
        .with_shader(equirect_sky_shader);

    let sky_pass_handle = assets.add_named_with_guid(
        SKY_PASS,
        pill_engine::AssetGuid::from_name(SKY_PASS),
        sky_pass,
    )?;

    // The other half of the frame reads the target this one just wrote.
    let installed_post_processing = post_processing::install(assets)?;

    let mut pipeline = RenderingPipeline::new()
        .with_pass(opaque_pass_handle)
        .with_pass(sky_pass_handle);
    for post_processing_pass_handle in installed_post_processing.passes {
        pipeline.add_pass(post_processing_pass_handle);
    }
    let pipeline_handle = assets.add_named(PIPELINE_NAME, pipeline)?;

    Ok(pipeline_handle)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_engine::Engine;

    /// The rendering chain's default material is `pill_rendering`'s file, imported under
    /// its path. It carries the neutral parameters, binds nothing and names no
    /// shader of its own.
    ///
    /// The empty shader is what makes the file shareable. Any renderer's rendering chain
    /// can draw it, because the renderer that installed this one substitutes its
    /// own lit shader for the empty handle.
    #[test]
    fn the_default_material_is_the_data_crate_file_with_no_shader() {
        let mut assets = AssetManager::new();
        crate::declare_crate_roots();
        install(&mut assets).expect("a free name");

        let material = assets
            .get_by_name::<Material>(DEFAULT_MATERIAL_PATH)
            .expect("the rendering chain's default material");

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
    fn the_installed_rendering_chain_is_the_lit_pass_the_sky_then_the_post_processing_four() {
        let mut engine = Engine::new();
        crate::declare_crate_roots();
        let assets = engine
            .world_mut()
            .get_resource_mut::<AssetManager>()
            .expect("the engine inserts the store");

        let pipeline_handle = install(assets).expect("a free name");
        let opaque_pass_handle = assets
            .handle_by_name::<RenderPass>(OPAQUE_PASS)
            .expect("the lit pass");
        let sky_pass_handle = assets
            .handle_by_name::<RenderPass>(SKY_PASS)
            .expect("the sky pass");
        let pipeline = assets
            .get(pipeline_handle)
            .expect("the pipeline it just added");

        assert_eq!(
            pipeline.passes.len(),
            6,
            "one lit pass, the sky, and four post passes"
        );
        assert_eq!(
            pipeline.passes[0].pass, opaque_pass_handle,
            "the lit pass comes first"
        );
        assert_eq!(
            pipeline.passes[1].pass, sky_pass_handle,
            "the sky draws behind it"
        );
        let sky_pass = assets.get(sky_pass_handle).expect("the sky pass");
        assert!(sky_pass.enabled, "the pass is installed on");
        assert_eq!(
            sky_pass.shader,
            assets
                .handle_by_guid::<Shader>(sky::EQUIRECT_SHADER_GUID)
                .expect("the equirect sky shader"),
            "the pass names the kind of sky the rendering chain accepts"
        );
    }

    /// The meta beside the shader source carries the guid the materials that
    /// draw through it name, so a material that names the shader resolves it.
    #[test]
    fn the_shader_file_carries_the_guid_its_materials_name() {
        let meta_text = std::fs::read_to_string(
            crate::resources_directory().join(format!("{SHADER_PATH}.meta")),
        )
        .expect("the shipped meta is in the shader crate");
        let meta_document =
            pill_engine::asset_document::parse(meta_text.as_bytes()).expect("the meta parses");
        assert_eq!(
            meta_document["guid"].as_str(),
            Some(SHADER_GUID.to_string().as_str()),
            "`{SHADER_PATH}.meta` must carry the guid every material names"
        );
        assert_eq!(
            meta_document["asset_type"].as_str(),
            Some(<Shader as pill_engine::ImportedAsset>::metadata_type_name()),
            "the meta must describe a shader"
        );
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
