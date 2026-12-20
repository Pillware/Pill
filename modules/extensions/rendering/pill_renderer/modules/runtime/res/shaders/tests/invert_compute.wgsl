@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var inverted: texture_storage_2d<rgba8unorm, write>;

@compute @workgroup_size(8, 8)
fn cs_main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(inverted);
    if any(id.xy >= size) {
        return;
    }
    let colour = textureLoad(picture, id.xy, 0);
    textureStore(inverted, id.xy, vec4<f32>(1.0 - colour.rgb, 1.0));
}
