// What a PBR material binds. The shader that includes this declares its values at binding 0 of
// group 2, as one of the three structs.

// Each value takes a `float4`: a colour fills xyz and a scalar x, and the rest is padding.
struct MaterialParams
{
    float4 pbr_base;
    float4 pbr_roughness;
    float4 pbr_metallic;
    float4 pbr_emissive;
    float4 pbr_clearcoat;
    float4 pbr_clearcoat_roughness;
};

// A material with holes or two sides. Below the cutoff in the base colour's alpha is a hole;
// `pbr_double_sided` is 1 for two sides, and `pbr_transparency` the share of pixels left out.
struct CutoutParams
{
    MaterialParams shared;
    float4 pbr_alpha_cutoff;
    float4 pbr_double_sided;
    float4 pbr_transparency;
};

// A material that shows what is behind it: the share of it that `pbr_transparency` says, or all of
// it where `pbr_additive` is 1.
struct TranslucentParams
{
    CutoutParams cutout;
    float4 pbr_additive;
};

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
