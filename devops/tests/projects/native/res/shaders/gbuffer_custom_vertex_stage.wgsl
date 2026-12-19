// Handwritten, so no `.hlsl` sits beside it. The position is left variant on
// purpose: `test_rendering_chains.py` expects the renderer's warning about it.
struct CameraParams {
    position: vec4<f32>,
    view_projection: mat4x4<f32>,
    inverse_view_projection: mat4x4<f32>,
};

@group(1) @binding(0) var<uniform> camera: CameraParams;

struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) model_row_0: vec4<f32>,
    @location(2) model_row_1: vec4<f32>,
    @location(3) model_row_2: vec4<f32>,
};

@vertex
fn vs_main(input: VertexInput) -> @builtin(position) vec4<f32> {
    let local_position = vec4<f32>(input.position, 1.0);
    let world_position = vec4<f32>(
        dot(input.model_row_0, local_position),
        dot(input.model_row_1, local_position),
        dot(input.model_row_2, local_position),
        1.0
    );
    return camera.view_projection * world_position;
}
