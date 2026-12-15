// Scene miss stage: the ray left the scene, so there is nothing to shade.
//
// The payload keeps its negative distance, which is how the ray generation stage
// tells a miss from a hit, and the colour of that pixel becomes the sky.

#define TRACE_PAYLOAD_ONLY 1
#include "traced_common.hlsl"

[shader("miss")]
void miss_main(inout HitPayload payload)
{
    payload.hit_distance = -1.0;
}
