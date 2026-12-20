// The shadow maps of the point and spot lights, which `LampShadowPass` draws. Each is a tile of one
// texture. A lamp's own entry is at its place among the lamps. That is all a spot light has; a
// point light has its other five cube faces from `other_faces` on.
struct LampShadow
{
    column_major float4x4 view_projection;
    float2 still_place;
    float2 moving_place;
    float  tile_share;
    float  texels;
    float  normal_offset;
    float  strength;
    uint   other_faces;
};

[[vk::binding(21, 1)]]
StructuredBuffer<LampShadow> lamp_shadows;

[[vk::binding(22, 1)]]
[Depth] DepthTexture2D lamp_shadow_atlas;

// The face of a lamp's cube that a direction from the lamp is on: +X, -X, +Y, -Y, +Z, -Z.
uint cube_face(float3 direction)
{
    float3 size = abs(direction);
    if (size.x >= size.y && size.x >= size.z)
    {
        return direction.x > 0.0 ? 0u : 1u;
    }
    if (size.y >= size.z)
    {
        return direction.y > 0.0 ? 2u : 3u;
    }
    return direction.z > 0.0 ? 4u : 5u;
}

float lamp_shadow_tile(LampShadow shadow, float2 place, float2 uv, float depth)
{
    return filtered_tile_shadow(
        lamp_shadow_atlas, sun_shadow_sampler,
        place, shadow.tile_share, shadow.texels, float3(uv, depth)
    );
}

// An entry point that sets this to false is compiled without the code below.
static bool lamps_cast_shadows = true;

// How much of a lamp's light reaches a point of a surface. `to_lamp` picks the side of the surface
// the point is moved to, so it does not shade itself.
float lamp_shadow_visibility(
    uint lamp_index,
    float3 world_position,
    float3 surface_normal,
    float3 to_lamp
)
{
    if (!lamps_cast_shadows)
    {
        return 1.0;
    }
    LampShadow shadow = lamp_shadows[lamp_index];
    if (shadow.strength <= 0.0)
    {
        return 1.0;
    }
    float side = dot(surface_normal, to_lamp) < 0.0 ? -1.0 : 1.0;
    float3 offset = surface_normal * (side * shadow.normal_offset * length(to_lamp));
    if (shadow.other_faces != 0u)
    {
        uint face = cube_face(offset - to_lamp);
        if (face > 0u)
        {
            shadow = lamp_shadows[shadow.other_faces + face - 1u];
        }
    }
    float4 clip = mul(shadow.view_projection, float4(world_position + offset, 1.0));
    float3 position = clip.xyz / max(clip.w, 1e-6);
    float2 uv = position.xy * float2(0.5, -0.5) + 0.5;
    if (clip.w <= 0.0 || any(uv < 0.0) || any(uv > 1.0) || position.z > 1.0)
    {
        return 1.0;
    }
    float visibility = lamp_shadow_tile(shadow, shadow.still_place, uv, position.z);
    // Below 0 where nothing moves near the lamp.
    if (shadow.moving_place.x >= 0.0)
    {
        visibility = min(
            visibility,
            lamp_shadow_tile(shadow, shadow.moving_place, uv, position.z)
        );
    }
    return lerp(1.0, visibility, shadow.strength);
}
