// Lambert fragment shader. Edit here - `pill_assets` regenerates the .wgsl.
//
// The scene's declared lights, no specular, no normal map: the cheapest shaded
// material a project can put on an embedded device. The lighting lives in
// `simple_lighting.hlsl`, which the toon stage shares.
//
// One `float4` per parameter slot, in slot order, because that is how the Rust
// side packs them: a `Color` lives in xyz and its `w` is written as 0.0.

#include "simple_lighting.hlsl"

struct MaterialParams
{
    float4 base_color; // xyz = colour the texture is multiplied by (Color slot)
};

[[vk::binding(0, 2)]]
ConstantBuffer<MaterialParams> material;

[[vk::binding(0, 3)]]
Texture2D color_texture;

[[vk::binding(1, 3)]]
SamplerState color_sampler;

struct PixelOutput
{
    [[vk::location(0)]] float4 output : SV_TARGET0;
};

[shader("fragment")]
PixelOutput fs_main(LitVaryings input)
{
    PixelOutput result;

    float4 sampled = color_texture.Sample(color_sampler, input.vertex_texture_coords);
    float3 albedo = sampled.rgb * material.base_color.rgb;
    float3 colour = apply_fog(builtin_light(albedo, input.TBN_normal), input.world_position);

    result.output = float4(storable_light(colour), sampled.a);
    return result;
}
