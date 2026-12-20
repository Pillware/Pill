// The shading view pass: one part of the lit picture by itself. Each view has an entry point for
// solid materials and one for cutout materials.
#include "pbr_material_surface.hlsl"

// One buffer, read as the material's own shader declares it.
[[vk::binding(0, 2)]] ConstantBuffer<MaterialParams> solid_material; // fs_*
[[vk::binding(0, 2)]] ConstantBuffer<CutoutParams> cutout_material;  // fs_*_cutout

// As many lamps in a cell as the last colour stands for.
static const float MOST_LAMPS = 32.0;

PbrSurface solid_surface(LitVaryings input)
{
    return material_surface(solid_material, sample_base_color(input), input);
}

PbrSurface cutout_surface(bool is_front, inout LitVaryings input)
{
    turn_to_viewer(is_front, input);
    return material_surface(cutout_material.shared, sample_base_color(input), input);
}

void leave_out(bool is_front, LitVaryings input)
{
    float alpha = sample_base_color(input).a;
    float share = cutout_material.pbr_transparency.x;
    if (is_left_out(cutout_material, alpha, is_front, share, input.sv_position))
    {
        discard;
    }
}

// What a white surface without any shine sends back of the light that reaches it.
float4 on_white(float3 N, LitVaryings input)
{
    float3 light = float3(0.0, 0.0, 0.0);
    for (uint index = 0u; index < lights.counts.x; ++index)
    {
        DirectionalLightData source = lights.directional[index];
        float facing = max(dot(N, normalize(source.direction)), 0.0);
        if (facing > 0.0)
        {
            light += source.colour * source.intensity * facing
                * directional_light_visibility(index, input);
        }
    }
    uint2 near = lamps_near(input.sv_position, input.world_position);
    for (uint place = near.x; place < near.x + near.y; ++place)
    {
        uint lamp_index = lamp_index_at(place);
        Lamp lamp = lamps[lamp_index];
        float3 to_lamp = lamp.position - input.world_position;
        float reach = lamp_falloff(lamp, to_lamp)
            * max(dot(N, normalize(to_lamp)), 0.0);
        if (reach > 0.0)
        {
            light += lamp.light * reach * lamp_shadow_visibility(
                lamp_index, input.world_position, input.TBN_normal, to_lamp
            );
        }
    }
    light = light / PI + surrounding_light(N, input.sv_position);
    return float4(storable_light(apply_fog(light, input.world_position)), 1.0);
}

float4 on_white_with_detail(PbrSurface surface, LitVaryings input)
{
    float3 to_camera = normalize(camera.camera_position - input.world_position);
    return on_white(shading_normal(surface, input, to_camera), input);
}

// Blue for one lamp near the pixel, then green, and red for `MOST_LAMPS`.
float4 lamp_count(LitVaryings input)
{
    uint count = lamps_near(input.sv_position, input.world_position).y;
    float share = saturate(float(count) / MOST_LAMPS) * 2.0 - 1.0;
    float3 color = saturate(float3(share, 1.0 - abs(share), -share)) + 0.05;
    return float4(count == 0u ? float3(0.0, 0.0, 0.0) : color, 1.0);
}

float4 bounced(PbrSurface surface, LitVaryings input)
{
    surface = wet_surface(surface, input.TBN_normal);
    float3 to_camera = normalize(camera.camera_position - input.world_position);
    float3 N = shading_normal(surface, input, to_camera);
    float3 reflectance = surface_reflectance(surface, N, to_camera);
    float3 light = ambient_diffuse(surface, N, reflectance, input.sv_position);
    return float4(storable_light(light), 1.0);
}

[shader("fragment")]
float4 fs_lighting(LitVaryings input) : SV_TARGET0
{
    return on_white(normalize(input.TBN_normal), input);
}

[shader("fragment")]
float4 fs_lighting_cutout(LitVaryings input, bool is_front : SV_IsFrontFace) : SV_TARGET0
{
    turn_to_viewer(is_front, input);
    float4 color = on_white(normalize(input.TBN_normal), input);
    leave_out(is_front, input);
    return color;
}

[shader("fragment")]
float4 fs_detail_lighting(LitVaryings input) : SV_TARGET0
{
    return on_white_with_detail(solid_surface(input), input);
}

[shader("fragment")]
float4 fs_detail_lighting_cutout(LitVaryings input, bool is_front : SV_IsFrontFace) : SV_TARGET0
{
    PbrSurface surface = cutout_surface(is_front, input);
    float4 color = on_white_with_detail(surface, input);
    leave_out(is_front, input);
    return color;
}

[shader("fragment")]
float4 fs_unlit(LitVaryings input) : SV_TARGET0
{
    return float4(solid_surface(input).albedo, 1.0);
}

[shader("fragment")]
float4 fs_unlit_cutout(LitVaryings input, bool is_front : SV_IsFrontFace) : SV_TARGET0
{
    float4 color = float4(cutout_surface(is_front, input).albedo, 1.0);
    leave_out(is_front, input);
    return color;
}

[shader("fragment")]
float4 fs_lamp_count(LitVaryings input) : SV_TARGET0
{
    return lamp_count(input);
}

[shader("fragment")]
float4 fs_lamp_count_cutout(LitVaryings input, bool is_front : SV_IsFrontFace) : SV_TARGET0
{
    float4 color = lamp_count(input);
    leave_out(is_front, input);
    return color;
}

[shader("fragment")]
float4 fs_bounced(LitVaryings input) : SV_TARGET0
{
    return bounced(solid_surface(input), input);
}

[shader("fragment")]
float4 fs_bounced_cutout(LitVaryings input, bool is_front : SV_IsFrontFace) : SV_TARGET0
{
    PbrSurface surface = cutout_surface(is_front, input);
    float4 color = bounced(surface, input);
    leave_out(is_front, input);
    return color;
}
