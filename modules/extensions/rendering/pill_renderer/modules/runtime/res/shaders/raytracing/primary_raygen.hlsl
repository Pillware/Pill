// Primary G-buffer pass: one pixel per dispatch, the camera ray traced once
// through the pixel centre, and three packed records written.
//
// The geometry record holds the shading and geometric normals, each
// octahedral in two 16-bit halves. The surface record holds the hit distance
// as `f32`, the instance index, roughness and metallic as two halves, and the
// motion in pixels as two halves or the no-history sentinel. The previous
// record holds this frame's distance and shading normal into one buffer of a
// ping-pong pair, so the next frame's temporal pass reads last frame's values.

#define TRACE_PRIMARY_PASS 1
#define TRACE_NO_SKY 1
#include "traced_common.hlsl"

// The packed geometry record this dispatch fills.
[[vk::binding(1, 0)]]
RWStructuredBuffer<uint2> gbuffer_geometry_out;

// The packed surface record this dispatch fills.
[[vk::binding(8, 0)]]
RWStructuredBuffer<uint4> gbuffer_surface_out;

// This frame's compact record, into the ping-pong buffer that becomes last
// frame's for the next dispatch.
[[vk::binding(10, 0)]]
RWStructuredBuffer<uint2> gbuffer_previous_out;

[shader("raygeneration")]
void raygen_main()
{
    uint2 pixel = DispatchRaysIndex().xy;
    RayDesc primary_ray_desc = primary_ray(pixel);

    HitPayload payload;
    payload.position = float3(0.0, 0.0, 0.0);
    payload.normal = float3(0.0, 1.0, 0.0);
    payload.geometric_normal = float3(0.0, 1.0, 0.0);
    payload.albedo = float3(0.0, 0.0, 0.0);
    payload.emissive = float3(0.0, 0.0, 0.0);
    payload.metallic = 0.0;
    payload.roughness = 1.0;
    payload.hit_distance = -1.0;
    payload.object_position = float3(0.0, 0.0, 0.0);
    payload.instance_index = 0xFFFFFFFFu;
    TraceRay(
        scene,
        RAY_FLAG_FORCE_OPAQUE | RAY_FLAG_CULL_BACK_FACING_TRIANGLES,
        0xFF,
        0,
        1,
        0,
        primary_ray_desc,
        payload
    );

    uint2 geometry = uint2(
        encode_octahedral(payload.normal),
        encode_octahedral(payload.geometric_normal)
    );
    uint surface_word = (f32tof16(payload.roughness) & 0xFFFFu)
        | ((f32tof16(payload.metallic) & 0xFFFFu) << 16);
    uint motion_bits = NO_HISTORY_MOTION_BITS;
    uint distance_bits = asuint(-1.0);
    uint instance_index = 0u;

    if (payload.hit_distance >= 0.0)
    {
        distance_bits = asuint(payload.hit_distance);
        instance_index = payload.instance_index;
        TracedInstance instance = instances[instance_index];
        if (instance.has_history != 0u)
        {
            float4 object_point = float4(payload.object_position, 1.0);
            float3 previous_world = float3(
                dot(instance.previous_rows[0], object_point),
                dot(instance.previous_rows[1], object_point),
                dot(instance.previous_rows[2], object_point)
            );
            float4 previous_clip = mul(
                view_block.previous_view_projection,
                float4(previous_world, 1.0)
            );
            if (previous_clip.w > 1e-6)
            {
                float2 previous_ndc = previous_clip.xy / previous_clip.w;
                float2 previous_pixel = float2(
                    previous_ndc.x * 0.5 + 0.5,
                    0.5 - previous_ndc.y * 0.5
                ) * float2(view_block.size);
                float2 motion = previous_pixel - (float2(pixel) + 0.5);
                if (all(isfinite(motion)))
                {
                    uint x_bits = f32tof16(clamp(motion.x, -65504.0, 65504.0)) & 0xFFFFu;
                    uint y_bits = f32tof16(clamp(motion.y, -65504.0, 65504.0)) & 0xFFFFu;
                    motion_bits = x_bits | (y_bits << 16);
                }
            }
        }
    }

    uint flat_index = pixel.y * view_block.size.x + pixel.x;
    gbuffer_geometry_out[flat_index] = geometry;
    gbuffer_surface_out[flat_index] = uint4(
        distance_bits,
        instance_index,
        surface_word,
        motion_bits
    );
    gbuffer_previous_out[flat_index] = uint2(distance_bits, geometry.x);
}
