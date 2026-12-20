// What the lit stages share: the vertex-to-fragment interface and the fog.
//
// Included by `common_shaders/default_vertex.hlsl`, and by both lit fragment
// stages (`pbr_pipeline` and `simple_pipeline`). Edit here - `pill_assets`
// re-cooks every stage that includes it.

#include "common.hlsl"

// The lit interface, declared once: the vertex stage returns it and every lit
// fragment stage takes it as its input, so the locations on both sides cannot
// drift apart and a field added here reaches both.
//
// The position rides in it because a vertex stage has to return one. A
// fragment stage that never reads it pays nothing for its presence: the cooked
// WGSL declares the builtin and no instruction touches it.
struct LitVaryings
{
    // The world position turned into tangent space, in which the lighting is
    // computed.
    [[vk::location(0)]] float3 tangent_space_position : TEXCOORD0;
    [[vk::location(1)]] float2 vertex_texture_coords : TEXCOORD1;
    [[vk::location(2)]] float3 TBN_tangent           : TEXCOORD2;
    [[vk::location(3)]] float3 TBN_bitangent         : TEXCOORD3;
    [[vk::location(4)]] float3 TBN_normal            : TEXCOORD4;
    [[vk::location(5)]] float3 world_position        : TEXCOORD5;

    float4 sv_position : SV_POSITION;
};

// Inverse of a 3x3 matrix, falling back to identity when it is singular.
float3x3 inverse_mat3(float3x3 m)
{
    float m00 = m[0][0]; float m01 = m[0][1]; float m02 = m[0][2];
    float m10 = m[1][0]; float m11 = m[1][1]; float m12 = m[1][2];
    float m20 = m[2][0]; float m21 = m[2][1]; float m22 = m[2][2];

    float det = m00 * (m11 * m22 - m12 * m21)
              - m01 * (m10 * m22 - m12 * m20)
              + m02 * (m10 * m21 - m11 * m20);

    if (abs(det) < 1e-6)
    {
        return float3x3(1, 0, 0,
                        0, 1, 0,
                        0, 0, 1);
    }

    float invDet = 1.0 / det;

    float3x3 inv;
    inv[0][0] =  (m11 * m22 - m12 * m21) * invDet;
    inv[0][1] = -(m01 * m22 - m02 * m21) * invDet;
    inv[0][2] =  (m01 * m12 - m02 * m11) * invDet;
    inv[1][0] = -(m10 * m22 - m12 * m20) * invDet;
    inv[1][1] =  (m00 * m22 - m02 * m20) * invDet;
    inv[1][2] = -(m00 * m12 - m02 * m10) * invDet;
    inv[2][0] =  (m10 * m21 - m11 * m20) * invDet;
    inv[2][1] = -(m00 * m21 - m01 * m20) * invDet;
    inv[2][2] =  (m00 * m11 - m01 * m10) * invDet;
    return inv;
}

// How much of a view over this distance is fog: exponential-squared, and exactly 0 at density 0.
float fog_over(float distance)
{
    return clamp(1.0 - exp(-fog.density * fog.density * distance * distance), 0.0, 1.0);
}

float fog_share(float3 world_position)
{
    return fog_over(length(camera.camera_position - world_position));
}

// Reads the camera itself: pill_shader_translator passes a function only what its own body names.
float3 apply_fog(float3 color, float3 world_position)
{
    float share = fog_over(length(camera.camera_position - world_position));
    return lerp(color, fog.color, share);
}
