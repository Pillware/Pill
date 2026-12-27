// What a lens and its film do to the finished picture: bowing, colour fringes, a grade, a vignette
// and grain.
#include "common.hlsl"

struct MaterialParams
{
    // Every value is its own slot so a material inspector can edit it by name,
    // and each is read at `.x`: the engine writes one 16-byte slot per
    // declared parameter, with the other three components as padding.
    //
    // x = barrel k1 (negative barrels, positive pincushions).
    float4 barrel_k1;
    // x = vignette strength.
    float4 vignette_strength;
    // x = how far red and blue split in the corners.
    float4 chromatic_aberration;
    // x = per-channel exponent of the grade.
    float4 gamma_red;
    float4 gamma_green;
    float4 gamma_blue;
    // x = where the grade's ramp starts and ends, then how much of it is mixed in. A ramp from 1
    // to 0 inverts the picture.
    float4 grade_edge0;
    float4 grade_edge1;
    float4 grade_mix;
    // x = grain amplitude.
    float4 grain_amplitude;
    // x = the edge of a grain in pixels, on a picture of 1080 lines.
    float4 grain_size;
    // x = how often the grain changes in a second. 0 holds it still.
    float4 grain_frames_per_second;
    // x = the grain tile's edge in texels, so the shader can map screen pixels
    // into the tile without repeating a literal of its own.
    float4 grain_tile_size;
};

[[vk::binding(0, 2)]]
ConstantBuffer<MaterialParams> material;

[[vk::binding(0, 3)]]
Texture2D<float4> source_texture;

[[vk::binding(1, 3)]]
SamplerState source_sampler;

[[vk::binding(2, 3)]]
Texture2D<float4> grain_texture;

[[vk::binding(3, 3)]]
SamplerState grain_sampler;

struct PixelInput
{
    [[vk::location(0)]] float2 texture_coords : TEXCOORD0;

    float4 position : SV_Position;
};

struct PixelOutput
{
    [[vk::location(0)]] float4 output : SV_TARGET0;
};

// `smoothstep` that also runs from a high edge to a low one, where the function itself is undefined.
float3 ramp(float from, float to, float3 value)
{
    float span = to - from;
    float divisor = abs(span) < 1e-4 ? (span < 0.0 ? -1e-4 : 1e-4) : span;
    float3 way = saturate((value - from) / divisor);
    return way * way * (3.0 - 2.0 * way);
}

// Where the grain tile starts in this frame, in its own size. The steps of the R2 sequence spread
// evenly, so no two frames in a row look alike.
float2 grain_start()
{
    float frame = floor(engine.time.x * material.grain_frames_per_second.x) % 1024.0;
    return frac(frame * float2(0.7548777, 0.5698403));
}

[shader("fragment")]
PixelOutput fs_main(PixelInput input)
{
    PixelOutput result;

    float2 centred = input.texture_coords * 2.0 - 1.0;
    float r2 = dot(centred, centred);

    // Barrel distortion about the centre.
    float2 warped = centred * (1.0 + material.barrel_k1.x * r2) * 0.5 + 0.5;

    float3 colour = source_texture.Sample(source_sampler, warped).rgb;

    // Red and blue are sampled along the radius, so the split is zero in the middle and grows with
    // the square of the distance, on circles whatever shape the picture has.
    if (material.chromatic_aberration.x != 0.0)
    {
        float2 shape = engine.frame_size.xy * engine.frame_size.ww;
        float2 from_middle = (warped - 0.5) * shape;
        float share = 4.0 * dot(from_middle, from_middle) / dot(shape, shape);
        float2 offset = (warped - 0.5) * (2.0 * share * material.chromatic_aberration.x);
        colour.r = source_texture.Sample(source_sampler, warped - offset).r;
        colour.b = source_texture.Sample(source_sampler, warped + offset).b;
    }

    // Per-channel gamma behind a smoothstep ramp; max() keeps pow away from a
    // negative base.
    if (material.grade_mix.x != 0.0)
    {
        float3 gamma = float3(material.gamma_red.x, material.gamma_green.x, material.gamma_blue.x);
        float3 graded = ramp(
            material.grade_edge0.x,
            material.grade_edge1.x,
            pow(max(colour, 0.0), gamma)
        );
        colour = lerp(colour, graded, material.grade_mix.x);
    }

    // After the grade: ahead of a descending ramp, the darkened corners are what
    // come out bright.
    float vignette = 1.0 - smoothstep(
        0.45,
        1.05,
        length(centred) * material.vignette_strength.x
    );
    colour *= vignette;

    // Film grain (Lottes, "The Fine Art of Film Grain"). The black limit keeps a negative grain
    // from crushing blacks.
    if (material.grain_amplitude.x != 0.0)
    {
        float grain_size = max(material.grain_size.x * engine.frame_size.y / 1080.0, 1.0);
        float2 grain_uv = input.position.xy / (grain_size * material.grain_tile_size.x);
        float3 grain = grain_texture.Sample(grain_sampler, grain_uv + grain_start()).rgb * 2.0 - 1.0;
        float black_limit = material.grain_amplitude.x * 0.5;
        float grain_amount = material.grain_amplitude.x * 0.75;
        colour = grain * min(colour + black_limit, grain_amount) + colour;
    }

    result.output = float4(colour, 1.0);
    return result;
}
