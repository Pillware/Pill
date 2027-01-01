// One texel per group of threads, which split its samples and add them up: for the diffuse
// light and the specular levels too small to fill the GPU with one thread per texel.
#include "environment_common.hlsl"

static const uint THREADS = 64u;

groupshared float4 sums[THREADS];

[numthreads(THREADS, 1, 1)]
void cs_main(uint3 group : SV_GroupID, uint thread : SV_GroupIndex)
{
    float3 normal = direction_at(place_of(group.xy, target_size()));
    if (lobe.roughness < 0.0)
    {
        sums[thread] = diffuse_sum(normal, thread, THREADS);
    }
    else
    {
        sums[thread] = specular_sum(normal, thread, THREADS);
    }
    GroupMemoryBarrierWithGroupSync();
    for (uint half = THREADS / 2u; half > 0u; half >>= 1u)
    {
        if (thread < half)
        {
            sums[thread] += sums[thread + half];
        }
        GroupMemoryBarrierWithGroupSync();
    }
    if (thread == 0u)
    {
        target.Store(group.xy, float4(sums[0].rgb / sums[0].a, 1.0));
    }
}
