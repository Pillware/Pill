@group(0) @binding(0) var channel_texture: texture_depth_2d;

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let depth = textureLoad(channel_texture, vec2<i32>(position.xy), 0);
    return vec4<f32>(depth, depth, depth, 1.0);
}
