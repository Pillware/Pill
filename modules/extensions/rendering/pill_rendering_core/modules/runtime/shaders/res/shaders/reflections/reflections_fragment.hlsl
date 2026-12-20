// Reflections of what the camera sees. Each pixel follows its mirrored ray through the depth
// buffer: even steps on the surface, then bisection where the ray goes behind something. After
// Bevy's `ssr/raymarch.wesl` by Tomasz Stachowiak, with the mirror direction alone.
#include "pbr_surface.hlsl"
#include "octahedral.hlsl"
#include "view_distance.hlsl"

// `viewport` is the camera's part of the surface in pixels: a corner and a size.
struct ReflectionsParams
{
    float4 distance_unpack;
    float4 viewport;
    float  thickness;
    float  steps;
    float  refinements;
    float  edge_fade;
    float  sharpest;
    float  roughest;
    float  is_on;
    float  is_alone;
};

[[vk::binding(0, 2)]] ConstantBuffer<ReflectionsParams> params;

[[vk::binding(0, 3)]] Texture2D      color_texture;
[[vk::binding(1, 3)]] Texture2D      normal_texture;
[[vk::binding(2, 3)]] Texture2D      reflectance_texture;
[[vk::binding(3, 3)]] DepthTexture2D depth_texture;

// The least a ray rises from the surface it starts on.
static const float LEAST_RISE = 0.05;

int2 inside(int2 pixel)
{
    int2 first = int2(params.viewport.xy);
    return clamp(pixel, first, first + int2(params.viewport.zw) - 1);
}

float2 pixel_at(float2 clip)
{
    return params.viewport.xy + (clip * float2(0.5, -0.5) + 0.5) * params.viewport.zw;
}

float2 clip_at(float2 pixel)
{
    return ((pixel - params.viewport.xy) / params.viewport.zw - 0.5) * float2(2.0, -2.0);
}

float distance_at(int2 pixel)
{
    return view_distance(params.distance_unpack, depth_texture.Load(int3(inside(pixel), 0)));
}

float3 world_at(int2 pixel)
{
    pixel = inside(pixel);
    float3 clip = float3(clip_at(float2(pixel) + 0.5), depth_texture.Load(int3(pixel, 0)));
    float4 world = mul(camera.camera_inverse_view_projection, float4(clip, 1.0));
    return world.xyz / world.w;
}

// The way the surface itself faces, from the nearer neighbour on each axis.
float3 flat_normal(int2 pixel, float3 position, float3 to_camera)
{
    float3 left = position - world_at(pixel - int2(1, 0));
    float3 right = world_at(pixel + int2(1, 0)) - position;
    float3 above = position - world_at(pixel - int2(0, 1));
    float3 below = world_at(pixel + int2(0, 1)) - position;
    // At the border a neighbour is the pixel itself.
    bool takes_right = !any(left != 0.0) || (any(right != 0.0) && dot(right, right) < dot(left, left));
    bool takes_below = !any(above != 0.0) || (any(below != 0.0) && dot(below, below) < dot(above, above));
    float3 normal = normalize(cross(takes_right ? right : left, takes_below ? below : above));
    return dot(normal, to_camera) < 0.0 ? -normal : normal;
}

// A point of a ray against the surface behind its pixel. `ahead` is below 0 once the ray is behind
// that surface, and `behind` is how far.
struct RayPoint
{
    float ahead;
    float behind;
};

// The surface is taken both as steps and as a slope between pixels, and the ray is behind it when
// it is behind both.
RayPoint ray_point(float3 clip)
{
    float2 corner = pixel_at(clip.xy) - 0.5;
    int2 first = int2(floor(corner));
    float2 share = corner - float2(first);
    float4 around = float4(
        distance_at(first),
        distance_at(first + int2(1, 0)),
        distance_at(first + int2(0, 1)),
        distance_at(first + int2(1, 1))
    );
    float slope = lerp(
        lerp(around.x, around.y, share.x),
        lerp(around.z, around.w, share.x),
        share.y
    );
    float2 row = share.y < 0.5 ? around.xy : around.zw;
    float step_distance = share.x < 0.5 ? row.x : row.y;
    float ray_distance = view_distance(params.distance_unpack, clip.z);

    RayPoint found;
    found.ahead = max(step_distance, slope) * (1.0 + 1e-5) - ray_distance;
    found.behind = ray_distance - min(step_distance, slope);
    return found;
}

// Where along the ray it meets a surface, or -1. The thickness is tested on the refined point:
// tested on the even steps it would cut far reflections into bands.
float meeting_place(float3 start, float3 span, float first, int steps)
{
    float last_place = first;
    RayPoint last = ray_point(start + span * first);
    for (int index = 1; index <= steps; ++index)
    {
        float place = lerp(first, 1.0, float(index) / float(steps));
        RayPoint here = ray_point(start + span * place);
        if (here.ahead < 0.0 && last.ahead >= 0.0)
        {
            float near_place = last_place;
            float far_place = place;
            RayPoint near_point = last;
            RayPoint far_point = here;
            for (int refinement = 0; refinement < int(params.refinements); ++refinement)
            {
                float middle = 0.5 * (near_place + far_place);
                RayPoint middle_point = ray_point(start + span * middle);
                if (middle_point.ahead < 0.0)
                {
                    far_place = middle;
                    far_point = middle_point;
                }
                else
                {
                    near_place = middle;
                    near_point = middle_point;
                }
            }
            // A straight line between both ends, where that comes nearer than either.
            float crossing = near_point.ahead / (near_point.ahead - far_point.ahead);
            float line_place = lerp(near_place, far_place, crossing);
            RayPoint line_point = ray_point(start + span * line_place);
            if (abs(line_point.ahead) < min(near_point.ahead, -far_point.ahead))
            {
                far_place = line_place;
                far_point = line_point;
            }
            if (far_point.behind < params.thickness)
            {
                return far_place;
            }
        }
        last_place = place;
        last = here;
    }
    return -1.0;
}

// The light a pixel's ray finds, and how much of it counts.
float4 reflected_light(float3 start, float3 direction)
{
    // Where the ray goes on the screen, drawn out to the edge of what the camera sees.
    float4 along = mul(camera.camera_view_projection, float4(direction, 0.0));
    float3 span = along.xyz - start * along.w;
    span = select(abs(span) < 1e-8, float3(1e-8, 1e-8, 1e-8), span);
    float3 border = float3(
        span.x > 0.0 ? 1.0 : -1.0,
        span.y > 0.0 ? 1.0 : -1.0,
        span.z > 0.0 ? 1.0 : 0.0
    );
    float3 lengths = (border - start) / span;
    span *= min(min(lengths.x, lengths.y), lengths.z);

    // At least a pixel per step, and the first a pixel away so no surface mirrors itself.
    float pixels = length(pixel_at(start.xy + span.xy) - pixel_at(start.xy));
    int steps = int(max(2.0, min(params.steps, floor(pixels))));
    float place = meeting_place(start, span, min(1.0 / max(pixels, 1.0), 1.0), steps);
    if (place < 0.0)
    {
        return float4(0.0, 0.0, 0.0, 0.0);
    }
    float2 pixel = pixel_at(start.xy + span.xy * place);
    float2 screen = (pixel - params.viewport.xy) / params.viewport.zw;
    float2 to_border = min(screen, 1.0 - screen);
    float counts = smoothstep(0.0, max(params.edge_fade, 1e-4), min(to_border.x, to_border.y));
    return float4(color_texture.Load(int3(inside(int2(pixel)), 0)).rgb, counts);
}

[shader("fragment")]
float4 fs_main(float4 sv_position : SV_Position) : SV_TARGET0
{
    int2 pixel = int2(sv_position.xy);
    float4 color = color_texture.Load(int3(pixel, 0));
    color.rgb *= 1.0 - params.is_alone;
    float depth = depth_texture.Load(int3(pixel, 0));
    if (params.is_on == 0.0 || depth >= 1.0)
    {
        return color;
    }
    float3 packed = normal_texture.Load(int3(pixel, 0)).xyz;
    float3 normal = octahedral_decode(packed.xy);
    float roughness = packed.z;
    float3 position = world_at(pixel);
    float3 to_camera = normalize(camera.camera_position - position);
    float3 direction = reflect(-to_camera, normal);

    float3 light = mirrored_ambient_light(direction, roughness)
        * mirrored_light_share(sv_position);
    if (roughness < params.roughest)
    {
        // A normal map can mirror a ray into the surface it starts on.
        float3 facing = flat_normal(pixel, position, to_camera);
        float rise = dot(direction, facing);
        float3 ray = normalize(direction + max(LEAST_RISE - rise, 0.0) * facing);
        float4 found = reflected_light(float3(clip_at(sv_position.xy), depth), ray);
        float counts = found.a * (1.0 - smoothstep(params.sharpest, params.roughest, roughness));
        light = lerp(light, found.rgb, counts);
    }
    light *= reflectance_texture.Load(int3(pixel, 0)).rgb * (1.0 - fog_share(position));
    return float4(storable_light(color.rgb + light), color.a);
}
