//! The built-in pipelines: the shaders the engine installs, and the installers
//! that put them in an asset store.
//!
//! # Responsibilities
//!
//! - Import a built-in shader from its `.hlsl` source and the `.hlsl.meta`
//!   beside it ([`import_shader`]), the same way a project's shader is
//!   imported.
//! - Install the unlit, lambert and toon built-ins and their materials
//!   ([`builtin`]).
//!
//! # Design
//!
//! A built-in shader is an ordinary asset. Its slots, its bindings and the guid
//! a material file names all live in the meta beside the source. What makes it
//! built in is that the engine imports it without anyone asking, so a renderer
//! can draw the material that names it.
//!
//! The installers are idempotent. A reload calls them again on every
//! generation, and a store that already holds an asset hands back the one it
//! has instead of adding a second copy.

// External crates
use pill_engine::{AssetGuid, AssetImport, AssetManager, Handle, MetadataPolicy};
#[cfg(feature = "wgsl")]
use pill_rendering::Material;
use pill_rendering::Shader;

/// The unlit, lambert and toon built-ins.
pub mod builtin;
/// The content of the default PBR picture.
#[cfg(feature = "wgsl")]
pub mod pbr_pipeline;
/// The shaders and materials of the post-processing passes.
#[cfg(feature = "wgsl")]
pub mod post_processing;
/// The simple lit rendering chain a project can opt into.
#[cfg(feature = "wgsl")]
pub mod simple_pipeline;
/// The sky shaders, the sky material, and a sky pass for pipeline files.
#[cfg(feature = "wgsl")]
pub mod sky;

// =============================================================================
// ShaderSourceRecord
// =============================================================================

/// The cooked files a built-in shader asset was built from.
///
/// Each pipeline's `SHADER_SOURCES` table holds one entry per shader it
/// installs. The development shader reload uses the table to map an edited
/// cooked file back to the assets built from it.
///
/// `vertex_path` and `fragment_path` name cooked `.wgsl` files, which is what
/// the host hands over. The asset itself is named after the `.hlsl` source it
/// was imported from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShaderSourceRecord {
    /// The name the shader asset is stored under. An imported asset takes its
    /// name from the path of the `.hlsl` source it came from.
    pub shader_asset_name: &'static str,
    /// Its vertex stage.
    pub vertex_path: &'static str,
    /// Its fragment stage.
    pub fragment_path: &'static str,
}

/// Every shader asset the built-in pipelines install, with its files.
///
/// The development shader reload reads this table to map an edited file back
/// to the assets built from it. The pipelines' `install` functions import from
/// their own paths, so the table could fall behind them; the built-ins' tests
/// check each record against the shader really installed.
#[cfg(feature = "wgsl")]
pub fn all_shader_sources() -> impl Iterator<Item = &'static ShaderSourceRecord> {
    pbr_pipeline::SHADER_SOURCES
        .iter()
        .chain(post_processing::SHADER_SOURCES)
        .chain(simple_pipeline::SHADER_SOURCES)
        .chain(sky::SHADER_SOURCES)
}

// =============================================================================
// Free Functions
// =============================================================================

/// Imports one of the engine's own shaders, or hands back the one the store
/// already holds.
///
/// `shader_source_path` is the `.hlsl` source, relative to this crate's `res/`.
/// The settings come from the `.hlsl.meta` beside it. The slots, the bindings
/// and the guid are therefore declared once, next to the source, exactly as a
/// project's shader declares them.
///
/// # Errors
///
/// Returns the store's import error when the source or its meta will not load.
///
/// # Panics
///
/// Panics when the shader the store yields does not carry `asset_guid`, which
/// happens when the source's `.hlsl.meta` is missing or names another guid. A
/// shader like that would be one no material file could name.
pub fn create_shader_from_file(
    assets: &mut AssetManager,
    shader_source_path: &str,
    asset_guid: AssetGuid,
) -> Result<Handle<Shader>, Box<dyn std::error::Error>> {
    // Step 1: Hand back the shader when the store already holds it, so calling
    // this again adds no second copy.
    if let Some(handle) = assets.handle_by_name::<Shader>(shader_source_path) {
        return Ok(handle);
    }
    // Step 2: Import the source and check the guid its meta declares.
    let imported_shader = assets.import(AssetImport::<Shader>::new(
        shader_source_path,
        MetadataPolicy::ReadIfPresent,
    ))?;
    assert_eq!(
        imported_shader.guid,
        Some(asset_guid),
        "`{shader_source_path}` must carry the guid its module declares"
    );
    Ok(imported_shader.handle)
}

/// Imports the material a shipped file names, or hands back the one the store
/// already holds.
#[cfg(feature = "wgsl")]
fn import_material(
    assets: &mut AssetManager,
    path: &str,
) -> Result<Handle<Material>, Box<dyn std::error::Error>> {
    if let Some(material) = assets.handle_by_name::<Material>(path) {
        return Ok(material);
    }
    let imported = assets.import_standalone_asset::<Material>(std::path::Path::new(path));
    let imported = imported.map_err(|error| {
        format!(
            "module '{}' requires its resource '{path}', which did not import: {error}",
            crate::MODULE_NAME
        )
    })?;
    Ok(imported.handle)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(all(test, feature = "wgsl"))]
mod tests {
    use super::*;

    use pill_engine::Engine;
    use pill_rendering::Shader;

    /// Every record names a shader the pipelines really install, and the two
    /// cooked files it points at are the ones its stages came from.
    ///
    /// This makes the table agree with what the installers really do. If a
    /// record's paths moved, an edited file would no longer find its asset; if
    /// the meta named a different vertex stage, this test would fail instead of
    /// a shader drawing wrong.
    #[test]
    fn every_shader_source_record_matches_an_installed_shader() {
        let mut engine = Engine::new();
        assert_eq!(pill_rendering::register(&mut engine), 0);
        crate::declare_crate_roots();
        let assets = engine
            .world_mut()
            .get_resource_mut::<AssetManager>()
            .expect("the engine inserts the store");
        pbr_pipeline::install(assets).expect("the PBR rendering chain installs");
        simple_pipeline::install(assets).expect("a free name");
        sky::create_default_assets(assets).expect("a free name");
        post_processing::install(assets).expect("a free name");

        let resources_directory = crate::resources_directory();
        for record in all_shader_sources() {
            let shader = assets
                .get_by_name::<Shader>(record.shader_asset_name)
                .unwrap_or_else(|| panic!("{} is not installed", record.shader_asset_name));
            for stage_path in [record.vertex_path, record.fragment_path] {
                let file_text = std::fs::read_to_string(resources_directory.join(stage_path))
                    .unwrap_or_else(|error| panic!("{stage_path}: {error}"));
                let stage_wgsl = if stage_path == record.vertex_path {
                    &shader.vertex_wgsl
                } else {
                    &shader.fragment_wgsl
                };
                assert_eq!(stage_wgsl, &file_text, "{}", record.shader_asset_name);
            }
        }
    }
}
