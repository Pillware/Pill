// How far from the camera's plane the surface behind a depth value is. `unpack` is what
// `camera::distance_from_depth` returns, for a view with or without perspective.
float view_distance(float4 unpack, float depth)
{
    return (unpack.x + unpack.y * depth) / (unpack.z + unpack.w * depth);
}

// The texel of a texture of this size that a place in it falls on.
int2 texel_at(float2 place, float2 size)
{
    return int2(clamp(place * size, float2(0.0, 0.0), size - 1.0));
}
