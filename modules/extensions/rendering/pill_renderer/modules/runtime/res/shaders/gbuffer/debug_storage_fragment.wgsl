struct DebugParams {
    surface_size: vec4<u32>,
    viewport_offset: vec4<u32>,
    words_per_pixel: u32,
    mode: u32,
    pad0: u32,
    pad1: u32,
};

@group(0) @binding(0) var<uniform> params: DebugParams;
@group(0) @binding(1) var<storage, read> values: array<u32>;

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let px = u32(position.x) - params.viewport_offset.x;
    let py = u32(position.y) - params.viewport_offset.y;
    let index = (py * params.surface_size.x + px) * params.words_per_pixel;
    let word0 = values[index];
    let word1 = values[min(index + 1u, arrayLength(&values) - 1u)];
    if (params.mode == 4u) {
        let r = f32(word0 & 255u) / 255.0;
        let g = f32((word0 >> 8u) & 255u) / 255.0;
        let b = f32((word0 >> 16u) & 255u) / 255.0;
        return vec4<f32>(r, g, b, 1.0);
    }
    let words = vec2<f32>(unpack2x16float(word0));
    let next = vec2<f32>(unpack2x16float(word1));
    if (params.mode == 3u) {
        let shade = clamp(next.y, 0.0, 1.0);
        return vec4<f32>(shade, shade, shade, 1.0);
    }
    return vec4<f32>(clamp(words.x, 0.0, 1.0), clamp(words.y, 0.0, 1.0), clamp(next.x, 0.0, 1.0), 1.0);
}
