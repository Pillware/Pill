// Shared bind-group definitions used by every default shader. Edit here, not
// per-shader. The Rust-side counterparts live in the GPU module's own crate:
// `pill_renderer/src/resources/engine_parameters.rs` (EngineParams and
// LightParams) and `pill_renderer/src/resources/renderer_camera.rs`
// (CameraParams); any field change must be mirrored on both sides. The light
// layouts themselves are `pill_renderer_api::lights`, which both renderers
// read.

// `EngineParametersData` carries these two vectors, in this order. Every
// default stage declares them, so a project shader can read the surface size
// and the clock.
struct EngineParams
{
    // x and y = the surface's size in pixels, z and w = one over each.
    float4 frame_size;
    // x = seconds since the frame loop started, y = this frame's duration,
    // z = the frame's sequence number. w is unused.
    float4 time;
};

[[vk::binding(0, 0)]]
ConstantBuffer<EngineParams> engine;

// `FogParametersData` carries the fog a frame draws. It has a block of its own
// so fog can grow a model without changing the values every shader reads.
struct FogParams
{
    float3 color;
    float  density;
    // How wet the scene is: 0 dry, 1 in heavy rain.
    float  wetness;
};

[[vk::binding(2, 0)]]
ConstantBuffer<FogParams> fog;

struct CameraParams
{
    float3                camera_position;
    column_major float4x4 camera_view_projection;
    // Clip space back to world space: how a sky turns a pixel into a view
    // direction.
    column_major float4x4 camera_inverse_view_projection;
};

[[vk::binding(0, 1)]]
ConstantBuffer<CameraParams> camera;

// One directional light, as the light block carries it.
struct DirectionalLightData
{
    // The unit vector from a surface toward the light. A light shines along its
    // entity's forward axis, and the renderer sends the opposite, normalised.
    float3 direction;
    // Brightness, multiplied into the colour.
    float  intensity;

    // Linear RGB colour the light emits.
    float3 colour;
    // 1 when the light casts shadows, 0 when it does not.
    float  casts_shadows;
};

// Every light the frame is drawn with. The renderer fills it once per frame
// from the world's light components, so a scene is lit only by what it
// declares: with no light, every lit surface is black.
struct LightParams
{
    // The scene's directional lights; only the first `counts.x` carry a value.
    DirectionalLightData directional[4];

    // xyz is the summed ambient colour, w the summed ambient intensity.
    float4 ambient;

    // x is how many of `directional` are live; y, z and w are unused.
    uint4 counts;
};

[[vk::binding(1, 0)]]
ConstantBuffer<LightParams> lights;

// Light as a half float target can hold it. A brighter value would be stored as infinity,
// and blurring or scaling infinity gives NaN.
float3 storable_light(float3 light)
{
    return min(light, 65504.0);
}

static const float SKY_PI = 3.14159265359;

// A world direction turned by the sky's rotation. A positive angle swings the sky to the left.
float3 turn_sky(float3 direction, float degrees)
{
    float angle = radians(degrees);
    float cosine = cos(angle);
    float sine = sin(angle);
    return float3(
        cosine * direction.x + sine * direction.z,
        direction.y,
        -sine * direction.x + cosine * direction.z
    );
}

// Where a unit direction lands on a panorama: the rule `equirect_uv` states in Rust.
float2 equirect_uv(float3 direction)
{
    return float2(
        0.5 + atan2(direction.x, -direction.z) / (2.0 * SKY_PI),
        0.5 - asin(clamp(direction.y, -1.0, 1.0)) / SKY_PI
    );
}

// Corner `vertex_index` of the triangle a fullscreen pass draws: three vertices,
// no vertex buffer, no input struct.
//
// Oversized on purpose: the triangle covers the target without touching its
// edges, so no interpolation runs off the end of the visible area. Both
// fullscreen vertex stages in the crate draw through this, so where the corners
// are is stated once.
float2 fullscreen_triangle_corner(uint vertex_index)
{
    float2 corners[3] = {
        float2(-1.0, -3.0),
        float2( 3.0,  1.0),
        float2(-1.0,  1.0)
    };
    return corners[vertex_index];
}

// A mesh's point in the world, by the rows of its instance's matrix.
float4 instance_to_world(float4 row_0, float4 row_1, float4 row_2, float3 position)
{
    float4 point = float4(position, 1.0);
    return float4(dot(row_0, point), dot(row_1, point), dot(row_2, point), 1.0);
}
