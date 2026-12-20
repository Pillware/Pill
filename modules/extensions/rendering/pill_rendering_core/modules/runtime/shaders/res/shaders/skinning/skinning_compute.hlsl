// Moves a mesh's vertices into a pose, as `MeshSkin::posed` does on the CPU.

struct Influence
{
    uint4 joints;
    float4 weights;
};

// Both entry points read all four. The pose holds 3 rows per joint.
[[vk::binding(0, 0)]] StructuredBuffer<float4> pose;
[[vk::binding(1, 0)]] StructuredBuffer<float> vertices_at_rest;
[[vk::binding(2, 0)]] StructuredBuffer<Influence> influences;
[[vk::binding(3, 0)]] RWStructuredBuffer<uint> vertices;

// `MeshVertex`, at rest: position, texture coordinates, normal, tangent, bitangent.
static const uint FLOATS_PER_VERTEX = 14u;
static const uint TEXTURE_COORDINATES = 3u;
static const uint NORMAL = 5u;
static const uint TANGENT = 8u;
static const uint BITANGENT = 11u;

// `PackedVertex`, as it is drawn.
static const uint WORDS_PER_VERTEX = 8u;

// What the joints of one vertex do to it together.
struct Move
{
    float4 x;
    float4 y;
    float4 z;

    float3 point(float3 position)
    {
        float4 p = float4(position, 1.0);
        return float3(dot(x, p), dot(y, p), dot(z, p));
    }

    float3 direction(float3 along)
    {
        return float3(dot(x.xyz, along), dot(y.xyz, along), dot(z.xyz, along));
    }

    // By the inverse transpose, up to a scale.
    float3 normal(float3 up)
    {
        float3 first = cross(y.xyz, z.xyz);
        float3 turned = float3(dot(first, up), dot(cross(z.xyz, x.xyz), up), dot(cross(x.xyz, y.xyz), up));
        return dot(x.xyz, first) < 0.0 ? -turned : turned;
    }
};

// A vertex that no joint moves stays at rest.
Move move_of(uint vertex)
{
    Influence influence = influences[vertex];
    Move move = { float4(1.0, 0.0, 0.0, 0.0), float4(0.0, 1.0, 0.0, 0.0), float4(0.0, 0.0, 1.0, 0.0) };
    if (all(influence.weights == 0.0))
    {
        return move;
    }
    move.x = float4(0.0);
    move.y = float4(0.0);
    move.z = float4(0.0);
    for (uint i = 0u; i < 4u; i++)
    {
        uint row = influence.joints[i] * 3u;
        move.x += influence.weights[i] * pose[row];
        move.y += influence.weights[i] * pose[row + 1u];
        move.z += influence.weights[i] * pose[row + 2u];
    }
    return move;
}

float3 at_rest(uint vertex, uint part)
{
    uint first = vertex * FLOATS_PER_VERTEX + part;
    return float3(vertices_at_rest[first], vertices_at_rest[first + 1u], vertices_at_rest[first + 2u]);
}

float3 unit_or_zero(float3 v)
{
    float size = length(v);
    return size > 0.0 ? v / size : float3(0.0);
}

// A direction as signed fractions of 16 bits in two words, or of 8 bits in one.
uint2 packed_in_16(float3 direction)
{
    int3 parts = int3(round(unit_or_zero(direction) * 32767.0));
    return uint2(uint(parts.x & 0xFFFF) | uint(parts.y << 16), uint(parts.z & 0xFFFF));
}

uint packed_in_8(float3 direction)
{
    int3 parts = int3(round(unit_or_zero(direction) * 127.0)) & 0xFF;
    return uint(parts.x | parts.y << 8 | parts.z << 16);
}

void write_vertex(uint vertex, Move move, float3 position, float3 normal)
{
    uint first = vertex * WORDS_PER_VERTEX;
    vertices[first] = asuint(position.x);
    vertices[first + 1u] = asuint(position.y);
    vertices[first + 2u] = asuint(position.z);
    uint uv = vertex * FLOATS_PER_VERTEX + TEXTURE_COORDINATES;
    vertices[first + 3u] = f32tof16(vertices_at_rest[uv]) | f32tof16(vertices_at_rest[uv + 1u]) << 16;
    uint2 packed_normal = packed_in_16(normal);
    vertices[first + 4u] = packed_normal.x;
    vertices[first + 5u] = packed_normal.y;
    vertices[first + 6u] = packed_in_8(move.direction(at_rest(vertex, TANGENT)));
    vertices[first + 7u] = packed_in_8(move.direction(at_rest(vertex, BITANGENT)));
}

uint vertex_count()
{
    uint count;
    uint stride;
    influences.GetDimensions(count, stride);
    return count;
}

// One thread per vertex.
[shader("compute")]
[numthreads(64, 1, 1)]
void cs_smooth(uint3 thread : SV_DispatchThreadID)
{
    uint vertex = thread.x;
    if (vertex >= vertex_count())
    {
        return;
    }
    Move move = move_of(vertex);
    write_vertex(vertex, move, move.point(at_rest(vertex, 0u)), move.normal(at_rest(vertex, NORMAL)));
}

// One thread per triangle, which gives its 3 vertices the side it shows.
[shader("compute")]
[numthreads(64, 1, 1)]
void cs_flat(uint3 thread : SV_DispatchThreadID)
{
    uint first = thread.x * 3u;
    if (first + 2u >= vertex_count())
    {
        return;
    }
    Move moves[3] = { move_of(first), move_of(first + 1u), move_of(first + 2u) };
    float3 corners[3];
    for (uint i = 0u; i < 3u; i++)
    {
        corners[i] = moves[i].point(at_rest(first + i, 0u));
    }
    float3 normal = cross(corners[1] - corners[0], corners[2] - corners[0]);
    for (uint corner = 0u; corner < 3u; corner++)
    {
        write_vertex(first + corner, moves[corner], corners[corner], normal);
    }
}
