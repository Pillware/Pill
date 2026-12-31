struct Tint {
    colour: vec4<f32>,
}

@group(2) @binding(0) var<uniform> tint: Tint;
@group(3) @binding(0) var picture: texture_2d<f32>;
@group(3) @binding(1) var picture_sampler: sampler;

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return textureSample(picture, picture_sampler, uv) * tint.colour;
}
