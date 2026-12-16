struct PackParams {
    inverse_view_projection: mat4x4<f32>,
    camera_position: vec4<f32>,
    surface_size: vec2<u32>,
    viewport_offset: vec2<u32>,
    viewport_size: vec2<u32>,
    pad0: vec2<u32>,
    pad1: vec4<u32>,
};

@group(0) @binding(0) var<uniform> params: PackParams;
@group(0) @binding(1) var depth_texture: texture_depth_2d;
@group(0) @binding(2) var normals_texture: texture_2d<f32>;
@group(0) @binding(3) var motion_texture: texture_2d<f32>;
@group(0) @binding(4) var instance_texture: texture_2d<u32>;
@group(0) @binding(5) var<storage, read> instances: array<u32>;
@group(0) @binding(6) var<storage, read_write> geometry_out: array<vec2<u32>>;
@group(0) @binding(7) var<storage, read_write> surface_out: array<vec4<u32>>;
@group(0) @binding(8) var<storage, read_write> previous_out: array<vec2<u32>>;

const NO_HISTORY_MOTION_BITS: u32 = 0x7FFF7FFFu;
const INSTANCE_WORDS: u32 = 28u;

@compute @workgroup_size(8, 8)
fn cs_main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= params.viewport_size.x || id.y >= params.viewport_size.y) {
        return;
    }
    let px = params.viewport_offset.x + id.x;
    let py = params.viewport_offset.y + id.y;
    let coord = vec2<i32>(i32(px), i32(py));
    let flat = py * params.surface_size.x + px;
    let depth = textureLoad(depth_texture, coord, 0);
    if (depth >= 1.0) {
        let miss_distance = bitcast<u32>(-1.0);
        let miss = vec4<u32>(miss_distance, 0u, 0u, NO_HISTORY_MOTION_BITS);
        geometry_out[flat] = vec2<u32>(0u, 0u);
        surface_out[flat] = miss;
        previous_out[flat] = vec2<u32>(miss_distance, 0u);
        return;
    }
    let surface_size = vec2<f32>(params.surface_size);
    let ndc = vec3<f32>(
        ((f32(px) + 0.5) / surface_size.x) * 2.0 - 1.0,
        1.0 - ((f32(py) + 0.5) / surface_size.y) * 2.0,
        depth
    );
    let world = params.inverse_view_projection * vec4<f32>(ndc, 1.0);
    let raster_position = world.xyz / world.w;
    let near_clip = params.inverse_view_projection * vec4<f32>(ndc.x, ndc.y, 0.0, 1.0);
    let far_clip = params.inverse_view_projection * vec4<f32>(ndc.x, ndc.y, 1.0, 1.0);
    let origin = near_clip.xyz / near_clip.w;
    let direction = normalize(far_clip.xyz / far_clip.w - origin);
    let distance = length(raster_position - origin);
    let distance_bits = bitcast<u32>(distance);
    let normals = textureLoad(normals_texture, coord, 0);
    let geometry = vec2<u32>(
        pack2x16float(normals.xy),
        pack2x16float(normals.zw)
    );
    let index = textureLoad(instance_texture, coord, 0).x;
    let instance_base = index * INSTANCE_WORDS;
    let metallic = bitcast<f32>(instances[instance_base + 8u]);
    let roughness = bitcast<f32>(instances[instance_base + 9u]);
    let surface_word = pack2x16float(vec2<f32>(roughness, metallic));
    let motion = textureLoad(motion_texture, coord, 0).xy;
    let motion_bits = select(
        pack2x16float(motion),
        NO_HISTORY_MOTION_BITS,
        motion.x > 65000.0
    );
    geometry_out[flat] = geometry;
    surface_out[flat] = vec4<u32>(distance_bits, index, surface_word, motion_bits);
    previous_out[flat] = vec2<u32>(distance_bits, geometry.x);
}
