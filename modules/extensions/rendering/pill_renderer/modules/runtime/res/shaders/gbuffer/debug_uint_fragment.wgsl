@group(0) @binding(0) var channel_texture: texture_2d<u32>;

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let id = textureLoad(channel_texture, vec2<i32>(position.xy), 0).x;
    let shade = f32(id % 256u) / 255.0;
    return vec4<f32>(shade, shade, shade, 1.0);
}
