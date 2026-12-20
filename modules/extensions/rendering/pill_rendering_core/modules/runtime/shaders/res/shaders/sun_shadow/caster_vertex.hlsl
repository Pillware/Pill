// A mesh as a light sees it: `camera` is the light's view here.
#include "common.hlsl"

struct VertexInput
{
    [[vk::location(0)]] float3 vertex_position : POSITION;
    [[vk::location(5)]] float4 model_row_0     : TEXCOORD1;
    [[vk::location(6)]] float4 model_row_1     : TEXCOORD2;
    [[vk::location(7)]] float4 model_row_2     : TEXCOORD3;
};

[shader("vertex")]
float4 vs_main(VertexInput input) : SV_POSITION
{
    float4 position = float4(input.vertex_position, 1.0);
    float3 world_position = float3(
        dot(input.model_row_0, position),
        dot(input.model_row_1, position),
        dot(input.model_row_2, position)
    );
    return mul(camera.camera_view_projection, float4(world_position, 1.0));
}
