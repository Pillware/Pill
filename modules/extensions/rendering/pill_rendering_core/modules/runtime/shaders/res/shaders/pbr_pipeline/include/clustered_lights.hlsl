// The point and spot lights that can reach a pixel. `ClusterLightsPass` sorts them into the cells
// of a grid over the view: square tiles of pixels, cut into slices that get deeper with distance.
struct ClusterGrid
{
    float3 forward;
    float  distance;
    float2 origin;
    float  tile_size;
    float  slice_scale;
    uint   columns;
    uint   rows;
    uint   slices;
    uint   light_count;
};

[[vk::binding(17, 1)]]
ConstantBuffer<ClusterGrid> light_grid;

// `light` is the colour times the intensity. A point light's cone is open: scale 0, offset 1.
struct Lamp
{
    float3 position;
    float  inverse_square_range;
    float3 axis;
    float  cone_scale;
    float3 light;
    float  cone_offset;
};

[[vk::binding(18, 1)]]
StructuredBuffer<Lamp> lamps;

// Each cell's first place in `lamp_indices`, and how many of them are its own.
[[vk::binding(19, 1)]]
StructuredBuffer<uint2> light_cells;

// Two 16-bit indices per word.
[[vk::binding(20, 1)]]
StructuredBuffer<uint> lamp_indices;

// The places in `lamp_indices` of the lamps near a pixel: the first, and how many.
uint2 lamps_near(float4 sv_position, float3 world_position)
{
    if (light_grid.light_count == 0u)
    {
        return uint2(0u, 0u);
    }
    uint2 last = uint2(light_grid.columns - 1u, light_grid.rows - 1u);
    uint2 tile = min(uint2((sv_position.xy - light_grid.origin) / light_grid.tile_size), last);
    float depth = dot(world_position - camera.camera_position, light_grid.forward);
    float slice = log2(max(depth, 1e-6) / light_grid.distance) * light_grid.slice_scale
        + float(light_grid.slices);
    slice = clamp(floor(slice), 0.0, float(light_grid.slices) - 1.0);
    uint row = tile.y + uint(slice) * light_grid.rows;
    return light_cells[tile.x + row * light_grid.columns];
}

// Which of the `lamps` a place in `lamp_indices` names.
uint lamp_index_at(uint place)
{
    uint pair = lamp_indices[place >> 1];
    return (pair >> ((place & 1u) * 16u)) & 0xFFFFu;
}

// How much of a lamp's light reaches a point: the inverse square of the distance, brought
// smoothly to zero at the lamp's range, times the cone (Karis, "Real Shading in Unreal Engine 4").
float lamp_falloff(Lamp lamp, float3 to_lamp)
{
    float square = dot(to_lamp, to_lamp);
    // A lamp on the surface itself has no direction to light it from.
    if (square < 1e-8)
    {
        return 0.0;
    }
    float in_range = square * lamp.inverse_square_range;
    float window = saturate(1.0 - in_range * in_range);
    float3 toward_lamp = to_lamp / sqrt(square);
    float cone = saturate(dot(lamp.axis, -toward_lamp) * lamp.cone_scale + lamp.cone_offset);
    return window * window * cone * cone / max(square, 1e-4);
}
