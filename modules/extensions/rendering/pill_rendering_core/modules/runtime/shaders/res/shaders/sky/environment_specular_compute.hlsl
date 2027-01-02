// A specular level with one thread per texel, for a level with enough texels to fill the GPU.
// A `roughness` of 0 mirrors, so that level is the copy as wide as it.
#include "environment_common.hlsl"

[numthreads(8, 8, 1)]
void cs_main(uint3 thread : SV_DispatchThreadID)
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
    float4 sum = specular_sum(direction_at(place), 0u, 1u);
    target.Store(thread.xy, float4(sum.rgb / sum.a, 1.0));
}
