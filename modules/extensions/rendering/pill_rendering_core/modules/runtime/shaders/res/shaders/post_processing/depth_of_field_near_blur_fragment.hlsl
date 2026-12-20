// The near layer, blurred sideways.
#include "depth_of_field.hlsl"

[[vk::binding(0, 3)]]
Texture2D<float4> near_texture;

[[vk::binding(1, 3)]]
SamplerState near_sampler;

[shader("fragment")]
float4 fs_main(PixelInput input) : SV_TARGET0
{
    return blur_near(near_texture, near_sampler, input.texture_coords, float2(1.0, 0.0));
}
