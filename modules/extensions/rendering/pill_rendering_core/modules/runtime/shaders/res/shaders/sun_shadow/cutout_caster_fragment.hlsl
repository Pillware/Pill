// A mesh with holes in a shadow map. Bound to the materials of `pbr_cutout_fragment.hlsl`.
#include "pbr_material.hlsl"

[[vk::binding(0, 2)]]
ConstantBuffer<CutoutParams> material;

[shader("fragment")]
void fs_main([[vk::location(0)]] float2 texture_coords : TEXCOORD0)
{
    float alpha = base_color_texture.Sample(base_color_sampler, texture_coords).a;
    if (alpha < material.pbr_alpha_cutoff.x)
    {
        discard;
    }
}
