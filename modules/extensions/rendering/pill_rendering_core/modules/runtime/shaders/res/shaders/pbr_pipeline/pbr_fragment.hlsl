// The PBR shader of a solid, one-sided material.
#include "pbr_stage.hlsl"

// `fs_main` for a scene in which no lamp casts a shadow.
[shader("fragment")]
PixelOutput fs_without_lamp_shadows(LitVaryings input)
{
    lamps_cast_shadows = false;
    return fs_main(input);
}
