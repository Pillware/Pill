// A square facing the camera at each probe, on which the fragment stage draws a ball.
#include "common.hlsl"
#include "probes.hlsl"
#include "probe_view.hlsl"

[[vk::binding(0, 2)]] ConstantBuffer<ProbeParams> params;

[[vk::binding(0, 3)]] StructuredBuffer<Probe> probes;

// The size of a ball, as a share of the distance between two probes.
static const float PROBE_RADIUS = 0.06;

[shader("vertex")]
ProbeViewVaryings vs_main(uint vertex : SV_VertexID, uint instance : SV_InstanceID)
{
    ProbeGrid grid = params.grids[instance / PROBES_PER_GRID];
    Probe probe = probes[instance];
    float3 middle = middle_of_cell(grid, cell_of_probe(grid, instance)) + probe.offset;
    float3 to_camera = normalize(camera.camera_position - middle);
    float3 aside = abs(to_camera.y) < 0.99 ? float3(0.0, 1.0, 0.0) : float3(1.0, 0.0, 0.0);
    float3 right = normalize(cross(aside, to_camera));
    float3 top = cross(to_camera, right);

    static const float2 corners[6] = {
        float2(-1.0, -1.0), float2(1.0, -1.0), float2(1.0, 1.0),
        float2(-1.0, -1.0), float2(1.0, 1.0), float2(-1.0, 1.0)
    };
    float2 corner = corners[vertex];
    float3 position = middle + (right * corner.x + top * corner.y) * PROBE_RADIUS * grid.spacing;

    ProbeViewVaryings output;
    output.place = corner;
    // Purple where the probe knows nothing yet. `light_toward` states the rest.
    bool is_known = probe.trust > 0.0;
    float3x3 lean = float3x3(probe.lean_red, probe.lean_green, probe.lean_blue)
        * (is_known ? 2.0 : 0.0);
    output.light = is_known ? probe.light : float3(2.0, 0.0, 2.0);
    output.to_right = mul(lean, right);
    output.to_top = mul(lean, top);
    output.to_camera = mul(lean, to_camera);
    output.sv_position = mul(camera.camera_view_projection, float4(position, 1.0));
    return output;
}
