//! The scene's sky: one component names the material the sky pass draws.
//!
//! # Responsibilities
//!
//! - Publish the first [`SkyComponent`] a world carries on the chain's sky
//!   pass (`sky_system`).
//! - Turn the sky off again when no entity carries the component, or when the
//!   material it names no longer resolves, so a scene that removes its sky
//!   stops drawing one.
//!
//! # Design
//!
//! The sky is an ordinary material on an ordinary pass: the pass, its two
//! shaders and the rule that places it after the lit pass all live in
//! `pill_rendering_shaders`, which also ships
//! `materials/pill.pbr.material.sky` as a sky to start from. What a scene says
//! is which material it stands in, and that is this component.
//!
//! Nothing here authors the material. A project writes it as a `.material`
//! file, or builds it with `sky::sky_material`, and an editor lists, diffs
//! and hot reloads it like any other material. The system only points the
//! chain's sky pass at it, and `set_sky` writes that pass only when the
//! material or its enabled flag differs, so a frame that changes nothing
//! writes nothing and the renderer rebuilds no chain. A project that names a
//! sky material in a pass of its own keeps it: this system only ever touches
//! the chain's own sky pass.

// External crates
use pill_core::telemetry::telemetry_target;
use pill_engine::{system, AssetManager, Handle, Query, ResMut, SystemError};
use pill_rendering_shaders::pipelines::pbr_pipeline;

// Current crate
use crate::components::SkyComponent;

// =============================================================================
// Systems
// =============================================================================

/// Publishes the world's [`SkyComponent`] as the chain's sky.
///
/// It runs after the frame is filled, because it belongs to the same update as
/// the lights and the cameras: what a scene declares in one update reaches the
/// renderer in the same frame's chain.
///
/// Returns `Ok` and does nothing while the world has neither an asset store nor
/// a sky component; the system never fails a frame.
#[system(name = "sky", run_phase = "post_project")]
pub fn sky_system(
    mut assets: ResMut<AssetManager>,
    mut skyes: Query<&SkyComponent>,
) -> Result<(), SystemError> {
    let Some(mut assets) = assets.get_mut() else {
        return Ok(());
    };

    // Step 1: Take the first sky the world declares. A second one is ignored
    // rather than merged: a scene stands in one sky, and picking the first keeps
    // the answer stable as entities are added.
    let sky_material = skyes
        .iter_mut()
        .next()
        .map(|sky| sky.material)
        .filter(|material| *material != Handle::INVALID);

    // Step 2: A material the store no longer holds draws no sky, the same rule
    // a mesh follows. The pass is turned off rather than left naming the dropped
    // material, so a broken reference stops drawing instead of keeping the last
    // sky on screen.
    let sky_material = sky_material.filter(|material| assets.get(*material).is_some());

    // Step 3: The pass draws that material, or nothing when the scene names no
    // sky. The pass stays in the chain, disabled, so nothing has to be inserted
    // later.
    if let Err(error) = pbr_pipeline::set_sky(&mut assets, sky_material) {
        pill_core::warn!(
            target: telemetry_target::RENDERING,
            "the sky is not drawn: {error}"
        );
    }
    Ok(())
}
