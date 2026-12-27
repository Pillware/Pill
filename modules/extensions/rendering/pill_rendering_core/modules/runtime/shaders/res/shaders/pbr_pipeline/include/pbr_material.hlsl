// What a PBR material binds. `PBR_CUTOUT` adds the values of a material with holes or two sides.

// Each value takes a `float4`: a colour fills xyz and a scalar x, and the rest is padding.
// Below the cutoff in the base colour's alpha is a hole; `pbr_double_sided` is 1 for two sides.
struct MaterialParams
{
    float4 pbr_base;
    float4 pbr_roughness;
    float4 pbr_metallic;
    float4 pbr_emissive;
#ifdef PBR_CUTOUT
    float4 pbr_alpha_cutoff;
    float4 pbr_double_sided;
#endif
};

[[vk::binding(0, 2)]]
ConstantBuffer<MaterialParams> material;

[[vk::binding(0, 3)]]
Texture2D base_color_texture;

[[vk::binding(1, 3)]]
SamplerState base_color_sampler;

[[vk::binding(2, 3)]]
Texture2D normal_texture;

[[vk::binding(3, 3)]]
SamplerState normal_sampler;

[[vk::binding(4, 3)]]
Texture2D metallic_roughness_texture;

[[vk::binding(5, 3)]]
SamplerState metallic_roughness_sampler;

[[vk::binding(6, 3)]]
Texture2D emissive_texture;

[[vk::binding(7, 3)]]
SamplerState emissive_sampler;
