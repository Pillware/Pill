// Indirect lighting ray generation: one pixel per dispatch, the camera ray, the
// surface it finds, and a small set of rays leaving that surface into the
// hemisphere above it.
//
// Two values are written per pixel. The first is the incoming radiance the
// hemisphere bounced back, averaged over the rays: a ray that meets geometry
// reports that hit's lit colour, a ray that leaves the scene reports the sky.
// The second is how much of that light reaches the surface: the fraction of
// the rays that were not blocked close by.
//
// The rays are cosine-weighted, which is what makes the average the quantity
// the lit shader wants: with `r = sqrt(u)` and `theta = 2 pi v`, the estimator
// is the mean incoming radiance, and a diffuse surface reflects its albedo
// times that mean. A white furnace therefore comes out equal to the albedo.
//
// The closest-hit and miss stages are the reflection pass's: the payload is the
// same hit report, and the bindings they read (0, 2, 3 and 4) are at the same
// numbers here. The lights arrive in the dispatch's push constants for the same
// reason the reflection pass carries them there: this set is built by hand, and
// a push range needs no buffer to be kept alive across frames.

struct ReflectionPayload
{
    float3 position;
    float3 normal;
    float3 albedo;
    float metallic;
    float roughness;
    // Negative when the ray reached nothing, which is what makes a pixel a miss.
    float hit_distance;
};

// The scene's top-level structure, the two buffers this dispatch fills, and the
// sky a ray that leaves the scene returns.
[[vk::binding(0, 0)]]
RaytracingAccelerationStructure scene;

// Four values per pixel: the outgoing radiance average (rgb) and the primary
// hit's distance in metres (a), negative when the primary ray missed.
[[vk::binding(1, 0)]]
RWStructuredBuffer<float4> indirect_diffuse;

// Two values per pixel: the occlusion (x, 1 open and 0 blocked) and the primary
// hit's distance in metres (y), negative when the primary ray missed.
[[vk::binding(5, 0)]]
RWStructuredBuffer<float2> occlusion;

[[vk::binding(6, 0)]]
StructuredBuffer<uint2> sky_texels;

struct SkyParameters
{
    // x = exposure, yzw = the tint.
    float4 exposure_and_tint;
    // x and y = the panorama's size in texels, z = its rotation in degrees,
    // w = 1 when a panorama is bound.
    float4 size_and_rotation;
};

[[vk::binding(7, 0)]]
ConstantBuffer<SkyParameters> sky;

// The surface's camera in the frame the pixels belong to, and how many pixels
// there are.
struct IndirectPush
{
    column_major float4x4 inverse_view_projection;
    uint width;
    uint height;
    uint2 reserved;

    // The unit vector from a surface toward the first directional light, and
    // that light's brightness.
    float3 key_direction;
    float  key_intensity;
    // The light's colour.
    float3 key_colour;
    float  key_reserved;
    // The scene's summed ambient light, already colour times intensity.
    float3 ambient;
    float  ambient_reserved;
};

[[vk::push_constant]]
ConstantBuffer<IndirectPush> push;

static const float MAXIMUM_RAY_DISTANCE = 10000.0;
static const float SHADOW_RAY_BACK_OFF = 0.002;
static const float SHADOW_RAY_MINIMUM_DISTANCE = 0.001;
static const float SKY_PI = 3.14159265359;
// The colour a frame with no sky and no ambient light leaves a miss with, so a
// pixel facing nothing is not a black hole.
static const float3 SKY_COLOUR = float3(0.045, 0.06, 0.085);

// How many rays leave each primary hit. A 2x2 stratified set over the
// hemisphere: the set is small on purpose, and the lit shader spreads it over
// a depth-weighted neighbourhood.
static const uint INDIRECT_RAY_COUNT = 4u;
// How far a bounce ray may travel and still count as occlusion: a ray that hits
// something closer than this is a crease the surface sits in, not a surface
// lighting it.
static const float OCCLUSION_DISTANCE = 1.0;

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
        return dot(push.ambient, float3(1.0, 1.0, 1.0)) > 0.0
            ? push.ambient
            : SKY_COLOUR;
    }
    return panorama_radiance(direction);
}

// The colour one bounce hit contributes: Lambert under the scene's first
// directional light and its ambient light, with the hit's own shadow ray
// deciding whether that light reaches it.
//
// The shadow mask the shadow pass writes belongs to the camera ray's pixel and
// the bounce hit is somewhere else, so the hit needs its own shadow ray. The
// specular half is left out: the bounce is diffuse light, and the surface's
// own reflection term is what carries the specular part.
float3 lit_colour(ReflectionPayload hit)
{
    // The shadow ray starts off the surface it is shadowing, along that
    // surface's own normal: starting at the hit point itself lets the ray
    // re-hit the triangle it came from, which shadows the point at random and
    // speckles the picture.
    RayDesc shadow_ray;
    shadow_ray.Origin = hit.position + normalize(hit.normal) * SHADOW_RAY_BACK_OFF;
    shadow_ray.Direction = normalize(push.key_direction);
    shadow_ray.TMin = SHADOW_RAY_MINIMUM_DISTANCE;
    shadow_ray.TMax = MAXIMUM_RAY_DISTANCE;

    ReflectionPayload shadow_payload;
    shadow_payload.position = float3(0.0, 0.0, 0.0);
    shadow_payload.normal = float3(0.0, 1.0, 0.0);
    shadow_payload.albedo = float3(0.0, 0.0, 0.0);
    shadow_payload.metallic = 0.0;
    shadow_payload.roughness = 1.0;
    shadow_payload.hit_distance = -1.0;
    TraceRay(
        scene,
        RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH | RAY_FLAG_FORCE_OPAQUE,
        0xFF,
        0,
        1,
        0,
        shadow_ray,
        shadow_payload
    );
    float visibility = shadow_payload.hit_distance >= 0.0 ? 0.0 : 1.0;

    float3 normal = normalize(hit.normal);
    float cosine = saturate(dot(normal, normalize(push.key_direction)));
    float3 radiance = push.key_colour * push.key_intensity;
    float3 direct = hit.albedo * radiance * cosine * visibility;
    float3 ambient = hit.albedo * push.ambient;
    return direct + ambient;
}

[shader("raygeneration")]
void raygen_main()
{
    uint2 pixel = DispatchRaysIndex().xy;

    float2 ndc = (float2(pixel) + 0.5) / float2(push.width, push.height) * 2.0 - 1.0;
    ndc.y = -ndc.y;
    float4 near_point = mul(push.inverse_view_projection, float4(ndc, 0.0, 1.0));
    float4 far_point = mul(push.inverse_view_projection, float4(ndc, 1.0, 1.0));
    float3 origin = near_point.xyz / near_point.w;
    float3 direction = normalize(far_point.xyz / far_point.w - origin);

    RayDesc primary_ray;
    primary_ray.Origin = origin;
    primary_ray.Direction = direction;
    primary_ray.TMin = 0.0;
    primary_ray.TMax = MAXIMUM_RAY_DISTANCE;

    ReflectionPayload primary_payload;
    primary_payload.position = float3(0.0, 0.0, 0.0);
    primary_payload.normal = float3(0.0, 1.0, 0.0);
    primary_payload.albedo = float3(0.0, 0.0, 0.0);
    primary_payload.metallic = 0.0;
    primary_payload.roughness = 1.0;
    primary_payload.hit_distance = -1.0;
    TraceRay(
        scene,
        RAY_FLAG_FORCE_OPAQUE,
        0xFF,
        0,
        1,
        0,
        primary_ray,
        primary_payload
    );

    // A pixel the primary ray missed received no indirect light: the sky pass
    // draws it, and the negative distance tells the lit shader the pixel has no
    // surface.
    float4 diffuse = float4(0.0, 0.0, 0.0, -1.0);
    float2 occlusion_values = float2(1.0, -1.0);
    if (primary_payload.hit_distance >= 0.0)
    {
        float3 normal = normalize(primary_payload.normal);
        // An orthonormal basis around the hit normal, so the hemisphere can be
        // sampled in its own tangent space.
        float3 helper = abs(normal.y) < 0.999 ? float3(0.0, 1.0, 0.0) : float3(1.0, 0.0, 0.0);
        float3 tangent = normalize(cross(helper, normal));
        float3 bitangent = cross(normal, tangent);
        // A per-pixel rotation of the set, so the fixed pattern does not line
        // up with the pixel grid.
        float rotation = frac(sin(dot(float2(pixel), float2(12.9898, 78.233))) * 43758.5453)
            * (2.0 * SKY_PI);

        float3 radiance_sum = float3(0.0, 0.0, 0.0);
        float occlusion_sum = 0.0;
        for (uint sample_index = 0u; sample_index < INDIRECT_RAY_COUNT; ++sample_index)
        {
            // A 2x2 stratified set in cosine-weighted polar coordinates: the
            // centre of one cell of the grid per ray.
            uint2 cell = uint2(sample_index & 1u, sample_index >> 1u);
            float u = (float(cell.x) + 0.5) / 2.0;
            float v = (float(cell.y) + 0.5) / 2.0;
            float radius = sqrt(u);
            float angle = 2.0 * SKY_PI * v + rotation;
            float3 bounce_direction = normalize(
                tangent * (radius * cos(angle))
                + bitangent * (radius * sin(angle))
                + normal * sqrt(max(1.0 - u, 0.0))
            );

            RayDesc bounce_ray;
            bounce_ray.Origin = primary_payload.position + normal * SHADOW_RAY_BACK_OFF;
            bounce_ray.Direction = bounce_direction;
            bounce_ray.TMin = SHADOW_RAY_MINIMUM_DISTANCE;
            bounce_ray.TMax = MAXIMUM_RAY_DISTANCE;

            ReflectionPayload bounce_payload;
            bounce_payload.position = float3(0.0, 0.0, 0.0);
            bounce_payload.normal = float3(0.0, 1.0, 0.0);
            bounce_payload.albedo = float3(0.0, 0.0, 0.0);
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
                radiance_sum += lit_colour(bounce_payload);
                occlusion_sum += bounce_payload.hit_distance < OCCLUSION_DISTANCE ? 0.0 : 1.0;
            }
            else
            {
                radiance_sum += sky_radiance(bounce_direction);
                occlusion_sum += 1.0;
            }
        }

        float ray_count = float(INDIRECT_RAY_COUNT);
        diffuse = float4(
            radiance_sum / ray_count,
            primary_payload.hit_distance
        );
        occlusion_values = float2(occlusion_sum / ray_count, primary_payload.hit_distance);
    }

    uint flat_index = pixel.y * push.width + pixel.x;
    indirect_diffuse[flat_index] = diffuse;
    occlusion[flat_index] = occlusion_values;
}
