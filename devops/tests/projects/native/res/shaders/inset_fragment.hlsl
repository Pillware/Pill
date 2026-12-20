// A picture with a frame around it.

struct InsetValues
{
    float4 frame_colour;
    // Width and height of the frame, as a share of the picture.
    float4 frame_size;
};

[[vk::binding(0, 2)]]
ConstantBuffer<InsetValues> values;

[[vk::binding(0, 3)]]
Texture2D<float4> picture;

[[vk::binding(1, 3)]]
SamplerState picture_sampler;

struct PixelInput
{
    [[vk::location(0)]] float2 texture_coords : TEXCOORD0;
};

struct PixelOutput
{
    [[vk::location(0)]] float4 output : SV_TARGET0;
};

[shader("fragment")]
PixelOutput fs_main(PixelInput input)
{
    float2 place = input.texture_coords;
    float2 to_edge = min(place, 1.0 - place);

    PixelOutput result;
    result.output = any(to_edge < values.frame_size.xy)
        ? values.frame_colour
        : picture.Sample(picture_sampler, place);
    return result;
}
