// What the steps of the depth of field share.
struct DepthOfFieldParams
{
    float4 distance_unpack;
    float  focus_distance;
    float  focus_scale;
    // The width of a far highlight next to its height.
    float  squeeze;
    // How blurred a near surface has to be to count as near at all, from 0 to 1.
    float  near_cut;
    // The spread of the near blur, in pixels of its texture.
    float  near_spread;
};

[[vk::binding(0, 2)]]
ConstantBuffer<DepthOfFieldParams> params;

struct PixelInput
{
    [[vk::location(0)]] float2 texture_coords : TEXCOORD0;
};

// How blurred a distance is, as a share of the largest blur: 0 in focus, below 0 in front of it.
float blur_at(float distance)
{
    float blur = (1.0 / params.focus_distance - 1.0 / max(distance, 1e-4)) * params.focus_scale;
    return clamp(blur, -1.0, 1.0);
}

int2 texel_at(float2 place, float2 size)
{
    return int2(clamp(place * size, float2(0.0, 0.0), size - 1.0));
}

static const int BLUR_SIDE = 12;

// One direction of a Gaussian blur over three times its spread, for the near layer.
float4 blur_near(Texture2D<float4> layer, SamplerState layer_sampler, float2 place, float2 along)
{
    uint width, height;
    layer.GetDimensions(width, height);
    float2 pixel = along / float2(width, height);
    float4 sum = float4(0.0, 0.0, 0.0, 0.0);
    float weights = 0.0;
    for (int index = -BLUR_SIDE; index <= BLUR_SIDE; ++index)
    {
        float spreads = 3.0 * float(index) / float(BLUR_SIDE);
        float weight = exp(-0.5 * spreads * spreads);
        float2 sample_place = place + pixel * (spreads * params.near_spread);
        sum += layer.SampleLevel(layer_sampler, sample_place, 0.0) * weight;
        weights += weight;
    }
    return sum / weights;
}
