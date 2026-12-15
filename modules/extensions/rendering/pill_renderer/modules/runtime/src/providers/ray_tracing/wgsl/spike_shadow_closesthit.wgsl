// Spike closest-hit stage: the ray met geometry, so the pixel is blocked, and
// the two built-ins that identify the instance are recorded for the test to
// read back.

enable wgpu_ray_tracing_pipeline;

struct Payload {
    visible: f32,
    custom_data: u32,
    instance: f32,
};

var<incoming_ray_payload> payload: Payload;

@closest_hit
@incoming_payload(payload)
fn closesthit_main(
    @builtin(instance_custom_data) custom_data: u32,
    @builtin(instance_index) instance: u32,
) {
    payload.visible = 0.0;
    payload.custom_data = custom_data;
    payload.instance = f32(instance);
}
