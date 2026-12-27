// The snapshot's instance-id shader: each mesh vertex carries one more than
// its instance's position in the request, so zero stays "nothing" in the pick buffer.

// The `Camera` uniform block is prepended from `wgsl.rs`.

@group(0) @binding(0) var<uniform> camera: Camera;

// What the pick buffer holds at a pixel.
struct ValueOutput {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) value: u32,
};

// A mesh vertex moved by its instance's three model rows, as the rendering chain's
// shaders do it.
fn instance_clip(position: vec3<f32>, row_0: vec4<f32>, row_1: vec4<f32>, row_2: vec4<f32>) -> vec4<f32> {
    let model_position = vec4<f32>(position, 1.0);
    let world = vec4<f32>(dot(row_0, model_position), dot(row_1, model_position), dot(row_2, model_position), 1.0);
    return camera.view_projection * world;
}

// Meshes in the pick buffer: the value is one more than the instance's queue
// position, so zero stays "nothing".
@vertex
fn mesh_pick_vertex(
    @location(0) position: vec3<f32>,
    @location(1) row_0: vec4<f32>,
    @location(2) row_1: vec4<f32>,
    @location(3) row_2: vec4<f32>,
    @builtin(instance_index) instance: u32,
) -> ValueOutput {
    var output: ValueOutput;
    output.clip = instance_clip(position, row_0, row_1, row_2);
    output.value = instance + 1u;
    return output;
}

@fragment
fn value_fragment(input: ValueOutput) -> @location(0) u32 {
    return input.value;
}
