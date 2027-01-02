// What the environment light's compute stages share: the copy they read, the level they write,
// and the light gathered around one direction from every `stride`th sample.
#include "common.hlsl"

// A `roughness` below 0 gathers the diffuse grid. The lobe of a rougher surface is read
// `sample_count` times.
struct LobeParams
{
    float roughness;
    uint  sample_count;
};

// What to read: the panorama or the copy before in the shrink, and in the others every copy.
[[vk::binding(0, 2)]] Texture2D<float4> source;
[[vk::binding(1, 2)]] [[vk::image_format("rgba16f")]] WTexture2D<float4> target;
[[vk::binding(2, 2)]] SamplerState source_sampler;
[[vk::binding(3, 2)]] ConstantBuffer<LobeParams> lobe;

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

// The diffuse grid's cells `first`, `first + stride`, …, where one straight ahead counts the most.
float4 diffuse_sum(float3 normal, uint first, uint stride)
{
    float level = level_of_width(DIFFUSE_GRID.x);
    float4 sum = float4(0.0, 0.0, 0.0, 0.0);
    for (uint cell = first; cell < DIFFUSE_GRID.x * DIFFUSE_GRID.y; cell += stride)
    {
        float2 place = place_of(uint2(cell % DIFFUSE_GRID.x, cell / DIFFUSE_GRID.x), DIFFUSE_GRID);
        float3 direction = direction_at(place);
        // A row's texels cover less of the sphere the nearer it is to a pole.
        float weight = max(dot(normal, direction), 0.0) * length(direction.xz);
        sum += float4(radiance_at(place, level), 1.0) * weight;
    }
    return sum;
}

// The lobe samples `first`, `first + stride`, … of the directions a GGX surface seen head on
// mirrors `normal` into.
float4 specular_sum(float3 normal, uint first, uint stride)
{
    float3 tangent = normalize(cross(float3(0.0, 1.0, 0.0), normal));
    float3 bitangent = cross(normal, tangent);
    float alpha = lobe.roughness * lobe.roughness;
    float less = alpha * alpha - 1.0;
    uint2 largest = source_size();
    float texel_angle = 2.0 * SKY_PI * SKY_PI / float(largest.x * largest.y);
    float4 sum = float4(0.0, 0.0, 0.0, 0.0);
    for (uint index = first; index < lobe.sample_count; index += stride)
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
    return sum;
}
