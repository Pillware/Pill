// Fragment source paired with the custom vertex fixture. The G-buffer prepass
// does not run this stage; it exists so the shader asset can be imported.
[shader("fragment")]
float4 fs_main() : SV_Target0
{
    return float4(0.5, 0.5, 0.5, 1.0);
}
