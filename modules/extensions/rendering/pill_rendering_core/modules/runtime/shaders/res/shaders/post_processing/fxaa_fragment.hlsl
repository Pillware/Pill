// Smooths the stairs along edges: FXAA 3.11 by Timothy Lottes (NVIDIA, 2011), the PC quality path
// with preset 39, from https://gist.github.com/kosua20/0c506b81b3812ac900048059d2383126.
//
// It expects a picture encoded for the display. This one still holds linear light, so brightness
// is the square root of its luminance, which is close to what the eye sees, and colours are
// blended as light.

// One `float4` per slot, the engine's packing: a scalar lives at `.x`.
struct FxaaParams
{
    // One pixel in texture coordinates.
    float4 pixel;
    float4 subpixel;
    float4 edge_threshold;
    float4 dark_threshold;
};

[[vk::binding(0, 2)]]
ConstantBuffer<FxaaParams> params;

[[vk::binding(0, 3)]]
Texture2D<float4> picture;

[[vk::binding(1, 3)]]
SamplerState picture_sampler;

// How far each step of the search along an edge goes, in pixels.
static const int STEP_COUNT = 12;
static const float STEPS[STEP_COUNT] = {
    1.0, 1.0, 1.0, 1.0, 1.0, 1.5, 2.0, 2.0, 2.0, 2.0, 4.0, 8.0
};

struct PixelInput
{
    [[vk::location(0)]] float2 texture_coords : TEXCOORD0;
};

float3 color_at(float2 place)
{
    return picture.SampleLevel(picture_sampler, place, 0.0).rgb;
}

float brightness(float3 color)
{
    return sqrt(saturate(dot(color, float3(0.299, 0.587, 0.114))));
}

float brightness_at(float2 place)
{
    return brightness(color_at(place));
}

float brightness_near(float2 place, float x, float y)
{
    return brightness_at(place + float2(x, y) * params.pixel.xy);
}

[shader("fragment")]
float4 fs_main(PixelInput input) : SV_TARGET0
{
    float2 here = input.texture_coords;
    float3 color = color_at(here);
    float middle = brightness(color);
    float south = brightness_near(here, 0.0, 1.0);
    float east = brightness_near(here, 1.0, 0.0);
    float north = brightness_near(here, 0.0, -1.0);
    float west = brightness_near(here, -1.0, 0.0);

    float brightest = max(max(max(north, west), max(east, south)), middle);
    float darkest = min(min(min(north, west), min(east, south)), middle);
    float range = brightest - darkest;
    if (range < max(params.dark_threshold.x, brightest * params.edge_threshold.x))
    {
        return float4(color, 1.0);
    }

    float north_west = brightness_near(here, -1.0, -1.0);
    float south_east = brightness_near(here, 1.0, 1.0);
    float north_east = brightness_near(here, 1.0, -1.0);
    float south_west = brightness_near(here, -1.0, 1.0);

    // The edge runs across the direction in which the brightness bends the most.
    float bend_down = abs(north_west + south_west - 2.0 * west)
        + abs(north + south - 2.0 * middle) * 2.0
        + abs(north_east + south_east - 2.0 * east);
    float bend_across = abs(north_west + north_east - 2.0 * north)
        + abs(west + east - 2.0 * middle) * 2.0
        + abs(south_west + south_east - 2.0 * south);
    bool is_horizontal = bend_down >= bend_across;

    // How much the pixel differs from all around it, for details smaller than a pixel.
    float around = (north + south + west + east) * 2.0
        + north_west + south_west + north_east + south_east;
    float alone = saturate(abs(around / 12.0 - middle) / range);
    float smooth_alone = (3.0 - 2.0 * alone) * alone * alone;
    float subpixel_shift = smooth_alone * smooth_alone * params.subpixel.x;

    // Step half a pixel to the side of the edge with the larger difference.
    float one_side = is_horizontal ? north : west;
    float other_side = is_horizontal ? south : east;
    bool is_one_side = abs(one_side - middle) >= abs(other_side - middle);
    float difference = max(abs(one_side - middle), abs(other_side - middle));
    float across = is_horizontal ? params.pixel.y : params.pixel.x;
    across = is_one_side ? -across : across;
    float edge = ((is_one_side ? one_side : other_side) + middle) * 0.5;

    float2 to_side = is_horizontal ? float2(0.0, across) : float2(across, 0.0);
    float2 along = is_horizontal ? float2(params.pixel.x, 0.0) : float2(0.0, params.pixel.y);
    float2 backward = here + to_side * 0.5 - along * STEPS[0];
    float2 forward = here + to_side * 0.5 + along * STEPS[0];
    float backward_change = 0.0;
    float forward_change = 0.0;
    bool backward_done = false;
    bool forward_done = false;

    // Walk both ways along the edge until it ends.
    for (int step = 1; step < STEP_COUNT; ++step)
    {
        if (!backward_done)
        {
            backward_change = brightness_at(backward) - edge;
            backward_done = abs(backward_change) >= difference * 0.25;
        }
        if (!forward_done)
        {
            forward_change = brightness_at(forward) - edge;
            forward_done = abs(forward_change) >= difference * 0.25;
        }
        if (backward_done && forward_done)
        {
            break;
        }
        backward -= backward_done ? float2(0.0, 0.0) : along * STEPS[step];
        forward += forward_done ? float2(0.0, 0.0) : along * STEPS[step];
    }

    float backward_length = is_horizontal ? here.x - backward.x : here.y - backward.y;
    float forward_length = is_horizontal ? forward.x - here.x : forward.y - here.y;
    bool ends_backward = backward_length < forward_length;
    float end_change = ends_backward ? backward_change : forward_change;
    float shortest = min(backward_length, forward_length);

    // The nearer the end of the edge, the more the other side covers the pixel.
    bool is_covered = (end_change < 0.0) != (middle < edge);
    float edge_shift = is_covered ? 0.5 - shortest / (backward_length + forward_length) : 0.0;
    return float4(color_at(here + to_side * max(edge_shift, subpixel_shift)), 1.0);
}
