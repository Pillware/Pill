// Scales the picture by the exposure, then brings it down to the display's range by one of three
// curves.
//
// Bindings follow the engine's convention, so this pass binds its parameters
// and its input through the same slots a material uses: set 2 is the pass's own
// uniforms, set 3 the frames it reads.
//
// Edit here - `pill_assets` regenerates the .wgsl.

// What a dielectric of index of refraction 1.5 reflects when it faces the camera.
static const float DIELECTRIC_REFLECTANCE = 0.04;

// Each value takes a `float4`, a scalar in x. `exposure` is in stops, and `curve` is 0 for PBR
// Neutral, 1 for Reinhard and 2 for Lottes, which own the values after it.
struct MaterialParams
{
    float4 highlight_start;
    float4 highlight_desaturation;
    float4 exposure;
    float4 curve;
    float4 white_point;
    float4 contrast;
    float4 shoulder;
    float4 brightest;
    float4 middle_in;
    float4 middle_out;
};

[[vk::binding(0, 2)]] ConstantBuffer<MaterialParams> material; // all

[[vk::binding(0, 3)]] Texture2D<float4> hdr_texture; // all
[[vk::binding(1, 3)]] SamplerState hdr_sampler;      // all
// 1 = what the exposure pass scales light by.
[[vk::binding(2, 3)]] StructuredBuffer<float> measured_exposure; // fs_measured

struct PixelInput
{
    [[vk::location(0)]] float2 texture_coords : TEXCOORD0;
};

struct PixelOutput
{
    [[vk::location(0)]] float4 output : SV_TARGET0;
};

// Khronos PBR Neutral: keeps a surface's base colour and only bends highlights down.
// Specification: https://github.com/KhronosGroup/ToneMapping/tree/main/PBR_Neutral
float3 pbr_neutral(float3 colour, float highlight_start, float desaturation)
{
    // Takes off the light a dielectric's surface reflects, which leaves its base colour.
    float lowest = min(colour.r, min(colour.g, colour.b));
    float reflected = lowest < 2.0 * DIELECTRIC_REFLECTANCE
        ? lowest - lowest * lowest / (4.0 * DIELECTRIC_REFLECTANCE)
        : DIELECTRIC_REFLECTANCE;
    colour -= reflected;

    float peak = max(colour.r, max(colour.g, colour.b));
    float start = highlight_start - DIELECTRIC_REFLECTANCE;
    if (peak < start)
    {
        return colour;
    }

    float headroom = 1.0 - start;
    float compressed_peak = 1.0 - headroom * headroom / (peak + headroom - start);
    colour *= compressed_peak / peak;

    float whitening = 1.0 - 1.0 / (desaturation * (peak - compressed_peak) + 1.0);
    return lerp(colour, float3(compressed_peak, compressed_peak, compressed_peak), whitening);
}

// Extended Reinhard: `white_point` is the light that shows as white. 0 means none does.
float3 reinhard(float3 colour, float white_point)
{
    float inverse_square = white_point > 0.0 ? 1.0 / (white_point * white_point) : 0.0;
    return colour * (1.0 + colour * inverse_square) / (1.0 + colour);
}

// Lottes, "Advanced Techniques and Optimization of HDR Color Pipelines", GDC 2016. The scale and
// offset are such that `middle_in` shows as `middle_out` and `brightest` as 1.
float3 lottes(float3 colour)
{
    float contrast = material.contrast.x;
    float shoulder = material.shoulder.x;
    float middle_out = material.middle_out.x;
    float brightest = pow(material.brightest.x, contrast);
    float middle = pow(material.middle_in.x, contrast);
    float brightest_shoulder = pow(brightest, shoulder);
    float middle_shoulder = pow(middle, shoulder);
    float divisor = (brightest_shoulder - middle_shoulder) * middle_out;
    float scale = (brightest * middle_out - middle) / divisor;
    float offset = (brightest_shoulder * middle - brightest * middle_shoulder * middle_out)
        / divisor;

    float3 powered = pow(colour, contrast);
    return powered / (pow(powered, shoulder) * scale + offset);
}

PixelOutput shown_light(PixelInput input, float exposure)
{
    PixelOutput result;

    float3 hdr = max(hdr_texture.Sample(hdr_sampler, input.texture_coords).rgb, 0.0);

    hdr *= exposure * exp2(material.exposure.x);

    float3 shown;
    if (material.curve.x < 0.5)
    {
        shown = pbr_neutral(hdr, material.highlight_start.x, material.highlight_desaturation.x);
    }
    else if (material.curve.x < 1.5)
    {
        shown = saturate(reinhard(hdr, material.white_point.x));
    }
    else
    {
        shown = saturate(lottes(hdr));
    }
    result.output = float4(shown, 1.0);
    return result;
}

[shader("fragment")]
PixelOutput fs_main(PixelInput input)
{
    return shown_light(input, 1.0);
}

[shader("fragment")]
PixelOutput fs_measured(PixelInput input)
{
    return shown_light(input, measured_exposure[1]);
}
