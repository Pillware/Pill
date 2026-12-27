// Grids of probes around the camera. A probe stands in the middle of a cell of the world, and its
// place in the buffers is that cell modulo the grid's size: while the camera moves, every probe
// the grid still covers keeps its place.

static const int3 GRID_SIZE = int3(28, 16, 32);
static const uint PROBES_PER_GRID = 28 * 16 * 32;

// `cell` is the first cell of the world in the grid, `last_cell` the one a frame ago. All probes
// of a new grid start from nothing.
struct ProbeGrid
{
    int3  cell;
    float spacing;
    int3  last_cell;
    uint  is_new;
};

// Finer grids come first. `viewport` is the camera's part of the surface, a corner and a size.
// `relocates` names the share of the probes, one in `relocation_frames`, that looks for a new place
// this frame, if any.
struct ProbeParams
{
    ProbeGrid grids[4];
    float4    viewport;
    float3    center;
    uint      grid_count;
    uint2     roots;
    uint      frame;
    uint      rays;
    float     blend;
    float     intensity;
    uint      relocates;
    uint      relocation_frames;
};

// `light` is the mean light from all around, and `lean` the mean of light times direction, one row
// per colour channel. The probe stands `offset` away from the middle of its cell, and follows rays
// every `pace` turns of its grid. Up to 0 it has to find its place first, and counts the rounds.
struct Probe
{
    float3 light;
    float  trust;
    float3 lean_red;
    float  updates;
    float3 lean_green;
    float  starts_trusted;
    float3 lean_blue;
    float  back_share;
    float3 offset;
    float  pace;
};

uint probe_in_cell(uint grid_index, int3 cell)
{
    uint3 place = uint3(((cell % GRID_SIZE) + GRID_SIZE) % GRID_SIZE);
    uint row = place.y + place.z * uint(GRID_SIZE.y);
    return grid_index * PROBES_PER_GRID + row * uint(GRID_SIZE.x) + place.x;
}

int3 cell_of_probe(ProbeGrid grid, uint probe)
{
    int index = int(probe % PROBES_PER_GRID);
    int3 place = int3(
        index % GRID_SIZE.x,
        (index / GRID_SIZE.x) % GRID_SIZE.y,
        index / (GRID_SIZE.x * GRID_SIZE.y)
    );
    int3 ahead = place - grid.cell;
    return grid.cell + ((ahead % GRID_SIZE) + GRID_SIZE) % GRID_SIZE;
}

float3 middle_of_cell(ProbeGrid grid, int3 cell)
{
    return (float3(cell) + 0.5) * grid.spacing;
}

// The light that a surface facing this way gathers, on the scale of `gathered_ambient_light`.
// Exact for light that is the same over half of all directions.
float3 light_toward(float3 light, float3x3 lean, float3 normal)
{
    return max(light + 2.0 * mul(lean, normal), 0.0);
}
