// Khronos PBR Neutral tonemap: shows a surface's base colour as it was authored and only
// bends highlights down to the display's range, without changing their hue.
//
// Specification: https://github.com/KhronosGroup/ToneMapping/tree/main/PBR_Neutral
//
// Bindings follow the engine's convention, so this pass binds its parameters
// and its input through the same slots a material uses: set 2 is the pass's own
// uniforms, set 3 the frames it reads.
//
// Edit here - `pill_assets` regenerates the .wgsl.

// What a dielectric of index of refraction 1.5 reflects when it faces the camera.
static const float DIELECTRIC_REFLECTANCE = 0.04;

// One `float4` per slot, the engine's packing: a scalar lives at `.x`.
struct MaterialParams
{
    float4 highlight_start;
    float4 highlight_desaturation;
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

[shader("fragment")]
PixelOutput fs_main(PixelInput input)
{
    PixelOutput result;

    float3 hdr = max(hdr_texture.Sample(hdr_sampler, input.texture_coords).rgb, 0.0);

    result.output = float4(
        pbr_neutral(hdr, material.highlight_start.x, material.highlight_desaturation.x),
        1.0
    );
    return result;
}
