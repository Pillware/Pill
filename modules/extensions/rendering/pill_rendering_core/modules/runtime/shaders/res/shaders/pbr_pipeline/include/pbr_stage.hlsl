// Reads a material into a surface and shades it. `pbr_fragment.hlsl` is this stage as it stands,
// `pbr_cutout_fragment.hlsl` is it with `PBR_CUTOUT`, `pbr_translucent_fragment.hlsl` with both.
#include "pbr_material_surface.hlsl"

[[vk::binding(0, 2)]]
#if defined(PBR_TRANSLUCENT)
ConstantBuffer<TranslucentParams> material;
#elif defined(PBR_CUTOUT)
ConstantBuffer<CutoutParams> material;
#else
ConstantBuffer<MaterialParams> material;
#endif

struct PixelOutput
{
    [[vk::location(0)]] float4 output : SV_TARGET0;
};

[shader("fragment")]
#ifdef PBR_CUTOUT
PixelOutput fs_main(LitVaryings input, bool is_front : SV_IsFrontFace)
#else
PixelOutput fs_main(LitVaryings input)
#endif
{
    float4 base_sample = sample_base_color(input);
#if defined(PBR_TRANSLUCENT)
    CutoutParams cutout = material.cutout;
    MaterialParams shared = cutout.shared;
    float dithered_share = 0.0;
#elif defined(PBR_CUTOUT)
    CutoutParams cutout = material;
    MaterialParams shared = cutout.shared;
    float dithered_share = cutout.pbr_transparency.x;
#else
    MaterialParams shared = material;
#endif
#ifdef PBR_CUTOUT
    turn_to_viewer(is_front, input);
#endif
    PbrSurface surface = material_surface(shared, base_sample, input);
    float3 light = shade_pbr_surface(surface, input);
    ClearCoat coat = material_coat(shared);
    if (coat.strength > 0.0)
    {
        light = coated(light, coat, surface, input);
    }

    PixelOutput result;
#ifdef PBR_TRANSLUCENT
    // The alpha is the share of what is behind that goes away, and the light is scaled already.
    float opacity = base_sample.a * (1.0 - cutout.pbr_transparency.x);
    bool is_additive = material.pbr_additive.x != 0.0;
    if (is_additive)
    {
        light -= fog.color * fog_share(input.world_position);
    }
    result.output = float4(max(light, 0.0) * opacity, is_additive ? 0.0 : opacity);
#else
    result.output = float4(light, 1.0);
#endif
#ifdef PBR_CUTOUT
    if (is_left_out(cutout, base_sample.a, is_front, dithered_share, input.sv_position))
    {
        discard;
    }
#endif
    return result;
}
