// PBR fragment stage: samples this material's slots into a surface and
// shades it. `pbr_fragment.hlsl` is this stage as it stands, and
// `pbr_cutout_fragment.hlsl` is this stage with `PBR_CUTOUT`.
//
// The lighting lives in `pbr_surface.hlsl`, which this stage includes: the
// surface below is the five values `shade_pbr_surface` consumes, so another
// shader can build a different surface and share the same shading.
//
// What differs from the reference, and why:
//
// * One output. The reference writes colour, velocity and ambient to three MRT
//   targets; this port has a single target and no velocity pass, so the BRDF
//   result is the whole output.
// * No BRDF LUT. The reference samples irradiance, a prefiltered specular chain
//   and a lookup texture. Here `pbr_surface.hlsl` reads the first two from the
//   scene's sky, and an analytic fit stands in for the third. A scene with no
//   sky has a flat ambient term.
// * The lights come from the frame's light block, which the renderer fills from
//   the world's `DirectionalLightComponent` and `AmbientLightComponent` values.
//   A scene that declares no light is black.
// * Material parameters are four `float4` slots, which is exactly how the Rust
//   side packs them - 16 bytes per slot, in slot order.

// The surface type and the shading live there; this stage only fills the type.
#include "pbr_surface.hlsl"
#include "pbr_material.hlsl"

struct PixelOutput
{
    [[vk::location(0)]] float4 output : SV_TARGET0;
};

[shader("fragment")]
#ifdef PBR_CUTOUT
PixelOutput fs_main(LitVaryings input, bool is_front : SV_IsFrontFace)
#else
PixelOutput fs_main(LitVaryings input)
#endif
{
    PixelOutput result;

    float4 base_sample = base_color_texture.Sample(
        base_color_sampler,
        input.vertex_texture_coords
    );
#ifdef PBR_CUTOUT
    // The back is not culled, so a one-sided material drops it here.
    bool is_hidden = !is_front && material.pbr_double_sided.x == 0.0;
    if (is_hidden || base_sample.a < material.pbr_alpha_cutoff.x)
    {
        discard;
    }
    // The back of a surface faces the other way.
    float side = is_front ? 1.0 : -1.0;
    input.TBN_tangent *= side;
    input.TBN_bitangent *= side;
    input.TBN_normal *= side;
#endif
    float4 metal_rough = metallic_roughness_texture.Sample(
        metallic_roughness_sampler,
        input.vertex_texture_coords
    );
    float3 emissive_sample = emissive_texture.Sample(
        emissive_sampler,
        input.vertex_texture_coords
    ).rgb;
    float3 normal_sample = normal_texture.Sample(
        normal_sampler,
        input.vertex_texture_coords
    ).rgb;

    // glTF packs occlusion/roughness/metallic into one map: green, blue.
    float roughness = saturate(metal_rough.g * material.pbr_roughness.x);
    float metallic = saturate(metal_rough.b * material.pbr_metallic.x);

    PbrSurface surface;
    surface.albedo = base_sample.rgb * material.pbr_base.xyz;
    surface.roughness = roughness;
    surface.metallic = metallic;
    // The map holds a direction in [0, 1]; shading reads it as a vector.
    surface.tangent_normal = normalize(normal_sample * 2.0 - 1.0);
    surface.emissive = emissive_sample * material.pbr_emissive.xyz;

    result.output = float4(shade_pbr_surface(surface, input), 1.0);
    return result;
}
