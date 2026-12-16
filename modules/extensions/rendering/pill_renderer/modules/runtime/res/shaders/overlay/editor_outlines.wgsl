// The editor drawer's selection outline: the mask the outlined meshes draw
// and the edge pass that traces around it in screen space.

// The `Camera` uniform block is prepended from `wgsl.rs`.

@group(0) @binding(0) var<uniform> camera: Camera;

// The outline's colour, and its width in pixels in `settings.x`.
struct Outline {
    color: vec4<f32>,
    settings: vec4<f32>,
};

@group(1) @binding(0) var outline_mask: texture_2d<f32>;
@group(1) @binding(1) var<uniform> outline: Outline;

// A mesh vertex moved by its instance's three model rows, as the rendering chain's
// shaders do it.
fn instance_clip(position: vec3<f32>, row_0: vec4<f32>, row_1: vec4<f32>, row_2: vec4<f32>) -> vec4<f32> {
    let model_position = vec4<f32>(position, 1.0);
    let world = vec4<f32>(dot(row_0, model_position), dot(row_1, model_position), dot(row_2, model_position), 1.0);
    return camera.view_projection * world;
}

// The outlined meshes' silhouettes, for the edge pass to trace.
@vertex
fn mesh_mask_vertex(
    @location(0) position: vec3<f32>,
    @location(1) row_0: vec4<f32>,
    @location(2) row_1: vec4<f32>,
    @location(3) row_2: vec4<f32>,
) -> @builtin(position) vec4<f32> {
    return instance_clip(position, row_0, row_1, row_2);
}

@fragment
fn mask_fragment() -> @location(0) vec4<f32> {
    return vec4<f32>(1.0, 1.0, 1.0, 1.0);
}

// One triangle that covers the whole target.
@vertex
fn fullscreen_vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let x = f32((index << 1u) & 2u);
    let y = f32(index & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

// The band within `settings.x` pixels of the mask, its outermost pixel faded
// by how much of it is covered, so the outline follows the silhouette
// smoothly instead of in steps.
@fragment
fn outline_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(outline_mask));
    let center = vec2<i32>(position.xy);
    if textureLoad(outline_mask, center, 0).r > 0.5 {
        discard;
    }
    let radius = i32(max(outline.settings.x, 1.0));
    var nearest = 1e9;
    for (var offset_y = -radius; offset_y <= radius; offset_y += 1) {
        for (var offset_x = -radius; offset_x <= radius; offset_x += 1) {
            let sample = clamp(center + vec2<i32>(offset_x, offset_y), vec2<i32>(0, 0), size - vec2<i32>(1, 1));
            if textureLoad(outline_mask, sample, 0).r > 0.5 {
                nearest = min(nearest, f32(offset_x * offset_x + offset_y * offset_y));
            }
        }
    }
    if nearest >= 1e9 {
        discard;
    }
    let coverage = clamp(outline.settings.x + 0.5 - sqrt(nearest), 0.0, 1.0);
    if coverage <= 0.0 {
        discard;
    }
    return vec4<f32>(outline.color.rgb, outline.color.a * coverage);
}
