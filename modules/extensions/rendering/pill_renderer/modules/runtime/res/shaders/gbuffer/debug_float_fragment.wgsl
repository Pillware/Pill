@group(0) @binding(0) var channel_texture: texture_2d<f32>;

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let texel = textureLoad(channel_texture, vec2<i32>(position.xy), 0);
    return vec4<f32>(texel.xyz, 1.0);
}
