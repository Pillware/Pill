// Reflection closest-hit: the ray met geometry, so the payload carries what it
// met.
//
// The shadow pass's closest-hit needs nothing but the distance. This one needs
// the hit's own shading inputs, and they are not reachable from the ray tracing
// built-ins alone: the triangle's vertices live in the mesh's own buffers, and
// the material lives with the instance. So the frame uploads two tables - one
// entry per instance saying where its mesh's vertices and indices sit in the
// pool, and the pool itself - and this stage resolves the hit through them.
//
// `InstanceID()` is the instance's custom index in the top-level structure,
// which `acceleration.rs` fills with the draw's index in the frame. `PrimitiveIndex()`
// is the triangle within the mesh, so the pool lookup is the instance's index
// offset plus three times that.

struct ReflectionPayload
{
    float3 position;
    float3 normal;
    float3 albedo;
    float metallic;
    float roughness;
    float hit_distance;
};

// One instance's slice of the pool, laid out as `ReflectionInstance` declares it
// in `reflection_pass.rs`.
struct ReflectionInstance
{
    // Where this instance's vertices start, counted in `float4`s - two per
    // vertex, the position then the normal.
    uint vertex_offset;
    // Where this instance's indices start, counted in indices.
    uint index_offset;
    // The colour starts at byte 16: HLSL aligns a `float4` to 16 bytes, and
    // `ReflectionInstance` in `reflection_pass.rs` pads to the same offset.
    uint2 padding;
    // The material's base colour, as the PBR surface reads it.
    float4 base_color;
    // Metallic then roughness.
    float2 metallic_roughness;
    uint2 reserved;
};

[[vk::binding(2, 0)]]
StructuredBuffer<ReflectionInstance> instances;

// The pool: each vertex is two `float4`s, the object-space position then the
// object-space normal, so a stage needs no struct layout to agree on.
[[vk::binding(3, 0)]]
StructuredBuffer<float4> pool;

// The pool's indices, one triangle per three entries.
[[vk::binding(4, 0)]]
StructuredBuffer<uint> pool_indices;

[shader("closesthit")]
void closesthit_main(
    inout ReflectionPayload payload,
    in BuiltInTriangleIntersectionAttributes attributes
)
{
    payload.hit_distance = RayTCurrent();
    payload.position = WorldRayOrigin() + WorldRayDirection() * RayTCurrent();

    ReflectionInstance instance = instances[InstanceID()];
    uint triangle = PrimitiveIndex() * 3 + instance.index_offset;
    uint first = pool_indices[triangle + 0];
    uint second = pool_indices[triangle + 1];
    uint third = pool_indices[triangle + 2];

    float3 weights = float3(
        1.0 - attributes.barycentrics.x - attributes.barycentrics.y,
        attributes.barycentrics.x,
        attributes.barycentrics.y
    );
    // Two `float4`s per vertex: the position at `offset + 2 * vertex`, the
    // normal at the slot after it.
    uint slot = instance.vertex_offset + 2 * first;
    float3 first_position = pool[slot].xyz;
    float3 first_normal = pool[slot + 1].xyz;
    slot = instance.vertex_offset + 2 * second;
    float3 second_position = pool[slot].xyz;
    float3 second_normal = pool[slot + 1].xyz;
    slot = instance.vertex_offset + 2 * third;
    float3 third_position = pool[slot].xyz;
    float3 third_normal = pool[slot + 1].xyz;

    float3 object_position =
        first_position * weights.x + second_position * weights.y + third_position * weights.z;
    float3 object_normal =
        first_normal * weights.x + second_normal * weights.y + third_normal * weights.z;

    // The pool holds object space, so the instance's transform is what puts the
    // hit into the world the light rig lives in. `ObjectToWorld3x4()` is a
    // three-row matrix: the position takes all four columns, the normal only
    // the three the rotation is made of.
    float3x4 object_to_world = ObjectToWorld3x4();
    float4 homogeneous_position = float4(object_position, 1.0);
    float3 world_position = float3(
        dot(object_to_world[0], homogeneous_position),
        dot(object_to_world[1], homogeneous_position),
        dot(object_to_world[2], homogeneous_position)
    );
    float3x3 rotation = float3x3(
        object_to_world[0].xyz,
        object_to_world[1].xyz,
        object_to_world[2].xyz
    );

    // `mul(vector, matrix)` treats the vector as a row and so applies the
    // matrix's transpose: the normal takes `mul(matrix, vector)`.
    payload.normal = normalize(mul(rotation, object_normal));
    payload.albedo = instance.base_color.rgb;
    payload.metallic = instance.metallic_roughness.x;
    payload.roughness = instance.metallic_roughness.y;
    // The position the transform gives is more accurate than the ray's own
    // point for a triangle hit under a non-uniform scale.
    payload.position = world_position;
}
