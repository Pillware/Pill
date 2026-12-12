//! Turns a screen point into a world-space ray, and tells where that ray meets a
//! mesh.
//!
//! # Responsibilities
//!
//! - Build the ray that leaves the camera through a point on a surface, from
//!   the camera's parameters ([`ray_through_screen_point`]).
//! - Report where a ray first meets a mesh, placed by an instance's transform
//!   ([`ray_hits_mesh`]).
//! - Build the model matrix a transform places a mesh with ([`model_matrix`]).
//!
//! # Design
//!
//! A renderer with a GPU answers a pick by drawing the scene into a buffer of
//! instance ids and reading the pixel back. A renderer without one has to do
//! the same work on the processor, which is what this module is for. It needs
//! no device, only the camera matrices and the mesh data the world already
//! holds.
//!
//! The ray is unprojected through the inverse view-projection, so it points
//! exactly where the drawn pixel points, whatever projection the camera uses.
//! The test brings the ray into the mesh's own space instead of transforming
//! every triangle into the world, which keeps it one matrix inverse per
//! instance rather than one transform per vertex.
//!
//! Triangles are tested two-sided, so clicking a face from behind selects it
//! just as clicking it from the front does.

// External crates
use glam::{Vec3, Vec4};
use pill_core::math::Matrix4f;
use pill_rendering::assets::Mesh;
use pill_rendering::components::TransformComponent;

// =============================================================================
// Types
// =============================================================================

/// A ray in world space, described by where it starts and the direction it
/// travels in.
///
/// `direction` is unit length, so a hit distance is a distance in world units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ray {
    /// The point the ray starts at.
    pub origin: Vec3,
    /// The direction the ray travels in, normalized.
    pub direction: Vec3,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Builds the ray from the camera through `screen_point`, a point in surface
/// pixels measured from the surface's top-left corner.
///
/// `viewport` is the rectangle the camera draws into, and `camera_parameters`
/// are that camera's values for the frame being picked: the unprojection uses
/// their inverse view-projection.
///
/// Returns `None` when the viewport has no area, or when the camera's matrix
/// maps both planes onto the same point.
pub fn ray_through_screen_point(
    camera_parameters: &crate::camera::CameraParameters,
    screen_point: (f32, f32),
    viewport: pill_renderer_api::components::RenderViewport,
) -> Option<Ray> {
    // Step 1: The point in clip space. The viewport's own rectangle maps onto
    // the full -1..1 range, and y points up in clip space while it points down
    // in pixels.
    let viewport_width_pixels = viewport.width as f32;
    let viewport_height_pixels = viewport.height as f32;
    if viewport_width_pixels <= 0.0 || viewport_height_pixels <= 0.0 {
        return None;
    }
    let normalized_x = ((screen_point.0 - viewport.x as f32) / viewport_width_pixels) * 2.0 - 1.0;
    let normalized_y = 1.0 - ((screen_point.1 - viewport.y as f32) / viewport_height_pixels) * 2.0;

    // Step 2: Two points on the same screen position, one on the near plane
    // and one on the far plane, take the ray's direction.
    let unproject = |depth: f32| {
        let clip_position = Vec4::new(normalized_x, normalized_y, depth, 1.0);
        let world_position = camera_parameters.inverse_view_projection_matrix * clip_position;
        world_position / world_position.w
    };
    let near_plane_point = unproject(0.0);
    let far_plane_point = unproject(1.0);
    let direction = (far_plane_point - near_plane_point).truncate();
    if direction.length_squared() < f32::EPSILON {
        return None;
    }
    Some(Ray {
        origin: near_plane_point.truncate(),
        direction: direction.normalize(),
    })
}

/// Returns how far along `ray` the first hit on `mesh` lies, or `None` when the
/// ray misses.
///
/// `mesh` is placed in the world by `transform`. A mesh with no triangles or no
/// vertices is never hit. The distance is in world units along
/// [`Ray::direction`], so a caller picks the closest of several hits by taking
/// the smallest value.
pub fn ray_hits_mesh(ray: &Ray, mesh: &Mesh, transform: &TransformComponent) -> Option<f32> {
    if mesh.indices.len() < 3 || mesh.vertices.is_empty() {
        return None;
    }
    // Step 1: Bring the ray into the mesh's own space. A scale of zero on any
    // axis has no inverse, so the ray cannot be mapped into that space and the
    // instance reads as unhit.
    let model_transform = glam::Affine3A::from_scale_rotation_translation(
        Vec3::from_array(transform.scale),
        glam::Quat::from_array(pill_engine::common_components::rotation_or_identity(
            transform.rotation,
        )),
        Vec3::from_array(transform.translation),
    );
    let inverse_model_transform = model_transform.inverse();
    let mesh_space_origin = inverse_model_transform.transform_point3(ray.origin);
    // A direction is a vector, so it takes the linear part only, with no
    // translation. The inverse scale stretches it, which changes the unit its
    // hit distances come out in, so they are converted back below.
    let mesh_space_direction = inverse_model_transform.transform_vector3(ray.direction);
    if mesh_space_direction.length_squared() < f32::EPSILON {
        return None;
    }
    let mesh_to_world_scale = 1.0 / mesh_space_direction.length();
    let mesh_space_unit_direction = mesh_space_direction.normalize();

    // Step 2: Test every triangle, keeping the closest hit.
    let mut closest_distance: Option<f32> = None;
    for triangle_indices in mesh.indices.as_chunks::<3>().0 {
        let triangle_corners = [
            Vec3::from_array(mesh.vertices[triangle_indices[0] as usize].position),
            Vec3::from_array(mesh.vertices[triangle_indices[1] as usize].position),
            Vec3::from_array(mesh.vertices[triangle_indices[2] as usize].position),
        ];
        let Some(mesh_space_distance) = ray_triangle_distance(
            mesh_space_origin,
            mesh_space_unit_direction,
            triangle_corners,
        ) else {
            continue;
        };
        let world_distance = mesh_space_distance * mesh_to_world_scale;
        if closest_distance.is_none_or(|closest_so_far| world_distance < closest_so_far) {
            closest_distance = Some(world_distance);
        }
    }
    closest_distance
}

/// How far along `ray_direction` a triangle is hit, by the Möller-Trumbore test.
///
/// Returns `None` for a miss, for a triangle behind the origin, and for a
/// triangle seen edge-on, whose hit would be a line rather than a surface.
fn ray_triangle_distance(
    ray_origin: Vec3,
    ray_direction: Vec3,
    triangle_corners: [Vec3; 3],
) -> Option<f32> {
    let edge1 = triangle_corners[1] - triangle_corners[0];
    let edge2 = triangle_corners[2] - triangle_corners[0];
    let ray_cross_edge = ray_direction.cross(edge2);
    let determinant = edge1.dot(ray_cross_edge);
    // The determinant is the triangle's area projected onto the ray's
    // direction: near zero means the ray runs along the triangle's plane.
    if determinant.abs() < 1e-8 {
        return None;
    }
    let inverse_determinant = 1.0 / determinant;
    let from_corner = ray_origin - triangle_corners[0];
    let barycentric_u = from_corner.dot(ray_cross_edge) * inverse_determinant;
    if !(0.0..=1.0).contains(&barycentric_u) {
        return None;
    }
    let corner_cross_edge = from_corner.cross(edge1);
    let barycentric_v = ray_direction.dot(corner_cross_edge) * inverse_determinant;
    if barycentric_v < 0.0 || barycentric_u + barycentric_v > 1.0 {
        return None;
    }
    let distance = edge2.dot(corner_cross_edge) * inverse_determinant;
    (distance > 0.0).then_some(distance)
}

/// The model matrix a transform places a mesh with.
///
/// [`ray_hits_mesh`] inverts this matrix to bring its ray into the mesh's own
/// space, which is the only use the module makes of it.
pub fn model_matrix(transform: &TransformComponent) -> Matrix4f {
    Matrix4f::from(glam::Affine3A::from_scale_rotation_translation(
        Vec3::from_array(transform.scale),
        glam::Quat::from_array(pill_engine::common_components::rotation_or_identity(
            transform.rotation,
        )),
        Vec3::from_array(transform.translation),
    ))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    use pill_renderer_api::components::RenderViewport;

    /// A 2 by 2 square in the XY plane, facing `+Z`.
    fn square() -> Mesh {
        let vertex = |position| pill_rendering::assets::MeshVertex {
            position,
            texture_coordinates: [0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            tangent: [1.0, 0.0, 0.0],
            bitangent: [0.0, 1.0, 0.0],
        };
        Mesh::from_data(
            "square",
            vec![
                vertex([-1.0, -1.0, 0.0]),
                vertex([1.0, -1.0, 0.0]),
                vertex([1.0, 1.0, 0.0]),
                vertex([-1.0, 1.0, 0.0]),
            ],
            vec![0, 1, 2, 0, 2, 3],
        )
    }

    fn identity_transform() -> TransformComponent {
        TransformComponent::default()
    }

    #[test]
    fn a_ray_through_the_middle_of_the_square_hits_it() {
        let ray = Ray {
            origin: Vec3::new(0.0, 0.0, 5.0),
            direction: Vec3::new(0.0, 0.0, -1.0),
        };

        let distance = ray_hits_mesh(&ray, &square(), &identity_transform()).expect("the ray hits");

        assert!((distance - 5.0).abs() < 1e-4, "{distance}");
    }

    #[test]
    fn a_ray_beside_the_square_misses_it() {
        let ray = Ray {
            origin: Vec3::new(4.0, 0.0, 5.0),
            direction: Vec3::new(0.0, 0.0, -1.0),
        };

        assert_eq!(ray_hits_mesh(&ray, &square(), &identity_transform()), None);
    }

    /// A triangle seen exactly edge-on has no surface to hit.
    #[test]
    fn a_ray_along_the_squares_plane_misses_it() {
        let ray = Ray {
            origin: Vec3::new(0.0, -5.0, 0.0),
            direction: Vec3::new(0.0, 1.0, 0.0),
        };

        assert_eq!(ray_hits_mesh(&ray, &square(), &identity_transform()), None);
    }

    /// The transform places the mesh where the ray is tested against it: moved
    /// aside the same ray misses, moved closer it hits at the shorter
    /// distance.
    #[test]
    fn the_transform_places_the_mesh_the_ray_is_tested_against() {
        let ray = Ray {
            origin: Vec3::new(0.0, 0.0, 5.0),
            direction: Vec3::new(0.0, 0.0, -1.0),
        };
        let transform_moved_aside = TransformComponent {
            translation: [10.0, 0.0, 0.0],
            ..identity_transform()
        };

        assert_eq!(ray_hits_mesh(&ray, &square(), &transform_moved_aside), None);

        let transform_moved_closer = TransformComponent {
            translation: [0.0, 0.0, 3.0],
            ..identity_transform()
        };
        let distance = ray_hits_mesh(&ray, &square(), &transform_moved_closer)
            .expect("the ray hits the moved mesh");
        assert!((distance - 2.0).abs() < 1e-4, "{distance}");
    }

    /// A scaled instance is hit where it is drawn, and the distance is in world
    /// units even though the ray was tested in the mesh's own space.
    #[test]
    fn a_scaled_instance_is_hit_where_it_is_drawn() {
        let ray = Ray {
            origin: Vec3::new(0.0, 0.0, 5.0),
            direction: Vec3::new(0.0, 0.0, -1.0),
        };
        let scaled_transform = TransformComponent {
            scale: [4.0, 4.0, 1.0],
            ..identity_transform()
        };

        let distance = ray_hits_mesh(&ray, &square(), &scaled_transform)
            .expect("the ray hits the wide square");
        assert!((distance - 5.0).abs() < 1e-4, "{distance}");

        // A point outside the unscaled square but inside the wide one.
        let ray_beside_square = Ray {
            origin: Vec3::new(3.0, 0.0, 5.0),
            direction: Vec3::new(0.0, 0.0, -1.0),
        };
        assert!(ray_hits_mesh(&ray_beside_square, &square(), &identity_transform()).is_none());
        assert!(ray_hits_mesh(&ray_beside_square, &square(), &scaled_transform).is_some());
    }

    /// A click in the middle of the viewport sends the ray down the camera's
    /// forward axis.
    #[test]
    fn the_ray_through_the_middle_of_the_viewport_points_ahead() {
        let mut camera_parameters = crate::camera::CameraParameters::new();
        let camera = pill_rendering::components::CameraComponent::default();
        let transform = TransformComponent {
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        };
        camera_parameters.update_from_components(&camera, &transform, 1.0);
        let viewport = RenderViewport::new(0, 0, 100, 100);

        let ray = ray_through_screen_point(&camera_parameters, (50.0, 50.0), viewport)
            .expect("a ray exists");

        assert!(ray.direction.z < -0.99, "{:?}", ray.direction);
        assert!(ray.origin.distance(Vec3::ZERO) < 0.2, "{:?}", ray.origin);
    }

    /// A click on the right half sends the ray to the camera's right.
    #[test]
    fn a_click_off_centre_turns_the_ray_towards_that_side() {
        let mut camera_parameters = crate::camera::CameraParameters::new();
        let transform = TransformComponent {
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        };
        camera_parameters.update_from_components(
            &pill_rendering::components::CameraComponent::default(),
            &transform,
            1.0,
        );
        let viewport = RenderViewport::new(0, 0, 100, 100);

        let right_ray = ray_through_screen_point(&camera_parameters, (90.0, 50.0), viewport)
            .expect("a ray exists");
        let up_ray = ray_through_screen_point(&camera_parameters, (50.0, 10.0), viewport)
            .expect("a ray exists");

        assert!(right_ray.direction.x > 0.1, "{:?}", right_ray.direction);
        assert!(up_ray.direction.y > 0.1, "{:?}", up_ray.direction);
    }

    /// A viewport with no area has no ray to give.
    #[test]
    fn a_viewport_with_no_area_has_no_ray() {
        let camera_parameters = crate::camera::CameraParameters::new();
        let viewport = RenderViewport::new(0, 0, 0, 0);

        assert!(ray_through_screen_point(&camera_parameters, (0.0, 0.0), viewport).is_none());
    }
}
