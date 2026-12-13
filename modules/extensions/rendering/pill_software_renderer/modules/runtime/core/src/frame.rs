//! The software renderer's frame system. It reads what the world holds and
//! hands it to `pill_rendering_core`, which builds the frame.
//!
//! # Responsibilities
//!
//! - Declare the post-update `rendering` system, and register it under the
//!   renderer's own owner.
//! - Read every resource and query the frame needs, turn each one into a plain
//!   value, and call [`pill_rendering_core::frame::update_frame`].
//! - Ask the UI producer for its textures again the first time this renderer
//!   image finds a UI slot, because a rebuilt renderer starts empty while the
//!   producer outlives it.
//!
//! # Design
//!
//! The frame building itself lives in `pill_rendering_core`, shared with the
//! other renderers. This module is the software renderer's half of that
//! contract: it knows which resources exist in the world and how a query hands
//! its rows over. Each renderer declares its own system, so no module loads the
//! other renderer's code.

// Standard library
use std::sync::atomic::{AtomicBool, Ordering};

// External crates
use pill_engine::{system, AssetManager, Entity, Query, Res, ResMut, SystemError};
use pill_renderer_api::{RenderFrame, SurfaceCameras};
use pill_rendering::RenderingManager;

// Current crate
use crate::components::{
    AmbientLightComponent, CameraComponent, DirectionalLightComponent, FogComponent,
    MeshRendererComponent, TransformComponent,
};

// =============================================================================
// Constants
// =============================================================================

/// Whether this renderer image has already asked the UI producer to send its
/// textures again.
///
/// A reload loads a new copy of this module, and its static values start from
/// scratch. The flag therefore answers "has this copy asked yet?", and the
/// first frame that finds a UI slot asks for every texture.
static UI_TEXTURES_REQUESTED: AtomicBool = AtomicBool::new(false);

// =============================================================================
// Types
// =============================================================================

/// The resources [`rendering_system`] reads besides the frame, the assets and
/// the rendering manager.
///
/// They share one parameter because a system function takes at most seven.
type RenderingExtras<'w> = (
    Res<'w, pill_engine::Time>,
    Res<'w, SurfaceCameras>,
    ResMut<'w, pill_renderer_api::DebugDraw>,
    Res<'w, pill_renderer_api::editor::SelectionOutlines>,
    ResMut<'w, pill_ui_frame::UiFrameSlot>,
    ResMut<'w, pill_renderer_api::editor::SnapshotRequests>,
);

/// The world's lights and its fog, which the frame is built from.
///
/// They share one parameter for the reason [`RenderingExtras`] gives: a system
/// function can take at most seven parameters.
type SceneEnvironment<'w> = (
    Query<
        'w,
        (
            Entity,
            &'w TransformComponent,
            &'w DirectionalLightComponent,
        ),
    >,
    Query<'w, &'w AmbientLightComponent>,
    Query<'w, &'w FogComponent>,
);

// =============================================================================
// Free Functions
// =============================================================================

/// Fills the frame from the current world, once per update.
///
/// It runs as the post-update `rendering` system, so gameplay has already
/// written the components it reads. If the world has no frame resource or no
/// asset store, the system returns without drawing anything.
#[system(
    name = "rendering",
    run_phase = "post_project",
    run_in_edit_mode = true
)]
pub fn rendering_system(
    mut frame: ResMut<RenderFrame>,
    assets: Res<AssetManager>,
    rendering_manager: Res<RenderingManager>,
    (
        time,
        surface_cameras,
        mut debug_draw,
        outlines,
        mut ui_slot,
        mut snapshot_requests,
    ): RenderingExtras<'_>,
    mut cameras: Query<(Entity, &TransformComponent, &CameraComponent)>,
    mut drawables: Query<(Entity, &TransformComponent, &MeshRendererComponent)>,
    mut lights: SceneEnvironment<'_>,
) -> Result<(), SystemError> {
    let Some(mut frame) = frame.get_mut() else {
        return Ok(());
    };
    let Some(assets) = assets.get() else {
        return Ok(());
    };

    // The debug geometry the systems drew, with the timed items counted down
    // by this frame's time step.
    let delta_seconds = time.get().map(|time| time.delta_seconds());
    let debug_frame = debug_draw
        .get_mut()
        .map(|mut debug_draw| {
            debug_draw.collect_frame(delta_seconds.unwrap_or(frame.delta_seconds))
        })
        .unwrap_or_default();
    let outlines = outlines
        .get()
        .cloned()
        .unwrap_or_else(pill_renderer_api::editor::SelectionOutlines::default);
    // Snapshot requests are taken off the resource and stored on the frame as
    // well, but no pass in this renderer answers them: picking and previews
    // belong to the editor, which always uses the GPU renderer.
    let pending_snapshot_requests = snapshot_requests
        .get_mut()
        .map(|mut requests| std::mem::take(&mut requests.pending))
        .unwrap_or_default();
    // The frame's UI comes from the world's only producer. A rebuilt renderer
    // starts with an empty texture map, but the producer has already sent
    // every image once. So the first time this image finds a slot, ask for all
    // of them again.
    let ui = match ui_slot.get_mut() {
        Some(mut slot) => {
            if !UI_TEXTURES_REQUESTED.swap(true, Ordering::Relaxed) {
                slot.request_texture_resend();
            }
            Some(slot.take())
        }
        None => None,
    };

    // The world's lights, sorted by entity id. A query returns its rows in
    // archetype order rather than entity order, and the light block keeps only
    // the first four lights, so sorting here fixes which four those are.
    let mut directional_lights: Vec<(u64, TransformComponent, DirectionalLightComponent)> = lights
        .0
        .iter_mut()
        .map(|(entity, transform, light)| (entity.id(), *transform, *light))
        .collect();
    directional_lights.sort_unstable_by_key(|(id, _, _)| *id);
    let directional_lights: Vec<(TransformComponent, DirectionalLightComponent)> =
        directional_lights
            .into_iter()
            .map(|(_, transform, light)| (transform, light))
            .collect();
    let ambient_lights: Vec<AmbientLightComponent> = lights.1.iter_mut().copied().collect();
    // The fog the scene declares. This renderer has no sky, so a fog that asks
    // for the horizon keeps the colour beside the request, which is the same
    // fallback the GPU renderer uses when a sky does not resolve.
    let fog = lights
        .2
        .iter_mut()
        .next()
        .map(|fog| pill_renderer_api::FogView {
            color: fog.color,
            density: fog.density.max(0.0),
        })
        .unwrap_or_default();
    // The colour the frame starts from: whatever the world's rendering manager
    // names, or the engine default when it names nothing.
    let background = rendering_manager
        .get()
        .map(pill_rendering::RenderingManager::background)
        .unwrap_or(pill_renderer_api::DEFAULT_BACKGROUND);

    pill_rendering_core::frame::update_frame(
        &mut frame,
        pill_rendering_core::frame::FrameInput {
            assets,
            append_pipelines: &[],
            pipeline: rendering_manager
                .get()
                .and_then(|rendering_manager| rendering_manager.pipeline()),
            delta_seconds,
            debug: debug_frame,
            outlines,
            snapshot_requests: pending_snapshot_requests,
            surface_cameras: surface_cameras.get(),
            ui,
            directional_lights: &directional_lights,
            ambient_lights: &ambient_lights,
            // The software renderer has no sky of its own: the sky light is a
            // GPU renderer's, and a processor renderer that never draws one
            // contributes none.
            sky: None,
            // The software renderer runs no post-processing pass either, so it
            // has no profile to apply.
            post_processing: None,
            fog,
            background,
        },
        cameras
            .iter_mut()
            .map(|(entity, transform, camera)| (entity, *camera, *transform)),
        drawables
            .iter_mut()
            .map(|(entity, transform, renderer)| (entity, *transform, *renderer)),
    );
    Ok(())
}
