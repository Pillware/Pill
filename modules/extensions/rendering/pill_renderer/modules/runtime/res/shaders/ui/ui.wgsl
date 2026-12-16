struct ViewportUniforms {
    // Physical target size in .xy; .zw unused.
    viewport: vec4<f32>,
};

@group(0) @binding(0) var<uniform> viewport_uniforms: ViewportUniforms;
@group(1) @binding(0) var ui_texture: texture_2d<f32>;
@group(1) @binding(1) var ui_sampler: sampler;

struct VertexIn {
    @location(0) position: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
};

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

// The sRGB to linear-light transfer function, per channel.
fn srgb_to_linear(color: vec3<f32>) -> vec3<f32> {
    let linear_below_threshold = color / 12.92;
    let linear_above_threshold = pow((color + 0.055) / 1.055, vec3<f32>(2.4));
    return select(linear_below_threshold, linear_above_threshold, color > vec3<f32>(0.04045));
}

@vertex
fn vs_main(in: VertexIn) -> VertexOut {
    let normalized_position = in.position / viewport_uniforms.viewport.xy;
    var out: VertexOut;
    out.position = vec4<f32>(normalized_position.x * 2.0 - 1.0, 1.0 - normalized_position.y * 2.0, 0.0, 1.0);
    out.uv = in.uv;
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    // The sampled texel is linear already (the texture decodes sRGB); the
    // vertex colour is decoded here, and the sRGB target encodes the result.
    let texel = textureSample(ui_texture, ui_sampler, in.uv);
    let linear_color = srgb_to_linear(in.color.rgb) * texel.rgb;
    return vec4<f32>(linear_color, in.color.a * texel.a);
}
