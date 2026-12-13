// Lottes tonemap: the curve the reference renderer ends its frame with.
//
// Bindings follow the engine's convention rather than the reference's own
// numbering, so this pass binds its parameters and its input through the same
// slots a material uses: set 2 is the pass's own uniforms, set 3 the frames it
// reads. The cooked WGSL keeps those groups, and the renderer builds the bind
// groups to match.
//
// Edit here - `pill_assets` regenerates the .wgsl.

struct MaterialParams
{
    // The art-facing shape of the curve. The two constants the curve itself
    // needs are derived from these in `lottes_bc`, so an artist tunes values
    // that mean something and never a coupled pair.
    //
    // One `float4` per slot, the engine's packing: every parameter is written
    // as its own 16-byte slot, so a scalar lives at `.x` and its slot's other
    // three components are padding. Four plain `float`s would pack them at
    // offsets 0, 4, 8 and 12 instead - inside the first slot and its padding -
    // and the curve would read three zeros and divide by a zero denominator.
    float4 contrast;
    float4 shoulder;
    // x = the range the display has to fit, in scene units.
    float4 hdr_max;
    // x = where mid grey enters the curve, in scene units.
    float4 mid_grey_in;
    // x = the display value mid grey is mapped to.
    float4 mid_grey_out;
};

[[vk::binding(0, 2)]]
ConstantBuffer<MaterialParams> material;

[[vk::binding(0, 3)]]
Texture2D<float4> hdr_texture;

[[vk::binding(1, 3)]]
SamplerState hdr_sampler;

struct PixelInput
{
    [[vk::location(0)]] float2 texture_coords : TEXCOORD0;
};

struct PixelOutput
{
    [[vk::location(0)]] float4 output : SV_TARGET0;
};

// Lottes' filmic curve. `b` and `c` place the toe and the shoulder; the
// reference derives them from `hdr_max`, `mid_in` and `mid_out` instead of
// asking an artist to tune four coupled numbers by hand.
//
// The shape constants are arguments rather than reads of the uniform, so the
// curve does not have to know which slot layout it is sitting behind.
float lottes(float x, float contrast, float shoulder, float b, float c)
{
    float powered = pow(max(x, 0.0), contrast);
    return powered / (pow(powered, shoulder) * b + c);
}

// Solves the two constants `lottes` needs from the curve's art-facing shape:
// the contrast, the shoulder, the range the display has to fit, and where mid
// grey enters and leaves. See Tim Lottes' GDC 2016 talk on HDR color pipelines.
float2 lottes_bc(float contrast, float shoulder, float hdr_max, float mid_grey_in, float mid_grey_out)
{
    float hdr_contrast_power = pow(hdr_max, contrast);
    float mid_grey_contrast_power = pow(max(mid_grey_in, 1e-5), contrast);
    float hdr_contrast_shoulder_power = pow(hdr_contrast_power, shoulder);
    float mid_grey_contrast_shoulder_power = pow(mid_grey_contrast_power, shoulder);
    float denominator = (hdr_contrast_shoulder_power - mid_grey_contrast_shoulder_power) * max(mid_grey_out, 1e-5);
    float b = (-mid_grey_contrast_power + hdr_contrast_power * mid_grey_out) / denominator;
    float c = (hdr_contrast_shoulder_power * mid_grey_contrast_power
        - hdr_contrast_power * mid_grey_contrast_shoulder_power * mid_grey_out) / denominator;
    return float2(b, c);
}

[shader("fragment")]
PixelOutput fs_main(PixelInput input)
{
    PixelOutput result;

    float3 hdr = hdr_texture.Sample(hdr_sampler, input.texture_coords).rgb;

    float contrast = material.contrast.x;
    float shoulder = material.shoulder.x;
    float2 bc = lottes_bc(
        contrast,
        shoulder,
        material.hdr_max.x,
        material.mid_grey_in.x,
        material.mid_grey_out.x
    );
    float b = bc.x;
    float c = bc.y;

    // Per channel, not per pixel: the three curves are independent, and a pixel
    // that misses one channel still has to keep the other two.
    result.output = float4(
        lottes(hdr.r, contrast, shoulder, b, c),
        lottes(hdr.g, contrast, shoulder, b, c),
        lottes(hdr.b, contrast, shoulder, b, c),
        1.0
    );

    return result;
}
