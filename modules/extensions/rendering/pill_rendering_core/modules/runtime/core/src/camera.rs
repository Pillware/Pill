//! Turning a camera and a transform into the matrices a shader reads.
//!
//! # Responsibilities
//!
//! - Pack a camera's position, its view-projection matrix and the inverse of
//!   that matrix into the layout the shaders' `CameraParams` constant buffer
//!   expects ([`CameraParameters`]).
//! - Replace every projection input a perspective matrix cannot use, and name
//!   each replacement in a report ([`sanitize_projection_inputs`]). That covers
//!   a field of view outside `(0, 180)`, a near plane that is not positive, and
//!   a far plane at or inside the near one. Without this, a matrix full of NaN
//!   values draws a blank frame and nothing says why.
//! - Do the same for the world height an orthographic camera covers, and build
//!   either projection: [`orthographic_matrix`] beside [`perspective_matrix`],
//!   with [`sanitize_orthographic_height`] cleaning the height.
//!
//! # Design
//!
//! The matrices are rebuilt from the camera and transform components on every
//! update instead of being tracked, so a moved entity is always followed. The
//! same pass replaces the projection inputs that cannot be used and reports
//! what it replaced. A renderer logs that report once per change instead of
//! once per frame.
//!
//! The struct is `#[repr(C)]` because its bytes go to a shader unchanged. The
//! HLSL side is `CameraParams` in the shared shader sources'
//! `res/shaders/common_shaders/include/common.hlsl`. A field changed here has
//! to be changed there too, or every value after it is read from the wrong
//! place.

// External crates
use pill_core::math::{Matrix4f, Vector3f, Vector4f};
use pill_renderer_api::pass::View;
use pill_rendering::components::{CameraComponent, TransformComponent};

// =============================================================================
// Camera Parameters
// =============================================================================

/// The camera values a shader reads, in the layout of the `CameraParams`
/// constant buffer.
#[repr(C)]
#[derive(Debug, Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub struct CameraParameters {
    /// Camera position in world space.
    ///
    /// The shader declares three components, so the fourth stays zero. Those
    /// four bytes are the padding that puts the matrix after it at the offset
    /// both sides expect.
    pub camera_position: Vector4f,
    /// The view and projection matrices combined, applied to world-space
    /// positions by the vertex shader.
    pub view_projection_matrix: Matrix4f,
    /// The inverse of [`Self::view_projection_matrix`]. It takes a clip-space
    /// point back to world space, which is how a sky turns a pixel into the
    /// direction the camera looks along.
    pub inverse_view_projection_matrix: Matrix4f,
}

impl Default for CameraParameters {
    fn default() -> Self {
        Self::new()
    }
}

impl CameraParameters {
    /// Creates the empty value: the camera at the origin, with identity
    /// matrices, which the first update replaces.
    ///
    /// `Default` calls this, so both ways of building the parameters agree on
    /// what "empty" means.
    pub fn new() -> Self {
        Self {
            camera_position: Vector4f::ZERO,
            view_projection_matrix: Matrix4f::IDENTITY,
            inverse_view_projection_matrix: Matrix4f::IDENTITY,
        }
    }

    /// What a surface's camera sees through its viewport.
    pub fn of_view(view: &View) -> Self {
        let mut camera = Self::new();
        let aspect_ratio = view.viewport.width as f32 / view.viewport.height as f32;
        camera.update_from_components(&view.camera, &view.transform, aspect_ratio);
        camera
    }

    /// Rebuilds the uniform values from the camera and transform components.
    ///
    /// `aspect_ratio` is the width of the viewport the renderer draws into
    /// divided by its height. It is passed in rather than read here, so the
    /// projection follows that viewport.
    ///
    /// Returns a description of every projection input that had to be
    /// replaced, or `None` when the component's values were all usable.
    pub fn update_from_components(
        &mut self,
        camera_component: &CameraComponent,
        transform_component: &TransformComponent,
        aspect_ratio: f32,
    ) -> Option<String> {
        // Step 1: Copy the camera's world position out of the transform.
        self.camera_position = Vector4f::new(
            transform_component.translation[0],
            transform_component.translation[1],
            transform_component.translation[2],
            0.0,
        );

        // Step 2: Build the projection matrix, replacing any projection input
        // it cannot use. An impossible field of view or near/far pair would
        // otherwise become an infinity or a NaN in the matrix, which draws
        // nothing and leaves no error to look at.
        let (vertical_fov, near, far, perspective_report) =
            sanitize_projection_inputs(camera_component);
        // An orthographic view covers a world height instead of an angle, so
        // its size is what has to be usable. `sanitize_projection_inputs` still
        // checks the field of view above, but no matrix here reads it.
        let (projection, orthographic_report) = if camera_component.orthographic {
            let (orthographic_height, orthographic_report) =
                sanitize_orthographic_height(camera_component);
            (
                orthographic_matrix(orthographic_height, near, far, aspect_ratio),
                orthographic_report,
            )
        } else {
            (
                perspective_matrix(vertical_fov, near, far, aspect_ratio),
                None,
            )
        };
        self.view_projection_matrix = projection * view_matrix(transform_component);

        // Step 3: Invert the combined matrix. A sky reads the inverse to
        // turn a pixel into the direction the camera looks along.
        self.inverse_view_projection_matrix = self.view_projection_matrix.inverse();
        match (perspective_report, orthographic_report) {
            (Some(perspective_reason), Some(orthographic_reason)) => {
                Some(format!("{perspective_reason}; {orthographic_reason}"))
            }
            (Some(reason), None) | (None, Some(reason)) => Some(reason),
            (None, None) => None,
        }
    }

    /// Rebuilds the uniform values from a camera position and a combined
    /// view-projection matrix.
    ///
    /// A renderer that draws an off-screen snapshot is handed its camera this
    /// way. A pick crops the projection to the one pixel under the pointer, and
    /// no camera component can express that.
    pub fn update_from_matrices(
        &mut self,
        camera_position: [f32; 3],
        view_projection_matrix: Matrix4f,
    ) {
        self.camera_position = Vector4f::new(
            camera_position[0],
            camera_position[1],
            camera_position[2],
            0.0,
        );
        self.view_projection_matrix = view_projection_matrix;
        self.inverse_view_projection_matrix = view_projection_matrix.inverse();
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The transform that stands at `eye` and looks at `target`, turned by the
/// shortest rotation from the default forward axis.
///
/// A camera preset, such as an asset preview's framing, builds its place to
/// stand this way. The rotation that aims the camera is then computed next to
/// the view matrix that reads it. Two points at the same place have no
/// direction to aim along, and the camera keeps the unturned rotation.
pub fn look_at_transform(eye: Vector3f, target: Vector3f) -> TransformComponent {
    let look_direction = target - eye;
    let rotation = if look_direction.length_squared() > f32::EPSILON {
        glam::Quat::from_rotation_arc(Vector3f::NEG_Z, look_direction.normalize())
    } else {
        glam::Quat::IDENTITY
    };
    TransformComponent {
        translation: eye.to_array(),
        rotation: rotation.to_array(),
        scale: [1.0; 3],
    }
}

/// Builds the view matrix, which looks from the transform's position along the
/// transform's forward axis.
///
/// The rotation decides where forward points. A rotation that is not finite or
/// has no length would spread NaN values through every basis vector, so it is
/// replaced before this function uses it.
pub fn view_matrix(transform_component: &TransformComponent) -> Matrix4f {
    let camera_position = Vector3f::from_array(transform_component.translation);
    // The shared helper normalizes the quaternion, and reads a value that is
    // not finite or is too close to zero as the identity. That keeps NaN
    // values out of the view direction.
    let rotation = glam::Quat::from_array(pill_engine::common_components::rotation_or_identity(
        transform_component.rotation,
    ));
    glam::camera::rh::view::look_to_mat4(
        camera_position,
        rotation * Vector3f::NEG_Z,
        rotation * Vector3f::Y,
    )
}

/// Builds the perspective matrix for a depth range of 0 to 1, the range wgpu
/// expects.
///
/// That is the DirectX convention, which is why glam is asked for it rather
/// than for the OpenGL one. `vertical_fov` is in degrees, as the component
/// stores it. The inputs are expected to come from
/// [`sanitize_projection_inputs`], so `perspective` never divides by a zero
/// angle or a non-positive plane distance.
pub fn perspective_matrix(vertical_fov: f32, near: f32, far: f32, aspect_ratio: f32) -> Matrix4f {
    glam::camera::rh::proj::directx::perspective(vertical_fov.to_radians(), aspect_ratio, near, far)
}

/// Builds the orthographic matrix for a depth range of 0 to 1, the range wgpu
/// expects.
///
/// `orthographic_height` is the world height the view covers from top to
/// bottom, so the width is `orthographic_height * aspect_ratio`. Every parallel
/// edge keeps its length on screen. The inputs are expected to come from
/// [`sanitize_projection_inputs`] and [`sanitize_orthographic_height`], so
/// neither a zero size nor a zero thickness between the planes reaches the
/// matrix.
pub fn orthographic_matrix(
    orthographic_height: f32,
    near: f32,
    far: f32,
    aspect_ratio: f32,
) -> Matrix4f {
    let half_height = orthographic_height * 0.5;
    let half_width = half_height * aspect_ratio;
    glam::camera::rh::proj::directx::orthographic(
        -half_width,
        half_width,
        -half_height,
        half_height,
        near,
        far,
    )
}

/// Cleans up an orthographic camera's height and names what it replaced.
///
/// The matrix divides nothing by the height, but a height of zero would flatten
/// the view to a line and a negative one would mirror the world. So a height
/// that is not a finite positive number is replaced with the component's
/// default. The returned text names the replacement, the way
/// [`sanitize_projection_inputs`] does for the perspective inputs.
pub fn sanitize_orthographic_height(camera_component: &CameraComponent) -> (f32, Option<String>) {
    let orthographic_height = camera_component.orthographic_height;
    if orthographic_height.is_finite() && orthographic_height > 0.0 {
        return (orthographic_height, None);
    }
    let default_orthographic_height = CameraComponent::default().orthographic_height;
    (
        default_orthographic_height,
        Some(format!(
            "orthographic_height {orthographic_height} is not positive"
        )),
    )
}

/// Cleans up the camera's projection inputs and names every value it replaced.
///
/// `perspective` divides by `tan(fov / 2)` and by `far - near`. A field of view
/// of zero, a near plane that is not positive, or a far plane at or inside the
/// near one therefore produces infinities and NaN values. The frame then draws
/// nothing, and no error says why.
///
/// An unusable field of view or near plane is replaced with the component's
/// default. An unusable far plane is replaced with the near plane plus the
/// default far distance, because a world may place its near plane past the
/// default far plane. The returned text names each replacement, so the caller
/// can report what it did.
pub fn sanitize_projection_inputs(
    camera_component: &CameraComponent,
) -> (f32, f32, f32, Option<String>) {
    let mut replacement_reasons = Vec::new();
    let default_camera_component = CameraComponent::default();

    // Step 1: The field of view has to be a finite angle inside (0, 180). A
    // zero angle would make the matrix divide by zero.
    let vertical_fov = if camera_component.vertical_fov.is_finite()
        && camera_component.vertical_fov > 0.0
        && camera_component.vertical_fov < 180.0
    {
        camera_component.vertical_fov
    } else {
        replacement_reasons.push(format!(
            "vertical_fov {} is outside (0, 180)",
            camera_component.vertical_fov
        ));
        default_camera_component.vertical_fov
    };

    // Step 2: The near plane has to be a finite positive distance, because the
    // matrix is built around it.
    let near = if camera_component.near.is_finite() && camera_component.near > 0.0 {
        camera_component.near
    } else {
        replacement_reasons.push(format!("near {} is not positive", camera_component.near));
        default_camera_component.near
    };

    // Step 3: The far plane has to be finite and beyond the near plane, which
    // may itself have just been replaced.
    let far = if camera_component.far.is_finite() && camera_component.far > near {
        camera_component.far
    } else {
        replacement_reasons.push(format!(
            "far {} is not beyond near {near}",
            camera_component.far
        ));
        near + default_camera_component.far
    };

    (
        vertical_fov,
        near,
        far,
        (!replacement_reasons.is_empty()).then(|| replacement_reasons.join("; ")),
    )
}

/// How a shader turns a depth buffer's value into a distance from the camera's plane:
/// `(x + y * depth) / (z + w * depth)`.
pub fn distance_from_depth(camera_component: &CameraComponent) -> [f32; 4] {
    let (_, near, far, _) = sanitize_projection_inputs(camera_component);
    if camera_component.orthographic {
        [near, far - near, 1.0, 0.0]
    } else {
        [near * far, 0.0, far, near - far]
    }
}

/// Half of how high the part of the world is that a camera sees at distance 1.
pub(crate) fn half_height(camera: &CameraComponent) -> f32 {
    if camera.orthographic {
        sanitize_orthographic_height(camera).0 * 0.5
    } else {
        let (vertical_fov, ..) = sanitize_projection_inputs(camera);
        (vertical_fov.to_radians() * 0.5).tan()
    }
}

/// What a view shows at distance 1 by the place on its surface, from 0 to 1 each way: `place * xy
/// + zw`, right and up. Without perspective it shows the same at any distance.
pub fn view_plane(view: &View) -> [f32; 4] {
    let [x, y, width, height] = view.viewport.as_floats();
    let half_height = half_height(&view.camera);
    let half_width = half_height * width / height;
    [
        2.0 * view.size.0 as f32 / width * half_width,
        -2.0 * view.size.1 as f32 / height * half_height,
        -(2.0 * x / width + 1.0) * half_width,
        (2.0 * y / height + 1.0) * half_height,
    ]
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_renderer_api::{RenderViewport, SurfaceId};

    #[test]
    fn view_plane_places_a_point_where_the_projection_shows_it() {
        for orthographic in [false, true] {
            let view = View {
                surface: SurfaceId::PRIMARY,
                camera: CameraComponent {
                    orthographic,
                    ..CameraComponent::default()
                },
                transform: TransformComponent::default(),
                viewport: RenderViewport::new(100, 50, 300, 200),
                size: (640, 480),
            };
            let seen = Vector3f::new(1.5, -0.7, -8.0);
            let clip = CameraParameters::of_view(&view)
                .view_projection_matrix
                .project_point3(seen);
            let place = [
                (100.0 + (clip.x * 0.5 + 0.5) * 300.0) / 640.0,
                (50.0 + (0.5 - clip.y * 0.5) * 200.0) / 480.0,
            ];
            let [scale_x, scale_y, offset_x, offset_y] = view_plane(&view);
            let distance = if orthographic { 1.0 } else { 8.0 };
            let x = (place[0] * scale_x + offset_x) * distance;
            let y = (place[1] * scale_y + offset_y) * distance;
            assert!((x - seen.x).abs() < 1e-4, "{x}");
            assert!((y - seen.y).abs() < 1e-4, "{y}");
        }
    }

    #[test]
    fn usable_projection_values_come_back_unchanged() {
        let camera = CameraComponent {
            vertical_fov: 45.0,
            near: 0.5,
            far: 250.0,
            ..CameraComponent::default()
        };

        let (vertical_fov, near, far, replacement_report) = sanitize_projection_inputs(&camera);

        assert_eq!((vertical_fov, near, far), (45.0, 0.5, 250.0));
        assert!(replacement_report.is_none());
    }

    #[test]
    fn impossible_projection_values_are_replaced_and_named() {
        let camera = CameraComponent {
            vertical_fov: 0.0,
            near: -1.0,
            far: f32::NAN,
            ..CameraComponent::default()
        };

        let (vertical_fov, near, far, replacement_report) = sanitize_projection_inputs(&camera);

        assert_eq!(vertical_fov, 60.0);
        assert_eq!(near, 0.1);
        assert!(far > near && far.is_finite());
        let replacement_report = replacement_report.expect("every replaced value is named");
        assert!(replacement_report.contains("vertical_fov"));
        assert!(replacement_report.contains("near"));
        assert!(replacement_report.contains("far"));
    }

    #[test]
    fn a_far_plane_inside_the_near_plane_is_pushed_past_it() {
        let camera = CameraComponent {
            near: 10.0,
            far: 5.0,
            ..CameraComponent::default()
        };

        let (_, near, far, replacement_report) = sanitize_projection_inputs(&camera);

        assert_eq!(near, 10.0);
        assert!(far > near);
        assert!(replacement_report.is_some_and(|reason| reason.contains("far")));
    }

    /// The combined matrix carries the view of a camera that looks down the
    /// transform's forward axis from its position. A point straight ahead ends
    /// up in the middle of the view and in front of the camera.
    #[test]
    fn the_view_projection_takes_a_point_ahead_to_the_middle_of_the_view() {
        let mut parameters = CameraParameters::new();
        let camera = CameraComponent::default();
        let transform = TransformComponent {
            translation: [0.0, 0.0, 0.0],
            // Default forward is `-Z`.
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        };

        assert!(
            parameters
                .update_from_components(&camera, &transform, 1.0)
                .is_none(),
            "the default camera's values are usable"
        );

        let ahead_in_clip_space =
            parameters.view_projection_matrix * glam::Vec4::new(0.0, 0.0, -10.0, 1.0);
        assert!(
            ahead_in_clip_space.w > 0.0,
            "the point is in front of the camera"
        );
        assert!(
            (ahead_in_clip_space.x / ahead_in_clip_space.w).abs() < 1e-5
                && (ahead_in_clip_space.y / ahead_in_clip_space.w).abs() < 1e-5,
            "and in the middle of the view: {ahead_in_clip_space:?}"
        );
    }

    /// Moving the camera moves what it sees, and the stored position follows
    /// the transform.
    #[test]
    fn the_camera_position_follows_the_transform() {
        let mut parameters = CameraParameters::new();
        let transform = TransformComponent {
            translation: [3.0, -2.0, 7.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        };

        parameters.update_from_components(&CameraComponent::default(), &transform, 1.5);

        assert_eq!(
            parameters.camera_position,
            Vector4f::new(3.0, -2.0, 7.0, 0.0)
        );
    }

    /// The inverse matrix takes a clip-space point back to where it came from,
    /// which is what a sky reads it for.
    #[test]
    fn the_inverse_matrix_undoes_the_view_projection() {
        let mut parameters = CameraParameters::new();
        let transform = TransformComponent {
            translation: [1.0, 2.0, 3.0],
            rotation: glam::Quat::from_rotation_y(0.8).to_array(),
            scale: [1.0; 3],
        };
        parameters.update_from_components(&CameraComponent::default(), &transform, 16.0 / 9.0);

        let world_position = glam::Vec4::new(-4.0, 1.5, 6.0, 1.0);
        let clip_position = parameters.view_projection_matrix * world_position;
        let restored_position = parameters.inverse_view_projection_matrix * clip_position;

        assert!(
            (restored_position / restored_position.w - world_position)
                .abs()
                .max_element()
                < 1e-4,
            "{restored_position:?}"
        );
    }

    /// An orthographic camera covers exactly the world height it names. A point
    /// half that height above the middle ends up on the top edge of the view.
    #[test]
    fn an_orthographic_view_covers_the_height_it_names() {
        let mut parameters = CameraParameters::new();
        let camera = CameraComponent {
            orthographic: true,
            orthographic_height: 8.0,
            ..CameraComponent::default()
        };
        let transform = TransformComponent {
            translation: [0.0, 0.0, 5.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        };
        assert!(
            parameters
                .update_from_components(&camera, &transform, 2.0)
                .is_none(),
            "an orthographic camera's values are usable"
        );

        let top_edge = parameters.view_projection_matrix * glam::Vec4::new(0.0, 4.0, 0.0, 1.0);
        assert!(
            (top_edge.y / top_edge.w - 1.0).abs() < 1e-5,
            "the named height reaches the top edge of the view: {top_edge:?}"
        );
        // The aspect ratio sets the width, so a point half the width out along
        // X ends up on the right edge.
        let right_edge = parameters.view_projection_matrix * glam::Vec4::new(8.0, 0.0, 0.0, 1.0);
        assert!(
            (right_edge.x / right_edge.w - 1.0).abs() < 1e-5,
            "the aspect sets the width: {right_edge:?}"
        );
    }

    /// Parallel edges keep their length in an orthographic view, which is what
    /// the projection does differently from a perspective one. Two points at
    /// different depths, the same distance apart, stay that far apart on
    /// screen.
    #[test]
    fn an_orthographic_view_keeps_parallel_edges_parallel() {
        let mut parameters = CameraParameters::new();
        let camera = CameraComponent {
            orthographic: true,
            ..CameraComponent::default()
        };
        let transform = TransformComponent::default();
        parameters.update_from_components(&camera, &transform, 1.0);

        let near_point = parameters.view_projection_matrix * glam::Vec4::new(1.0, 0.0, -2.0, 1.0);
        let far_point = parameters.view_projection_matrix * glam::Vec4::new(1.0, 0.0, -40.0, 1.0);
        assert!(
            (near_point.x / near_point.w - far_point.x / far_point.w).abs() < 1e-5,
            "the same offset is the same distance from the middle at any depth: \
             {near_point:?} {far_point:?}"
        );
    }

    /// A size the matrix cannot use is replaced with the default and named, and
    /// a usable field of view is not reported in an orthographic view.
    #[test]
    fn an_unusable_orthographic_height_is_replaced_and_named() {
        let mut parameters = CameraParameters::new();
        let camera = CameraComponent {
            orthographic: true,
            orthographic_height: 0.0,
            vertical_fov: 20.0,
            ..CameraComponent::default()
        };
        parameters.update_from_components(&camera, &TransformComponent::default(), 1.0);

        let (orthographic_height, replacement_report) = sanitize_orthographic_height(&camera);
        assert_eq!(
            orthographic_height,
            CameraComponent::default().orthographic_height
        );
        assert!(replacement_report.is_some_and(|reason| reason.contains("orthographic_height")));

        let mut camera_with_negative_height = camera;
        camera_with_negative_height.orthographic_height = -4.0;
        let replacement_report = CameraParameters::new()
            .update_from_components(
                &camera_with_negative_height,
                &TransformComponent::default(),
                1.0,
            )
            .expect("the replaced height is reported");
        assert!(
            replacement_report.contains("orthographic_height"),
            "{replacement_report}"
        );
        assert!(
            !replacement_report.contains("vertical_fov"),
            "the field of view is not read in an orthographic view: {replacement_report}"
        );
    }

    /// A perspective camera ignores the orthographic size: the same field of
    /// view gives the same projection.
    #[test]
    fn the_perspective_projection_is_unchanged() {
        let mut parameters = CameraParameters::new();
        let camera = CameraComponent {
            orthographic_height: 3.0,
            ..CameraComponent::default()
        };
        parameters.update_from_components(&camera, &TransformComponent::default(), 1.5);

        let expected_view_projection =
            perspective_matrix(camera.vertical_fov, camera.near, camera.far, 1.5);
        assert_eq!(
            parameters.view_projection_matrix,
            expected_view_projection * view_matrix(&TransformComponent::default())
        );
    }

    /// A camera placed by [`look_at_transform`] faces its target. The target
    /// ends up in the middle of the view, ahead of the camera.
    #[test]
    fn a_look_at_camera_faces_its_target() {
        let transform = look_at_transform(Vector3f::new(3.0, 2.0, 5.0), Vector3f::ZERO);
        let mut parameters = CameraParameters::new();
        parameters.update_from_components(&CameraComponent::default(), &transform, 1.0);

        let target_clip_position =
            parameters.view_projection_matrix * glam::Vec4::new(0.0, 0.0, 0.0, 1.0);

        assert!(
            target_clip_position.w > 0.0,
            "the target is in front of the camera"
        );
        assert!(
            (target_clip_position.x / target_clip_position.w).abs() < 1e-5
                && (target_clip_position.y / target_clip_position.w).abs() < 1e-5,
            "and in the middle of the view: {target_clip_position:?}"
        );
    }
}
