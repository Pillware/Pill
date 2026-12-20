// The PBR shader of a material with holes or two sides. It is one of its own because a shader
// that discards pixels makes the GPU shade those that end up hidden.
#define PBR_CUTOUT
#include "pbr_stage.hlsl"
