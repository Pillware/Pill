struct MatrixStorage {
    data: array<vec4<f32>, 4>,
};

struct CameraParams {
    @align(16) camera_position: vec3<f32>,
    @align(16) view_projection: MatrixStorage,
    @align(16) inverse_view_projection: MatrixStorage,
};

@group(1) @binding(0) var<uniform> camera: CameraParams;

struct DrawParams {
    instance_id: vec4<u32>,
    current_model: mat4x4<f32>,
    previous_model: mat4x4<f32>,
    previous_view_projection: mat4x4<f32>,
    previous_from_current: mat4x4<f32>,
    viewport: vec4<f32>,
};

@group(2) @binding(0) var<uniform> draw_params: DrawParams;

struct GBufferFragmentOutput {
    @location(0) normals: vec4<f32>,
    @location(1) motion: vec2<f32>,
    @location(2) instance: u32,
};

fn oct_encode(normal: vec3<f32>) -> vec2<f32> {
    let n = normal / max(abs(normal.x) + abs(normal.y) + abs(normal.z), 1e-5);
    let oct = n.xy * select(-1.0, 1.0, n.z >= 0.0);
    return oct * 0.5 + 0.5;
}

@fragment
fn fs_main(
    @builtin(position) position: vec4<f32>,
    @builtin(front_facing) front_facing: bool
) -> GBufferFragmentOutput {
    let inverse_view_projection = mat4x4<f32>(
        camera.inverse_view_projection.data[0],
        camera.inverse_view_projection.data[1],
        camera.inverse_view_projection.data[2],
        camera.inverse_view_projection.data[3]
    );
    let viewport = draw_params.viewport;
    let local = (position.xy - viewport.xy) / max(viewport.zw, vec2<f32>(1.0));
    let ndc = vec2<f32>(local.x * 2.0 - 1.0, 1.0 - local.y * 2.0);
    let world_h = inverse_view_projection * vec4<f32>(ndc, position.z, 1.0);
    let world = world_h.xyz / world_h.w;

    var geometric = normalize(cross(dpdx(world), dpdy(world)));
    geometric = select(geometric, -geometric, front_facing);

    var motion = vec2<f32>(65504.0, 0.0);
    let previous_world_h = draw_params.previous_from_current * vec4<f32>(world, 1.0);
    let previous_clip =
        draw_params.previous_view_projection * previous_world_h;
    if (previous_clip.w > 1e-6) {
        let previous_ndc = previous_clip.xy / previous_clip.w;
        let previous_local = vec2<f32>(
            previous_ndc.x * 0.5 + 0.5,
            0.5 - previous_ndc.y * 0.5
        );
        let previous_pixel = viewport.xy + previous_local * viewport.zw;
        let candidate = previous_pixel - position.xy;
        if (candidate.x == candidate.x && candidate.y == candidate.y) {
            motion = clamp(candidate, vec2<f32>(-65504.0), vec2<f32>(65504.0));
        }
    }

    let encoded = oct_encode(geometric);
    var output: GBufferFragmentOutput;
    output.normals = vec4<f32>(encoded, encoded);
    output.motion = motion;
    output.instance = draw_params.instance_id.x;
    return output;
}
