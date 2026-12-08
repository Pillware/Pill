// Default lit fragment shader. Edit here — `pill_assets` regenerates the .wgsl.
// Diffuse + normal mapped, shaded by the scene's declared lights, exp-squared
// depth fog.

#include "lit_common.hlsl"

// The two slots the default shader declares for this material: a `tint` colour
// and a `specularity` scalar, in that order.
//
// One `float4` per slot, because that is how the engine packs them: a `float3`
// followed by a `float` would put the scalar at offset 12, inside the colour's
// own 16-byte slot, where it reads padding - a zero - instead of the value the
// material was given. A scalar parameter lives at `.x` of its slot.
struct MaterialParams
{
    float4 tint;
    float4 specularity;
};

[[vk::binding(0, 2)]]
ConstantBuffer<MaterialParams> material;

[[vk::binding(0, 3)]]
Texture2D diffuse_texture;

[[vk::binding(1, 3)]]
SamplerState diffuse_sampler;

[[vk::binding(2, 3)]]
Texture2D normal_texture;

[[vk::binding(3, 3)]]
SamplerState normal_sampler;

struct PixelOutput
{
    [[vk::location(0)]] float4 output : SV_TARGET0;
};

[shader("fragment")]
PixelOutput fs_main(LitVaryings input)
{
    PixelOutput result;

    float4 object_color = diffuse_texture.Sample(
        diffuse_sampler,
        input.vertex_texture_coords
    );
    float4 object_normal = normal_texture.Sample(
        normal_sampler,
        input.vertex_texture_coords
    );

    // Reconstruct TBN from per-vertex rows. The normal map is in [0,1], so it
    // is rescaled to [-1,1] before it is turned into world space.
    float3x3 TBN_matrix = float3x3(
        input.TBN_tangent,
        input.TBN_bitangent,
        input.TBN_normal
    );
    float3 normal = normalize(mul(object_normal.rgb * 2.0 - 1.0, TBN_matrix));
    float3 view_direction = normalize(camera.camera_position - input.world_position);

    // The scene's ambient light, then every directional light it declares.
    float3 light = lights.ambient.rgb * lights.ambient.a;
    uint light_count = lights.counts.x;
    for (uint light_index = 0; light_index < light_count; ++light_index)
    {
        DirectionalLightData directional = lights.directional[light_index];
        float diffuse_light_strength = saturate(dot(normal, directional.direction));

        // Specular (Blinn-Phong, fixed exponent 32).
        float3 half_direction = normalize(directional.direction + view_direction);
        float specular_light_strength = pow(saturate(dot(normal, half_direction)), 32)
                                      * material.specularity.x;

        light += directional.colour * directional.intensity
               * (diffuse_light_strength + specular_light_strength);
    }

    float3 final_color = light * object_color.xyz * material.tint.xyz;
    final_color = apply_fog(final_color, input.world_position);

    result.output = float4(final_color, 1.0);
    return result;
}
