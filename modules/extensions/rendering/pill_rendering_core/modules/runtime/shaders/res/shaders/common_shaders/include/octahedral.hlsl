// Unit vectors as two numbers from -1 to 1: the sphere folded onto a square.

float2 octahedral_signs(float2 place)
{
    return float2(place.x >= 0.0 ? 1.0 : -1.0, place.y >= 0.0 ? 1.0 : -1.0);
}

float2 octahedral_encode(float3 direction)
{
    float2 place = direction.xy / (abs(direction.x) + abs(direction.y) + abs(direction.z));
    return direction.z >= 0.0 ? place : (1.0 - abs(place.yx)) * octahedral_signs(place);
}

float3 octahedral_decode(float2 place)
{
    float3 direction = float3(place, 1.0 - abs(place.x) - abs(place.y));
    float fold = saturate(-direction.z);
    direction.xy -= octahedral_signs(direction.xy) * fold;
    return normalize(direction);
}
