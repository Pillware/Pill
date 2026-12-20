// How far what a pixel shows moved since the frame before, in texture coordinates of the target.

// `last_from_clip` leads from this frame's clip space to the last one's. `viewport` is the part of
// the target the camera fills, in pixels: its corner, then its size.
struct MotionParams
{
    column_major float4x4 last_from_clip;
    column_major float4x4 last_view_projection;
    float4 viewport;
};

[[vk::binding(0, 2)]]
ConstantBuffer<MotionParams> params;

[[vk::binding(0, 3)]]
[Depth] DepthTexture2D depth_texture;

float2 target_size()
{
    uint width, height;
    depth_texture.GetDimensions(width, height);
    return float2(width, height);
}

float2 clip_position(float4 sv_position)
{
    float2 place = (sv_position.xy - params.viewport.xy) / params.viewport.zw;
    return float2(place.x * 2.0 - 1.0, 1.0 - place.y * 2.0);
}

// What the camera did not show yet counts as still.
float4 motion_since(float2 clip, float4 last_clip)
{
    if (last_clip.w <= 0.0)
    {
        return float4(0.0, 0.0, 0.0, 0.0);
    }
    float2 moved = clip - last_clip.xy / last_clip.w;
    float2 motion = moved * float2(0.5, -0.5) * params.viewport.zw / target_size();
    return float4(motion, 0.0, 0.0);
}
