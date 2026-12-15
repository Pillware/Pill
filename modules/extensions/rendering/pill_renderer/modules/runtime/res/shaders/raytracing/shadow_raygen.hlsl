// Shadow ray generation: one pixel per dispatch, the primary hit rebuilt from
// the G-buffer the prepass wrote, and one shadow ray per casting directional
// light from that hit.
//
// The mask this stage writes is one `uint2` per pixel: four 16-bit
// visibilities, channel `i` being directional light `i`, and 1 for a light
// that does not cast or does not exist.

#define TRACE_NO_SKY 1
#include "traced_common.hlsl"

// The packed mask this dispatch fills.
[[vk::binding(1, 0)]]
RWStructuredBuffer<uint2> shadow_mask;

[shader("raygeneration")]
void raygen_main()
{
    uint2 pixel = DispatchRaysIndex().xy;
    RayDesc primary_ray_desc;
    HitPayload primary_payload = load_primary_hit(pixel, primary_ray_desc);

    uint2 packed = uint2(0u, 0u);
    uint light_count = frame_lights.counts.x;
    float rotation = interleaved_gradient_rotation(pixel, frame_lights.frame_sequence);
    float cos_theta_max = sun_disc_cos_theta_max();
    uint ray_count = max(frame_lights.settings.shadow_rays_per_light, 1u);
    for (uint light_index = 0u; light_index < 4u; ++light_index)
    {
        float visibility = 1.0;
        bool casting = light_index < light_count
            && (frame_lights.casting_mask & (1u << light_index)) != 0u;
        bool traced = (frame_lights.traced_mask & (1u << light_index)) != 0u;
        if (primary_payload.hit_distance >= 0.0 && casting && traced)
        {
            float3 light_direction = normalize(frame_lights.directional[light_index].direction);
            float visibility_sum = 0.0;
            for (uint ray_index = 0u; ray_index < ray_count; ++ray_index)
            {
                float2 sequence = r2_sequence(
                    frame_lights.frame_sequence * 16u + light_index * 4u + ray_index
                );
                RayDesc shadow_ray;
                shadow_ray.Origin = offset_ray_origin(
                    primary_payload.position,
                    primary_payload.geometric_normal
                );
                shadow_ray.Direction = cone_direction(
                    light_direction,
                    cos_theta_max,
                    sequence.x,
                    sequence.y,
                    rotation
                );
                shadow_ray.TMin = 0.0;
                shadow_ray.TMax = MAXIMUM_RAY_DISTANCE;

                HitPayload shadow_payload;
                shadow_payload.position = float3(0.0, 0.0, 0.0);
                shadow_payload.normal = float3(0.0, 1.0, 0.0);
                shadow_payload.geometric_normal = float3(0.0, 1.0, 0.0);
                shadow_payload.albedo = float3(0.0, 0.0, 0.0);
                shadow_payload.emissive = float3(0.0, 0.0, 0.0);
                shadow_payload.metallic = 0.0;
                shadow_payload.roughness = 1.0;
                shadow_payload.hit_distance = 1.0;
                TraceRay(
                    scene,
                    RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH
                        | RAY_FLAG_SKIP_CLOSEST_HIT_SHADER
                        | RAY_FLAG_FORCE_OPAQUE,
                    0xFF,
                    0,
                    1,
                    0,
                    shadow_ray,
                    shadow_payload
                );
                visibility_sum += shadow_payload.hit_distance >= 0.0 ? 0.0 : 1.0;
            }
            visibility = visibility_sum / float(ray_count);
        }
        uint half_bits = f32tof16(visibility) & 0xFFFFu;
        if (light_index < 2u)
        {
            packed.x |= half_bits << (light_index * 16u);
        }
        else
        {
            packed.y |= half_bits << ((light_index - 2u) * 16u);
        }
    }

    shadow_mask[pixel.y * push.width + pixel.x] = packed;
}
