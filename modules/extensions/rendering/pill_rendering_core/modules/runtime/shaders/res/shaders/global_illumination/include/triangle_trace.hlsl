// Rays against the triangles of `TriangleQuery`. The includer declares `nodes` and `triangles`.

// `TreeNode` of `triangle_tree.rs`.
struct TreeNode
{
    float3 min;
    uint   first;
    float3 max;
    uint   count;
};

// `TreeTriangle` of `triangle_tree.rs`.
struct TreeTriangle
{
    float3 corner;
    uint   color;
    float3 edge_1;
    uint   unused_1;
    float3 edge_2;
    uint   unused_2;
};

struct TriangleHit
{
    float distance;
    uint  place;
    bool  is_found;
    bool  is_back;
};

static const uint TREE_STACK_SIZE = 32;
static const uint NO_TREE = 0xFFFFFFFFu;
static const float NOTHING = 3.4e38;

uint hash(uint value)
{
    uint state = value * 747796405u + 2891336453u;
    uint word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

// The distance at which a ray enters a box, or `NOTHING`.
float enters_box(TreeNode node, float3 origin, float3 inverse_direction, float reach)
{
    float3 one = (node.min - origin) * inverse_direction;
    float3 other = (node.max - origin) * inverse_direction;
    float3 near = min(one, other);
    float3 far = max(one, other);
    float first = max(max(near.x, near.y), max(near.z, 0.0));
    float last = min(min(far.x, far.y), min(far.z, reach));
    return first <= last ? first : NOTHING;
}

// The distance to a triangle (Möller and Trumbore), below 0 when the ray comes from behind it.
float meets_triangle(TreeTriangle triangle, float3 origin, float3 direction)
{
    float3 across = cross(direction, triangle.edge_2);
    float scale = dot(triangle.edge_1, across);
    if (abs(scale) < 1e-9)
    {
        return NOTHING;
    }
    float3 to_origin = origin - triangle.corner;
    float3 other = cross(to_origin, triangle.edge_1);
    float u = dot(to_origin, across) / scale;
    float v = dot(direction, other) / scale;
    float distance = dot(triangle.edge_2, other) / scale;
    if (u < 0.0 || v < 0.0 || u + v > 1.0 || distance <= 0.0)
    {
        return NOTHING;
    }
    return scale < 0.0 ? -distance : distance;
}

// The nearest triangle on a ray, or any one of them. A triangle with holes stops as many of the
// rays as it is there, picked by `seed`, and has no back.
TriangleHit trace(
    uint2 roots, float3 origin, float3 direction, float reach, uint seed, bool takes_any
)
{
    TriangleHit hit;
    hit.distance = reach;
    hit.place = 0u;
    hit.is_found = false;
    hit.is_back = false;

    float3 sign = select(direction < 0.0, float3(-1.0, -1.0, -1.0), float3(1.0, 1.0, 1.0));
    float3 inverse_direction = sign / max(abs(direction), 1e-8);
    uint waiting[TREE_STACK_SIZE];
    float entries[TREE_STACK_SIZE];
    uint count = 0u;
    for (uint tree = 0u; tree < 2u; ++tree)
    {
        if (roots[tree] != NO_TREE)
        {
            waiting[count] = roots[tree];
            entries[count++] = 0.0;
        }
    }
    while (count > 0u)
    {
        uint place = waiting[--count];
        if (entries[count] >= hit.distance)
        {
            continue;
        }
        TreeNode node = nodes[place];
        if (node.count == 0u)
        {
            // The nearer child last, so it comes off first and may hide the other.
            uint nearer = place + 1u;
            uint farther = node.first;
            float near_entry
                = enters_box(nodes[nearer], origin, inverse_direction, hit.distance);
            float far_entry
                = enters_box(nodes[farther], origin, inverse_direction, hit.distance);
            if (far_entry < near_entry)
            {
                uint child = nearer;
                nearer = farther;
                farther = child;
                float entry = near_entry;
                near_entry = far_entry;
                far_entry = entry;
            }
            if (far_entry < NOTHING)
            {
                waiting[count] = farther;
                entries[count++] = far_entry;
            }
            if (near_entry < NOTHING)
            {
                waiting[count] = nearer;
                entries[count++] = near_entry;
            }
            continue;
        }
        for (uint index = node.first; index < node.first + node.count; ++index)
        {
            float distance = meets_triangle(triangles[index], origin, direction);
            if (abs(distance) >= hit.distance)
            {
                continue;
            }
            uint coverage = triangles[index].color >> 24;
            if (coverage < 255u && (hash(seed ^ hash(index)) & 255u) >= coverage)
            {
                continue;
            }
            hit.distance = abs(distance);
            hit.place = index;
            hit.is_found = true;
            hit.is_back = distance < 0.0 && coverage == 255u;
        }
        if (takes_any && hit.is_found)
        {
            return hit;
        }
    }
    return hit;
}

float3 triangle_color(uint place)
{
    uint color = triangles[place].color;
    return float3(color & 255u, (color >> 8) & 255u, (color >> 16) & 255u) / 255.0;
}
