// Distances from the camera instead of depths, so the steps after this one read them plainly.
#include "depth_of_field.hlsl"
#include "view_distance.hlsl"

[[vk::binding(0, 3)]]
[Depth] DepthTexture2D depth_texture;

[shader("fragment")]
float4 fs_main(float4 sv_position : SV_Position) : SV_TARGET0
{
    float depth = depth_texture.Load(int3(int2(sv_position.xy), 0));
    return float4(view_distance(params.distance_unpack, depth), 0.0, 0.0, 1.0);
}
