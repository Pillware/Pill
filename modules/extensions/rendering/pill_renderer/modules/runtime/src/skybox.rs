//! The scene's sky: one component becomes the chain's sky pass.
//!
//! # Responsibilities
//!
//! - Read the first [`SkyboxComponent`] a world carries and turn its value into
//!   the one sky material the chain's sky pass draws (`skybox_system`).
//! - Turn the sky off again when no entity carries the component, so a scene
//!   that removes its sky stops drawing one.
//!
//! # Design
//!
//! The sky is an ordinary material on an ordinary pass: the pass, its two
//! shaders and the rule that places it after the lit pass all already exist in
//! `pill_rendering_shaders`. What was missing is the scene's way to say which
//! panorama it stands in, and that is this component.
//!
//! The system writes only what changed. Every value it would set - the pass's
//! material, the material's texture and its three parameters - is compared with
//! what the store already holds, so a frame that changes nothing writes nothing
//! and the renderer rebuilds no chain. A project that names a sky material of
//! its own in a pass of its own keeps it: this system only ever touches the
//! material it created.

// External crates
use pill_core::telemetry::telemetry_target;
use pill_engine::{system, AssetManager, Handle, Query, ResMut, SystemError};
use pill_rendering::{
    Material, MaterialParameter, MaterialTexture, Shader, SkyboxComponent, Texture,
};
use pill_rendering_shaders::pipelines::{pbr_pipeline, skybox};

// =============================================================================
// Constants
// =============================================================================

/// The name of the material this system keeps in the store.
///
/// One name, so a second update replaces the sky instead of adding another. It
/// is not a path on disk: the editor lists it under the store's own names, and
/// a project that authors a sky material of its own gives it another name.
const SKY_MATERIAL_NAME: &str = "pill.pbr.material.sky";

/// The slot the skybox shaders read the panorama from.
const SKY_SLOT: &str = skybox::SKY_SLOT;

// =============================================================================
// Systems
// =============================================================================

/// Publishes the world's [`SkyboxComponent`] as the chain's sky.
///
/// It runs after the frame is filled, because it belongs to the same update as
/// the lights and the cameras: what a scene declares in one update reaches the
/// renderer in the same frame's chain.
///
/// Returns `Ok` and does nothing while the world has neither an asset store nor
/// a sky component; the system never fails a frame.
#[system(name = "skybox", run_phase = "post_project")]
pub fn skybox_system(
    mut assets: ResMut<AssetManager>,
    mut skyboxes: Query<&SkyboxComponent>,
) -> Result<(), SystemError> {
    let Some(mut assets) = assets.get_mut() else {
        return Ok(());
    };

    // Step 1: Take the first sky the world declares. A second one is ignored
    // rather than merged: a scene stands in one sky, and picking the first keeps
    // the answer stable as entities are added.
    let skybox = skyboxes.iter_mut().next().copied();

    // Step 2: Turn the sky off when the scene declares none. A chain that never
    // had one keeps its disabled pass, which draws nothing.
    let Some(skybox) = skybox else {
        if let Err(error) = pbr_pipeline::set_skybox(&mut assets, None) {
            pill_core::warn!(
                target: telemetry_target::RENDERING,
                "the sky is not turned off: {error}"
            );
        }
        return Ok(());
    };

    // Step 3: A handle that names no loaded panorama draws no sky, the same
    // rule a mesh follows. The material is still cleared so a sky that was
    // replaced by a broken reference does not keep drawing the old image.
    let texture_handle = if assets.get(skybox.texture).is_some() {
        skybox.texture
    } else {
        Handle::INVALID
    };

    // Step 4: Write the material, then hand it to the pass.
    let Some(shader_handle) = assets.handle_by_guid::<Shader>(skybox::EQUIRECT_SHADER_GUID) else {
        pill_core::warn!(
            target: telemetry_target::RENDERING,
            "the sky is not drawn: the equirect skybox shader is not in the store"
        );
        return Ok(());
    };
    if let Err(error) = write_sky_material(&mut assets, shader_handle, texture_handle, &skybox) {
        pill_core::warn!(
            target: telemetry_target::RENDERING,
            "the sky is not drawn: {error}"
        );
        return Ok(());
    }

    // Step 5: The pass draws that material, or nothing when the reference did
    // not resolve.
    let material_handle = assets.handle_by_name::<Material>(SKY_MATERIAL_NAME);
    let material_handle = if texture_handle == Handle::INVALID {
        None
    } else {
        material_handle
    };
    if let Err(error) = pbr_pipeline::set_skybox(&mut assets, material_handle) {
        pill_core::warn!(
            target: telemetry_target::RENDERING,
            "the sky is not drawn: {error}"
        );
    }
    Ok(())
}

// =============================================================================
// Free Functions
// =============================================================================

/// Creates or updates the sky material, and returns whether it changed.
///
/// Only the values that differ are written, so a store that already holds what
/// the component asks for is left alone and the renderer rebuilds nothing.
///
/// # Errors
///
/// Returns the store's error when its name is taken by an asset of another
/// type.
fn write_sky_material(
    assets: &mut AssetManager,
    shader_handle: Handle<Shader>,
    texture_handle: Handle<Texture>,
    skybox: &SkyboxComponent,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut desired_material = sky_material(shader_handle, texture_handle, skybox);
    let existing_material_handle = assets.handle_by_name::<Material>(SKY_MATERIAL_NAME);
    let Some(existing_material_handle) = existing_material_handle else {
        assets.add_named(SKY_MATERIAL_NAME, desired_material)?;
        return Ok(());
    };
    let Some(stored_material) = assets.get(existing_material_handle) else {
        assets.add_named(SKY_MATERIAL_NAME, desired_material)?;
        return Ok(());
    };
    if stored_material.shader == desired_material.shader
        && stored_material.parameters == desired_material.parameters
        && stored_material.rendering_order == desired_material.rendering_order
        && bound_sky_texture_handle(stored_material) == Some(texture_handle)
    {
        return Ok(());
    }
    // The name keeps its handle, so the pass that already draws this material
    // keeps drawing it: only the values move.
    desired_material.name = stored_material.name.clone();
    if let Some(slot) = assets.get_mut(existing_material_handle) {
        *slot = desired_material;
    }
    Ok(())
}

/// The panorama the material binds in the sky slot, if it binds one.
fn bound_sky_texture_handle(material: &Material) -> Option<Handle<Texture>> {
    material.textures.get(SKY_SLOT).map(|bound| bound.texture)
}

/// The material a sky component asks for.
fn sky_material(
    shader_handle: Handle<Shader>,
    texture_handle: Handle<Texture>,
    skybox: &SkyboxComponent,
) -> Material {
    let mut material_parameters = skybox::default_sky_material_parameters();
    material_parameters.insert(
        "skybox_tint".to_owned(),
        MaterialParameter::Color(skybox.tint),
    );
    material_parameters.insert(
        "skybox_exposure".to_owned(),
        MaterialParameter::Scalar(skybox.exposure),
    );
    material_parameters.insert(
        "skybox_rotation".to_owned(),
        MaterialParameter::Scalar(skybox.rotation_degrees),
    );
    let mut material_textures = std::collections::BTreeMap::new();
    material_textures.insert(
        SKY_SLOT.to_owned(),
        MaterialTexture {
            texture: texture_handle,
        },
    );
    Material {
        name: SKY_MATERIAL_NAME.to_owned(),
        shader: shader_handle,
        textures: material_textures,
        parameters: material_parameters,
        // The sky draws over everything it is allowed to cover, so its order
        // among material draws never matters.
        rendering_order: u8::MAX,
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_rendering::MaterialParameter;

    /// The material the component asks for carries the panorama in the sky slot
    /// and the component's own exposure, tint and rotation.
    #[test]
    fn the_material_carries_the_components_parameters() {
        let skybox = SkyboxComponent {
            texture: Handle::INVALID,
            exposure: 2.0,
            tint: [0.5, 0.25, 1.0],
            rotation_degrees: 90.0,
        };
        let material = sky_material(Handle::INVALID, Handle::INVALID, &skybox);

        assert_eq!(
            material.parameters["skybox_tint"],
            MaterialParameter::Color([0.5, 0.25, 1.0])
        );
        assert_eq!(
            material.parameters["skybox_exposure"],
            MaterialParameter::Scalar(2.0)
        );
        assert_eq!(
            material.parameters["skybox_rotation"],
            MaterialParameter::Scalar(90.0)
        );
        assert_eq!(material.textures[SKY_SLOT].texture, Handle::INVALID);
    }

    /// A sky nobody configured is the image as it was stored: exposure 1, white,
    /// no rotation.
    #[test]
    fn a_default_sky_changes_nothing_about_the_image() {
        let material = sky_material(
            Handle::INVALID,
            Handle::INVALID,
            &SkyboxComponent::default(),
        );
        assert_eq!(
            material.parameters["skybox_exposure"],
            MaterialParameter::Scalar(1.0)
        );
        assert_eq!(
            material.parameters["skybox_tint"],
            MaterialParameter::Color([1.0; 3])
        );
        assert_eq!(
            material.parameters["skybox_rotation"],
            MaterialParameter::Scalar(0.0)
        );
    }
}
