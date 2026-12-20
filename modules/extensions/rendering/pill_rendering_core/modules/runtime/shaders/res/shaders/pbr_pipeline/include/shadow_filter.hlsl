// A shadow map filtered over 3x3 texels with a tent, from four reads that each blend four texels
// (Castano, "Shadow Mapping Summary", 2013).
struct ShadowReads
{
    float2 first;
    float2 second;
    float2 first_weight;
    float2 second_weight;
};

// Where a map this many texels wide is read for the texture coordinate `uv`.
ShadowReads shadow_reads(float2 uv, float map_size)
{
    float2 texels = uv * map_size + 0.5;
    float2 corner = floor(texels) - 0.5;
    float2 part = frac(texels);
    ShadowReads reads;
    reads.first_weight = 3.0 - 2.0 * part;
    reads.second_weight = 1.0 + 2.0 * part;
    reads.first = (corner + (2.0 - part) / reads.first_weight - 1.0) / map_size;
    reads.second = (corner + part / reads.second_weight + 1.0) / map_size;
    return reads;
}

// How much of the light passes, 0 to 1.
float filtered_shadow(
    DepthTexture2D map,
    SamplerComparisonState map_sampler,
    ShadowReads reads,
    float depth
)
{
    float sum = reads.first_weight.x * reads.first_weight.y
        * map.SampleCmpLevelZero(map_sampler, reads.first, depth);
    sum += reads.second_weight.x * reads.first_weight.y
        * map.SampleCmpLevelZero(map_sampler, float2(reads.second.x, reads.first.y), depth);
    sum += reads.first_weight.x * reads.second_weight.y
        * map.SampleCmpLevelZero(map_sampler, float2(reads.first.x, reads.second.y), depth);
    sum += reads.second_weight.x * reads.second_weight.y
        * map.SampleCmpLevelZero(map_sampler, reads.second, depth);
    return sum / 16.0;
}

// The same for a map that is a tile of a larger one, `texels` wide. Reads none of those beside it.
float filtered_tile_shadow(
    DepthTexture2D map,
    SamplerComparisonState map_sampler,
    float2 place,
    float tile_share,
    float texels,
    float3 position
)
{
    ShadowReads reads = shadow_reads(position.xy, texels);
    float half_texel = 0.5 / texels;
    reads.first = place + max(reads.first, half_texel) * tile_share;
    reads.second = place + min(reads.second, 1.0 - half_texel) * tile_share;
    return filtered_shadow(map, map_sampler, reads, position.z);
}
