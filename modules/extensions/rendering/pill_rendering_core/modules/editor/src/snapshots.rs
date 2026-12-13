//! The editor crate's single snapshot exchange: the requests previews and picks
//! send to a renderer, and the answers the renderer sends back.
//!
//! # Responsibilities
//!
//! - Answer each queued preview request as a snapshot, or as a refusal
//!   ([`snapshots_exchange`]).
//! - Answer each queued pick request as an instance-id snapshot.
//! - Hand a colour answer back as the editor's preview answer, and an id answer
//!   back as the entity it names.
//!
//! # Design
//!
//! One system drains the renderer's answers, because two systems reading the
//! same answer queue would race: whichever ran first would take an answer the
//! other was waiting for. The policy stays in [`crate::previews`] and
//! [`crate::picking`]; this module only routes, so it decides nothing about
//! assets or cameras.
//!
//! The system runs in the `project` phase, before the renderer's `rendering`
//! system in `post_project`, so a request made this frame is drawn this frame.

// External crates
use pill_engine::common_components::TransformComponent;
use pill_engine::{system, AssetManager, Entity, Query, Res, ResMut};
use pill_renderer_api::editor::{
    PickRequests, PickResults, PreviewRequests, PreviewResults, SnapshotAnswer, SnapshotRequests,
    SnapshotResults,
};
use pill_renderer_api::SurfaceCameras;
use pill_rendering::components::{CameraComponent, MeshRendererComponent};

// Current crate
use crate::picking::{self, PickInstances};
use crate::previews;

// =============================================================================
// The registered system
// =============================================================================

/// Exchanges the editor's requests with the renderer's snapshot answers.
///
/// A system takes at most seven parameters, so the resources and the two
/// queries travel as tuples. Clippy would rather have a named type, which the
/// system macro cannot take.
#[allow(clippy::type_complexity)]
#[system(
    name = "rendering_core_snapshots",
    run_phase = "project",
    run_in_edit_mode = true
)]
pub fn snapshots_exchange(
    mut preview_requests: ResMut<PreviewRequests>,
    mut pick_requests: ResMut<PickRequests>,
    (
        mut snapshot_requests,
        mut snapshot_results,
        mut preview_results,
        mut pick_results,
        mut pick_instances,
    ): (
        ResMut<SnapshotRequests>,
        ResMut<SnapshotResults>,
        ResMut<PreviewResults>,
        ResMut<PickResults>,
        ResMut<PickInstances>,
    ),
    assets: Res<AssetManager>,
    surface_cameras: Res<SurfaceCameras>,
    (mut cameras, mut drawables): (
        Query<(Entity, &TransformComponent, &CameraComponent)>,
        Query<(Entity, &TransformComponent, &MeshRendererComponent)>,
    ),
) {
    let (
        Some(mut preview_requests),
        Some(mut pick_requests),
        Some(mut snapshot_requests),
        Some(mut snapshot_results),
        Some(mut preview_results),
        Some(mut pick_results),
        Some(mut pick_instances),
    ) = (
        preview_requests.get_mut(),
        pick_requests.get_mut(),
        snapshot_requests.get_mut(),
        snapshot_results.get_mut(),
        preview_results.get_mut(),
        pick_results.get_mut(),
        pick_instances.get_mut(),
    )
    else {
        return;
    };
    // Step 1: Hand every finished answer to its own caller.
    for snapshot_result in snapshot_results.take() {
        match snapshot_result.answer {
            SnapshotAnswer::Colour(image) => preview_results.results.push(image),
            SnapshotAnswer::InstanceIds(encoded_instance_id) => {
                picking::answer_pick(
                    snapshot_result.id,
                    encoded_instance_id,
                    &mut pick_results,
                    &mut pick_instances,
                );
            }
        }
    }
    let Some(asset_manager) = assets.get() else {
        return;
    };
    // Step 2: Ask for the previews this frame queued.
    previews::request_preview_snapshots(
        &mut preview_requests,
        asset_manager,
        &mut snapshot_requests,
        &mut preview_results,
    );
    // Step 3: Ask for the picks this frame queued.
    let Some(surface_camera_bindings) = surface_cameras.get() else {
        return;
    };
    for request in std::mem::take(&mut pick_requests.pending) {
        let entities = picking::build_snapshot(
            &request,
            asset_manager,
            surface_camera_bindings,
            &mut cameras,
            &mut drawables,
            &mut snapshot_requests,
        );
        if entities.is_empty() {
            pick_results
                .results
                .push(pill_renderer_api::editor::PickResult {
                    request,
                    hit: pill_renderer_api::editor::PickHit::Nothing,
                });
            continue;
        }
        pick_instances.remember(request, entities);
    }
}
