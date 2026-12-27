// How far each pixel of a moved mesh moved.
#include "motion.hlsl"

// How far the mesh's depth may be from the one in the buffer and still be what the pixel shows.
static const float SAME_DEPTH = 2e-6;

struct PixelInput
{
    float4 sv_position : SV_Position;

    [[vk::location(0)]] float4 last_clip : TEXCOORD0;
};

[shader("fragment")]
float4 fs_main(PixelInput input) : SV_TARGET0
{
    // Behind another mesh, or seen through a hole in this one.
    float shown = depth_texture.Load(int3(int2(input.sv_position.xy), 0));
    if (abs(shown - input.sv_position.z) > SAME_DEPTH + fwidth(input.sv_position.z) * 0.1)
    {
        discard;
    }
    return motion_since(clip_position(input.sv_position), input.last_clip);
}
