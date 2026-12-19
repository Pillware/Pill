// What every traced pass shares: the payload a hit or miss writes, the frame's
// light block, the camera push block, the primary ray, the sky lookup and the
// single-light shading `lit_colour`.
//
// A ray generation stage includes this file and declares only its own output
// buffers. The hit and miss stages define `TRACE_PAYLOAD_ONLY` before including
// it, so they declare the payload alone. The shadow stage defines
// `TRACE_NO_SKY`, because it never leaves the scene.

struct HitPayload
{
    float3 position;
    float3 normal;
    float3 geometric_normal;
    float3 albedo;
    float3 emissive;
    float metallic;
    float roughness;
    // Negative when the ray reached nothing, which is what makes a pixel a miss.
    float hit_distance;
    // The object-space hit point and the instance that was hit, which the
    // primary G-buffer pass needs to reproject the hit into last frame.
    float3 object_position;
    uint instance_index;
};

// One instance's slice of the pools, and the material the hit shades with.
// The layout is the one `TracedInstance` declares in `reflection_pass.rs`.
struct TracedInstance
{
    uint vertex_offset;
    uint index_offset;
    uint2 padding;
    float4 base_color;
    float2 metallic_roughness;
    uint has_history;
    uint reserved;
    float3 emissive;
    uint reserved_emissive;
    // Last frame's three model rows, row-major; read only by the primary pass.
    float4 previous_rows[3];
};

[[vk::binding(2, 0)]]
StructuredBuffer<TracedInstance> instances;

// The surface's camera this frame and last, in the layout `TraceViewBlock`
// writes.
struct TraceViewParams
{
    column_major float4x4 inverse_view_projection;
    column_major float4x4 previous_view_projection;
    float4 previous_camera_position;
    uint2 size;
    uint2 reserved_view;
};

[[vk::binding(9, 0)]]
ConstantBuffer<TraceViewParams> view_block;

// Packs two values as 16-bit halves into one word, matching the role buffers'
// `uint2` layout.
uint pack_half_pair(float first, float second)
{
    return (f32tof16(first) & 0xFFFFu) | ((f32tof16(second) & 0xFFFFu) << 16);
}

// Packs four values as two `uint2` words, the layout the role buffers share.
uint2 pack_traced_radiance(float4 values)
{
    return uint2(
        pack_half_pair(values.x, values.y),
        pack_half_pair(values.z, values.w)
    );
}

// Octahedral normal packing into two 16-bit halves, shared by the primary pass
// and the passes that read what it wrote.
uint encode_octahedral(float3 n)
{
    float length = abs(n.x) + abs(n.y) + abs(n.z);
    n = length > 0.0 ? n / length : float3(0.0, 0.0, 1.0);
    if (n.z < 0.0)
    {
        float2 sign_xy = float2(n.x >= 0.0 ? 1.0 : -1.0, n.y >= 0.0 ? 1.0 : -1.0);
        n.xy = (1.0 - abs(n.yx)) * sign_xy;
    }
    float2 encoded = n.xy * 0.5 + 0.5;
    return (f32tof16(encoded.x) & 0xFFFFu) | ((f32tof16(encoded.y) & 0xFFFFu) << 16);
}

float3 decode_octahedral(uint packed)
{
    float2 encoded = float2(
        f16tof32(packed & 0xFFFFu),
        f16tof32(packed >> 16)
    );
    float2 e = encoded * 2.0 - 1.0;
    float3 n = float3(e.x, e.y, 1.0 - abs(e.x) - abs(e.y));
    if (n.z < 0.0)
    {
        float2 sign_xy = float2(n.x >= 0.0 ? 1.0 : -1.0, n.y >= 0.0 ? 1.0 : -1.0);
        n.xy = (1.0 - abs(n.yx)) * sign_xy;
    }
    return normalize(n);
}

static const uint NO_HISTORY_MOTION_BITS = 0x7FFF7FFFu;

#ifndef TRACE_PAYLOAD_ONLY

// The scene's top-level structure.
[[vk::binding(0, 0)]]
RaytracingAccelerationStructure scene;

// One directional light as the light block writes it, four of them, then the
// summed ambient light and the counts: the layout of `TraceFrameBlock`.
struct TracedDirectionalLight
{
    float3 direction;
    float intensity;
    float3 colour;
    float casts_shadows;
};

struct TraceSettings
{
    float sun_angular_radius_degrees;
    float ray_bias;
    float temporal_feedback;
    float firefly_clamp;
    uint shadow_rays_per_light;
    uint shadow_lights_per_frame;
    uint indirect_rays_per_pixel;
    uint reflection_rays_per_pixel;
    uint denoise_radius;
    uint reserved_0;
    uint reserved_1;
    uint reserved_2;
};

struct TraceFrameParams
{
    TracedDirectionalLight directional[4];
    float4 ambient;
    uint4 counts;
    TraceSettings settings;
    uint casting_mask;
    uint casting_count;
    uint frame_sequence;
    uint traced_mask;
    float reference_radiance;
    uint reserved_light_0;
    uint reserved_light_1;
    uint reserved_light_2;
};

[[vk::binding(7, 0)]]
ConstantBuffer<TraceFrameParams> frame_lights;

// The surface's camera in the frame the pixels belong to, and how many pixels
// there are.
struct TracePush
{
    column_major float4x4 inverse_view_projection;
    uint width;
    uint height;
};

[[vk::push_constant]]
ConstantBuffer<TracePush> push;

static const float MAXIMUM_RAY_DISTANCE = 10000.0;

// The R2 low-discrepancy sequence in the unit square: the bounce sampling of
// one frame is a shifted set of the same sequence, so the temporal blend sees
// new directions every frame.
float2 r2_sequence(uint index)
{
    const float golden_ratio = 1.324717957244746;
    float first_step = 1.0 / golden_ratio;
    float second_step = first_step * first_step;
    float n = float(index);
    return float2(
        frac(0.5 + n * first_step),
        frac(0.5 + n * second_step)
    );
}

// The per-pixel rotation in radians: interleaved gradient noise of the pixel
// shifted by the frame index, turned into a full turn.
float interleaved_gradient_rotation(uint2 pixel, uint frame_index)
{
    float x = float(pixel.x) + float(frame_index % 64u) * 5.588238;
    float y = float(pixel.y) + float(frame_index % 64u) * 3.141593;
    float noise = frac(52.982918 * frac(0.06711056 * x + 0.00583715 * y));
    return noise * 6.28318530718;
}

// A direction inside the cone of half-angle `cos_theta_max` around `axis`,
// sampled uniformly over the disc from `u1` and `u2` with `rotation` added to
// the azimuth.
float3 cone_direction(float3 axis, float cos_theta_max, float u1, float u2, float rotation)
{
    float3 direction = normalize(axis);
    float3 helper = abs(direction.y) < 0.999
        ? float3(0.0, 1.0, 0.0)
        : float3(1.0, 0.0, 0.0);
    float3 tangent = normalize(cross(helper, direction));
    float3 bitangent = cross(direction, tangent);
    float cos_theta = lerp(cos_theta_max, 1.0, saturate(u1));
    float sin_theta = sqrt(max(1.0 - cos_theta * cos_theta, 0.0));
    float phi = 6.28318530718 * u2 + rotation;
    return normalize(
        tangent * (sin_theta * cos(phi))
        + bitangent * (sin_theta * sin(phi))
        + direction * cos_theta
    );
}

float sun_disc_cos_theta_max()
{
    float radius = clamp(frame_lights.settings.sun_angular_radius_degrees, 0.0, 5.0);
    return cos(radians(radius));
}

// Pushes a secondary ray's origin off a surface along its geometric normal by
// an offset scaled to the floating-point precision of the position, so the ray
// cannot re-hit the triangle it left at any scene scale. `ray_bias` multiplies
// the offset.
float3 offset_ray_origin(float3 position, float3 geometric_normal)
{
    const float origin = 1.0 / 32.0;
    const float float_scale = 1.0 / 65536.0;
    const int int_scale = 256;
    int3 normal_i = int3(int_scale * geometric_normal);
    float3 position_i = float3(
        asfloat(asint(position.x) + ((position.x < 0.0) ? -normal_i.x : normal_i.x)),
        asfloat(asint(position.y) + ((position.y < 0.0) ? -normal_i.y : normal_i.y)),
        asfloat(asint(position.z) + ((position.z < 0.0) ? -normal_i.z : normal_i.z))
    );
    float3 offset_position = float3(
        abs(position.x) < origin ? position.x + float_scale * geometric_normal.x : position_i.x,
        abs(position.y) < origin ? position.y + float_scale * geometric_normal.y : position_i.y,
        abs(position.z) < origin ? position.z + float_scale * geometric_normal.z : position_i.z
    );
    return position + (offset_position - position) * frame_lights.settings.ray_bias;
}

// The camera ray through the centre of one pixel.
RayDesc primary_ray(uint2 pixel)
{
    float2 size = float2(view_block.size);
    float2 ndc = (float2(pixel) + 0.5) / size * 2.0 - 1.0;
    ndc.y = -ndc.y;
    float4 near_point = mul(view_block.inverse_view_projection, float4(ndc, 0.0, 1.0));
    float4 far_point = mul(view_block.inverse_view_projection, float4(ndc, 1.0, 1.0));
    float3 origin = near_point.xyz / near_point.w;
    float3 direction = normalize(far_point.xyz / far_point.w - origin);

    RayDesc ray;
    ray.Origin = origin;
    ray.Direction = direction;
    ray.TMin = 0.0;
    ray.TMax = MAXIMUM_RAY_DISTANCE;
    return ray;
}

#ifndef TRACE_NO_SKY
static const float SKY_PI = 3.14159265359;
// What a ray that left the scene returns when the frame has no sky and no
// ambient light, so a metal pointed at nothing is not a black hole.
static const float3 SKY_COLOUR = float3(0.045, 0.06, 0.085);

// The panorama's texels, and how the sky pass draws them. The texels arrive as
// the image's own `Rgba16Float` values, two `u32`s per texel, because a traced
// pass's descriptor set has no sampler and no image view to give.
[[vk::binding(5, 0)]]
StructuredBuffer<uint2> sky_texels;

struct SkyParameters
{
    // x = exposure, yzw = the tint.
    float4 exposure_and_tint;
    // x and y = the panorama's size in texels, z = its rotation in degrees,
    // w = 1 when a panorama is bound.
    float4 size_and_rotation;
};

[[vk::binding(6, 0)]]
ConstantBuffer<SkyParameters> sky;

// One texel of the panorama, decoded from the two 16-bit halves each channel
// takes in an `Rgba16Float` image.
float3 sky_texel(uint2 texel)
{
    uint2 size = uint2(sky.size_and_rotation.xy);
    texel = min(texel, size - 1);
    uint2 bits = sky_texels[texel.y * size.x + texel.x];
    return float3(
        f16tof32(bits.x & 0x0000FFFF),
        f16tof32(bits.x >> 16),
        f16tof32(bits.y & 0x0000FFFF)
    );
}

// The panorama's radiance looking along a direction, read the way the sky
// shader reads it: turned by the sky's rotation, sampled bilinearly, then
// scaled by the exposure and tint the sky pass draws it with.
float3 panorama_radiance(float3 direction)
{
    float angle = radians(sky.size_and_rotation.z);
    float cosine = cos(angle);
    float sine = sin(angle);
    float3 turned = normalize(float3(
        cosine * direction.x + sine * direction.z,
        direction.y,
        -sine * direction.x + cosine * direction.z
    ));

    float u = 0.5 + atan2(turned.x, -turned.z) / (2.0 * SKY_PI);
    float v = 0.5 - asin(clamp(turned.y, -1.0, 1.0)) / SKY_PI;

    float2 size = sky.size_and_rotation.xy;
    float2 position = float2(u * size.x - 0.5, v * size.y - 0.5);
    float2 base = floor(position);
    float2 fraction = position - base;
    int width = (int)size.x;
    int height = (int)size.y;
    // Columns wrap around the panorama's seam; rows clamp at the poles, where
    // a direction above or below the image would read outside it.
    int left = (int)base.x;
    left = left < 0 ? left + width : left;
    int right = left + 1 >= width ? left + 1 - width : left + 1;
    int top = clamp((int)base.y, 0, height - 1);
    int bottom = min(top + 1, height - 1);

    float3 upper = lerp(
        sky_texel(uint2(left, top)),
        sky_texel(uint2(right, top)),
        fraction.x
    );
    float3 lower = lerp(
        sky_texel(uint2(left, bottom)),
        sky_texel(uint2(right, bottom)),
        fraction.x
    );
    return lerp(upper, lower, fraction.y)
        * sky.exposure_and_tint.x
        * sky.exposure_and_tint.yzw;
}

// What a ray that leaves the scene returns: the sky along its direction, or the
// flat ambient colour when the frame stands in no sky.
float3 sky_radiance(float3 direction)
{
    if (sky.size_and_rotation.w < 0.5)
    {
        return dot(frame_lights.ambient.rgb, float3(1.0, 1.0, 1.0)) > 0.0
            ? frame_lights.ambient.rgb
            : SKY_COLOUR;
    }
    return panorama_radiance(direction);
}
#endif

#ifndef TRACE_PRIMARY_PASS
// The primary G-buffer the prepass wrote: the packed geometry and surface
// records, read by every pass that shades or bounces from the primary hit.
[[vk::binding(10, 0)]]
StructuredBuffer<uint2> gbuffer_geometry;

[[vk::binding(11, 0)]]
StructuredBuffer<uint4> gbuffer_surface;

// Rebuilds the primary hit from the G-buffer, along the same pixel-centre ray
// the prepass traced, so no secondary pass traces a camera ray of its own.
HitPayload load_primary_hit(uint2 pixel, out RayDesc primary_ray_desc)
{
    primary_ray_desc = primary_ray(pixel);
    uint flat_index = pixel.y * view_block.size.x + pixel.x;
    uint2 geometry = gbuffer_geometry[flat_index];
    uint4 surface = gbuffer_surface[flat_index];
    float distance = asfloat(surface.x);

    HitPayload payload;
    payload.position = float3(0.0, 0.0, 0.0);
    payload.normal = float3(0.0, 1.0, 0.0);
    payload.geometric_normal = float3(0.0, 1.0, 0.0);
    payload.albedo = float3(0.0, 0.0, 0.0);
    payload.emissive = float3(0.0, 0.0, 0.0);
    payload.metallic = 0.0;
    payload.roughness = 1.0;
    payload.hit_distance = distance;
    payload.object_position = float3(0.0, 0.0, 0.0);
    payload.instance_index = 0xFFFFFFFFu;
    if (distance >= 0.0)
    {
        uint instance_index = surface.y;
        TracedInstance instance = instances[instance_index];
        payload.position = primary_ray_desc.Origin + primary_ray_desc.Direction * distance;
        payload.normal = decode_octahedral(geometry.x);
        payload.geometric_normal = decode_octahedral(geometry.y);
        payload.albedo = instance.base_color.rgb;
        payload.emissive = instance.emissive;
        payload.roughness = f16tof32(surface.z & 0xFFFFu);
        payload.metallic = f16tof32(surface.z >> 16);
        payload.instance_index = instance_index;
    }
    return payload;
}
#endif

// Filament's GGX distribution and height-correlated Smith visibility, and
// Burley diffuse, the same BRDF the fragment stage uses.
static const float TRACE_PI = 3.14159265359;

float trace_distribution_ggx(float3 normal, float3 halfway, float roughness)
{
    float a = max(roughness * roughness, 0.0025);
    float a2 = a * a;
    float n_dot_h = max(dot(normal, halfway), 0.0);
    float denominator = (n_dot_h * n_dot_h * (a2 - 1.0) + 1.0);
    return a2 / (TRACE_PI * denominator * denominator + 1e-7);
}

float trace_visibility_smith_ggx(float n_dot_v, float n_dot_l, float roughness)
{
    float a = roughness * roughness;
    float a2 = a * a;
    float gv = n_dot_l * sqrt(n_dot_v * n_dot_v * (1.0 - a2) + a2);
    float gl = n_dot_v * sqrt(n_dot_l * n_dot_l * (1.0 - a2) + a2);
    return 0.5 / (gv + gl + 1e-7);
}

float3 trace_fresnel_schlick(float cosine, float3 f0)
{
    return f0 + (float3(1.0, 1.0, 1.0) - f0) * pow(1.0 - cosine, 5.0);
}

float3 trace_diffuse_burley(
    float n_dot_v, float n_dot_l, float l_dot_h, float roughness, float3 albedo
)
{
    float f90 = 0.5 + 2.0 * roughness * l_dot_h * l_dot_h;
    float light_scatter = 1.0 + (f90 - 1.0) * pow(1.0 - n_dot_l, 5.0);
    float view_scatter = 1.0 + (f90 - 1.0) * pow(1.0 - n_dot_v, 5.0);
    return albedo * (light_scatter * view_scatter / TRACE_PI);
}

float3 trace_accumulate_light(
    float3 normal, float3 view, float3 f0, float3 albedo, float roughness, float metallic,
    float3 light_direction, float3 light_colour, float intensity
)
{
    float3 l = normalize(-light_direction);
    float3 h = normalize(view + l);
    float n_dot_v = max(dot(normal, view), 1e-4);
    float n_dot_l = max(dot(normal, l), 0.0);
    float l_dot_h = max(dot(l, h), 0.0);
    if (n_dot_l <= 0.0)
    {
        return float3(0.0, 0.0, 0.0);
    }
    float3 radiance = light_colour * intensity;
    float d = trace_distribution_ggx(normal, h, roughness);
    float visibility = trace_visibility_smith_ggx(n_dot_v, n_dot_l, roughness);
    float3 f = trace_fresnel_schlick(l_dot_h, f0);
    float3 specular = d * visibility * f;
    float3 kd = (float3(1.0, 1.0, 1.0) - f) * (1.0 - metallic);
    return (kd * trace_diffuse_burley(n_dot_v, n_dot_l, l_dot_h, roughness, albedo) + specular)
        * radiance * n_dot_l;
}

// Caps a secondary sample's luminance at the setting's multiple of the frame's
// reference radiance, so a bright bounce hit cannot leave a firefly.
float3 clamp_firefly(float3 colour)
{
    float luminance = dot(colour, float3(0.2126, 0.7152, 0.0722));
    float maximum = max(
        frame_lights.reference_radiance * frame_lights.settings.firefly_clamp,
        1e-4
    );
    if (luminance > maximum)
    {
        return colour * (maximum / luminance);
    }
    return colour;
}

// Shades one secondary hit: every directional light with diffuse, specular and
// emissive, a shadow ray for each casting light, and the ambient term.
float3 shade_secondary_hit(HitPayload hit, float3 view_direction)
{
    float3 normal = normalize(hit.normal);
    float3 view = normalize(view_direction);
    float3 f0 = lerp(float3(0.04, 0.04, 0.04), hit.albedo, hit.metallic);
    float3 direct = float3(0.0, 0.0, 0.0);
    uint light_count = frame_lights.counts.x;
    for (uint light_index = 0u; light_index < light_count; ++light_index)
    {
        TracedDirectionalLight light = frame_lights.directional[light_index];
        float visibility = 1.0;
        if ((frame_lights.casting_mask & (1u << light_index)) != 0u)
        {
            float2 sequence = r2_sequence(
                frame_lights.frame_sequence * 16u + light_index * 4u + 3u
            );
            float rotation = interleaved_gradient_rotation(
                uint2(uint(abs(hit.position.x) * 97.0), uint(abs(hit.position.z) * 97.0)),
                frame_lights.frame_sequence
            );
            RayDesc shadow_ray;
            shadow_ray.Origin = offset_ray_origin(hit.position, hit.geometric_normal);
            shadow_ray.Direction = cone_direction(
                normalize(light.direction),
                sun_disc_cos_theta_max(),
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
            visibility = shadow_payload.hit_distance >= 0.0 ? 0.0 : 1.0;
        }
        direct += trace_accumulate_light(
            normal,
            view,
            f0,
            hit.albedo,
            hit.roughness,
            hit.metallic,
            -light.direction,
            light.colour,
            light.intensity
        ) * visibility;
    }
    float3 ambient = hit.albedo * frame_lights.ambient.rgb;
    return direct + ambient + hit.emissive;
}

#endif
