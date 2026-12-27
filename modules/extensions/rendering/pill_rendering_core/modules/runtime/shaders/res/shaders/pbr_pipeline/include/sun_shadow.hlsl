// The shadow map of one directional light. `SunShadowPass` draws it and fills these values.
// `distance` is 0 while there is no shadow, and `forward` is 0 in a view with perspective.
struct SunShadowParams
{
    column_major float4x4 view_projection;
    float3 forward;
    float  distance;
    float  normal_offset;
    float  map_size;
    uint   light_index;
};

[[vk::binding(14, 1)]]
ConstantBuffer<SunShadowParams> sun_shadow;

[[vk::binding(15, 1)]]
[Depth] DepthTexture2D sun_shadow_map;

[[vk::binding(16, 1)]]
[Comparison] SamplerComparisonState sun_shadow_sampler;

// The part of the last stretch of the shadow distance over which the shadow fades out.
static const float SUN_SHADOW_FADE = 0.1;

// The map filtered over 3x3 texels with a tent, from four reads that each blend four texels
// (Castano, "Shadow Mapping Summary", 2013).
float filtered_sun_shadow(float2 uv, float depth)
{
    float2 texels = uv * sun_shadow.map_size + 0.5;
    float2 corner = floor(texels) - 0.5;
    float2 part = frac(texels);
    float2 first_weight = 3.0 - 2.0 * part;
    float2 second_weight = 1.0 + 2.0 * part;
    float2 first = (corner + (2.0 - part) / first_weight - 1.0) / sun_shadow.map_size;
    float2 second = (corner + part / second_weight + 1.0) / sun_shadow.map_size;

    float sum = first_weight.x * first_weight.y
        * sun_shadow_map.SampleCmpLevelZero(sun_shadow_sampler, first, depth);
    sum += second_weight.x * first_weight.y
        * sun_shadow_map.SampleCmpLevelZero(sun_shadow_sampler, float2(second.x, first.y), depth);
    sum += first_weight.x * second_weight.y
        * sun_shadow_map.SampleCmpLevelZero(sun_shadow_sampler, float2(first.x, second.y), depth);
    sum += second_weight.x * second_weight.y
        * sun_shadow_map.SampleCmpLevelZero(sun_shadow_sampler, second, depth);
    return sum / 16.0;
}

// How much of directional light `light_index` the map lets through to a point of a surface.
// `to_light` picks the side of the surface the point is moved to, so it does not shade itself.
float sun_shadow_visibility(
    uint light_index,
    float3 world_position,
    float3 surface_normal,
    float3 to_light
)
{
    if (sun_shadow.distance <= 0.0 || light_index != sun_shadow.light_index)
    {
        return 1.0;
    }
    // Perspective shows shadows up to a distance from the eye, any other view up to a depth.
    float3 from_eye = world_position - camera.camera_position;
    float away = any(sun_shadow.forward != 0.0) ? dot(from_eye, sun_shadow.forward) : length(from_eye);
    float fade = saturate((away / sun_shadow.distance - 1.0 + SUN_SHADOW_FADE) / SUN_SHADOW_FADE);
    if (fade >= 1.0)
    {
        return 1.0;
    }
    float side = dot(surface_normal, to_light) < 0.0 ? -1.0 : 1.0;
    float3 moved = world_position + surface_normal * (side * sun_shadow.normal_offset);
    float3 position = mul(sun_shadow.view_projection, float4(moved, 1.0)).xyz;
    float2 uv = position.xy * float2(0.5, -0.5) + 0.5;
    if (any(uv < 0.0) || any(uv > 1.0) || position.z > 1.0)
    {
        return 1.0;
    }
    return lerp(filtered_sun_shadow(uv, position.z), 1.0, fade);
}
