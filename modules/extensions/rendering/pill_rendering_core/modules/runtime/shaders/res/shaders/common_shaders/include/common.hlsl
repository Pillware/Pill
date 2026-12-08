// Shared bind-group definitions used by every default shader. Edit here, not
// per-shader. The Rust-side counterparts live in the GPU module's own crate:
// `pill_renderer/src/resources/engine_parameters.rs` (EngineParams and
// LightParams) and `pill_renderer/src/resources/renderer_camera.rs`
// (CameraParams); any field change must be mirrored on both sides. The light
// layouts themselves are `pill_renderer_api::lights`, which both renderers
// read.

// `EngineParametersData` carries the fog pair and nothing else, in that order.
struct EngineParams
{
    float3 fog_color;
    float  fog_density;
};

[[vk::binding(0, 0)]]
ConstantBuffer<EngineParams> engine;

struct CameraParams
{
    float3                camera_position;
    column_major float4x4 camera_view_projection;
    // Clip space back to world space: how a skybox turns a pixel into a view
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
    // 1 when the ray traced shadow pass honours this light, 0 when it does not.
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
