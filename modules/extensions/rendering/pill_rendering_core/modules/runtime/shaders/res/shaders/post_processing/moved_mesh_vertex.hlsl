// A mesh where it is now, with where each point of it was the frame before.
#include "common.hlsl"
#include "motion.hlsl"

// The WGSL takes a location from the number of a TEXCOORD, and the rest fill the gaps.
struct VertexInput
{
    [[vk::location(0)]]  float3 vertex_position       : POSITION;
    [[vk::location(1)]]  float2 vertex_texture_coords : TEXCOORD0;
    [[vk::location(2)]]  float3 vertex_normal         : NORMAL;
    [[vk::location(3)]]  float3 vertex_tangent        : TANGENT;
    [[vk::location(4)]]  float3 vertex_bitangent      : BINORMAL;
    [[vk::location(5)]]  float4 model_row_0           : TEXCOORD1;
    [[vk::location(6)]]  float4 model_row_1           : TEXCOORD2;
    [[vk::location(7)]]  float4 model_row_2           : TEXCOORD3;
    [[vk::location(8)]]  float4 last_row_0            : TEXCOORD8;
    [[vk::location(9)]]  float4 last_row_1            : TEXCOORD9;
    [[vk::location(10)]] float4 last_row_2            : TEXCOORD10;
};

struct VertexOutput
{
    float4 sv_position : SV_Position;

    [[vk::location(0)]] float4 last_clip : TEXCOORD0;
};

float4 world_position(float4 row_0, float4 row_1, float4 row_2, float3 position)
{
    float4 point = float4(position, 1.0);
    return float4(dot(row_0, point), dot(row_1, point), dot(row_2, point), 1.0);
}

[shader("vertex")]
VertexOutput vs_main(VertexInput input)
{
    float4 now = world_position(
        input.model_row_0, input.model_row_1, input.model_row_2, input.vertex_position
    );
    float4 last = world_position(
        input.last_row_0, input.last_row_1, input.last_row_2, input.vertex_position
    );
    VertexOutput output;
    output.sv_position = mul(camera.camera_view_projection, now);
    output.last_clip = mul(params.last_view_projection, last);
    return output;
}
