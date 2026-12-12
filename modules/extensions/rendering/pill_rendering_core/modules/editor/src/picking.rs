//! Scene picking on the rendering data extension's editor side: which
//! instances a pick may hit, the camera it looks through, and the entity an
//! answer names.
//!
//! # Responsibilities
//!
//! - Turn each queued [`PickRequest`] into an instance-id snapshot: the scene's
//!   drawables, the surface's camera, and a projection cropped to the pixel
//!   ([`build_snapshot`]).
//! - Remember which entities a request sent, so an answer's id can name one
//!   ([`PickInstances`]).
//! - Hand the answer back as the editor's own [`PickResult`].
//!
//! # Design
//!
//! The renderer only draws instance ids: it writes one more than an instance's
//! position into a small target. Everything that decides what is pickable lives
//! here, so the renderer knows nothing about entities, gizmos or editor
//! handles: the list these functions build is the list the ids index.
//!
//! The camera comes from the surface's camera binding, which is the camera the
//! frame draws that surface through, so a click finds what the person sees
//! under the pointer. The projection is cropped to the pixel's neighbourhood,
//! so a one-texel target shows exactly the pixel that was asked about.
//!
//! These functions run from the snapshot exchange in [`crate::snapshots`], in
//! the `project` phase, before the renderer's `rendering` system in
//! `post_project`, so a pick asked for this frame is drawn this frame.

// External crates
use pill_core::math::Matrix4f;
use pill_engine::common_components::TransformComponent;
use pill_engine::{AssetManager, Entity, Query};
use pill_renderer_api::editor::{
    PickHit, PickRequest, PickResult, PickResults, SnapshotCamera, SnapshotContent, SnapshotOutput,
    SnapshotRequest, SnapshotRequests,
};
use pill_renderer_api::{resolve_camera_binding, SurfaceCameras, SurfaceView};
use pill_rendering::components::{CameraComponent, MeshRendererComponent};
use pill_rendering_core::camera::{
    orthographic_matrix, perspective_matrix, sanitize_orthographic_height,
    sanitize_projection_inputs, view_matrix,
};
use pill_rendering_core::frame::collect_instances;

// =============================================================================
// Constants
// =============================================================================

/// The edge length of a pick's target, in texels.
///
/// One texel is enough: the projection is cropped so that this texel covers
/// exactly the pixel the request asked about.
const PICK_TARGET_SIZE: u32 = 1;

/// How many unanswered requests keep their entity lists.
///
/// A request is answered within a few frames. The cap stops a renderer that
/// never answers from growing the list for the whole session.
const PENDING_PICKS_MAX: usize = 64;

// =============================================================================
// Remembered Instances
// =============================================================================

/// The entities each unanswered pick sent, by request id.
///
/// The answer is one number, a position in the list the request carried, so the
/// list has to outlive the frame that asked for it. The lists live in the world
/// and keep their shared name, so a reloaded editor crate finds the picks the
/// previous image was still waiting for.
#[derive(Default)]
pub struct PickInstances {
    /// The remembered requests and their lists, oldest first.
    remembered_picks: Vec<(PickRequest, Vec<Entity>)>,
}

impl PickInstances {
    /// Remembers one request and the entities it sent.
    pub fn remember(&mut self, request: PickRequest, entities: Vec<Entity>) {
        self.remembered_picks.push((request, entities));
        if self.remembered_picks.len() > PENDING_PICKS_MAX {
            self.remembered_picks.remove(0);
        }
    }

    /// Removes one remembered request and its entities from the list, and
    /// returns them.
    pub fn take(&mut self, id: u64) -> Option<(PickRequest, Vec<Entity>)> {
        let remembered_pick_index = self
            .remembered_picks
            .iter()
            .position(|(request, _)| request.id == id)?;
        Some(self.remembered_picks.remove(remembered_pick_index))
    }
}

impl pill_engine::Resource for PickInstances {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    fn shared_name() -> Option<&'static str> {
        Some("pill_rendering_core_editor::PickInstances")
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Names the entity one instance-id answer stands for, and appends the result.
///
/// `encoded_instance_id` is `0` for nothing, or one more than the position of
/// the instance the request sent.
pub fn answer_pick(
    id: u64,
    encoded_instance_id: u32,
    pick_results: &mut PickResults,
    pick_instances: &mut PickInstances,
) {
    let Some((request, entities)) = pick_instances.take(id) else {
        return;
    };
    let hit = if encoded_instance_id == 0 {
        PickHit::Nothing
    } else {
        entities
            .get(encoded_instance_id as usize - 1)
            .map_or(PickHit::Nothing, |entity| PickHit::Entity(*entity))
    };
    pick_results.results.push(PickResult { request, hit });
}

/// Builds one request's snapshot and returns the entities it sent, so the
/// answer can be mapped back.
pub fn build_snapshot(
    request: &PickRequest,
    assets: &AssetManager,
    surface_cameras: &SurfaceCameras,
    cameras: &mut Query<(Entity, &TransformComponent, &CameraComponent)>,
    drawables: &mut Query<(Entity, &TransformComponent, &MeshRendererComponent)>,
    snapshot_requests: &mut SnapshotRequests,
) -> Vec<Entity> {
    let mut instances = Vec::new();
    collect_instances(
        assets,
        drawables
            .iter_mut()
            .map(|(entity, transform, renderer)| (entity, *transform, *renderer)),
        &mut instances,
    );
    if instances.is_empty() {
        return Vec::new();
    }
    let entities = instances.iter().map(|instance| instance.entity).collect();
    let Some(surface_view) = camera_for(request, surface_cameras, cameras) else {
        return Vec::new();
    };
    let Some(view_projection) = cropped_view_projection(&surface_view, request) else {
        return Vec::new();
    };
    snapshot_requests.pending.push(SnapshotRequest {
        id: request.id,
        size: PICK_TARGET_SIZE,
        // The instance ids ignore the colour the target opens with.
        background: [0.0, 0.0, 0.0, 1.0],
        content: SnapshotContent::Scene {
            instances,
            camera: SnapshotCamera {
                position: surface_view.transform.translation,
                view_projection: view_projection.to_cols_array_2d(),
            },
        },
        output: SnapshotOutput::InstanceIds,
    });
    entities
}

/// The camera the request's surface draws through.
pub fn camera_for(
    request: &PickRequest,
    surface_cameras: &SurfaceCameras,
    cameras: &mut Query<(Entity, &TransformComponent, &CameraComponent)>,
) -> Option<SurfaceView> {
    let camera_binding = surface_cameras.bindings.get(&request.surface)?;
    resolve_camera_binding(
        camera_binding,
        cameras
            .iter_mut()
            .map(|(entity, transform, camera)| (entity, *camera, *transform)),
    )
}

/// Returns one pixel's projection, cropped so that the region around the pixel
/// fills the whole target.
pub fn cropped_view_projection(
    surface_view: &SurfaceView,
    request: &PickRequest,
) -> Option<Matrix4f> {
    let (surface_width, surface_height) = (request.width, request.height);
    if surface_width == 0
        || surface_height == 0
        || request.x >= surface_width
        || request.y >= surface_height
    {
        return None;
    }
    let aspect = surface_width as f32 / surface_height as f32;
    let projection = if surface_view.camera.orthographic {
        let (camera_height, _) = sanitize_orthographic_height(&surface_view.camera);
        let (_, near, far, _) = sanitize_projection_inputs(&surface_view.camera);
        orthographic_matrix(camera_height, near, far, aspect)
    } else {
        let (vertical_fov, near, far, _) = sanitize_projection_inputs(&surface_view.camera);
        perspective_matrix(vertical_fov, near, far, aspect)
    };
    // Step 1: The pixel's centre in clip space. Pixel y runs down the screen
    // while clip y runs up.
    let centre_x = (request.x as f32 + 0.5) / surface_width as f32 * 2.0 - 1.0;
    let centre_y = 1.0 - (request.y as f32 + 0.5) / surface_height as f32 * 2.0;
    // Step 2: One pixel's width and height in clip space, so the crop covers
    // the asked pixel and nothing else.
    let half_width = 1.0 / surface_width as f32;
    let half_height = 1.0 / surface_height as f32;
    let crop = crop_matrix(
        centre_x - half_width,
        centre_x + half_width,
        centre_y - half_height,
        centre_y + half_height,
    );
    Some(crop * projection * view_matrix(&surface_view.transform))
}

/// Returns the matrix that maps the clip-space box from `x0` to `x1` and from
/// `y0` to `y1` onto the whole target.
pub fn crop_matrix(x0: f32, x1: f32, y0: f32, y1: f32) -> Matrix4f {
    let scale_x = 2.0 / (x1 - x0);
    let scale_y = 2.0 / (y1 - y0);
    Matrix4f::from_cols_array(&[
        scale_x,
        0.0,
        0.0,
        0.0,
        0.0,
        scale_y,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
        -(x1 + x0) / (x1 - x0),
        -(y1 + y0) / (y1 - y0),
        0.0,
        1.0,
    ])
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_engine::{Resource, World};

    /// Two pixels of one surface crop to different projections, and the middle
    /// one maps the camera's forward axis onto the middle of the target.
    #[test]
    fn the_crop_maps_the_asked_pixel_onto_the_target() {
        let surface_view = SurfaceView {
            camera: CameraComponent::default(),
            transform: TransformComponent::default(),
        };
        // An odd surface width has a pixel exactly at its middle, so the
        // camera's forward axis passes through that pixel's centre.
        let middle = PickRequest {
            id: 1,
            surface: pill_renderer_api::SurfaceId::PRIMARY,
            width: 101,
            height: 101,
            x: 50,
            y: 50,
        };
        let corner = PickRequest {
            x: 0,
            y: 0,
            ..middle
        };

        let middle_matrix = cropped_view_projection(&surface_view, &middle).expect("a crop");
        let corner_matrix = cropped_view_projection(&surface_view, &corner).expect("a crop");
        assert_ne!(middle_matrix, corner_matrix);

        // The middle pixel's ray points down the camera's forward axis, so its
        // crop maps that axis to the middle of the target.
        let clip = middle_matrix * pill_core::math::Vector4f::new(0.0, 0.0, -10.0, 1.0);
        assert!(
            (clip.x / clip.w).abs() < 0.02 && (clip.y / clip.w).abs() < 0.02,
            "the middle pixel landed away from the middle: {clip:?}"
        );
    }

    /// A pixel outside the surface has no crop, because there is nothing there
    /// to look at.
    #[test]
    fn a_pixel_outside_the_surface_has_no_crop() {
        let surface_view = SurfaceView {
            camera: CameraComponent::default(),
            transform: TransformComponent::default(),
        };
        let request = PickRequest {
            id: 1,
            surface: pill_renderer_api::SurfaceId::PRIMARY,
            width: 100,
            height: 100,
            x: 100,
            y: 3,
        };

        assert!(cropped_view_projection(&surface_view, &request).is_none());
    }

    /// A remembered request and its list are handed back once, so a late
    /// answer cannot name an entity the world has since reused.
    #[test]
    fn a_remembered_list_is_taken_once() {
        let mut world = World::new();
        let first = world.reserve_entity();
        let second = world.reserve_entity();
        let request = PickRequest {
            id: 7,
            surface: pill_renderer_api::SurfaceId::PRIMARY,
            width: 100,
            height: 100,
            x: 1,
            y: 2,
        };
        let mut instances = PickInstances::default();
        instances.remember(request, vec![first, second]);

        let (taken, entities) = instances.take(7).expect("the request was remembered");
        assert_eq!(taken.id, 7);
        assert_eq!(entities, vec![first, second]);
        assert!(instances.take(7).is_none());
    }

    /// The resource keeps its shared name, so a reloaded crate finds the picks
    /// the previous image was waiting for.
    #[test]
    fn the_instances_keep_their_shared_name() {
        assert_eq!(
            PickInstances::shared_name(),
            Some("pill_rendering_core_editor::PickInstances")
        );
    }
}
