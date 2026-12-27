// Depth of field. Each entry point is one step, in the order they run, and the last one writes the
// picture.
#include "view_distance.hlsl"

// `squeeze` is the width of a far highlight next to its height, `near_cut` how blurred (0 to 1) a
// surface has to be to count as near, and `near_spread` is in pixels of the near layer.
struct DepthOfFieldParams
{
    float4 distance_unpack;
    float  focus_distance;
    float  focus_scale;
    float  squeeze;
    float  near_cut;
    float  near_spread;
};

// Beside each binding are the entry points that read it, and each of them gets only its own.
[[vk::binding(0, 2)]] ConstantBuffer<DepthOfFieldParams> params; // all but fs_quarter, fs_focused

[[vk::binding(0, 3)]] Texture2D<float4>      color_texture;    // fs_quarter, fs_near, fs_focused
[[vk::binding(1, 3)]] SamplerState           smooth_sampler;   // fs_far, fs_near_blur, fs_layers, fs_focused
[[vk::binding(2, 3)]] [Depth] DepthTexture2D depth_texture;    // fs_distance
[[vk::binding(3, 3)]] Texture2D<float4>      distance_texture; // fs_far, fs_near
[[vk::binding(4, 3)]] Texture2D<float4>      quarter_texture;  // fs_far
[[vk::binding(5, 3)]] Texture2D<float4>      far_texture;      // fs_layers
[[vk::binding(6, 3)]] Texture2D<float4>      near_texture;     // fs_near_blur, fs_layers
[[vk::binding(7, 3)]] Texture2D<float4>      layers_texture;   // fs_focused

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

// Distances from the camera instead of depths, so the steps after this one read them plainly.
[shader("fragment")]
float4 fs_distance(float4 sv_position : SV_Position) : SV_TARGET0
{
    float depth = depth_texture.Load(int3(int2(sv_position.xy), 0));
    return float4(view_distance(params.distance_unpack, depth), 0.0, 0.0, 1.0);
}

// The picture at a quarter of its size. Bright pixels weigh less, so a single hot one does not
// flicker as a whole disc (Karis, "Real Shading in Unreal Engine 4", 2013).
[shader("fragment")]
float4 fs_quarter(PixelInput input) : SV_TARGET0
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

// The far blur: each pixel gathers from a disc as large as its own blur, along a spiral. How much
// of it the picture takes is in alpha (Sousa, "Graphics Gems from CryENGINE 3", SIGGRAPH 2013).
[shader("fragment")]
float4 fs_far(PixelInput input) : SV_TARGET0
{
    uint width, height;
    distance_texture.GetDimensions(width, height);
    float2 size = float2(width, height);
    quarter_texture.GetDimensions(width, height);
    float2 pixel = 1.0 / float2(width, height);

    float2 here = input.texture_coords;
    float3 color = quarter_texture.SampleLevel(smooth_sampler, here, 0.0).rgb;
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
        float3 sample_color = quarter_texture.SampleLevel(smooth_sampler, place, 0.0).rgb;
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

static const float CUT_WIDTH = 0.1;

// More than 8, because an eighth of an odd size is rounded down and would skip some pixels.
static const int BLOCK = 10;

// What is nearer than the focus, at an eighth of the picture's size. Colours are multiplied by how
// much of the pixel is near, which is in alpha, so the blur after this spreads near things only.
[shader("fragment")]
float4 fs_near(PixelInput input) : SV_TARGET0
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

static const int BLUR_SIDE = 12;

// One direction of a Gaussian blur of the near layer, over three times its spread.
float4 blur_near(float2 place, float2 along)
{
    uint width, height;
    near_texture.GetDimensions(width, height);
    float2 pixel = along / float2(width, height);
    float4 sum = float4(0.0, 0.0, 0.0, 0.0);
    float weights = 0.0;
    for (int index = -BLUR_SIDE; index <= BLUR_SIDE; ++index)
    {
        float spreads = 3.0 * float(index) / float(BLUR_SIDE);
        float weight = exp(-0.5 * spreads * spreads);
        float2 sample_place = place + pixel * (spreads * params.near_spread);
        sum += near_texture.SampleLevel(smooth_sampler, sample_place, 0.0) * weight;
        weights += weight;
    }
    return sum / weights;
}

// The near layer, blurred sideways.
[shader("fragment")]
float4 fs_near_blur(PixelInput input) : SV_TARGET0
{
    return blur_near(input.texture_coords, float2(1.0, 0.0));
}

// The near layer, blurred up and down too, over the far one. How much of the picture both
// replace is in alpha.
[shader("fragment")]
float4 fs_layers(float4 sv_position : SV_Position, PixelInput input) : SV_TARGET0
{
    float4 far = far_texture.Load(int3(int2(sv_position.xy), 0));
    float4 near = blur_near(input.texture_coords, float2(0.0, 1.0));
    float near_part = saturate(near.a);
    float part = near_part + far.a * (1.0 - near_part);
    float3 near_color = near.rgb / max(near.a, 1e-5);
    return float4(lerp(far.rgb, near_color, near_part / max(part, 1e-5)), part);
}

// The picture with its blurred layers over it.
[shader("fragment")]
float4 fs_focused(PixelInput input) : SV_TARGET0
{
    float3 color = color_texture.SampleLevel(smooth_sampler, input.texture_coords, 0.0).rgb;
    float4 layers = layers_texture.SampleLevel(smooth_sampler, input.texture_coords, 0.0);
    return float4(lerp(color, layers.rgb, layers.a), 1.0);
}
