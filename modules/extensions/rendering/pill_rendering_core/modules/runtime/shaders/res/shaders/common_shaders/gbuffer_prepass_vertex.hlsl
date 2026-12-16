// G-buffer prepass vertex stage. Shares the default vertex stage's position
// projection and passes the values the prepass fragment writes to the
// channels.
#include "lit_common.hlsl"

struct VertexInput
{
    [[vk::location(0)]] float3 vertex_position       : POSITION;
    [[vk::location(1)]] float2 vertex_texture_coords : TEXCOORD0;
    [[vk::location(2)]] float3 vertex_normal         : NORMAL;
    [[vk::location(3)]] float3 vertex_tangent        : TANGENT;
    [[vk::location(4)]] float3 vertex_bitangent      : BINORMAL;
    [[vk::location(5)]] float4 model_row_0           : TEXCOORD1;
    [[vk::location(6)]] float4 model_row_1           : TEXCOORD2;
    [[vk::location(7)]] float4 model_row_2           : TEXCOORD3;
};

struct GBufferVaryings
{
    [[vk::location(0)]] float3 world_position : TEXCOORD0;
    [[vk::location(1)]] float3 world_normal   : TEXCOORD1;
    [[vk::location(2)]] float  instance_id    : TEXCOORD2;

    float4 sv_position : SV_POSITION;
};

[shader("vertex")]
GBufferVaryings vs_main(VertexInput input, uint instance_index : SV_InstanceID)
{
    float4x4 model_matrix = float4x4(
        input.model_row_0,
        input.model_row_1,
        input.model_row_2,
        float4(0.0, 0.0, 0.0, 1.0)
    );

    float4 world_position = mul(model_matrix, float4(input.vertex_position, 1.0));
    // The G-buffer stores normals in world space, so the model matrix's
    // rotation/scale is applied without the translation.
    float3x3 model3x3 = (float3x3)model_matrix;
    float3x3 normal_matrix = transpose(inverse_mat3(model3x3));

    GBufferVaryings output;
    output.world_position = world_position.xyz;
    output.world_normal = normalize(mul(normal_matrix, input.vertex_normal));
    output.instance_id = (float)instance_index;
    output.sv_position = mul(camera.camera_view_projection, world_position);
    return output;
}
