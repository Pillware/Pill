// Light that bounces between surfaces (Majercik et al., "Dynamic Diffuse Global Illumination with
// Ray-Traced Irradiance Fields"). Probes around the camera follow a few rays each frame and keep a
// mean of the light they find. Each entry point is one step, in the order they run.
#include "pbr_surface.hlsl"
#include "octahedral.hlsl"
#include "probes.hlsl"

// `distance` is below 0 for a ray that met nothing, and `is_back` 1 for one that met a back side.
struct ProbeRay
{
    float3 direction;
    float  distance;
    float3 light;
    float  is_back;
};

// Beside each binding are the entry points that read it. cs_trace and cs_gather also read the
// scene's lights and sky at the places where every lit shader has them.
[[vk::binding(0, 2)]] ConstantBuffer<ProbeParams>      params;         // all
[[vk::binding(1, 2)]] StructuredBuffer<TreeNode>       nodes;          // cs_relocate, cs_trace
[[vk::binding(2, 2)]] StructuredBuffer<TreeTriangle>   triangles;      // cs_relocate, cs_trace
[[vk::binding(3, 2)]] RWStructuredBuffer<Probe>        probes;         // all
[[vk::binding(4, 2)]] RWStructuredBuffer<float2>       distances;      // all but cs_relocate, cs_light
[[vk::binding(5, 2)]] RWStructuredBuffer<ProbeRay>     rays;           // cs_trace, cs_light, cs_distances
[[vk::binding(6, 2)]] DepthTexture2D                   depth_texture;  // cs_gather
[[vk::binding(7, 2)]] Texture2D                        normal_texture; // cs_gather
[[vk::binding(8, 2)]] RWStructuredBuffer<uint2>        pixel_light;    // cs_gather

#include "triangle_trace.hlsl"

// Each probe keeps the mean distance to what is around it, and of its square, in a square of
// texels that `octahedral_encode` folds all directions onto.
static const uint DISTANCE_SIDE = 16u;
static const uint DISTANCE_TEXELS = DISTANCE_SIDE * DISTANCE_SIDE;

uint probe_count()
{
    return params.grid_count * PROBES_PER_GRID;
}

// No probe asks for surfaces farther away than this.
float longest_distance(ProbeGrid grid)
{
    return 1.5 * sqrt(3.0) * grid.spacing;
}

// A coarser grid changes slower, so in each frame only a third, fifth or seventh of it takes part,
// and of the probes that light no surface an eighth of that.
uint frames_per_turn(uint probe)
{
    return (1u + 2u * (probe / PROBES_PER_GRID)) * uint(max(probes[probe].pace, 1.0));
}

// Neighbours take turns together, so that whole groups of threads have nothing to do. A probe
// without a place of its own keeps the light it started with.
bool has_turn(uint probe)
{
    return probes[probe].pace > 0.0 && (probe / 64u + params.frame) % frames_per_turn(probe) == 0u;
}

float3 probe_position(uint probe)
{
    ProbeGrid grid = params.grids[probe / PROBES_PER_GRID];
    return middle_of_cell(grid, cell_of_probe(grid, probe)) + probes[probe].offset;
}

// Direction `index` of `count` evenly spread ones.
float3 spread_direction(float index, float count)
{
    float angle = 2.0 * PI * frac(index * 0.61803398875);
    float height = 1.0 - (2.0 * index + 1.0) / count;
    float radius = sqrt(saturate(1.0 - height * height));
    return float3(cos(angle) * radius, sin(angle) * radius, height);
}

// How many updates the light of a neighbour counts for in a probe that starts from it.
static const float COPIED_UPDATES = 8.0;

// A probe the camera's move brought into a grid starts as the nearest one that was there.
[shader("compute")]
[numthreads(64, 1, 1)]
void cs_reset(uint3 group : SV_GroupID, uint thread : SV_GroupIndex)
{
    uint place = group.x;
    uint grid_index = place / PROBES_PER_GRID;
    ProbeGrid grid = params.grids[grid_index];
    int3 cell = cell_of_probe(grid, place);
    int3 nearest = clamp(cell, grid.last_cell, grid.last_cell + GRID_SIZE - 1);
    if (grid.is_new == 0u && all(nearest == cell))
    {
        return;
    }
    bool copies = grid.is_new == 0u
        && all(nearest >= grid.cell) && all(nearest < grid.cell + GRID_SIZE);
    uint source = probe_in_cell(grid_index, nearest);
    if (thread == 0u)
    {
        Probe probe = (Probe)0;
        if (copies)
        {
            probe = probes[source];
            probe.updates = min(probe.updates, COPIED_UPDATES);
            probe.starts_trusted = probe.trust;
        }
        probe.offset = float3(0.0, 0.0, 0.0);
        // Without a neighbour the whole grid is new, and its probes are placed over some frames.
        probe.pace = copies ? 0.0 : 1.0;
        probes[place] = probe;
    }
    for (uint texel = thread; texel < DISTANCE_TEXELS; texel += 64u)
    {
        distances[place * DISTANCE_TEXELS + texel] = copies
            ? distances[source * DISTANCE_TEXELS + texel]
            : float2(0.0, 0.0);
    }
}

static const uint PLACING_RAYS = 32u;
static const uint PLACING_ROUNDS = 3u;

// With more back sides than this around it, a probe stands inside something.
static const float PLACING_BACK_SHARE = 0.25;

// Every how many turns of its grid a probe in the air or in a wall follows rays.
static const float IDLE_PACE = 8.0;

// Moves probes out of walls and away from surfaces, within their cells (NVIDIA RTXGI).
[shader("compute")]
[numthreads(64, 1, 1)]
void cs_relocate(uint3 id : SV_DispatchThreadID)
{
    uint place = id.x;
    if (place >= probe_count())
    {
        return;
    }
    Probe probe = probes[place];
    bool is_new = probe.pace <= 0.0;
    if (!is_new && place % params.relocation_frames != params.relocates)
    {
        return;
    }
    ProbeGrid grid = params.grids[place / PROBES_PER_GRID];
    float reach = longest_distance(grid);
    float3 middle = middle_of_cell(grid, cell_of_probe(grid, place));
    float least_room = min(1.0, 0.45 * grid.spacing);
    // Those the camera's move brought in take a round per frame, or that frame is far longer.
    float3 offset = is_new ? probe.offset : float3(0.0, 0.0, 0.0);
    uint rounds = is_new ? 1u : PLACING_ROUNDS;
    bool is_idle = false;
    for (uint round = 0u; round < rounds; ++round)
    {
        uint backs = 0u;
        float nearest_back = NOTHING;
        float nearest_front = NOTHING;
        float farthest_front = 0.0;
        float3 toward_back = float3(0.0, 0.0, 0.0);
        float3 toward_front = float3(0.0, 0.0, 0.0);
        float3 toward_space = float3(0.0, 0.0, 0.0);
        for (uint ray = 0u; ray < PLACING_RAYS; ++ray)
        {
            // The same rays each time, so a probe whose surroundings stay finds the same place.
            float3 direction = spread_direction(float(ray), float(PLACING_RAYS));
            uint seed = place * PLACING_RAYS + ray;
            TriangleHit hit = trace(params.roots, middle + offset, direction, reach, seed, false);
            if (hit.is_back)
            {
                backs += 1u;
                toward_back = hit.distance < nearest_back ? direction : toward_back;
                nearest_back = min(nearest_back, hit.distance);
                continue;
            }
            toward_front = hit.distance < nearest_front ? direction : toward_front;
            nearest_front = min(nearest_front, hit.distance);
            toward_space = hit.distance > farthest_front ? direction : toward_space;
            farthest_front = max(farthest_front, hit.distance);
        }
        float3 next = offset;
        bool is_inside = float(backs) > PLACING_BACK_SHARE * float(PLACING_RAYS);
        // Surfaces farther away than the next probes are lit by those.
        is_idle = is_inside || min(nearest_front, nearest_back) > sqrt(3.0) * grid.spacing;
        if (is_inside)
        {
            next += toward_back * (nearest_back + 0.5 * least_room);
        }
        else if (nearest_front < least_room)
        {
            bool has_space = dot(toward_front, toward_space) <= 0.0;
            next += has_space ? toward_space * min(farthest_front, 1.0) : float3(0.0, 0.0, 0.0);
        }
        else if (any(offset != 0.0))
        {
            next -= normalize(offset) * min(nearest_front - least_room, length(offset));
        }
        offset = length(next) < 0.45 * grid.spacing ? next : offset;
    }
    probe.offset = offset;
    bool has_place = !is_new || probe.pace <= 1.0 - float(PLACING_ROUNDS);
    probe.pace = !has_place ? probe.pace - 1.0 : (is_idle ? IDLE_PACE : 1.0);
    probes[place] = probe;
}

// What the probes around a place gather: their light, weighed by how near they are and how much of
// them the place sees. `trust` is 0 where no probe knows anything yet.
struct GatheredLight
{
    float3   light;
    float3x3 lean;
    float    trust;
};

float2 distance_texel(uint probe, int2 texel, float reach)
{
    // Past an edge the folded sphere goes on at the same edge, mirrored.
    int last = int(DISTANCE_SIDE) - 1;
    if (texel.x < 0 || texel.x > last)
    {
        texel = int2(clamp(texel.x, 0, last), last - texel.y);
    }
    if (texel.y < 0 || texel.y > last)
    {
        texel = int2(last - texel.x, clamp(texel.y, 0, last));
    }
    uint place = uint(texel.y) * DISTANCE_SIDE + uint(texel.x);
    float2 mean = distances[probe * DISTANCE_TEXELS + place];
    // No ray went this way yet, so nothing is known to be there.
    return mean.y > 0.0 ? mean : float2(reach, reach * reach);
}

float2 mean_distances(uint probe, float3 direction, float reach)
{
    float2 place = (octahedral_encode(direction) * 0.5 + 0.5) * float(DISTANCE_SIDE) - 0.5;
    int2 first = int2(floor(place));
    float2 share = place - floor(place);
    float2 upper = lerp(
        distance_texel(probe, first, reach),
        distance_texel(probe, first + int2(1, 0), reach),
        share.x
    );
    float2 lower = lerp(
        distance_texel(probe, first + int2(0, 1), reach),
        distance_texel(probe, first + int2(1, 1), reach),
        share.x
    );
    return lerp(upper, lower, share.y);
}

// How far off its surface a place counts as, along the normal and toward the viewer, in shares of
// the distance between probes. Right on it, probes behind a corner count too much.
static const float SURFACE_LIFT = 0.2;

GatheredLight light_of_grid(
    uint grid_index, float3 position, float3 normal, float3 to_viewer
)
{
    ProbeGrid grid = params.grids[grid_index];
    position += (normal + to_viewer) * SURFACE_LIFT * grid.spacing;
    float3 in_cells = position / grid.spacing - 0.5;
    float3 last = float3(grid.cell + GRID_SIZE - 1);
    in_cells = clamp(in_cells, float3(grid.cell), last);
    int3 first = min(int3(floor(in_cells)), grid.cell + GRID_SIZE - 2);
    float3 share = in_cells - float3(first);
    float reach = longest_distance(grid);

    GatheredLight sum = (GatheredLight)0;
    float weights = 0.0;
    for (uint corner = 0u; corner < 8u; ++corner)
    {
        int3 ahead = int3(corner & 1u, (corner >> 1) & 1u, corner >> 2);
        uint place = probe_in_cell(grid_index, first + ahead);
        Probe probe = probes[place];
        float3 near = lerp(1.0 - share, share, float3(ahead));
        float trust = near.x * near.y * near.z * probe.trust;
        if (trust <= 0.0)
        {
            continue;
        }
        float3 to_probe = middle_of_cell(grid, first + ahead) + probe.offset - position;
        float distance = max(length(to_probe), 1e-4);
        float3 direction = to_probe / distance;
        // Never zero, so a small dent keeps some probes.
        float facing = 0.5 * dot(direction, normal) + 0.5;
        float weight = facing * facing + 0.2;

        // How likely it is that nothing stands between (Chebyshev's inequality).
        float2 mean = mean_distances(place, -direction, reach);
        if (distance > mean.x)
        {
            float variance = abs(mean.x * mean.x - mean.y);
            float farther = distance - mean.x;
            float open = variance / (variance + farther * farther);
            weight *= open * open * open;
        }
        weight = max(weight, 0.01);
        weight = weight < 0.2 ? weight * weight * weight / 0.04 : weight;

        weight *= trust;
        sum.light += probe.light * weight;
        sum.lean += float3x3(probe.lean_red, probe.lean_green, probe.lean_blue) * weight;
        sum.trust += trust;
        weights += weight;
    }
    if (weights > 0.0)
    {
        sum.light /= weights;
        sum.lean *= 1.0 / weights;
    }
    // One new probe among eight does not let the sky in.
    sum.trust = saturate(sum.trust * 4.0);
    return sum;
}

// How much a grid counts at a place: all of it inside, nothing at its border. It is centred on the
// camera and not on a cell, so nothing jumps when the grid moves by one.
float grid_share(ProbeGrid grid, float3 position)
{
    float round_corner = 2.0 * grid.spacing;
    float3 half_size = 0.5 * float3(GRID_SIZE - 1) * grid.spacing - grid.spacing;
    float3 outside = abs(position - params.center) - half_size + round_corner;
    float beyond = length(max(outside, 0.0))
        + min(max(outside.x, max(outside.y, outside.z)), 0.0) - round_corner;
    return saturate(-beyond / round_corner);
}

// Past the last grid the probes at its edge go on lighting: the open sky would be far too bright.
GatheredLight light_of_probes(float3 position, float3 normal, float3 to_viewer)
{
    GatheredLight sum = (GatheredLight)0;
    for (uint index = 0u; index < params.grid_count && sum.trust < 0.999; ++index)
    {
        bool is_last = index + 1u == params.grid_count;
        float share = is_last ? 1.0 : grid_share(params.grids[index], position);
        share *= 1.0 - sum.trust;
        if (share <= 0.0)
        {
            continue;
        }
        GatheredLight found = light_of_grid(index, position, normal, to_viewer);
        share *= found.trust;
        sum.light += found.light * share;
        sum.lean += found.lean * share;
        sum.trust += share;
    }
    if (sum.trust > 0.0)
    {
        sum.light /= sum.trust;
        sum.lean *= 1.0 / sum.trust;
    }
    return sum;
}

// Each probe goes through this many sets of rays, then turns all of them by chance.
static const uint RAY_SETS = 16u;

// The light loses this much in each bounce at least, whatever the colours are.
static const float BOUNCE = 0.95;

float random_share(uint seed)
{
    return float(hash(seed)) / 4294967296.0;
}

// A turn picked evenly from all there are (Shoemake).
float4 random_turn(uint seed)
{
    float size = random_share(seed);
    float2 angles = 2.0 * PI * float2(random_share(seed + 1u), random_share(seed + 2u));
    float2 sizes = float2(sqrt(1.0 - size), sqrt(size));
    return float4(
        sizes.x * sin(angles.x), sizes.x * cos(angles.x),
        sizes.y * sin(angles.y), sizes.y * cos(angles.y)
    );
}

float3 turned(float4 turn, float3 direction)
{
    float3 across = cross(turn.xyz, direction) + turn.w * direction;
    return direction + 2.0 * cross(turn.xyz, across);
}

float brightness(float3 light)
{
    return dot(light, float3(0.2126, 0.7152, 0.0722));
}

// How many lamps one is picked from, by how much each would light the place.
static const uint LAMP_CHOICES = 16u;

// The light that comes straight from the directional lights and from one of the lamps.
float3 direct_light(float3 position, float3 normal, uint seed)
{
    float3 start = position + normal * 0.01;
    float3 sum = float3(0.0, 0.0, 0.0);
    for (uint index = 0u; index < lights.counts.x; ++index)
    {
        DirectionalLightData light = lights.directional[index];
        float facing = dot(normal, light.direction) * light.intensity;
        if (facing > 0.0
            && !trace(params.roots, start, light.direction, NOTHING, seed + index, true).is_found)
        {
            sum += light.colour * facing;
        }
    }

    uint count = light_grid.light_count;
    uint choices = min(count, LAMP_CHOICES);
    uint first = count > 0u ? hash(seed + 4u) % count : 0u;
    float total = 0.0;
    float3 chosen_light = float3(0.0, 0.0, 0.0);
    float3 toward_chosen = float3(0.0, 0.0, 0.0);
    for (uint choice = 0u; choice < choices; ++choice)
    {
        Lamp lamp = lamps[(first + choice * count / choices) % count];
        float3 to_lamp = lamp.position - position;
        float facing = dot(normal, to_lamp);
        if (facing <= 0.0)
        {
            continue;
        }
        float3 light = lamp.light * lamp_falloff(lamp, to_lamp) * facing / length(to_lamp);
        float weight = brightness(light);
        total += weight;
        if (weight > 0.0 && random_share(seed + 5u + choice) * total < weight)
        {
            chosen_light = light / weight;
            toward_chosen = to_lamp;
        }
    }
    if (total > 0.0)
    {
        float distance = length(toward_chosen);
        bool is_hidden = trace(
            params.roots, start, toward_chosen / distance, distance - 0.02, seed + 3u, true
        ).is_found;
        sum += is_hidden ? 0.0 : chosen_light * total * float(count) / float(choices);
    }
    return sum;
}

[shader("compute")]
[numthreads(64, 1, 1)]
void cs_trace(uint3 id : SV_DispatchThreadID)
{
    uint place = id.x / params.rays;
    if (place >= probe_count() || !has_turn(place))
    {
        return;
    }
    uint turns = params.frame / frames_per_turn(place) + hash(place) % RAY_SETS;
    uint index = (id.x % params.rays) * RAY_SETS + turns % RAY_SETS;
    float4 turn = random_turn(hash(place ^ hash(turns / RAY_SETS)));
    float3 direction = spread_direction(float(index), float(params.rays * RAY_SETS));
    direction = normalize(turned(turn, direction));

    uint seed = hash(id.x ^ hash(params.frame));
    float3 origin = probe_position(place);
    TriangleHit hit = trace(params.roots, origin, direction, NOTHING, seed, false);
    ProbeRay ray;
    ray.direction = direction;
    ray.is_back = hit.is_back ? 1.0 : 0.0;
    if (!hit.is_found)
    {
        ray.distance = -1.0;
        ray.light = gathered_ambient_light(direction);
    }
    else
    {
        // Behind a back side is the inside of a wall, which the probe must not light.
        ray.distance = hit.is_back ? 0.9 * hit.distance : hit.distance;
        TreeTriangle triangle = triangles[hit.place];
        float3 normal = normalize(cross(triangle.edge_1, triangle.edge_2));
        normal = dot(normal, direction) > 0.0 ? -normal : normal;
        float3 position = origin + direction * hit.distance;
        GatheredLight last = light_of_probes(position, normal, -direction);
        float3 bounced = light_toward(last.light, last.lean, normal) * last.trust * BOUNCE;
        float3 direct = direct_light(position, normal, seed) / PI;
        ray.light = storable_light(triangle_color(hit.place) * (direct + bounced));
    }
    rays[id.x] = ray;
}

// After this many updates a probe counts fully.
static const float TRUSTED_UPDATES = 32.0;

// A probe that sees more back sides than this, as a mean over frames, stands in a wall and keeps
// the light it has.
static const float BACK_SHARE = 0.1;
static const float BACK_SHARE_BLEND = 1.0 / 16.0;

[shader("compute")]
[numthreads(64, 1, 1)]
void cs_light(uint3 id : SV_DispatchThreadID)
{
    uint place = id.x;
    if (place >= probe_count() || !has_turn(place))
    {
        return;
    }
    float3 light = float3(0.0, 0.0, 0.0);
    float3 lean_red = float3(0.0, 0.0, 0.0);
    float3 lean_green = float3(0.0, 0.0, 0.0);
    float3 lean_blue = float3(0.0, 0.0, 0.0);
    uint fronts = 0u;
    for (uint index = 0u; index < params.rays; ++index)
    {
        ProbeRay ray = rays[place * params.rays + index];
        if (ray.is_back != 0.0)
        {
            continue;
        }
        fronts += 1u;
        light += ray.light;
        lean_red += ray.light.r * ray.direction;
        lean_green += ray.light.g * ray.direction;
        lean_blue += ray.light.b * ray.direction;
    }

    Probe probe = probes[place];
    float back_share = 1.0 - float(fronts) / float(params.rays);
    probe.back_share = lerp(probe.back_share, back_share, BACK_SHARE_BLEND);
    if (fronts > 0u && probe.back_share <= BACK_SHARE)
    {
        // An even mean at first, then one that forgets.
        float blend = max(1.0 / (probe.updates + 1.0), params.blend);
        float share = 1.0 / float(fronts);
        probe.light = lerp(probe.light, light * share, blend);
        probe.lean_red = lerp(probe.lean_red, lean_red * share, blend);
        probe.lean_green = lerp(probe.lean_green, lean_green * share, blend);
        probe.lean_blue = lerp(probe.lean_blue, lean_blue * share, blend);
        probe.updates = min(probe.updates + 1.0, 65535.0);
        probe.trust = max(min(probe.updates / TRUSTED_UPDATES, 1.0), probe.starts_trusted);
    }
    probes[place] = probe;
}

static const float DISTANCE_BLEND = 0.02;

[shader("compute")]
[numthreads(DISTANCE_SIDE, DISTANCE_SIDE, 1)]
void cs_distances(uint3 group : SV_GroupID, uint3 thread : SV_GroupThreadID)
{
    uint place = group.x;
    if (!has_turn(place))
    {
        return;
    }
    float reach = longest_distance(params.grids[place / PROBES_PER_GRID]);
    float2 folded = (float2(thread.xy) + 0.5) / float(DISTANCE_SIDE) * 2.0 - 1.0;
    float3 toward_texel = octahedral_decode(folded);
    float2 sum = float2(0.0, 0.0);
    float weights = 0.0;
    for (uint index = 0u; index < params.rays; ++index)
    {
        ProbeRay ray = rays[place * params.rays + index];
        // A narrow lobe, so a texel hardly sees past the edge of what is in front of it.
        float weight = pow(saturate(dot(toward_texel, ray.direction)), 64.0);
        if (weight > 1e-4)
        {
            float distance = ray.distance < 0.0 ? reach : clamp(ray.distance - 0.01, 0.0, reach);
            sum += float2(distance, distance * distance) * weight;
            weights += weight;
        }
    }
    if (weights > 1e-4)
    {
        uint texel = place * DISTANCE_TEXELS + thread.y * DISTANCE_SIDE + thread.x;
        float2 last = distances[texel];
        float2 mean = sum / weights;
        distances[texel] = last.y > 0.0 ? lerp(last, mean, DISTANCE_BLEND) : mean;
    }
}

// Each pixel gathers the light of the probes around it, and that of the sky where there are none.
[shader("compute")]
[numthreads(8, 8, 1)]
void cs_gather(uint3 id : SV_DispatchThreadID)
{
    uint width, height;
    depth_texture.GetDimensions(width, height);
    if (id.x >= width || id.y >= height)
    {
        return;
    }
    float4 gathered = float4(0.0, 0.0, 0.0, 1.0);
    float depth = depth_texture.Load(int3(id.xy, 0));
    float2 place = (float2(id.xy) + 0.5 - params.viewport.xy) / params.viewport.zw;
    if (depth < 1.0 && all(place == saturate(place)))
    {
        float4 clip = float4(place * float2(2.0, -2.0) + float2(-1.0, 1.0), depth, 1.0);
        float4 world = mul(camera.camera_inverse_view_projection, clip);
        float3 position = world.xyz / world.w;
        float3 normal = octahedral_decode(normal_texture.Load(int3(id.xy, 0)).xy);
        float3 from_camera = normalize(position - camera.camera_position);
        GatheredLight found = light_of_probes(position, normal, -from_camera);
        float3 light = light_toward(found.light, found.lean, normal) * params.intensity;
        gathered.rgb = storable_light(
            lerp(gathered_ambient_light(normal), light, found.trust)
        );

        // What the sky's reflection shares with the light from where it comes from.
        float3 mirrored = reflect(from_camera, normal);
        float sky_light = brightness(gathered_ambient_light(mirrored));
        float seen_light = brightness(light_toward(found.light, found.lean, mirrored));
        float share = sky_light > 0.0 ? saturate(seen_light / sky_light) : 1.0;
        gathered.a = lerp(1.0, share, found.trust);
    }
    uint4 halves = f32tof16(gathered);
    pixel_light[id.y * width + id.x] = halves.xz | (halves.yw << 16u);
}
