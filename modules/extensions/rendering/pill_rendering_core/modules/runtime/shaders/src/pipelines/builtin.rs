//! The unlit, lambert and toon built-ins, and the material each one ships.
//!
//! # Responsibilities
//!
//! - Name the shader sources, the material files and the guids the materials
//!   reference ([`UNLIT_SHADER_PATH`] and its neighbours).
//! - Install all six assets into a store ([`install`]).
//!
//! # Design
//!
//! The three shaders make the cheapest materials the engine ships, and the
//! simplest ones the software renderer can draw. They are installed wherever
//! the engine's own content is. A project gets them without declaring anything,
//! and a material file can name one by guid.
//!
//! The guids are literals, not derived from a name. A guid is an asset's
//! identity, and one derived from a path would follow whatever file took the
//! path later. These values are part of the engine's content contract. Changing
//! one breaks every material file that names it.

// Standard library
use std::path::Path;

// External crates
use pill_engine::{AssetGuid, AssetManager};
use pill_rendering::Material;

// Current crate
use crate::pipelines::create_shader_from_file;

// =============================================================================
// Constants
// =============================================================================

/// The unlit built-in's fragment source, relative to this crate's `res/`.
pub const UNLIT_SHADER_PATH: &str = "shaders/builtin_shaders/unlit_fragment.hlsl";
/// The guid the unlit shader's meta declares and its material names.
pub const UNLIT_SHADER_GUID: AssetGuid = AssetGuid::new(0x6a1f2c3d4b5e46a79c8d0e1f20314567);

/// The lambert built-in's fragment source.
pub const LAMBERT_SHADER_PATH: &str = "shaders/builtin_shaders/lambert_fragment.hlsl";
/// The guid the lambert shader's meta declares and its material names.
pub const LAMBERT_SHADER_GUID: AssetGuid = AssetGuid::new(0x7b2a3d4e5c6f47b8ad9e1f2031425566);

/// The toon built-in's fragment source.
pub const TOON_SHADER_PATH: &str = "shaders/builtin_shaders/toon_fragment.hlsl";
/// The guid the toon shader's meta declares and its material names.
pub const TOON_SHADER_GUID: AssetGuid = AssetGuid::new(0x8c3b4e5f6d7048c9be0f2a3142536677);

/// The source and guid of each built-in shader, in install order.
pub const SHADERS: &[(&str, AssetGuid)] = &[
    (UNLIT_SHADER_PATH, UNLIT_SHADER_GUID),
    (LAMBERT_SHADER_PATH, LAMBERT_SHADER_GUID),
    (TOON_SHADER_PATH, TOON_SHADER_GUID),
];

/// The material file each built-in ships, relative to this crate's `res/`.
pub const MATERIALS: &[&str] = &[
    "materials/pill.unlit.material",
    "materials/pill.lambert.material",
    "materials/pill.toon.material",
];

// =============================================================================
// Free Functions
// =============================================================================

/// Imports the three built-in shaders and their materials, or hands back the
/// ones the store already holds.
///
/// Idempotent, so it is safe to call once per generation, which is what a
/// renderer's registration does. A material is named by the path it was
/// imported from and keyed by the guid in its own header. A project that
/// references it by guid therefore keeps the reference.
///
/// # Errors
///
/// Returns the store's error when a source, a meta or a material file will not
/// load. It also fails when a name one of them owns is already taken by another
/// asset type.
///
/// # Panics
///
/// Panics when a built-in shader's `.hlsl.meta` is missing or does not declare
/// the guid its constant here holds; see [`import_shader`].
pub fn install(assets: &mut AssetManager) -> Result<(), Box<dyn std::error::Error>> {
    // Step 1: The shaders first, because a material file names one by guid and
    // could load before this runs.
    for (relative_path, asset_guid) in SHADERS {
        create_shader_from_file(assets, relative_path, *asset_guid)?;
    }

    // Step 2: The materials, named by their path and keyed by their header.
    for relative_path in MATERIALS {
        if assets.handle_by_name::<Material>(relative_path).is_some() {
            continue;
        }
        assets
            .import_standalone_asset::<Material>(Path::new(relative_path))
            .map_err(|error| {
                format!(
                    "module '{}' requires its resource '{relative_path}', which did not import: {error}",
                    crate::MODULE_NAME
                )
            })?;
    }
    Ok(())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    use pill_engine::Engine;
    use pill_rendering::Shader;

    /// Installing puts all six assets in the store. Each shader sits under the
    /// path it was imported from and is keyed by the guid its material names,
    /// and a second install adds nothing.
    #[test]
    fn installing_the_builtins_puts_their_assets_in_the_store() {
        let mut engine = Engine::new();
        assert_eq!(pill_rendering::register(&mut engine), 0);
        let assets = engine
            .world_mut()
            .get_resource_mut::<AssetManager>()
            .expect("the engine inserts the store");

        install(assets).expect("the shipped content imports");
        install(assets).expect("a second install adds nothing");

        for (relative_path, asset_guid) in SHADERS {
            assert!(
                assets.get_by_name::<Shader>(relative_path).is_some(),
                "{relative_path} is not installed"
            );
            assert!(
                assets.handle_by_guid::<Shader>(*asset_guid).is_some(),
                "{relative_path} is not keyed by the guid its material names"
            );
        }
        for relative_path in MATERIALS {
            assert!(
                assets.get_by_name::<Material>(relative_path).is_some(),
                "{relative_path} is not installed"
            );
        }
    }
}
