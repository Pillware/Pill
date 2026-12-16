// Default vertex shader. Edit here — `pill_assets` regenerates the .wgsl.
//
// Convention: HLSL `mul(M, v)` = matrix * column-vector (same as GLSL `M * v`).
// HLSL matrix constructors are row-major, so values here are transposed
// from the original GLSL column-major constructors.

#include "lit_common.hlsl"

struct VertexInput
{
    [[vk::location(0)]] float3 vertex_position       : POSITION;
    [[vk::location(1)]] float2 vertex_texture_coords : TEXCOORD0;
    [[vk::location(2)]] float3 vertex_normal         : NORMAL;
    [[vk::location(3)]] float3 vertex_tangent        : TANGENT;
    [[vk::location(4)]] float3 vertex_bitangent      : BINORMAL;
    // The instance's model matrix, as the top three rows of the affine
    // world-from-model transform (the fourth row is always 0, 0, 0, 1).
    [[vk::location(5)]] float4 model_row_0           : TEXCOORD1;
    [[vk::location(6)]] float4 model_row_1           : TEXCOORD2;
    [[vk::location(7)]] float4 model_row_2           : TEXCOORD3;
};

[shader("vertex")]
LitVaryings vs_main(VertexInput input)
{
    // Built once per instance on the CPU, so a vertex only assembles it.
    float4x4 model_matrix = float4x4(
        input.model_row_0,
        input.model_row_1,
        input.model_row_2,
        float4(0.0, 0.0, 0.0, 1.0)
    );

    float3x3 model3x3 = (float3x3)model_matrix;
    float3x3 normal_matrix = transpose(inverse_mat3(model3x3));

    float3 tangent = normalize(mul(normal_matrix, input.vertex_tangent));
    float3 bitangent = normalize(mul(normal_matrix, input.vertex_bitangent));
    float3 normal = normalize(mul(normal_matrix, input.vertex_normal));

    // Tangent, bitangent and normal are the rows of the basis the fragment
    // rebuilds from these three varyings, and of the tangent space the tangent
    // space position is measured in.
    float3x3 TBN_matrix = float3x3(tangent, bitangent, normal);

    float4 world_position = mul(model_matrix, float4(input.vertex_position, 1.0));

    LitVaryings output;
    output.TBN_tangent = TBN_matrix[0];
    output.TBN_bitangent = TBN_matrix[1];
    output.TBN_normal = TBN_matrix[2];
    output.tangent_space_position = mul(TBN_matrix, world_position.xyz);
    output.world_position = world_position.xyz;
    output.vertex_texture_coords = input.vertex_texture_coords;
    output.sv_position = mul(camera.camera_view_projection, world_position);

    return output;
}
