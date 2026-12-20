// The near layer, blurred up and down too, over the far one. How much of the picture both
// replace is in alpha.
#include "depth_of_field.hlsl"

[[vk::binding(0, 3)]]
Texture2D<float4> near_texture;

[[vk::binding(1, 3)]]
SamplerState near_sampler;

[[vk::binding(2, 3)]]
Texture2D<float4> far_texture;

[shader("fragment")]
float4 fs_main(float4 sv_position : SV_Position, PixelInput input) : SV_TARGET0
{
    float4 far = far_texture.Load(int3(int2(sv_position.xy), 0));
    float4 near = blur_near(near_texture, near_sampler, input.texture_coords, float2(0.0, 1.0));
    float near_part = saturate(near.a);
    float part = near_part + far.a * (1.0 - near_part);
    float3 near_color = near.rgb / max(near.a, 1e-5);
    return float4(lerp(far.rgb, near_color, near_part / max(part, 1e-5)), part);
}
