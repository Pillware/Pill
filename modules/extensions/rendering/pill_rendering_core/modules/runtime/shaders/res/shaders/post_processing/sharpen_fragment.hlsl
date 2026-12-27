// Moves each pixel away from the average of its four neighbours, less where they come close to
// black or white (AMD's FidelityFX CAS, with five samples).

struct SharpenParams
{
    // x = from 0 to 1.
    float4 strength;
};

[[vk::binding(0, 2)]] ConstantBuffer<SharpenParams> params;
[[vk::binding(0, 3)]] Texture2D<float4> picture;

// The weight of each neighbour at full strength, where nothing is close to black or white.
static const float STRONGEST = -0.2;

[shader("fragment")]
float4 fs_main(float4 position : SV_Position) : SV_TARGET0
{
    uint width;
    uint height;
    picture.GetDimensions(width, height);
    int2 here = int2(position.xy);
    int2 last = int2(width, height) - 1;
    float3 middle = picture.Load(int3(here, 0)).rgb;
    float3 up = picture.Load(int3(here.x, max(here.y - 1, 0), 0)).rgb;
    float3 down = picture.Load(int3(here.x, min(here.y + 1, last.y), 0)).rgb;
    float3 left = picture.Load(int3(max(here.x - 1, 0), here.y, 0)).rgb;
    float3 right = picture.Load(int3(min(here.x + 1, last.x), here.y, 0)).rgb;

    float3 low = min(middle, min(min(up, down), min(left, right)));
    float3 high = max(middle, max(max(up, down), max(left, right)));
    float3 room = sqrt(saturate(min(low, 1.0 - high) / max(high, 1e-4)));
    float3 weight = room * STRONGEST * params.strength.x;
    float3 sharp = (middle + weight * (up + down + left + right)) / (1.0 + 4.0 * weight);
    return float4(saturate(sharp), 1.0);
}
