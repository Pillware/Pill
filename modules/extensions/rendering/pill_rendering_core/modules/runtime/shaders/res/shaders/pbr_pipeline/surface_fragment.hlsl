// The surface pass: what later passes have to know of the nearest surface in each pixel. Each
// entry point draws one kind of material, and those named `depth` leave only its depth.
#include "pbr_material_surface.hlsl"
#include "octahedral.hlsl"

// One buffer, read as the material's own shader declares it.
[[vk::binding(0, 2)]] ConstantBuffer<MaterialParams> solid_material; // fs_solid
[[vk::binding(0, 2)]] ConstantBuffer<CutoutParams> cutout_material;  // fs_cutout, fs_cutout_depth

// The direction the surface faces in the world, folded by `octahedral_encode`, then its
// roughness. The second output is the share of mirrored light that reaches the camera.
struct SurfaceOutput
{
    float4 normal_and_roughness : SV_TARGET0;
    float4 reflectance          : SV_TARGET1;
};

SurfaceOutput surface_output(MaterialParams material, float4 base_sample, LitVaryings input)
{
    PbrSurface surface = material_surface(material, base_sample, input);
    surface = wet_surface(surface, input.TBN_normal);
    float3 to_camera = normalize(camera.camera_position - input.world_position);
    float3 normal = shading_normal(surface, input, to_camera);
    float under_coat = 1.0 - coat_fresnel(material_coat(material), max(dot(normal, to_camera), 0.0));

    SurfaceOutput output;
    output.normal_and_roughness = float4(octahedral_encode(normal), surface.roughness, 0.0);
    float3 reflectance = surface_reflectance(surface, normal, to_camera) * under_coat;
    output.reflectance = float4(reflectance, 1.0);
    return output;
}

void leave_out(float alpha, bool is_front, float4 sv_position)
{
    float share = cutout_material.pbr_transparency.x;
    if (is_left_out(cutout_material, alpha, is_front, share, sv_position))
    {
        discard;
    }
}

[shader("fragment")]
void fs_solid_depth()
{
}

[shader("fragment")]
void fs_cutout_depth(LitVaryings input, bool is_front : SV_IsFrontFace)
{
    leave_out(sample_base_color(input).a, is_front, input.sv_position);
}

[shader("fragment")]
SurfaceOutput fs_solid(LitVaryings input)
{
    return surface_output(solid_material, sample_base_color(input), input);
}

[shader("fragment")]
SurfaceOutput fs_cutout(LitVaryings input, bool is_front : SV_IsFrontFace)
{
    float4 base_sample = sample_base_color(input);
    turn_to_viewer(is_front, input);
    SurfaceOutput output = surface_output(cutout_material.shared, base_sample, input);
    leave_out(base_sample.a, is_front, input.sv_position);
    return output;
}
