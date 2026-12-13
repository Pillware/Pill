// Spike miss stage: the ray reached the sky, so the pixel stays lit.

enable wgpu_ray_tracing_pipeline;

struct Payload {
    visible: f32,
    custom_data: u32,
    instance: f32,
};

var<incoming_ray_payload> payload: Payload;

@miss
@incoming_payload(payload)
fn miss_main() {
    // Deliberately not 1.0: the proof's readback has to tell a miss the stage
    // wrote apart from the value the ray generation stage left before tracing.
    payload.visible = 2.0;
    payload.custom_data = 0u;
    payload.instance = -1.0;
}
