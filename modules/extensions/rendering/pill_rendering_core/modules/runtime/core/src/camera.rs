//! Turning a camera and a transform into the matrices a shader reads.
//!
//! # Responsibilities
//!
//! - Pack a camera's position, view-projection matrix and inverse
//!   view-projection matrix into the layout the shaders' `CameraParams`
//!   constant buffer expects ([`CameraParameters`]).
//! - Replace each projection input that no perspective matrix can use, and
//!   name it in the report: a field of view outside `(0, 180)`, a near plane
//!   that is not positive, a far plane at or inside the near one ([`sanitize`]).
//!   Without this, a matrix full of NaN values draws a blank frame with nothing
//!   to trace it to.
//! - The same for the size an orthographic camera covers, and the choice between
//!   the two projections: [`orthographic_matrix`] beside [`projection_matrix`],
//!   with [`sanitize_orthographic_height`] cleaning the size.
//!
//! # Design
//!
//! The matrices are rebuilt from the camera and transform components on every
//! update instead of being tracked, so a moved entity is always followed. The
//! same pass replaces the projection inputs that cannot be used and reports
//! what it replaced; a renderer logs that once per change rather than once per
//! frame.
//!
//! The struct is `#[repr(C)]` because its bytes go to a shader unchanged. The
//! HLSL side is `CameraParams` in the renderer's
//! `res/shaders/common_shaders/include/common.hlsl`: a field changed here has
//! to be changed there in the same pass, or every value after it is read from
//! the wrong place.

// External crates
use pill_core::math::{Matrix4f, Vector3f, Vector4f};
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
    /// The shader declares three components, and the fourth is kept at zero:
    /// it is the padding that puts the matrix after it at the offset both
    /// sides expect.
    pub position: Vector4f,
    /// The view and projection matrices combined, applied to world-space
    /// positions by the vertex shader.
    pub view_projection_matrix: Matrix4f,
    /// The inverse of [`Self::view_projection_matrix`]. It takes a clip-space
    /// point back to world space, which is how a skybox turns a pixel into the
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
            position: Vector4f::ZERO,
            view_projection_matrix: Matrix4f::IDENTITY,
            inverse_view_projection_matrix: Matrix4f::IDENTITY,
        }
    }

    /// Rebuilds the uniform values from the camera and transform components.
    ///
    /// `aspect` is the drawing viewport's width divided by its height. It is
    /// passed in rather than read here, so the projection follows the viewport
    /// a renderer actually draws into. Returns a description of every
    /// projection input that had to be replaced, or `None` when all of the
    /// component's values were usable.
    pub fn update(
        &mut self,
        camera_component: &CameraComponent,
        transform_component: &TransformComponent,
        aspect: f32,
    ) -> Option<String> {
        // Step 1: Copy the camera's world position out of the transform.
        self.position = Vector4f::new(
            transform_component.translation[0],
            transform_component.translation[1],
            transform_component.translation[2],
            0.0,
        );

        // Step 2: Build both matrices, replacing any projection input the
        // matrix cannot use. An impossible field of view or near/far pair
        // would otherwise become an infinity or a NaN in the matrix, which
        // draws nothing and leaves no error to look at.
        let (vertical_fov, near, far, substitution_report) = sanitize(camera_component);
        // An orthographic view covers a world height instead of an angle, so
        // its size is what has to be usable - the field of view it keeps for
        // the switch back is not read at all here.
        let (projection, orthographic_report) = if camera_component.orthographic {
            let (height, report) = sanitize_orthographic_height(camera_component);
            (orthographic_matrix(height, near, far, aspect), report)
        } else {
            (projection_matrix(vertical_fov, near, far, aspect), None)
        };
        self.view_projection_matrix = projection * view_matrix(transform_component);

        // Step 3: Invert the combined matrix. A skybox reads the inverse to
        // turn a pixel into the direction the camera looks along.
        self.inverse_view_projection_matrix = self.view_projection_matrix.inverse();
        match (substitution_report, orthographic_report) {
            (Some(fov), Some(height)) => Some(format!("{fov}; {height}")),
            (Some(report), None) | (None, Some(report)) => Some(report),
            (None, None) => None,
        }
    }

    /// Rebuilds the uniform values from a camera position and a combined
    /// view-projection matrix.
    ///
    /// A renderer that draws an off-screen snapshot is handed its camera this
    /// way, because a pick crops the projection to the neighbourhood of one
    /// pixel and no camera component can express that.
    pub fn update_from_matrices(&mut self, position: [f32; 3], view_projection: Matrix4f) {
        self.position = Vector4f::new(position[0], position[1], position[2], 0.0);
        self.view_projection_matrix = view_projection;
        self.inverse_view_projection_matrix = view_projection.inverse();
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The transform that stands at `eye` and looks at `target`, with the world's
/// up direction.
///
/// A camera preset - an asset preview's framing - builds its place to stand
/// this way, so the rotation that aims the camera is computed next to the view
/// matrix that reads it. Two points that coincide have no direction to aim
/// along, and the camera then looks the way an unturned one does.
pub fn look_at_transform(eye: Vector3f, target: Vector3f) -> TransformComponent {
    let forward = target - eye;
    let rotation = if forward.length_squared() > f32::EPSILON {
        glam::Quat::from_rotation_arc(Vector3f::NEG_Z, forward.normalize())
    } else {
        glam::Quat::IDENTITY
    };
    TransformComponent {
        translation: eye.to_array(),
        rotation: rotation.to_array(),
        scale: [1.0; 3],
    }
}

/// Builds the view matrix: it looks from the transform's position along the
/// transform's forward axis.///
/// The rotation decides where forward points. A degenerate rotation would
/// spread NaN values through every basis vector of the matrix, so it is
/// replaced before this function uses it.
pub fn view_matrix(transform_component: &TransformComponent) -> Matrix4f {
    let position = Vector3f::from_array(transform_component.translation);
    // The shared helper normalizes the quaternion, and reads a value that is
    // not finite or is too close to zero as the identity. That keeps NaN
    // values out of the view direction.
    let rotation = glam::Quat::from_array(pill_engine::common_components::rotation_or_identity(
        transform_component.rotation,
    ));
    glam::camera::rh::view::look_to_mat4(
        position,
        rotation * Vector3f::NEG_Z,
        rotation * Vector3f::Y,
    )
}

/// Builds the perspective matrix for wgpu's 0-to-1 depth range.
///
/// The DirectX convention uses that range, which is why glam is asked for it
/// rather than for the OpenGL one. `vertical_fov` is in degrees, as the
/// component stores it. The inputs are expected to come from [`sanitize`], so
/// `perspective` never divides by a zero angle or a non-positive plane
/// distance.
pub fn projection_matrix(vertical_fov: f32, near: f32, far: f32, aspect: f32) -> Matrix4f {
    glam::camera::rh::proj::directx::perspective(vertical_fov.to_radians(), aspect, near, far)
}

/// Builds the orthographic matrix for wgpu's 0-to-1 depth range.
///
/// `height` is the world height the view covers from top to bottom, so the
/// width is `height * aspect` and every parallel edge keeps its length on
/// screen. The inputs are expected to come from [`sanitize`] and
/// [`sanitize_orthographic_height`], so neither a zero size nor a zero thickness
/// between the planes reaches the matrix.
pub fn orthographic_matrix(height: f32, near: f32, far: f32, aspect: f32) -> Matrix4f {
    let half_height = height * 0.5;
    let half_width = half_height * aspect;
    glam::camera::rh::proj::directx::orthographic(
        -half_width,
        half_width,
        -half_height,
        half_height,
        near,
        far,
    )
}

/// Cleans up an orthographic camera's size and names what it replaced.
///
/// The matrix divides nothing by the size, but a height of zero would flatten
/// the view to a line and a negative one would mirror the world, so anything
/// that is not a finite positive number is replaced with the component's
/// default. The returned text names the replacement, like [`sanitize`] does for
/// the perspective inputs.
pub fn sanitize_orthographic_height(camera_component: &CameraComponent) -> (f32, Option<String>) {
    let height = camera_component.orthographic_height;
    if height.is_finite() && height > 0.0 {
        return (height, None);
    }
    let default_height = CameraComponent::default().orthographic_height;
    (
        default_height,
        Some(format!("orthographic_height {height} is not positive")),
    )
}

/// Cleans up the camera's projection inputs and names every value it replaced.
///
/// `perspective` divides by `tan(fov / 2)` and by `far - near`, so a field of
/// view of zero, a near plane that is not positive, or a far plane at or
/// inside the near one produces infinities and NaN values: a frame that draws
/// nothing, with no error to show for it.
///
/// An unusable field of view or near plane is replaced with the component's
/// default. An unusable far plane is replaced with the near plane plus the
/// default far distance, because a world may legitimately place its near plane
/// past the default far plane. The returned text names each replacement, so
/// the caller can report what it did.
pub fn sanitize(camera_component: &CameraComponent) -> (f32, f32, f32, Option<String>) {
    let mut reasons = Vec::new();
    let default_camera_component = CameraComponent::default();

    // Step 1: The field of view has to be a finite angle inside (0, 180). A
    // zero angle would make the matrix divide by zero.
    let vertical_fov = if camera_component.vertical_fov.is_finite()
        && camera_component.vertical_fov > 0.0
        && camera_component.vertical_fov < 180.0
    {
        camera_component.vertical_fov
    } else {
        reasons.push(format!(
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
        reasons.push(format!("near {} is not positive", camera_component.near));
        default_camera_component.near
    };

    // Step 3: The far plane has to be finite and beyond the near plane, which
    // may itself have just been replaced.
    let far = if camera_component.far.is_finite() && camera_component.far > near {
        camera_component.far
    } else {
        reasons.push(format!(
            "far {} is not beyond near {near}",
            camera_component.far
        ));
        near + default_camera_component.far
    };

    (
        vertical_fov,
        near,
        far,
        (!reasons.is_empty()).then(|| reasons.join("; ")),
    )
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usable_projection_values_come_back_unchanged() {
        let camera = CameraComponent {
            vertical_fov: 45.0,
            near: 0.5,
            far: 250.0,
            ..CameraComponent::default()
        };

        let (vertical_fov, near, far, report) = sanitize(&camera);

        assert_eq!((vertical_fov, near, far), (45.0, 0.5, 250.0));
        assert!(report.is_none());
    }

    #[test]
    fn impossible_projection_values_are_replaced_and_named() {
        let camera = CameraComponent {
            vertical_fov: 0.0,
            near: -1.0,
            far: f32::NAN,
            ..CameraComponent::default()
        };

        let (vertical_fov, near, far, report) = sanitize(&camera);

        assert_eq!(vertical_fov, 60.0);
        assert_eq!(near, 0.1);
        assert!(far > near && far.is_finite());
        let report = report.expect("every replaced value is named");
        assert!(report.contains("vertical_fov"));
        assert!(report.contains("near"));
        assert!(report.contains("far"));
    }

    #[test]
    fn a_far_plane_inside_the_near_plane_is_pushed_past_it() {
        let camera = CameraComponent {
            near: 10.0,
            far: 5.0,
            ..CameraComponent::default()
        };

        let (_, near, far, report) = sanitize(&camera);

        assert_eq!(near, 10.0);
        assert!(far > near);
        assert!(report.is_some_and(|reason| reason.contains("far")));
    }

    /// The camera looks down the transform's forward axis from its position,
    /// and the combined matrix carries that view: a point straight ahead lands
    /// in the middle of the view and in front of the camera.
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
            parameters.update(&camera, &transform, 1.0).is_none(),
            "the default camera's values are usable"
        );

        let ahead = parameters.view_projection_matrix * glam::Vec4::new(0.0, 0.0, -10.0, 1.0);
        assert!(ahead.w > 0.0, "the point is in front of the camera");
        assert!(
            (ahead.x / ahead.w).abs() < 1e-5 && (ahead.y / ahead.w).abs() < 1e-5,
            "and in the middle of the view: {ahead:?}"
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

        parameters.update(&CameraComponent::default(), &transform, 1.5);

        assert_eq!(parameters.position, Vector4f::new(3.0, -2.0, 7.0, 0.0));
    }

    /// The inverse matrix takes a clip-space point back to where it came from,
    /// which is what a skybox reads it for.
    #[test]
    fn the_inverse_matrix_undoes_the_view_projection() {
        let mut parameters = CameraParameters::new();
        let transform = TransformComponent {
            translation: [1.0, 2.0, 3.0],
            rotation: glam::Quat::from_rotation_y(0.8).to_array(),
            scale: [1.0; 3],
        };
        parameters.update(&CameraComponent::default(), &transform, 16.0 / 9.0);

        let world = glam::Vec4::new(-4.0, 1.5, 6.0, 1.0);
        let clip = parameters.view_projection_matrix * world;
        let restored = parameters.inverse_view_projection_matrix * clip;

        assert!(
            (restored / restored.w - world).abs().max_element() < 1e-4,
            "{restored:?}"
        );
    }

    /// An orthographic camera covers exactly the world height it names: a point
    /// half that height above the middle lands on the top edge of the view.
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
            parameters.update(&camera, &transform, 2.0).is_none(),
            "an orthographic camera's values are usable"
        );

        let top_edge = parameters.view_projection_matrix * glam::Vec4::new(0.0, 4.0, 0.0, 1.0);
        assert!(
            (top_edge.y / top_edge.w - 1.0).abs() < 1e-5,
            "the named height reaches the top edge of the view: {top_edge:?}"
        );
        // The aspect stretches the width, so a point half the width out along X
        // lands on the right edge.
        let right_edge = parameters.view_projection_matrix * glam::Vec4::new(8.0, 0.0, 0.0, 1.0);
        assert!(
            (right_edge.x / right_edge.w - 1.0).abs() < 1e-5,
            "the aspect sets the width: {right_edge:?}"
        );
    }

    /// Parallel edges keep their length in an orthographic view, which is the
    /// difference the projection makes: two points at different depths, the same
    /// distance apart, stay that far apart on screen.
    #[test]
    fn an_orthographic_view_keeps_parallel_edges_parallel() {
        let mut parameters = CameraParameters::new();
        let camera = CameraComponent {
            orthographic: true,
            ..CameraComponent::default()
        };
        let transform = TransformComponent::default();
        parameters.update(&camera, &transform, 1.0);

        let near_pair = parameters.view_projection_matrix * glam::Vec4::new(1.0, 0.0, -2.0, 1.0);
        let far_pair = parameters.view_projection_matrix * glam::Vec4::new(1.0, 0.0, -40.0, 1.0);
        assert!(
            (near_pair.x / near_pair.w - far_pair.x / far_pair.w).abs() < 1e-5,
            "the same offset is the same distance from the middle at any depth: \
             {near_pair:?} {far_pair:?}"
        );
    }

    /// A size the matrix cannot use is replaced with the default and named, and
    /// the perspective field of view is not reported while it is not read.
    #[test]
    fn an_unusable_orthographic_height_is_replaced_and_named() {
        let mut parameters = CameraParameters::new();
        let camera = CameraComponent {
            orthographic: true,
            orthographic_height: 0.0,
            vertical_fov: 20.0,
            ..CameraComponent::default()
        };
        parameters.update(&camera, &TransformComponent::default(), 1.0);

        let (height, report) = sanitize_orthographic_height(&camera);
        assert_eq!(height, CameraComponent::default().orthographic_height);
        assert!(report.is_some_and(|reason| reason.contains("orthographic_height")));

        let mut bad = camera;
        bad.orthographic_height = -4.0;
        let report = CameraParameters::new()
            .update(&bad, &TransformComponent::default(), 1.0)
            .expect("the replaced height is reported");
        assert!(report.contains("orthographic_height"), "{report}");
        assert!(
            !report.contains("vertical_fov"),
            "the field of view is not read in an orthographic view: {report}"
        );
    }

    /// A perspective camera keeps the matrix it had before orthographic
    /// cameras existed: the same field of view gives the same projection.
    #[test]
    fn the_perspective_projection_is_unchanged() {
        let mut parameters = CameraParameters::new();
        let camera = CameraComponent {
            orthographic_height: 3.0,
            ..CameraComponent::default()
        };
        parameters.update(&camera, &TransformComponent::default(), 1.5);

        let expected = projection_matrix(camera.vertical_fov, camera.near, camera.far, 1.5);
        assert_eq!(
            parameters.view_projection_matrix,
            expected * view_matrix(&TransformComponent::default())
        );
    }

    /// A camera placed by [`look_at_transform`] faces its target: the target
    /// lands in the middle of the view, ahead of the camera.
    #[test]
    fn a_look_at_camera_faces_its_target() {
        let transform = look_at_transform(Vector3f::new(3.0, 2.0, 5.0), Vector3f::ZERO);
        let mut parameters = CameraParameters::new();
        parameters.update(&CameraComponent::default(), &transform, 1.0);

        let target = parameters.view_projection_matrix * glam::Vec4::new(0.0, 0.0, 0.0, 1.0);

        assert!(target.w > 0.0, "the target is in front of the camera");
        assert!(
            (target.x / target.w).abs() < 1e-5 && (target.y / target.w).abs() < 1e-5,
            "and in the middle of the view: {target:?}"
        );
    }
}
