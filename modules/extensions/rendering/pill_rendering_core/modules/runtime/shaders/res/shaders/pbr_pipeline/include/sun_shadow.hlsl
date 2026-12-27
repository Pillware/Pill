// The shadow maps of one directional light, which `SunShadowPass` draws: tiles of one texture, each
// reaching farther from the eye than the one before.
struct SunShadowMap
{
    column_major float4x4 view_projection;
    float2 place;
    float  distance;
    float  normal_offset;
};

// `count` is 0 while there is no shadow, and `forward` is 0 in a view with perspective. What moves
// in the second map has a tile of its own, at `moving_place`, which is below 0 for none.
struct SunShadowParams
{
    SunShadowMap maps[3];
    float3 forward;
    uint   light_index;
    float2 moving_place;
    float  tile_share;
    float  texels;
    uint   count;
};

[[vk::binding(14, 1)]]
ConstantBuffer<SunShadowParams> sun_shadow;

[[vk::binding(15, 1)]]
[Depth] DepthTexture2D sun_shadow_map;

[[vk::binding(16, 1)]]
[Comparison] SamplerComparisonState sun_shadow_sampler;

// The part of the last stretch of a map's distance over which the next one takes over.
static const float SUN_SHADOW_FADE = 0.1;

float sun_shadow_tile(float2 place, float3 position)
{
    return filtered_tile_shadow(
        sun_shadow_map, sun_shadow_sampler,
        place, sun_shadow.tile_share, sun_shadow.texels, position
    );
}

// How much of the light one map lets through. Past the last map there is no shadow.
float sun_shadow_in_map(uint index, float3 world_position, float3 toward_light_side)
{
    if (index >= sun_shadow.count)
    {
        return 1.0;
    }
    float3 moved = world_position + toward_light_side * sun_shadow.maps[index].normal_offset;
    float3 position = mul(sun_shadow.maps[index].view_projection, float4(moved, 1.0)).xyz;
    position.xy = position.xy * float2(0.5, -0.5) + 0.5;
    if (any(position.xy < 0.0) || any(position.xy > 1.0) || position.z > 1.0)
    {
        return 1.0;
    }
    float visibility = sun_shadow_tile(sun_shadow.maps[index].place, position);
    if (index == 1u && sun_shadow.moving_place.x >= 0.0)
    {
        visibility = min(visibility, sun_shadow_tile(sun_shadow.moving_place, position));
    }
    return visibility;
}

// How much of directional light `light_index` the maps let through to a point of a surface.
// `to_light` picks the side of the surface the point is moved to, so it does not shade itself.
float sun_shadow_visibility(
    uint light_index,
    float3 world_position,
    float3 surface_normal,
    float3 to_light
)
{
    if (sun_shadow.count == 0u || light_index != sun_shadow.light_index)
    {
        return 1.0;
    }
    // Perspective shows shadows up to a distance from the eye, any other view up to a depth.
    float3 from_eye = world_position - camera.camera_position;
    float away = any(sun_shadow.forward != 0.0) ? dot(from_eye, sun_shadow.forward) : length(from_eye);
    uint index = 0u;
    while (index + 1u < sun_shadow.count && away >= sun_shadow.maps[index].distance)
    {
        index += 1u;
    }
    float share = away / sun_shadow.maps[index].distance;
    float fade = saturate((share - 1.0 + SUN_SHADOW_FADE) / SUN_SHADOW_FADE);
    float3 side = dot(surface_normal, to_light) < 0.0 ? -surface_normal : surface_normal;
    float visibility = fade < 1.0 ? sun_shadow_in_map(index, world_position, side) : 1.0;
    if (fade > 0.0)
    {
        visibility = lerp(visibility, sun_shadow_in_map(index + 1u, world_position, side), fade);
    }
    return visibility;
}
