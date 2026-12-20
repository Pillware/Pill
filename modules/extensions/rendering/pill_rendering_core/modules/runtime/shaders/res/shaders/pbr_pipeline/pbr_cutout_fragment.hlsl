// The PBR shader of a material with holes or two sides. It is one of its own because a shader
// that discards pixels makes the GPU shade those that end up hidden.
#define PBR_CUTOUT
#include "pbr_stage.hlsl"

// `fs_main` for a scene in which no lamp casts a shadow.
[shader("fragment")]
PixelOutput fs_without_lamp_shadows(LitVaryings input, bool is_front : SV_IsFrontFace)
{
    lamps_cast_shadows = false;
    return fs_main(input, is_front);
}
