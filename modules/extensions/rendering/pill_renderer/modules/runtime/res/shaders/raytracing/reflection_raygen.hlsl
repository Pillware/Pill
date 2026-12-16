// Reflection ray generation: one pixel per dispatch, the primary hit rebuilt
// from the G-buffer the prepass wrote, the ray mirrored about that surface,
// and the colour of whatever it lands on.
//
// The buffer this stage writes has one value per pixel of the surface: the
// colour the pixel reflects toward the camera. The PBR fragment mixes it into
// its own specular term by the surface's material, so a matte dielectric
// surface changes by nothing and a smooth metal shows the scene around it.
//
// The stages beside it are `scene_closesthit.hlsl` and `scene_miss.hlsl`;
// `slangc` cooks each to its own `.spv`.

#include "traced_common.hlsl"

// The packed colour this dispatch fills: reflected radiance (rgb) and reached
// flag (a) as four 16-bit halves.
[[vk::binding(1, 0)]]
RWStructuredBuffer<uint2> reflection;

static const float MIRROR_ROUGHNESS_THRESHOLD = 0.03;

// Samples a half vector from the GGX visible-normal distribution (Heitz
// 2018) for `view` around `normal` with the material's roughness.
float3 ggx_sample_half_vector(float3 view, float3 normal, float roughness, float2 u)
{
    float alpha = max(roughness * roughness, 0.0025);
    float3 helper = abs(normal.y) < 0.999
        ? float3(0.0, 1.0, 0.0)
        : float3(1.0, 0.0, 0.0);
    float3 tangent = normalize(cross(helper, normal));
    float3 bitangent = cross(normal, tangent);
    float3 tangent_view = float3(
        dot(view, tangent),
        dot(view, bitangent),
        max(dot(view, normal), 1e-4)
    );
    float3 stretched_view = normalize(
        float3(alpha * tangent_view.x, alpha * tangent_view.y, tangent_view.z)
    );
    float lensq = stretched_view.x * stretched_view.x + stretched_view.y * stretched_view.y;
    float3 t1 = lensq > 0.0
        ? float3(-stretched_view.y, stretched_view.x, 0.0) / sqrt(lensq)
        : float3(1.0, 0.0, 0.0);
    float3 t2 = cross(stretched_view, t1);
    float radius = sqrt(saturate(u.x));
    float angle = 6.28318530718 * u.y;
    float first = radius * cos(angle);
    float second = radius * sin(angle);
    float s = 0.5 * (1.0 + stretched_view.z);
    second = (1.0 - s) * sqrt(max(1.0 - first * first, 0.0)) + s * second;
    float3 normal_local = first * t1 + second * t2
        + sqrt(max(1.0 - first * first - second * second, 0.0)) * stretched_view;
    float3 half_local = normalize(
        float3(alpha * normal_local.x, alpha * normal_local.y, max(normal_local.z, 1e-4))
    );
    return normalize(
        tangent * half_local.x + bitangent * half_local.y + normal * half_local.z
    );
}

[shader("raygeneration")]
void raygen_main()
{
    uint2 pixel = DispatchRaysIndex().xy;
    RayDesc primary_ray_desc;
    HitPayload primary_payload = load_primary_hit(pixel, primary_ray_desc);

    // The camera ray found the surface the pixel shows; the colour this pixel
    // reflects comes from rays sampled from the material's GGX lobe, lit where
    // they land. A polished surface keeps the exact mirror direction, while a
    // rough one draws `reflection_rays_per_pixel` directions from the lobe.
    bool reached = false;
    float3 colour = sky_radiance(primary_ray_desc.Direction);
    if (primary_payload.hit_distance >= 0.0)
    {
        float3 normal = normalize(primary_payload.normal);
        float3 view = normalize(-primary_ray_desc.Direction);
        float roughness = saturate(primary_payload.roughness);
        uint ray_count = max(frame_lights.settings.reflection_rays_per_pixel, 1u);
        float rotation = interleaved_gradient_rotation(pixel, frame_lights.frame_sequence);
        float3 colour_sum = float3(0.0, 0.0, 0.0);
        uint reached_count = 0u;
        for (uint ray_index = 0u; ray_index < ray_count; ++ray_index)
        {
            float2 sequence = r2_sequence(
                frame_lights.frame_sequence * 16u + ray_index
            );
            // The per-pixel rotation shifts the sample's azimuth, not its
            // radius, so neighbouring pixels draw different directions from
            // the same lobe and the temporal sequence moves every frame.
            float2 sample = float2(
                sequence.x,
                frac(sequence.y + rotation / 6.28318530718)
            );
            float3 half_vector = roughness <= MIRROR_ROUGHNESS_THRESHOLD
                ? normal
                : ggx_sample_half_vector(view, normal, roughness, sample);
            float3 direction = normalize(reflect(primary_ray_desc.Direction, half_vector));
            if (dot(direction, normal) <= 0.0)
            {
                direction = normalize(reflect(primary_ray_desc.Direction, normal));
            }
            RayDesc reflected_ray;
            reflected_ray.Origin = offset_ray_origin(
                primary_payload.position,
                primary_payload.geometric_normal
            );
            reflected_ray.Direction = direction;
            reflected_ray.TMin = 0.0;
            reflected_ray.TMax = MAXIMUM_RAY_DISTANCE;

            HitPayload reflected_payload;
            reflected_payload.position = float3(0.0, 0.0, 0.0);
            reflected_payload.normal = float3(0.0, 1.0, 0.0);
            reflected_payload.geometric_normal = float3(0.0, 1.0, 0.0);
            reflected_payload.albedo = float3(0.0, 0.0, 0.0);
            reflected_payload.emissive = float3(0.0, 0.0, 0.0);
            reflected_payload.metallic = 0.0;
            reflected_payload.roughness = 1.0;
            reflected_payload.hit_distance = -1.0;
            TraceRay(
                scene,
                RAY_FLAG_FORCE_OPAQUE,
                0xFF,
                0,
                1,
                0,
                reflected_ray,
                reflected_payload
            );

            bool ray_reached = reflected_payload.hit_distance >= 0.0;
            colour_sum += clamp_firefly(
                ray_reached
                    ? shade_secondary_hit(reflected_payload, -reflected_ray.Direction)
                    : sky_radiance(reflected_ray.Direction)
            );
            reached_count += ray_reached ? 1u : 0u;
        }
        colour = colour_sum / float(ray_count);
        reached = reached_count > 0u;
    }

    // The alpha channel says whether the reflected ray reached geometry, so a
    // picture with no reflections is distinguishable from one whose rays all
    // left the scene.
    reflection[pixel.y * push.width + pixel.x] =
        pack_traced_radiance(float4(colour, reached ? 1.0 : 0.0));
}
