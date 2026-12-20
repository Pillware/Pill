// How far from the camera's plane the surface behind a depth value is. `unpack` is what
// `camera::distance_from_depth` returns, for a view with or without perspective.
float view_distance(float4 unpack, float depth)
{
    return (unpack.x + unpack.y * depth) / (unpack.z + unpack.w * depth);
}
