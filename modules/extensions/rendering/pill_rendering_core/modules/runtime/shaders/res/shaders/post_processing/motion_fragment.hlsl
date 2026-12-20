// How far each pixel moved because the camera did, from its depth.
#include "motion.hlsl"

[shader("fragment")]
float4 fs_main(float4 sv_position : SV_Position) : SV_TARGET0
{
    float depth = depth_texture.Load(int3(int2(sv_position.xy), 0));
    float2 clip = clip_position(sv_position);
    return motion_since(clip, mul(params.last_from_clip, float4(clip, depth, 1.0)));
}
