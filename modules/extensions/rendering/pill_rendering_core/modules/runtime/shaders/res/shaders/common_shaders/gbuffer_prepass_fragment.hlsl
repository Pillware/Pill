// G-buffer prepass fragment stage. Writes the thin raster G-buffer channels:
// octahedral shading and geometric normals, a no-history motion marker and the
// instance id.
#include "lit_common.hlsl"

struct GBufferFragmentInput
{
    [[vk::location(0)]] float3 world_position : TEXCOORD0;
    [[vk::location(1)]] float3 world_normal   : TEXCOORD1;
    [[vk::location(2)]] float  instance_id    : TEXCOORD2;
};

struct GBufferOutput
{
    float4 normals  : SV_TARGET0;
    float2 motion   : SV_TARGET1;
    uint   instance : SV_TARGET2;
};

// Octahedral encoding maps a unit vector into two halves in [0, 1].
float2 oct_encode(float3 normal)
{
    float3 n = normal / max(abs(normal.x) + abs(normal.y) + abs(normal.z), 1e-5);
    float2 oct = n.xy * (n.z >= 0.0 ? 1.0 : -1.0);
    return oct * 0.5 + 0.5;
}

[shader("fragment")]
GBufferOutput fs_main(GBufferFragmentInput input)
{
    float3 geometric = normalize(cross(ddx(input.world_position), ddy(input.world_position)));
    if (dot(geometric, input.world_normal) < 0.0)
    {
        geometric = -geometric;
    }

    GBufferOutput output;
    output.normals = float4(
        oct_encode(normalize(input.world_normal)),
        oct_encode(geometric)
    );
    // No previous transform is available in this stage yet; the marker tells
    // temporal consumers the pixel has no history.
    output.motion = float2(65504.0, 0.0);
    output.instance = (uint)round(input.instance_id);
    return output;
}
