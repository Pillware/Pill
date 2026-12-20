// What both sky fragment stages share: the material's parameters and the
// pixel's view direction.
//
// The parameters follow the engine's packing, one `float4` per slot:
//
//   sky_tint      xyz = colour the sky is multiplied by (Color slot)
//   sky_exposure  x   = brightness multiplier (Scalar slot)
//   sky_rotation  x   = turn around the world's up axis, degrees (Scalar)
//
// Edit here - `pill_assets` re-cooks every stage that includes it.

#include "common.hlsl"

struct SkyParams
{
    float4 sky_tint;
    float4 sky_exposure;
    float4 sky_rotation;
};

[[vk::binding(0, 2)]]
ConstantBuffer<SkyParams> material;

struct PixelInput
{
    [[vk::location(0)]] float2 clip_position : TEXCOORD0;
};

struct PixelOutput
{
    [[vk::location(0)]] float4 output : SV_TARGET0;
};

// The world direction a pixel looks along, turned by the sky's rotation.
//
// The far-plane point under the pixel, taken back to world space, minus the
// camera's position.
float3 sky_direction(float2 clip_position)
{
    float4 world = mul(camera.camera_inverse_view_projection, float4(clip_position, 1.0, 1.0));
    float3 direction = world.xyz / world.w - camera.camera_position;
    return normalize(turn_sky(direction, material.sky_rotation.x));
}

// The sky's colour, tinted and exposed.
float4 sky_shade(float3 sky)
{
    float3 light = sky * material.sky_tint.xyz * material.sky_exposure.x;
    return float4(storable_light(light), 1.0);
}
