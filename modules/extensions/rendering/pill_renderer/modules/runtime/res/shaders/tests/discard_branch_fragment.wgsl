@fragment
fn fs_main(@location(0) colour: vec4<f32>) -> @location(0) vec4<f32> {
    if (colour.a < 0.5) {
        discard;
    }
    return colour;
}
