// Measures how bright the picture is on a grid of points, and moves what the eye is used to
// toward it. One group of threads sums the grid.

// `step_to_bright` and `step_to_dark` are how much of the way this frame goes. `is_whole` is 0 for a
// picture that a pass is missing from.
struct ExposureParams
{
    float key;
    float compensation;
    float darkest;
    float brightest;
    float step_to_bright;
    float step_to_dark;
    float is_whole;
    float unused;
};

[[vk::binding(0, 0)]] ConstantBuffer<ExposureParams> params;
[[vk::binding(1, 0)]] Texture2D<float4> lit_texture;
// 0 = the average the eye is used to, in stops. 1 = what the tonemap scales light by. 2 = whether
// the eye is used to a whole picture. It jumps to the first one.
[[vk::binding(2, 0)]] RWStructuredBuffer<float> state;

static const uint THREADS = 256u;
static const uint GRID_EDGE = 64u;
static const float3 LUMINANCE = float3(0.2126, 0.7152, 0.0722);

groupshared float sums[THREADS];

[shader("compute")]
[numthreads(256, 1, 1)]
void cs_main(uint thread : SV_GroupIndex)
{
    uint width;
    uint height;
    lit_texture.GetDimensions(width, height);
    float sum = 0.0;
    for (uint cell = thread; cell < GRID_EDGE * GRID_EDGE; cell += THREADS)
    {
        float2 place = (float2(cell % GRID_EDGE, cell / GRID_EDGE) + 0.5) / float(GRID_EDGE);
        uint2 pixel = uint2(place * float2(width, height));
        float light = dot(lit_texture.Load(int3(pixel, 0)).rgb, LUMINANCE);
        sum += clamp(log2(max(light, 1e-9)), params.darkest, params.brightest);
    }
    sums[thread] = sum;
    GroupMemoryBarrierWithGroupSync();
    for (uint half = THREADS / 2u; half > 0u; half >>= 1u)
    {
        if (thread < half)
        {
            sums[thread] += sums[thread + half];
        }
        GroupMemoryBarrierWithGroupSync();
    }
    if (thread == 0u)
    {
        float average = sums[0] / float(GRID_EDGE * GRID_EDGE);
        float used_to = state[0];
        float step = average > used_to ? params.step_to_bright : params.step_to_dark;
        used_to = state[2] == 0.0 || step >= 1.0 ? average : lerp(used_to, average, step);
        state[0] = used_to;
        state[1] = params.key * exp2(params.compensation - used_to);
        state[2] = params.is_whole;
    }
}
