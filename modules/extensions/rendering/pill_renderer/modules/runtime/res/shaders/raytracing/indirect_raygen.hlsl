// Indirect lighting ray generation: one pixel per dispatch, the primary hit
// rebuilt from the G-buffer the prepass wrote, and a small set of rays leaving
// that surface into the hemisphere above it.
//
// One packed `uint2` is written per pixel: the incoming radiance the hemisphere
// bounced back (rgb) and how much of that light reaches the surface (a, the
// fraction of rays that were not blocked close by), each as a 16-bit half.
//
// The closest-hit and miss stages are the reflection pass's: the payload is the
// same hit report, and the bindings they read (0, 2, 3 and 4) are at the same
// numbers here.

#include "traced_common.hlsl"

// One packed pixel: bounced radiance (rgb) and sky visibility (a).
[[vk::binding(1, 0)]]
RWStructuredBuffer<uint2> indirect_output;

[shader("raygeneration")]
void raygen_main()
{
    uint2 pixel = DispatchRaysIndex().xy;
    RayDesc primary_ray_desc;
    HitPayload primary_payload = load_primary_hit(pixel, primary_ray_desc);

    // A pixel the primary ray missed received no indirect light: the sky pass
    // draws it.
    uint2 packed_output = pack_traced_radiance(float4(0.0, 0.0, 0.0, 1.0));
    if (primary_payload.hit_distance >= 0.0)
    {
        float3 normal = normalize(primary_payload.normal);
        // An orthonormal basis around the hit normal, so the hemisphere can be
        // sampled in its own tangent space.
        float3 helper = abs(normal.y) < 0.999 ? float3(0.0, 1.0, 0.0) : float3(1.0, 0.0, 0.0);
        float3 tangent = normalize(cross(helper, normal));
        float3 bitangent = cross(normal, tangent);
        // The per-pixel rotation of the sequence, so the same directions do
        // not line up with the pixel grid or repeat every frame.
        float rotation = interleaved_gradient_rotation(
            pixel,
            frame_lights.frame_sequence
        );

        float3 radiance_sum = float3(0.0, 0.0, 0.0);
        // Sky visibility: the fraction of bounce rays that escape the scene.
        float sky_visibility_sum = 0.0;
        uint ray_count = max(frame_lights.settings.indirect_rays_per_pixel, 1u);
        uint grid_size = (uint)ceil(sqrt(float(ray_count)));
        // The frame's low-discrepancy shift: the stratified grid stays
        // stratified and moves to new cells every frame, so the temporal blend
        // averages different directions instead of repeating one pattern.
        float2 frame_offset = r2_sequence(frame_lights.frame_sequence);
        for (uint sample_index = 0u; sample_index < ray_count; ++sample_index)
        {
            uint2 cell = uint2(sample_index % grid_size, sample_index / grid_size);
            float u = frac((float(cell.x) + 0.5) / float(grid_size) + frame_offset.x);
            float v = frac((float(cell.y) + 0.5) / float(grid_size) + frame_offset.y);
            float radius = sqrt(u);
            float angle = 2.0 * SKY_PI * v + rotation;
            float3 bounce_direction = normalize(
                tangent * (radius * cos(angle))
                + bitangent * (radius * sin(angle))
                + normal * sqrt(max(1.0 - u, 0.0))
            );

            RayDesc bounce_ray;
            bounce_ray.Origin = offset_ray_origin(
                primary_payload.position,
                primary_payload.geometric_normal
            );
            bounce_ray.Direction = bounce_direction;
            bounce_ray.TMin = 0.0;
            bounce_ray.TMax = MAXIMUM_RAY_DISTANCE;

            HitPayload bounce_payload;
            bounce_payload.position = float3(0.0, 0.0, 0.0);
            bounce_payload.normal = float3(0.0, 1.0, 0.0);
            bounce_payload.geometric_normal = float3(0.0, 1.0, 0.0);
            bounce_payload.albedo = float3(0.0, 0.0, 0.0);
            bounce_payload.emissive = float3(0.0, 0.0, 0.0);
            bounce_payload.metallic = 0.0;
            bounce_payload.roughness = 1.0;
            bounce_payload.hit_distance = -1.0;
            TraceRay(
                scene,
                RAY_FLAG_FORCE_OPAQUE,
                0xFF,
                0,
                1,
                0,
                bounce_ray,
                bounce_payload
            );

            if (bounce_payload.hit_distance >= 0.0)
            {
                radiance_sum += clamp_firefly(
                    shade_secondary_hit(bounce_payload, -bounce_direction)
                );
            }
            else
            {
                radiance_sum += clamp_firefly(sky_radiance(bounce_direction));
                sky_visibility_sum += 1.0;
            }
        }

        float ray_count_f = float(ray_count);
        packed_output = pack_traced_radiance(float4(
            radiance_sum / ray_count_f,
            sky_visibility_sum / ray_count_f
        ));
    }

    uint flat_index = pixel.y * push.width + pixel.x;
    indirect_output[flat_index] = packed_output;
}
