struct DiscardInput
{
    float4 position : SV_Position;
};

// Discards alternate stripes so the discard prepass path is observable.
[shader("fragment")]
float4 fs_main(DiscardInput input) : SV_Target0
{
    if (frac(input.position.x / 16.0) < 0.5)
    {
        discard;
    }
    return float4(0.25, 0.5, 0.75, 1.0);
}
