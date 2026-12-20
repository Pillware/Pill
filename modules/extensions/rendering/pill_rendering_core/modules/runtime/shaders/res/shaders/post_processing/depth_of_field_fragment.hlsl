// The picture with its blurred layers over it.
struct PixelInput
{
    [[vk::location(0)]] float2 texture_coords : TEXCOORD0;
};

[[vk::binding(0, 3)]]
Texture2D<float4> color_texture;

[[vk::binding(1, 3)]]
SamplerState color_sampler;

[[vk::binding(2, 3)]]
Texture2D<float4> layers_texture;

[shader("fragment")]
float4 fs_main(PixelInput input) : SV_TARGET0
{
    float3 color = color_texture.SampleLevel(color_sampler, input.texture_coords, 0.0).rgb;
    float4 layers = layers_texture.SampleLevel(color_sampler, input.texture_coords, 0.0);
    return float4(lerp(color, layers.rgb, layers.a), 1.0);
}
