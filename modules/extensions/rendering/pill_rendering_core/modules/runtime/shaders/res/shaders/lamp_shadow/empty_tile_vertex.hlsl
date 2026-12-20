// Empties one tile of a texture of shadow maps: a triangle over all of it, at the far plane.
#include "common.hlsl"

[shader("vertex")]
float4 vs_main(uint vertex_index : SV_VertexID) : SV_Position
{
    return float4(fullscreen_triangle_corner(vertex_index), 1.0, 1.0);
}
