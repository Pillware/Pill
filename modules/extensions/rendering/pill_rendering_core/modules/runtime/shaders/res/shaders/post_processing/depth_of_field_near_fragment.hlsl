// What is nearer than the focus, at an eighth of the picture's size. Colours are multiplied by how
// much of the pixel is near, which is in alpha, so the blur after this spreads near things only.
#include "depth_of_field.hlsl"

[[vk::binding(0, 3)]]
Texture2D<float4> color_texture;

[[vk::binding(1, 3)]]
Texture2D<float4> distance_texture;

static const float CUT_WIDTH = 0.1;

// More than 8, because an eighth of an odd size is rounded down and would skip some pixels.
static const int BLOCK = 10;

[shader("fragment")]
float4 fs_main(PixelInput input) : SV_TARGET0
{
    uint width, height;
    color_texture.GetDimensions(width, height);
    int2 first = int2(input.texture_coords * float2(width, height)) - BLOCK / 2;
    int2 last_texel = int2(width, height) - 1;
    float4 sum = float4(0.0, 0.0, 0.0, 0.0);
    for (int index = 0; index < BLOCK * BLOCK; ++index)
    {
        int2 texel = clamp(first + int2(index % BLOCK, index / BLOCK), int2(0, 0), last_texel);
        float near = -blur_at(distance_texture.Load(int3(texel, 0)).r);
        float part = smoothstep(params.near_cut - CUT_WIDTH, params.near_cut, near);
        if (part > 0.0)
        {
            sum += float4(color_texture.Load(int3(texel, 0)).rgb * part, part);
        }
    }
    return sum / float(BLOCK * BLOCK);
}
