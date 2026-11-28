// Reflection miss stage: the ray left the scene, so there is nothing to shade.
//
// The payload keeps its negative distance, which is how the ray generation stage
// tells a miss from a hit, and the colour of that pixel becomes the sky.

struct ReflectionPayload
{
    float3 position;
    float3 normal;
    float3 albedo;
    float metallic;
    float roughness;
    float hit_distance;
};

[shader("miss")]
void miss_main(inout ReflectionPayload payload)
{
    payload.hit_distance = -1.0;
}
