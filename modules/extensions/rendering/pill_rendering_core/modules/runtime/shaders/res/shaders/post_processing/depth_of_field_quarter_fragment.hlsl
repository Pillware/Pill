// The picture at a quarter of its size. Bright pixels weigh less, so a single hot one does not
// flicker as a whole disc (Karis, "Real Shading in Unreal Engine 4", 2013).
struct PixelInput
{
    [[vk::location(0)]] float2 texture_coords : TEXCOORD0;
};

[[vk::binding(0, 3)]]
Texture2D<float4> color_texture;

[shader("fragment")]
float4 fs_main(PixelInput input) : SV_TARGET0
{
    uint width, height;
    color_texture.GetDimensions(width, height);
    int2 first = int2(input.texture_coords * float2(width, height)) - 2;
    int2 last_texel = int2(width, height) - 1;
    float3 sum = float3(0.0, 0.0, 0.0);
    float weights = 0.0;
    for (int index = 0; index < 16; ++index)
    {
        int2 texel = clamp(first + int2(index % 4, index / 4), int2(0, 0), last_texel);
        float3 color = color_texture.Load(int3(texel, 0)).rgb;
        float weight = 1.0 / (1.0 + dot(color, float3(0.2126, 0.7152, 0.0722)));
        sum += color * weight;
        weights += weight;
    }
    return float4(sum / weights, 1.0);
}
