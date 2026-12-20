// What the vertex stage of the probe view tells the fragment stage about a ball: the light that
// its middle gets, and how that grows toward its right, its top and the camera.
struct ProbeViewVaryings
{
    [[vk::location(0)]] float2 place       : TEXCOORD0;
    [[vk::location(1)]] float3 light       : TEXCOORD1;
    [[vk::location(2)]] float3 to_right    : TEXCOORD2;
    [[vk::location(3)]] float3 to_top      : TEXCOORD3;
    [[vk::location(4)]] float3 to_camera   : TEXCOORD4;

    float4 sv_position : SV_POSITION;
};
