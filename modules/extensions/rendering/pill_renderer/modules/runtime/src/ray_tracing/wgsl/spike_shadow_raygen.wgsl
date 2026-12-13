// Spike ray generation stage: one primary ray per mask pixel, a payload the hit
// and miss stages fill, and the mask written from it.
//
// This is the proof stage, not a production one: it exists so a test can show
// that wgpu 31 runs a WGSL ray tracing pipeline at all, and what the hitting
// stage is given about the instance it hit.

enable wgpu_ray_tracing_pipeline;

// Mirrors `ShadowPushConstants` byte for byte: 64 bytes of matrix, the mask's
// size, and the three light vectors.
struct CameraPush {
    inverse_view_projection: mat4x4<f32>,
    mask_width: u32,
    mask_height: u32,
    pad: vec2<u32>,
    key_direction: vec4<f32>,
    key_colour: vec4<f32>,
    ambient: vec4<f32>,
};

struct Payload {
    // 1.0 where the ray reached nothing, 0.0 where it hit geometry.
    visible: f32,
    // The instance's custom data, read from the hitting stage.
    custom_data: u32,
    // The instance's index in the top level structure, read from the hitting
    // stage, and -1.0 from the miss stage so a miss is distinguishable.
    instance: f32,
};

// The descriptor `traceRay` takes. The member names and order are what naga's
// own ray descriptor type carries: `tmin`/`tmax`, without the underscores the
// wgpu documentation shows, because the type has to match member for member.
struct RayDesc {
    flags: u32,
    cull_mask: u32,
    tmin: f32,
    tmax: f32,
    origin: vec3<f32>,
    dir: vec3<f32>,
};

@group(0) @binding(0) var scene: acceleration_structure;
@group(0) @binding(1) var<storage, read_write> visibility_mask: array<f32>;
@group(0) @binding(2) var<storage, read_write> seen_custom_data: array<u32>;
@group(0) @binding(3) var<storage, read_write> seen_instance: array<u32>;

var<immediate> push: CameraPush;

var<ray_payload> payload: Payload;

@ray_generation
fn raygen_main(@builtin(ray_invocation_id) invocation: vec3<u32>) {
    let pixel = invocation.xy;
    let size = vec2<f32>(f32(push.mask_width), f32(push.mask_height));
    let ndc = (vec2<f32>(pixel) + 0.5) / size * 2.0 - 1.0;

    let near_point = push.inverse_view_projection * vec4<f32>(ndc.x, -ndc.y, 0.0, 1.0);
    let far_point = push.inverse_view_projection * vec4<f32>(ndc.x, -ndc.y, 1.0, 1.0);
    let origin = near_point.xyz / near_point.w;
    let direction = normalize(far_point.xyz / far_point.w - origin);

    let ray = RayDesc(0u, 0xFFu, 0.0, 10000.0, origin, direction);

    payload.visible = 1.0;
    payload.custom_data = 0u;
    payload.instance = -1.0;
    traceRay(scene, ray, &payload);

    let index = pixel.y * push.mask_width + pixel.x;
    visibility_mask[index] = payload.visible;
    seen_custom_data[index] = payload.custom_data;
    seen_instance[index] = u32(payload.instance);
}
