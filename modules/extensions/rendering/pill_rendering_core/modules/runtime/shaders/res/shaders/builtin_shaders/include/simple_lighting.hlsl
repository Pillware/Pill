// The lighting the built-in lambert and toon stages share.
//
// Included by `lambert_fragment.hlsl` and `toon_fragment.hlsl`. Both shade with
// the scene's declared lights: the ambient term from the light block, plus
// every directional light it carries. A scene that declares no light comes out
// black, which is the same rule the PBR and simple stages follow.
//
// Edit here; `pill_assets` re-cooks every stage that includes this header.

#include "lit_common.hlsl"

// How much of one directional light reaches a surface: 0 facing away from it,
// 1 facing it straight on. The block's direction points toward the light.
float builtin_diffuse(float3 world_normal, float3 toward_light)
{
    return saturate(dot(normalize(world_normal), toward_light));
}

// Lambert lighting of an albedo: the scene's ambient light and every
// directional light it declares, added up.
float3 builtin_light(float3 albedo, float3 world_normal)
{
    float3 light = lights.ambient.rgb * lights.ambient.a;
    uint light_count = lights.counts.x;
    for (uint light_index = 0; light_index < light_count; ++light_index)
    {
        DirectionalLightData directional = lights.directional[light_index];
        light += directional.colour * directional.intensity
               * builtin_diffuse(world_normal, directional.direction);
    }
    return albedo * light;
}
