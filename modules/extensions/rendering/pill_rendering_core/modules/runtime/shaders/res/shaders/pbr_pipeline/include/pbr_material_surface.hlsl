// Reads a material's maps into the surface that shading takes.
#include "clear_coat.hlsl"
#include "pbr_material.hlsl"

float4 sample_base_color(LitVaryings input)
{
    return base_color_texture.Sample(base_color_sampler, input.vertex_texture_coords);
}

// A back faces the other way, so its basis is turned around.
void turn_to_viewer(bool is_front, inout LitVaryings input)
{
    float side = is_front ? 1.0 : -1.0;
    input.TBN_tangent *= side;
    input.TBN_bitangent *= side;
    input.TBN_normal *= side;
}

// Whether a pixel is in a hole, on a back that does not show, or among the share to leave out.
// Discard it last: on an M1 what a stage does after a discard changed pixels at random.
bool is_left_out(CutoutParams material, float alpha, bool is_front, float transparency, float4 sv_position)
{
    // A pattern without visible rows: Jimenez's gradient noise.
    float2 pixel = floor(sv_position.xy);
    float threshold = frac(52.9829189 * frac(dot(pixel, float2(0.06711056, 0.00583715))));
    bool is_dithered_out = transparency > 0.0 && threshold >= alpha * (1.0 - transparency);
    // The back is not culled, so a one-sided material leaves it out here.
    bool is_hidden = !is_front && material.pbr_double_sided.x == 0.0;
    return is_hidden || is_dithered_out || alpha < material.pbr_alpha_cutoff.x;
}

ClearCoat material_coat(MaterialParams material)
{
    ClearCoat coat;
    coat.strength = saturate(material.pbr_clearcoat.x);
    coat.roughness = saturate(material.pbr_clearcoat_roughness.x);
    return coat;
}

PbrSurface material_surface(MaterialParams material, float4 base_sample, LitVaryings input)
{
    float2 place = input.vertex_texture_coords;
    float4 metal_rough = metallic_roughness_texture.Sample(metallic_roughness_sampler, place);
    float3 emissive_sample = emissive_texture.Sample(emissive_sampler, place).rgb;
    float3 normal_sample = normal_texture.Sample(normal_sampler, place).rgb;

    PbrSurface surface;
    surface.albedo = base_sample.rgb * material.pbr_base.xyz;
    // glTF packs occlusion, roughness and metallic into one map: red, green, blue.
    surface.roughness = saturate(metal_rough.g * material.pbr_roughness.x);
    surface.metallic = saturate(metal_rough.b * material.pbr_metallic.x);
    // The map holds a direction in [0, 1]; shading reads it as a vector.
    surface.tangent_normal = normalize(normal_sample * 2.0 - 1.0);
    surface.emissive = emissive_sample * material.pbr_emissive.xyz;
    return surface;
}
