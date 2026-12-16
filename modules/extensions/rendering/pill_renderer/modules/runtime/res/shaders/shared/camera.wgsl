// The camera uniform, in the layout of `CameraParameters`.
struct Camera {
    position: vec4<f32>,
    view_projection: mat4x4<f32>,
    inverse_view_projection: mat4x4<f32>,
};
