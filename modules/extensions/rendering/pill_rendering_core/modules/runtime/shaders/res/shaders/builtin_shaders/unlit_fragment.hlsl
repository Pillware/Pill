// Unlit fragment shader. Edit here - `pill_assets` regenerates the .wgsl.
//
// The material's texture and tint, with no lighting: the cheapest built-in
// stage, and the only one that shows a material in a scene with no lights. Fog
// still applies, because it describes the scene rather than the surface.
//
// One `float4` per parameter slot, in slot order, because that is how the Rust
// side packs them: a `Color` lives in xyz and its `w` is written as 0.0.

#include "lit_common.hlsl"

struct MaterialParams
{
    float4 tint; // xyz = colour the texture is multiplied by (Color slot)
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
    float3 colour = apply_fog(sampled.rgb * material.tint.rgb, input.world_position);

    result.output = float4(storable_light(colour), sampled.a);
    return result;
}
