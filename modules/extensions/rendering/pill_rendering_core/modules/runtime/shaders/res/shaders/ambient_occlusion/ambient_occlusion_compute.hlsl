// Ambient occlusion at half the surface's size. Each entry point is one step, in the order they
// run: distances, the open share of the sky above each pixel, a blur, and back to full size.
#include "view_distance.hlsl"

// `view_plane` turns a place on the surface into what the camera sees there at distance 1: a scale
// and an offset. Without perspective (0 instead of 1) it is the same at every distance.
struct AmbientOcclusionParams
{
    float4 distance_unpack;
    float4 view_plane;
    float  perspective;
    float  radius;
    float  intensity;
    float  power;
};

// Beside each binding are the entry points that read it, and each of them gets only its own.
[[vk::binding(0, 0)]] ConstantBuffer<AmbientOcclusionParams> params; // cs_distance, cs_occlusion, cs_upsample

[[vk::binding(1, 0)]] DepthTexture2D         depth_texture;     // cs_distance, cs_upsample
[[vk::binding(2, 0)]] Texture2D<float>       larger_distances;  // cs_smaller_distance
[[vk::binding(3, 0)]] Texture2D<float>       distances_0;       // cs_occlusion, cs_blur_*, cs_upsample
[[vk::binding(4, 0)]] Texture2D<float>       distances_1;       // cs_occlusion
[[vk::binding(5, 0)]] Texture2D<float>       distances_2;       // cs_occlusion
[[vk::binding(6, 0)]] Texture2D<float>       distances_3;       // cs_occlusion
[[vk::binding(7, 0)]] Texture2D<float>       openness_texture;  // cs_blur_*, cs_upsample

[[vk::binding(8, 0)]] [[vk::image_format("r32f")]] WTexture2D<float> output_texture; // all but cs_upsample
[[vk::binding(9, 0)]] RWStructuredBuffer<uint2> pixel_light;    // cs_upsample

int2 size_of(Texture2D<float> texture)
{
    uint width, height;
    texture.GetDimensions(width, height);
    return int2(width, height);
}

int2 inside(int2 texel, int2 size)
{
    return clamp(texel, int2(0, 0), size - 1);
}

// The mean of the middle two, or the nearer one when an edge runs between them: the mean would be
// a surface that is nowhere.
float median(float4 values)
{
    float first = max(min(values.x, values.y), min(values.z, values.w));
    float second = min(max(values.x, values.y), max(values.z, values.w));
    float nearer = min(first, second);
    return abs(first - second) < 0.1 * nearer ? 0.5 * (first + second) : nearer;
}

float surface_distance(int2 pixel, int2 size)
{
    return view_distance(params.distance_unpack, depth_texture.Load(int3(inside(pixel, size), 0)));
}

[shader("compute")]
[numthreads(8, 8, 1)]
void cs_distance(uint3 id : SV_DispatchThreadID)
{
    uint width, height;
    depth_texture.GetDimensions(width, height);
    int2 size = int2(width, height);
    int2 first = int2(id.xy) * 2;
    output_texture.Store(id.xy, median(float4(
        surface_distance(first, size),
        surface_distance(first + int2(1, 0), size),
        surface_distance(first + int2(0, 1), size),
        surface_distance(first + int2(1, 1), size)
    )));
}

[shader("compute")]
[numthreads(8, 8, 1)]
void cs_smaller_distance(uint3 id : SV_DispatchThreadID)
{
    int2 size = size_of(larger_distances);
    int2 first = int2(id.xy) * 2;
    output_texture.Store(id.xy, median(float4(
        larger_distances.Load(int3(inside(first, size), 0)),
        larger_distances.Load(int3(inside(first + int2(1, 0), size), 0)),
        larger_distances.Load(int3(inside(first + int2(0, 1), size), 0)),
        larger_distances.Load(int3(inside(first + int2(1, 1), size), 0))
    )));
}

static const float PI = 3.14159265;
static const float HALF_PI = 1.57079633;

// Samples on each side of a pixel.
static const int STEPS = 4;
static const float LAST_LEVEL = 3.0;

// Intel's XeGTAO fitted these against ray traced pictures. A larger power gives small gaps more
// weight, and the offset picks how soon a sample reads smaller distances.
static const float RADIUS_SCALE = 1.457;
static const float SAMPLE_POWER = 2.0;
static const float LEVEL_OFFSET = 3.3;

// The share of the radius over which samples fade out, wider than XeGTAO's against flicker far
// away (Aaltonen).
static const float FALLOFF_RANGE = 0.615 * 1.5;

// A sample nearer than this many pixels sees only its own pixel.
static const float NEAREST_SAMPLE = 1.3;

float distance_in(Texture2D<float> distances, float2 place)
{
    int2 size = size_of(distances);
    return distances.Load(int3(inside(int2(place * float2(size)), size), 0));
}

float distance_in_level(int level, float2 place)
{
    if (level == 0) { return distance_in(distances_0, place); }
    if (level == 1) { return distance_in(distances_1, place); }
    if (level == 2) { return distance_in(distances_2, place); }
    return distance_in(distances_3, place);
}

// Blended between two levels, so the step from one to the next leaves no line.
float distance_at(float2 place, float level)
{
    int low = int(level);
    float larger = distance_in_level(low, place);
    float smaller = distance_in_level(min(low + 1, int(LAST_LEVEL)), place);
    return lerp(larger, smaller, level - float(low));
}

// What the camera sees at a place, with z ahead of it.
float3 seen_point(float2 place, float distance)
{
    float2 at = place * params.view_plane.xy + params.view_plane.zw;
    return float3(at * (params.perspective != 0.0 ? distance : 1.0), distance);
}

// Lagarde's approximation.
float fast_acos(float cosine)
{
    float size = abs(cosine);
    float angle = (-0.156583 * size + HALF_PI) * sqrt(1.0 - size);
    return cosine >= 0.0 ? angle : PI - angle;
}

// The pixel's number in its 4 by 4 cell, so that every 2 by 2 and 4 by 4 pixels hold an even mix.
float number_in_cell(int2 pixel)
{
    int2 low = pixel & 1;
    int2 high = pixel & 2;
    return float(low.x | (low.y << 1) | (high.x << 1) | (high.y << 2));
}

// The open part of one slice between a direction and its horizon, weighted by the cosine.
float open_arc(float horizon, float normal_angle, float normal_cosine)
{
    return (normal_cosine + 2.0 * horizon * sin(normal_angle)
        - cos(2.0 * horizon - normal_angle)) / 4.0;
}

// Horizon based occlusion (Jimenez et al., "Practical Realtime Strategies for Accurate Indirect
// Occlusion", 2016) with one slice per pixel, turned by the pixel's number in its cell.
float openness_at(int2 texel, int2 size)
{
    float2 step_size = 1.0 / float2(size);
    float2 place = (float2(texel) + 0.5) * step_size;
    float distance = distances_0.Load(int3(texel, 0));

    // The nearer neighbour on each axis: across an edge the other one tilts the normal. A pixel
    // on the surface's border has one neighbour.
    float3 here = seen_point(place, distance);
    float2 across = float2(step_size.x, 0.0);
    float2 down = float2(0.0, step_size.y);
    float3 left = seen_point(place - across, distance_in(distances_0, place - across));
    float3 right = seen_point(place + across, distance_in(distances_0, place + across));
    float3 above = seen_point(place - down, distance_in(distances_0, place - down));
    float3 below = seen_point(place + down, distance_in(distances_0, place + down));
    bool right_is_nearer = texel.x == 0
        || (texel.x + 1 < size.x && abs(right.z - distance) < abs(left.z - distance));
    bool below_is_nearer = texel.y == 0
        || (texel.y + 1 < size.y && abs(below.z - distance) < abs(above.z - distance));
    float3 along_x = right_is_nearer ? right - here : here - left;
    float3 along_y = below_is_nearer ? below - here : here - above;

    float3 view = params.perspective != 0.0 ? normalize(-here) : float3(0.0, 0.0, -1.0);
    float3 normal = normalize(cross(along_x, along_y));
    normal = dot(normal, view) < 0.0 ? -normal : normal;
    // Nearer by a little, so the digits a distance lacks hide nothing.
    here *= 0.99999;

    float radius = params.radius * RADIUS_SCALE;
    float pixel_width = params.view_plane.x * step_size.x
        * (params.perspective != 0.0 ? distance : 1.0);
    float radius_in_pixels = radius / pixel_width;
    if (radius_in_pixels < NEAREST_SAMPLE)
    {
        return 1.0;
    }
    // Where the radius covers few pixels the samples say little.
    float open = saturate((10.0 - radius_in_pixels) / 100.0) * 0.5;

    float number = number_in_cell(texel);
    float angle = (number + 0.5) / 16.0 * PI;
    float sample_shift = frac(0.5 + number * 0.6180339887);
    float3 direction = float3(cos(angle), sin(angle), 0.0);
    float2 slice = float2(direction.x, -direction.y) * radius_in_pixels;
    float3 in_slice = direction - dot(direction, view) * view;
    float3 axis = normalize(cross(in_slice, view));
    float3 projected = normal - axis * dot(normal, axis);
    float projected_length = max(length(projected), 1e-4);
    float normal_cosine = saturate(dot(projected, view) / projected_length);
    float turn = dot(in_slice, projected) >= 0.0 ? 1.0 : -1.0;
    float normal_angle = turn * fast_acos(normal_cosine);

    float2 lowest = float2(cos(normal_angle + HALF_PI), cos(normal_angle - HALF_PI));
    float2 horizon = lowest;
    float fade_range = FALLOFF_RANGE * radius;
    for (int index = 0; index < STEPS; ++index)
    {
        float shift = frac(sample_shift + float(index * STEPS) * 0.6180339887);
        float along = pow((float(index) + shift) / float(STEPS), SAMPLE_POWER)
            + NEAREST_SAMPLE / radius_in_pixels;
        float2 offset = along * slice;
        float level = 0.5 * log2(max(dot(offset, offset), 1e-6)) - LEVEL_OFFSET;
        level = clamp(level, 0.0, LAST_LEVEL);
        float2 step_place = round(offset) * step_size;

        float2 ahead = clamp(place + step_place, 0.5 * step_size, 1.0 - 0.5 * step_size);
        float2 behind = clamp(place - step_place, 0.5 * step_size, 1.0 - 0.5 * step_size);
        float3 to_ahead = seen_point(ahead, distance_at(ahead, level)) - here;
        float3 to_behind = seen_point(behind, distance_at(behind, level)) - here;
        float2 lengths = float2(length(to_ahead), length(to_behind));
        float2 cosines = float2(dot(to_ahead, view), dot(to_behind, view)) / max(lengths, 1e-6);
        float2 weights = saturate((radius - lengths) / fade_range);
        horizon = max(horizon, lerp(lowest, cosines, weights));
    }

    float arcs = open_arc(fast_acos(horizon.x), normal_angle, normal_cosine)
        + open_arc(-fast_acos(horizon.y), normal_angle, normal_cosine);
    // Single slices of an open floor lie above and below 1. Only their mean is 1.
    return open + lerp(projected_length, 1.0, 0.05) * arcs;
}

[shader("compute")]
[numthreads(8, 8, 1)]
void cs_occlusion(uint3 id : SV_DispatchThreadID)
{
    int2 size = size_of(distances_0);
    if (any(int2(id.xy) >= size))
    {
        return;
    }
    output_texture.Store(id.xy, openness_at(int2(id.xy), size));
}

// Two pixels of spread take in the whole 4 by 4 cell.
static const int BLUR_REACH = 4;
static const float BLUR_SPREAD = 2.0;

// How far apart two distances may lie and still count as one surface, as a share of the distance.
static const float BLUR_TOLERANCE = 0.02;
static const float UPSAMPLE_TOLERANCE = 0.01;

// Weighs each sample by how near it lies to the slope through this pixel and its neighbours, so a
// steep floor is smoothed and an edge is not.
void blur(int2 texel, int2 direction)
{
    int2 size = size_of(distances_0);
    if (any(texel >= size))
    {
        return;
    }
    float distance = distances_0.Load(int3(texel, 0));
    float slope = 0.5 * (distances_0.Load(int3(inside(texel + direction, size), 0))
        - distances_0.Load(int3(inside(texel - direction, size), 0)));
    float tolerance = max(BLUR_TOLERANCE * distance, 1e-3);

    float sum = 0.0;
    float weights = 0.0;
    for (int offset = -BLUR_REACH; offset <= BLUR_REACH; ++offset)
    {
        // Past the border the same cell continues on the other side of the pixel.
        int2 sample_texel = texel + direction * offset;
        sample_texel = any(sample_texel < 0) || any(sample_texel >= size)
            ? texel - direction * (4 - abs(offset) % 4) * sign(offset)
            : sample_texel;
        float away = float(offset) / BLUR_SPREAD;
        float off_slope = (distances_0.Load(int3(sample_texel, 0))
            - distance - slope * float(offset)) / tolerance;
        float weight = exp(-0.5 * (away * away + off_slope * off_slope));
        sum += openness_texture.Load(int3(sample_texel, 0)) * weight;
        weights += weight;
    }
    output_texture.Store(texel, sum / weights);
}

[shader("compute")]
[numthreads(8, 8, 1)]
void cs_blur_across(uint3 id : SV_DispatchThreadID)
{
    blur(int2(id.xy), int2(1, 0));
}

[shader("compute")]
[numthreads(8, 8, 1)]
void cs_blur_down(uint3 id : SV_DispatchThreadID)
{
    blur(int2(id.xy), int2(0, 1));
}

// Blends the four half-size pixels around each full one, those on the same surface alone. Where
// there are none the pixel counts as open, since the other answer is a dark rim.
[shader("compute")]
[numthreads(8, 8, 1)]
void cs_upsample(uint3 id : SV_DispatchThreadID)
{
    uint width, height;
    depth_texture.GetDimensions(width, height);
    if (id.x >= width || id.y >= height)
    {
        return;
    }
    int2 size = size_of(openness_texture);
    float distance = surface_distance(int2(id.xy), int2(width, height));
    float tolerance = max(UPSAMPLE_TOLERANCE * distance, 1e-3);
    float2 place = (float2(id.xy) + 0.5) / float2(width, height) * float2(size) - 0.5;
    int2 first = int2(floor(place));
    float2 share = place - floor(place);

    float sum = 0.0;
    float weights = 0.0;
    for (int index = 0; index < 4; ++index)
    {
        int2 corner = int2(index & 1, index >> 1);
        int2 texel = inside(first + corner, size);
        float2 near = lerp(1.0 - share, share, float2(corner));
        float apart = (distances_0.Load(int3(texel, 0)) - distance) / tolerance;
        float weight = near.x * near.y * exp(-0.5 * apart * apart);
        sum += openness_texture.Load(int3(texel, 0)) * weight;
        weights += weight;
    }
    float open = weights > 1e-5 ? saturate(sum / weights) : 1.0;
    open = max(0.03, pow(open, max(params.power, 1e-4)));
    open = saturate(1.0 - (1.0 - open) * params.intensity);
    // Four half floats, of which the last is how open the pixel is.
    pixel_light[id.y * width + id.x] = uint2(0u, f32tof16(open) << 16u);
}
