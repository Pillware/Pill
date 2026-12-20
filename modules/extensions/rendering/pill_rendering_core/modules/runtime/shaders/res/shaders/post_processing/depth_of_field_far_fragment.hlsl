// The far blur: each pixel gathers from a disc as large as its own blur, along a spiral. How much
// of it the picture takes is in alpha (Sousa, "Graphics Gems from CryENGINE 3", SIGGRAPH 2013).
#include "depth_of_field.hlsl"

[[vk::binding(0, 3)]]
Texture2D<float4> quarter_texture;

[[vk::binding(1, 3)]]
SamplerState quarter_sampler;

[[vk::binding(2, 3)]]
Texture2D<float4> distance_texture;

static const float GOLDEN_ANGLE = 2.39996323;

// In pixels of the quarter-size picture.
static const float LARGEST_RADIUS = 10.0;
static const float RADIUS_STEP = 0.5;

float radius_of(float blur)
{
    return sqrt(abs(blur)) * LARGEST_RADIUS;
}

float distance_at(float2 place, float2 size)
{
    return distance_texture.Load(int3(texel_at(place, size), 0)).r;
}

[shader("fragment")]
float4 fs_main(PixelInput input) : SV_TARGET0
{
    uint width, height;
    distance_texture.GetDimensions(width, height);
    float2 size = float2(width, height);
    quarter_texture.GetDimensions(width, height);
    float2 pixel = 1.0 / float2(width, height);

    float2 here = input.texture_coords;
    float3 color = quarter_texture.SampleLevel(quarter_sampler, here, 0.0).rgb;
    float own_distance = distance_at(here, size);
    float blur = blur_at(own_distance);
    float own_radius = radius_of(blur);
    if (own_radius < 0.5)
    {
        return float4(color, abs(blur));
    }

    float3 sum = color;
    float count = 1.0;
    float angle = 0.0;
    float reach = min(LARGEST_RADIUS, own_radius + 2.0);
    for (float radius = RADIUS_STEP; radius < reach; radius += RADIUS_STEP / radius)
    {
        float2 direction = float2(cos(angle) * params.squeeze, sin(angle));
        float2 place = here + direction * pixel * radius;
        float3 sample_color = quarter_texture.SampleLevel(quarter_sampler, place, 0.0).rgb;
        float sample_distance = distance_at(place, size);
        float sample_radius = radius_of(blur_at(sample_distance));
        // What is behind may not spread over this pixel more than twice as far as this pixel does.
        if (sample_distance > own_distance)
        {
            sample_radius = min(sample_radius, own_radius * 2.0);
        }
        float covers = smoothstep(radius - 0.5, radius + 0.5, sample_radius);
        sum += lerp(sum / count, sample_color, covers);
        count += 1.0;
        angle += GOLDEN_ANGLE;
    }
    return float4(sum / count, abs(blur));
}
