// Motion in pixels: grey is still, and 16 pixels either way reach black and white.
@group(3) @binding(0) var motion: texture_2d<f32>;
@group(3) @binding(1) var motion_sampler: sampler;

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(motion));
    let pixels = textureSampleLevel(motion, motion_sampler, uv, 0.0).xy * size;
    return vec4<f32>(0.5 + pixels / 32.0, 0.0, 1.0);
}
