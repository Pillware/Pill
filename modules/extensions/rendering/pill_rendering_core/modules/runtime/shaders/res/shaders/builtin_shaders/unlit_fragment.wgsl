@binding(0) @group(3) var color_texture_0 : texture_2d<f32>;

@binding(1) @group(3) var color_sampler_0 : sampler;

struct MaterialParams_std140_0
{
    @align(16) tint_0 : vec4<f32>,
};

@binding(0) @group(2) var<uniform> material_0 : MaterialParams_std140_0;
struct _MatrixStorage_float4x4_ColMajorstd140_0
{
    @align(16) data_0 : array<vec4<f32>, i32(4)>,
};

struct CameraParams_std140_0
{
    @align(16) camera_position_0 : vec3<f32>,
    @align(16) camera_view_projection_0 : _MatrixStorage_float4x4_ColMajorstd140_0,
    @align(16) camera_inverse_view_projection_0 : _MatrixStorage_float4x4_ColMajorstd140_0,
};

@binding(0) @group(1) var<uniform> camera_0 : CameraParams_std140_0;
struct FogParams_std140_0
{
    @align(16) color_0 : vec3<f32>,
    @align(4) density_0 : f32,
    @align(16) wetness_0 : f32,
};

@binding(2) @group(0) var<uniform> fog_0 : FogParams_std140_0;
fn fog_over_0( distance_0 : f32) -> f32
{
    return clamp(1.0f - exp(- fog_0.density_0 * fog_0.density_0 * distance_0 * distance_0), 0.0f, 1.0f);
}

fn apply_fog_0( color_1 : vec3<f32>,  world_position_0 : vec3<f32>) -> vec3<f32>
{
    var share_0 : f32 = fog_over_0(length(camera_0.camera_position_0 - world_position_0));
    return mix(color_1, fog_0.color_0, vec3<f32>(share_0));
}

fn storable_light_0( light_0 : vec3<f32>) -> vec3<f32>
{
    return min(light_0, vec3<f32>(65504.0f));
}

struct PixelOutput_0
{
    @location(0) output_0 : vec4<f32>,
};

struct pixelInput_0
{
    @location(0) tangent_space_position_0 : vec3<f32>,
    @location(1) vertex_texture_coords_0 : vec2<f32>,
    @location(2) TBN_tangent_0 : vec3<f32>,
    @location(3) TBN_bitangent_0 : vec3<f32>,
    @location(4) TBN_normal_0 : vec3<f32>,
    @location(5) world_position_1 : vec3<f32>,
};

struct LitVaryings_0
{
     tangent_space_position_1 : vec3<f32>,
     vertex_texture_coords_1 : vec2<f32>,
     TBN_tangent_1 : vec3<f32>,
     TBN_bitangent_1 : vec3<f32>,
     TBN_normal_1 : vec3<f32>,
     world_position_2 : vec3<f32>,
     sv_position_0 : vec4<f32>,
};

@fragment
fn fs_main( _S1 : pixelInput_0, @builtin(position) sv_position_1 : vec4<f32>) -> PixelOutput_0
{
    var _S2 : LitVaryings_0 = LitVaryings_0( _S1.tangent_space_position_0, _S1.vertex_texture_coords_0, _S1.TBN_tangent_0, _S1.TBN_bitangent_0, _S1.TBN_normal_0, _S1.world_position_1, sv_position_1 );
    var sampled_0 : vec4<f32> = (textureSample((color_texture_0), (color_sampler_0), (_S1.vertex_texture_coords_0)));
    var colour_0 : vec3<f32> = apply_fog_0(sampled_0.xyz * material_0.tint_0.xyz, _S1.world_position_1);
    var result_0 : PixelOutput_0;
    var _S3 : vec3<f32> = storable_light_0(colour_0);
    var _S4 : vec4<f32> = vec4<f32>(_S3, sampled_0.w);
    result_0.output_0 = _S4;
    return result_0;
}

