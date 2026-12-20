// Blurs what moved along the way it moved: each pixel mixes the picture along its own motion
// (McGuire et al., "A Reconstruction Filter for Plausible Motion Blur", 2012, without its tiles).
#include "view_distance.hlsl"

struct MotionBlurParams
{
    float4 distance_unpack;
    // The share of the frame the shutter is open.
    float  strength;
    // In pixels: slower ones stay sharp, and faster ones blur no further than the largest.
    float  slowest;
    float  fastest;
    // How much less a sample counts for every unit it is nearer or farther.
    float  depth_softness;
    float  samples;
};

[[vk::binding(0, 2)]]
ConstantBuffer<MotionBlurParams> params;

[[vk::binding(0, 3)]]
Texture2D<float4> color_texture;

[[vk::binding(1, 3)]]
SamplerState color_sampler;

[[vk::binding(2, 3)]]
Texture2D<float4> motion_texture;

[[vk::binding(3, 3)]]
[Depth] DepthTexture2D depth_texture;

struct PixelInput
{
    [[vk::location(0)]] float2 texture_coords : TEXCOORD0;
};

float distance_at(float2 place, float2 size)
{
    int2 texel = int2(clamp(place * size, float2(0.0, 0.0), size - 1.0));
    return view_distance(params.distance_unpack, depth_texture.Load(int3(texel, 0)));
}

[shader("fragment")]
float4 fs_main(PixelInput input) : SV_TARGET0
{
    uint width, height;
    depth_texture.GetDimensions(width, height);
    float2 size = float2(width, height);
    float2 here = input.texture_coords;

    float3 color = color_texture.SampleLevel(color_sampler, here, 0.0).rgb;
    float2 motion = motion_texture.SampleLevel(color_sampler, here, 0.0).xy * params.strength;
    float speed = length(motion * size);
    if (speed < params.slowest)
    {
        return float4(color, 1.0);
    }
    // A cut or a jump moves everything far, and a few samples over the whole picture are ghosts.
    if (speed > params.fastest)
    {
        motion *= params.fastest / speed;
        speed = params.fastest;
    }

    float own_distance = distance_at(here, size);
    int count = int(clamp(speed, 2.0, params.samples));
    float3 sum = color;
    float weights = 1.0;
    for (int index = 0; index < count; ++index)
    {
        float2 place = here + motion * (float(index) / float(count - 1) - 0.5);
        float difference = abs(distance_at(place, size) - own_distance);
        float weight = 1.0 / (1.0 + difference * params.depth_softness);
        sum += color_texture.SampleLevel(color_sampler, place, 0.0).rgb * weight;
        weights += weight;
    }
    return float4(sum / weights, 1.0);
}
