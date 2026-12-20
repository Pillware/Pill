// Lens: barrel distortion, lateral chromatic aberration, a per-channel grade and
// a vignette, ported from the reference's `lens_fragment.hlsl`.
//
// Edit here - `pill_assets` regenerates the .wgsl.
//
// The reference's film grain samples a 256x256 tile the reference commits as an
// asset; this project generates an equivalent tile at load time. The Halton(2,3)
// jitter is left out: it is refreshed every frame, and a pass's parameters are
// read when the chain is built rather than once a frame, so the tile is held
// still. Everything else is the reference's arithmetic, with its parameters
// grouped into slots because that is how the engine packs them.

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
    // x = radial chromatic aberration scale.
    float4 chromatic_aberration;
    // x = per-channel exponent of the grade.
    float4 gamma_red;
    float4 gamma_green;
    float4 gamma_blue;
    // x = where the grade's ramp starts and ends, then how much of the graded
    // image is mixed in. A descending ramp (edge0 > edge1) inverts the grade.
    float4 grade_edge0;
    float4 grade_edge1;
    float4 grade_mix;
    // x = grain amplitude.
    float4 grain_amplitude;
    // x = pixels of screen per grain texel.
    float4 grain_pixels_per_texel;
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

[shader("fragment")]
PixelOutput fs_main(PixelInput input)
{
    PixelOutput result;

    float2 centred = input.texture_coords * 2.0 - 1.0;
    float r2 = dot(centred, centred);

    // Barrel distortion about the centre.
    float2 warped = centred * (1.0 + material.barrel_k1.x * r2) * 0.5 + 0.5;

    float3 colour = source_texture.Sample(source_sampler, warped).rgb;

    // Lateral chromatic aberration: red and blue are sampled along the radius,
    // so the split is zero on axis and grows with r^2. A constant offset would
    // have a direction discontinuity at the centre and displace edges there.
    if (material.chromatic_aberration.x != 0.0)
    {
        float2 offset = (warped - 0.5) * (r2 * material.chromatic_aberration.x);
        colour.r = source_texture.Sample(source_sampler, warped - offset).r;
        colour.b = source_texture.Sample(source_sampler, warped + offset).b;
    }

    // Per-channel gamma behind a smoothstep ramp; max() keeps pow away from a
    // negative base.
    if (material.grade_mix.x != 0.0)
    {
        float3 gamma = float3(material.gamma_red.x, material.gamma_green.x, material.gamma_blue.x);
        float3 graded = smoothstep(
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

    // Film grain, the reference's formulation: the tile is sampled in screen
    // pixels, so its texels stay the size the amplitude was chosen for. The
    // black limit keeps a negative grain from crushing blacks.
    if (material.grain_amplitude.x != 0.0)
    {
        float2 grain_uv = input.position.xy / (material.grain_pixels_per_texel.x * material.grain_tile_size.x);
        float3 grain = grain_texture.Sample(grain_sampler, grain_uv).rgb * 2.0 - 1.0;
        float black_limit = material.grain_amplitude.x * 0.5;
        float grain_amount = material.grain_amplitude.x * 0.75;
        colour = grain * min(colour + black_limit, grain_amount) + colour;
    }

    result.output = float4(colour, 1.0);
    return result;
}
