// What a PBR material binds. `PBR_CUTOUT` adds the values of a material with holes or two sides.

// One `float4` per slot, in slot order, because that is what the Rust side
// writes: 16 bytes per slot, a `Color` in xyz, a `Scalar` in x. Nothing may read
// a component the packer leaves as padding - a `Color`'s `w` is written as 0.0,
// which is why roughness and metallic are their own `Scalar` slots read from
// `.x` rather than a fourth component of the colour slot.
struct MaterialParams
{
    float4 pbr_base;      // xyz = base colour tint (Color slot)
    float4 pbr_roughness; // x = roughness factor (Scalar slot)
    float4 pbr_metallic;  // x = metallic factor (Scalar slot)
    float4 pbr_emissive;  // xyz = emissive tint (Color slot)
#ifdef PBR_CUTOUT
    float4 pbr_alpha_cutoff; // x = the base colour's alpha below which there is a hole
    float4 pbr_double_sided; // x = 1 when the back is drawn too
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
