// Reflection ray generation: one pixel per dispatch, a primary ray from the
// surface camera, then the reflected colour of whatever it hits.
//
// The buffer this stage writes has one value per pixel of the surface: the
// colour the hit point reflects toward the camera. The PBR fragment mixes it
// into its own specular term by the surface's metallic and roughness, so a
// matte dielectric surface changes by nothing and a smooth metal shows the
// corridor.
//
// The primary ray is the same one `shadow_raygen.hlsl` casts, because both
// passes run before the surface's geometry and read nothing the raster passes
// produce. What differs is what happens at the hit: the closest-hit reports the
// hit's position, normal and material in the payload, and this stage lights it
// and traces its own shadow ray, so the ray tracing pipeline never needs to
// recurse.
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
// What a ray that left the scene reflects: the clear colour the frame is drawn
// over, so a metal pointed at the sky does not read as a black hole.
static const float3 SKY_COLOUR = float3(0.045, 0.06, 0.085);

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

    float3 colour = SKY_COLOUR;
    if (primary_payload.hit_distance >= 0.0)
    {
        // The hit's own shadow ray: the mask the shadow pass writes belongs to
        // this pixel's camera ray, and the reflected hit is somewhere else.
        RayDesc shadow_ray;
        shadow_ray.Origin = primary_payload.position;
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

        // Lambert under the scene's first directional light and its ambient
        // light: the shading the PBR surface draws, without the specular half,
        // which is what the reflection itself is for.
        float3 normal = normalize(primary_payload.normal);
        float cosine = saturate(dot(normal, normalize(push.key_direction)));
        float3 radiance = push.key_colour * push.key_intensity;
        float3 direct = primary_payload.albedo * radiance * cosine * visibility;
        float3 ambient = primary_payload.albedo * push.ambient;
        colour = direct + ambient;
    }

    // The fourth value says whether the ray reached geometry: the lit shaders
    // read the three colours and ignore it, and the engine's evidence line
    // counts it, so a picture with no reflections is distinguishable from one
    // whose rays all left the scene.
    bool reached = primary_payload.hit_distance >= 0.0;
    reflection[pixel.y * push.width + pixel.x] = float4(colour, reached ? 1.0 : 0.0);
}
