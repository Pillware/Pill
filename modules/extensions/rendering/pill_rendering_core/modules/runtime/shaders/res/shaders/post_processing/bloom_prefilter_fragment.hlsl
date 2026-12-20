// The bloom's chain of ever smaller pictures. Each one is the one before at half its size, and on
// the way back up each gets the smaller ones mixed in. `fs_main` starts the chain.

struct MaterialParams
{
    // x = the brightness a pixel has to exceed before it blooms.
    float4 threshold;
    // x = how softly the bloom ramps in above the threshold.
    float4 knee;
};

struct SmallerParams
{
    // x = the share of the result that the smaller pictures are.
    float4 share;
};

[[vk::binding(0, 2)]] ConstantBuffer<MaterialParams> material; // fs_main
[[vk::binding(0, 2)]] ConstantBuffer<SmallerParams> smaller;   // fs_up

[[vk::binding(0, 3)]] Texture2D<float4> hdr_texture; // all
[[vk::binding(1, 3)]] SamplerState hdr_sampler;      // all

struct PixelInput
{
    [[vk::location(0)]] float2 texture_coords : TEXCOORD0;
};

struct PixelOutput
{
    [[vk::location(0)]] float4 output : SV_TARGET0;
};

// No single light may decide the whole bloom.
static const float BRIGHTEST = 100.0;

float2 texel_size()
{
    uint width;
    uint height;
    hdr_texture.GetDimensions(width, height);
    return 1.0 / float2(width, height);
}

float3 light_at(float2 place)
{
    float3 light = hdr_texture.SampleLevel(hdr_sampler, place, 0.0).rgb;
    float brightest = max(light.r, max(light.g, light.b));
    return brightest > BRIGHTEST ? light * (BRIGHTEST / brightest) : light;
}

// Four texels as one. With `is_first` bright ones count less (Karis' average), so one that comes
// and goes does not make the bloom flicker.
float3 box(float3 a, float3 b, float3 c, float3 d, bool is_first)
{
    float4 weights = 0.25;
    if (is_first)
    {
        static const float3 LUMINANCE = float3(0.2126, 0.7152, 0.0722);
        float4 brightness = float4(
            dot(a, LUMINANCE), dot(b, LUMINANCE), dot(c, LUMINANCE), dot(d, LUMINANCE)
        );
        weights = 1.0 / (1.0 + 0.25 * brightness);
        weights /= dot(weights, 1.0);
    }
    return a * weights.x + b * weights.y + c * weights.z + d * weights.w;
}

// The picture at half its size: 13 samples as five boxes that overlap (Jimenez, "Next Generation
// Post Processing in Call of Duty: Advanced Warfare", 2014).
float3 half_size(float2 middle, bool is_first)
{
    float2 texel = texel_size();
    float3 far[9];
    [unroll] for (uint place = 0u; place < 9u; ++place)
    {
        float2 offset = float2(place % 3u, place / 3u) - 1.0;
        far[place] = light_at(middle + 2.0 * offset * texel);
    }
    float3 near = box(
        light_at(middle + float2(-1.0, -1.0) * texel),
        light_at(middle + float2(1.0, -1.0) * texel),
        light_at(middle + float2(-1.0, 1.0) * texel),
        light_at(middle + float2(1.0, 1.0) * texel),
        is_first
    );
    return 0.5 * near
        + 0.125 * box(far[0], far[1], far[3], far[4], is_first)
        + 0.125 * box(far[1], far[2], far[4], far[5], is_first)
        + 0.125 * box(far[3], far[4], far[6], far[7], is_first)
        + 0.125 * box(far[4], far[5], far[7], far[8], is_first);
}

[shader("fragment")]
PixelOutput fs_main(PixelInput input)
{
    float3 colour = half_size(input.texture_coords, true);

    // What is over the threshold keeps a fraction of how far over it is, so
    // a bright surface fades into the bloom instead of switching it on.
    float brightness = max(max(colour.r, colour.g), colour.b);
    float contribution = max(brightness - material.threshold.x, 0.0);
    contribution /= max(contribution + material.knee.x, 1e-5);

    PixelOutput result;
    result.output = float4(colour * contribution, 1.0);
    return result;
}

[shader("fragment")]
float4 fs_down(PixelInput input) : SV_TARGET0
{
    return float4(half_size(input.texture_coords, false), 1.0);
}

[shader("fragment")]
float4 fs_up(PixelInput input) : SV_TARGET0
{
    // Nine samples, centre-heavy, so no texel of the smaller picture shows as a square.
    static const float WEIGHTS[3] = { 0.25, 0.5, 0.25 };
    float2 texel = texel_size();
    float3 light = 0.0;
    [unroll] for (uint place = 0u; place < 9u; ++place)
    {
        uint2 cell = uint2(place % 3u, place / 3u);
        float weight = WEIGHTS[cell.x] * WEIGHTS[cell.y];
        light += weight * light_at(input.texture_coords + (float2(cell) - 1.0) * texel);
    }
    return float4(light, smaller.share.x);
}
