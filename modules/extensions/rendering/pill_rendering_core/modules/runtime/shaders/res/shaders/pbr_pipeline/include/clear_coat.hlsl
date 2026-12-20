// A thin clear layer on top of a surface (glTF's `KHR_materials_clearcoat`).
#include "pbr_surface.hlsl"

// A `strength` of 0 is no layer.
struct ClearCoat
{
    float strength;
    float roughness;
};

// The share of light the layer mirrors, and so keeps from what is under it.
float coat_fresnel(ClearCoat coat, float cosine)
{
    return coat.strength * (0.04 + 0.96 * pow(1.0 - cosine, 5.0));
}

// What the layer mirrors of one light that shines from `to_light` (Filament's clear coat lobe).
float3 coat_highlight(ClearCoat coat, float3 N, float3 V, float3 to_light, float3 light)
{
    float3 L = normalize(to_light);
    float3 H = normalize(V + L);
    float LoH = max(dot(L, H), 1e-3);
    float visibility = 0.25 / (LoH * LoH);
    return distribution_ggx(N, H, coat.roughness) * visibility * coat_fresnel(coat, LoH)
        * max(dot(N, L), 0.0) * light;
}

// Puts the layer over a surface that `shade_pbr_surface` returned as `under`.
float3 coated(float3 under, ClearCoat coat, PbrSurface surface, LitVaryings input)
{
    float3 V = normalize(camera.camera_position - input.world_position);
    float3 N = shading_normal(surface, input, V);
    float kept = coat_fresnel(coat, max(dot(N, V), 0.0));
    float3 light = kept * mirrored_light_share(input.sv_position)
        * mirrored_ambient_light(reflect(-V, N), coat.roughness);
    for (uint index = 0u; index < lights.counts.x; ++index)
    {
        DirectionalLightData source = lights.directional[index];
        float3 highlight = coat_highlight(
            coat, N, V, source.direction, source.colour * source.intensity
        );
        if (any(highlight > 0.0))
        {
            light += highlight * directional_light_visibility(index, input);
        }
    }
    uint2 near = lamps_near(input.sv_position, input.world_position);
    for (uint place = near.x; place < near.x + near.y; ++place)
    {
        uint index = lamp_index_at(place);
        Lamp lamp = lamps[index];
        float3 to_lamp = lamp.position - input.world_position;
        float3 highlight = coat_highlight(
            coat, N, V, to_lamp, lamp.light * lamp_falloff(lamp, to_lamp)
        );
        if (any(highlight > 0.0))
        {
            light += highlight * lamp_shadow_visibility(
                index, input.world_position, input.TBN_normal, to_lamp
            );
        }
    }
    // The fog in front is in `under` already.
    float share = fog_share(input.world_position);
    return storable_light(lerp(under, share * fog.color, kept) + (1.0 - share) * light);
}
