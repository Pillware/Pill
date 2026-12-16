struct FragmentInput {
    @builtin(position) position: vec4<f32>,
};

@fragment
fn fs_main(input: FragmentInput) -> @location(0) vec4<f32> {
    if (input.position.x < 4.0) {
        discard;
    }
    return vec4<f32>(1.0, 0.0, 0.0, 1.0);
}
