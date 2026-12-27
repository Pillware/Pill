// The light a panorama gives the surfaces under it: averaged for matte ones, and blurred by
// roughness for glossy ones. `cs_shrink` runs first, once for each of the panorama's copies.
#include "common.hlsl"

// A `roughness` of 0 mirrors. The lobe of a rougher surface is read `sample_count` times.
struct LobeParams
{
    float roughness;
    uint  sample_count;
};

// What to read: the panorama or the copy before in `cs_shrink`, and in the others every copy.
[[vk::binding(0, 2)]] Texture2D<float4> source;                                  // all
[[vk::binding(1, 2)]] [[vk::image_format("rgba16f")]] WTexture2D<float4> target; // all
[[vk::binding(2, 2)]] SamplerState source_sampler;                               // cs_diffuse, cs_specular
[[vk::binding(3, 2)]] ConstantBuffer<LobeParams> lobe;                           // cs_specular

// The brightest a texel counts as. A sun is thousands of times brighter, and the scene's
// directional light already stands for it.
static const float MAX_RADIANCE = 100.0;

// The grid of directions each diffuse texel sums.
static const uint2 DIFFUSE_GRID = uint2(64u, 32u);

uint2 target_size()
{
    uint2 size;
    target.GetDimensions(size.x, size.y);
    return size;
}

uint2 source_size()
{
    uint2 size;
    source.GetDimensions(size.x, size.y);
    return size;
}

// Where the centre of a texel is, from 0 to 1.
float2 place_of(uint2 texel, uint2 size)
{
    return (float2(texel) + 0.5) / float2(size);
}

// The inverse of `equirect_uv`.
float3 direction_at(float2 place)
{
    float longitude = (place.x - 0.5) * 2.0 * SKY_PI;
    float latitude = (0.5 - place.y) * SKY_PI;
    return float3(
        cos(latitude) * sin(longitude), sin(latitude), -cos(latitude) * cos(longitude)
    );
}

// The panorama at a place, from the copy nearest to `level`.
float3 radiance_at(float2 place, float level)
{
    return source.SampleLevel(source_sampler, place, max(round(level), 0.0)).rgb;
}

// The level whose texels are as wide as those of a panorama of this width.
float level_of_width(uint width)
{
    return log2(float(source_size().x) / float(width));
}

[shader("compute")]
[numthreads(8, 8, 1)]
void cs_shrink(uint3 thread : SV_DispatchThreadID)
{
    uint2 size = target_size();
    if (any(thread.xy >= size))
    {
        return;
    }
    uint2 first = thread.xy * source_size() / size;
    uint2 end = (thread.xy + 1u) * source_size() / size;
    float3 sum = float3(0.0, 0.0, 0.0);
    for (uint row = first.y; row < end.y; ++row)
    {
        for (uint column = first.x; column < end.x; ++column)
        {
            sum += min(source.Load(int3(column, row, 0)).rgb, MAX_RADIANCE);
        }
    }
    uint2 block = end - first;
    target.Store(thread.xy, float4(sum / float(block.x * block.y), 1.0));
}

// The average around each direction, where one straight ahead counts the most.
[shader("compute")]
[numthreads(8, 8, 1)]
void cs_diffuse(uint3 thread : SV_DispatchThreadID)
{
    uint2 size = target_size();
    if (any(thread.xy >= size))
    {
        return;
    }
    float3 normal = direction_at(place_of(thread.xy, size));
    float level = level_of_width(DIFFUSE_GRID.x);
    float4 sum = float4(0.0, 0.0, 0.0, 0.0);
    for (uint row = 0u; row < DIFFUSE_GRID.y; ++row)
    {
        for (uint column = 0u; column < DIFFUSE_GRID.x; ++column)
        {
            float2 place = place_of(uint2(column, row), DIFFUSE_GRID);
            float3 direction = direction_at(place);
            // A row's texels cover less of the sphere the nearer it is to a pole.
            float weight = max(dot(normal, direction), 0.0) * length(direction.xz);
            sum += float4(radiance_at(place, level), 1.0) * weight;
        }
    }
    target.Store(thread.xy, float4(sum.rgb / sum.a, 1.0));
}

// The average over the directions a GGX surface seen head on mirrors each direction into.
[shader("compute")]
[numthreads(8, 8, 1)]
void cs_specular(uint3 thread : SV_DispatchThreadID)
{
    uint2 size = target_size();
    if (any(thread.xy >= size))
    {
        return;
    }
    float2 place = place_of(thread.xy, size);
    if (lobe.roughness == 0.0)
    {
        target.Store(thread.xy, float4(radiance_at(place, level_of_width(size.x)), 1.0));
        return;
    }
    float3 normal = direction_at(place);
    float3 tangent = normalize(cross(float3(0.0, 1.0, 0.0), normal));
    float3 bitangent = cross(normal, tangent);
    float alpha = lobe.roughness * lobe.roughness;
    float less = alpha * alpha - 1.0;
    uint2 largest = source_size();
    float texel_angle = 2.0 * SKY_PI * SKY_PI / float(largest.x * largest.y);
    float4 sum = float4(0.0, 0.0, 0.0, 0.0);
    for (uint index = 0u; index < lobe.sample_count; ++index)
    {
        // A half vector of the GGX distribution, on a Hammersley point.
        float azimuth = 2.0 * SKY_PI * float(index) / float(lobe.sample_count);
        float fraction = float(reversebits(index)) / 4294967296.0;
        float cosine_squared = (1.0 - fraction) / (1.0 + less * fraction);
        float cosine = sqrt(cosine_squared);
        float sine = sqrt(max(1.0 - cosine_squared, 0.0));
        // The viewer mirrored about it. Below the surface nothing is mirrored.
        float3 mirrored = 2.0 * cosine * float3(sine * cos(azimuth), sine * sin(azimuth), cosine);
        mirrored.z -= 1.0;
        if (mirrored.z <= 0.0)
        {
            continue;
        }
        // The share of the sphere the sample stands for decides which copy it reads.
        float spread = cosine_squared * less + 1.0;
        float probability = (less + 1.0) / (SKY_PI * spread * spread) / 4.0;
        float angle = 1.0 / (float(lobe.sample_count) * probability);
        float3 direction = tangent * mirrored.x + bitangent * mirrored.y + normal * mirrored.z;
        float level = 0.5 * log2(angle / texel_angle);
        sum += float4(radiance_at(equirect_uv(direction), level), 1.0) * mirrored.z;
    }
    target.Store(thread.xy, float4(sum.rgb / sum.a, 1.0));
}
