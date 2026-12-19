// Toon fragment shader. Edit here - `pill_assets` regenerates the .wgsl.
//
// The lambert stage's lighting with each directional light's share quantised
// through a short ramp, so a face reads as a few flat bands instead of a smooth
// gradient. The ramp is a table rather than arithmetic: the steps stay where a
// person putting them next to a reference would put them.
//
// One `float4` per parameter slot, in slot order, because that is how the Rust
// side packs them: a `Color` lives in xyz and its `w` is written as 0.0.

#include "simple_lighting.hlsl"

// Shadow to full light, four bands. The first value is the darkest band's
// share of a light and the last is a face lit straight on.
static const float TOON_RAMP[4] = { 0.15, 0.35, 0.65, 1.0 };

// How many bands the ramp holds; one step of `diffuse` is `1.0 / TOON_BANDS`.
static const float TOON_BANDS = 4.0;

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

    // The ambient term is flat, so it takes no band; each directional light's
    // share is quantised through the ramp.
    float3 light = lights.ambient.rgb * lights.ambient.a;
    uint light_count = lights.counts.x;
    for (uint light_index = 0; light_index < light_count; ++light_index)
    {
        DirectionalLightData directional = lights.directional[light_index];
        float diffuse = builtin_diffuse(input.TBN_normal, directional.direction);
        // A face lit straight on lands on the last band rather than one past the
        // table, which is why the index is clamped instead of rounded up.
        int band = (int)min(diffuse * TOON_BANDS, TOON_BANDS - 1.0);
        light += directional.colour * directional.intensity * TOON_RAMP[band];
    }

    float3 colour = apply_fog(albedo * light, input.world_position);

    result.output = float4(storable_light(colour), sampled.a);
    return result;
}
