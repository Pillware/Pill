//! The WGSL text the renderer's own shader sources share.
//!
//! # Responsibilities
//!
//! - Hold the WGSL declaration of the `Camera` uniform block once
//!   ([`CAMERA_STRUCT_WGSL`]).
//! - Build a shader's source with that declaration prepended
//!   ([`camera_shader_source`]).
//!
//! # Design
//!
//! WGSL has no include, and the renderer's own shaders that bind the camera
//! uniform block in the layout of `CameraParameters` - the editor grid, the
//! editor outline and the snapshot pick - each need the same declaration. It
//! is written here once and prepended to the shader body, so the struct
//! cannot drift between the shaders that read it.

// =============================================================================
// Camera Struct
// =============================================================================

/// The `Camera` uniform block, in the layout of `CameraParameters`.
pub(crate) const CAMERA_STRUCT_WGSL: &str = "\
// The camera uniform, in the layout of `CameraParameters`.
struct Camera {
    position: vec4<f32>,
    view_projection: mat4x4<f32>,
    inverse_view_projection: mat4x4<f32>,
};
";

/// A shader's source: [`CAMERA_STRUCT_WGSL`] followed by `shader_body`.
pub(crate) fn camera_shader_source(shader_body: &str) -> String {
    format!("{CAMERA_STRUCT_WGSL}\n{shader_body}")
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::camera_shader_source;

    /// The shader bodies that read the shared camera block, by file name.
    const CAMERA_SHADER_BODIES: [(&str, &str); 3] = [
        ("editor_grid.wgsl", include_str!("overlay/editor_grid.wgsl")),
        (
            "editor_outlines.wgsl",
            include_str!("overlay/editor_outlines.wgsl"),
        ),
        (
            "snapshot_pick.wgsl",
            include_str!("snapshot/snapshot_pick.wgsl"),
        ),
    ];

    #[test]
    fn every_camera_shader_declares_the_shared_camera_struct_once() {
        for (file_name, shader_body) in CAMERA_SHADER_BODIES {
            assert!(
                !shader_body.contains("struct Camera"),
                "{file_name} declares its own Camera struct; it belongs in wgsl.rs"
            );
            let source = camera_shader_source(shader_body);
            assert_eq!(
                source.matches("struct Camera").count(),
                1,
                "{file_name} must declare Camera exactly once"
            );
        }
    }
}
