// Reflection ray generation: one pixel per dispatch, the camera ray, the ray
// mirrored about the surface it finds, and the colour of whatever that lands
// on.
//
// The buffer this stage writes has one value per pixel of the surface: the
// colour the pixel reflects toward the camera. The PBR fragment mixes it into
// its own specular term by the surface's material, so a matte dielectric
// surface changes by nothing and a smooth metal shows the scene around it.
//
// The primary ray is the same one `shadow_raygen.hlsl` casts, because both
// passes run before the surface's geometry and read nothing the raster passes
// produce. What differs is what happens at the hit: the closest-hit reports the
// hit's position, normal and material in the payload, this stage mirrors the
// camera ray about that normal, traces the result, and lights what *that*
// second hit reports. Lighting the camera ray's own hit instead would store a
// copy of the surface's shading, which reads as no reflection at all.
//
// The stages beside it are `reflection_closesthit.hlsl` and
// `reflection_miss.hlsl`; `slangc` cooks each to its own `.spv`. The payload is
// declared in each stage because Slang compiles each on its own.
//
// The lights arrive in the dispatch's push constants rather than in the light
// block the raster shaders read: this pass's descriptor set is built by hand,
// and a push range needs no buffer to be kept alive across frames.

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

// The scene's top-level structure, and the colour this dispatch fills.
[[vk::binding(0, 0)]]
RaytracingAccelerationStructure scene;

[[vk::binding(1, 0)]]
RWStructuredBuffer<float4> reflection;

// The scene's sky, for a ray that leaves it: the panorama's texels, and how the
// sky pass draws them. The texels arrive as the image's own `Rgba16Float`
// values, two `u32`s per texel, because this pass's descriptor set is built by
// hand and has no sampler and no image view to give. A frame with no sky binds
// one texel and a zero size, and the flat colour below answers instead.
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

// The surface's camera in the frame the pixels belong to, and how many pixels
// there are.
struct ReflectionPush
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
ConstantBuffer<ReflectionPush> push;

static const float MAXIMUM_RAY_DISTANCE = 10000.0;
static const float SHADOW_RAY_BACK_OFF = 0.002;
static const float SHADOW_RAY_MINIMUM_DISTANCE = 0.001;
static const float SKY_PI = 3.14159265359;
// What a ray that left the scene reflects: the sky's own light, which is the
// ambient term the frame carries - the panorama's average radiance once a scene
// stands in a sky, and nothing else when it does not. The clear colour below is
// the answer for a frame with no sky and no ambient light, so a metal pointed at
// nothing is not a black hole.
static const float3 SKY_COLOUR = float3(0.045, 0.06, 0.085);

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
// scaled by the exposure and tint the sky pass draws it with. A reflection
// therefore shows the sky that is drawn behind the scene, not the image as it
// was stored.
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
    // Columns wrap around the panorama's seam; rows clamp at the poles, where a
    // direction above or below the image would read outside it.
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

// The colour one hit contributes: Lambert under the scene's first directional
// light and its ambient light, with the hit's own shadow ray deciding whether
// that light reaches it.
//
// The shadow mask the shadow pass writes belongs to the camera ray's pixel, and
// the hit a reflected ray finds is somewhere else, so the second hit needs its
// own shadow ray. The specular half is left out on purpose: it is what the
// reflection itself is for.
float3 lit_colour(ReflectionPayload hit)
{
    // The shadow ray starts off the surface it is shadowing, along that
    // surface's own normal: starting at the hit point itself lets the ray
    // re-hit the triangle it came from, which shadows the point at random and
    // speckles the whole picture.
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
        0,  // first shader binding table record
        1,  // record stride
        0,  // miss shader index
        primary_ray,
        primary_payload
    );

    // The camera ray found the surface the pixel shows; the colour this pixel
    // reflects comes from the ray mirrored about that surface, lit where it
    // lands. A camera ray that misses, or a reflected ray that leaves the
    // scene, sees the sky along its own direction.
    bool reached = false;
    float3 colour = sky_radiance(direction);
    if (primary_payload.hit_distance >= 0.0)
    {
        float3 normal = normalize(primary_payload.normal);
        RayDesc reflected_ray;
        reflected_ray.Origin = primary_payload.position + normal * SHADOW_RAY_BACK_OFF;
        reflected_ray.Direction = reflect(direction, normal);
        reflected_ray.TMin = SHADOW_RAY_MINIMUM_DISTANCE;
        reflected_ray.TMax = MAXIMUM_RAY_DISTANCE;

        ReflectionPayload reflected_payload;
        reflected_payload.position = float3(0.0, 0.0, 0.0);
        reflected_payload.normal = float3(0.0, 1.0, 0.0);
        reflected_payload.albedo = float3(0.0, 0.0, 0.0);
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

        reached = reflected_payload.hit_distance >= 0.0;
        colour = reached
            ? lit_colour(reflected_payload)
            : sky_radiance(reflected_ray.Direction);
    }

    // The fourth value says whether the reflected ray reached geometry: the lit
    // shaders read the three colours and ignore it, and the engine's evidence
    // line counts it, so a picture with no reflections is distinguishable from
    // one whose reflected rays all left the scene.
    reflection[pixel.y * push.width + pixel.x] = float4(colour, reached ? 1.0 : 0.0);
}
