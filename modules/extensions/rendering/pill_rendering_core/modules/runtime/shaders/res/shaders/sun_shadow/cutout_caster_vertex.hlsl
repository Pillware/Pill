// `caster_vertex.hlsl` for a mesh with holes, which its fragment stage finds in a texture.
#include "common.hlsl"

struct VertexInput
{
    [[vk::location(0)]] float3 vertex_position       : POSITION;
    [[vk::location(1)]] float2 vertex_texture_coords : TEXCOORD0;
    [[vk::location(5)]] float4 model_row_0           : TEXCOORD1;
    [[vk::location(6)]] float4 model_row_1           : TEXCOORD2;
    [[vk::location(7)]] float4 model_row_2           : TEXCOORD3;
};

struct CasterVaryings
{
    [[vk::location(0)]] float2 texture_coords : TEXCOORD0;

    float4 sv_position : SV_POSITION;
};

[shader("vertex")]
CasterVaryings vs_main(VertexInput input)
{
    float4 world_position = instance_to_world(
        input.model_row_0, input.model_row_1, input.model_row_2, input.vertex_position
    );
    CasterVaryings output;
    output.texture_coords = input.vertex_texture_coords;
    output.sv_position = mul(camera.camera_view_projection, world_position);
    return output;
}
