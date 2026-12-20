// A grey ball in the light that its probe gathers.
#include "common.hlsl"
#include "probe_view.hlsl"

[shader("fragment")]
float4 fs_main(ProbeViewVaryings input) : SV_TARGET0
{
    float square = dot(input.place, input.place);
    if (square > 1.0)
    {
        discard;
    }
    float3 light = input.light
        + input.to_right * input.place.x
        + input.to_top * input.place.y
        + input.to_camera * sqrt(1.0 - square);
    return float4(storable_light(0.5 * max(light, 0.0)), 1.0);
}
