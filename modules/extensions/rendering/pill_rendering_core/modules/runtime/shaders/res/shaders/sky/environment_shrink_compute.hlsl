// A copy of the panorama at most half as large each way, each texel the average of its block.
// Runs from the panorama down to the copies and then once for each copy's level.
#include "environment_common.hlsl"

[numthreads(8, 8, 1)]
void cs_main(uint3 thread : SV_DispatchThreadID)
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
