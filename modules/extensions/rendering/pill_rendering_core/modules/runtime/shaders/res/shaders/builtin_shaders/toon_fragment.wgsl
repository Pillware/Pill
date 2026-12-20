@binding(0) @group(3) var color_texture_0 : texture_2d<f32>;

@binding(1) @group(3) var color_sampler_0 : sampler;

struct MaterialParams_std140_0
{
    @align(16) base_color_0 : vec4<f32>,
};

@binding(0) @group(2) var<uniform> material_0 : MaterialParams_std140_0;
struct DirectionalLightData_std140_0
{
    @align(16) direction_0 : vec3<f32>,
    @align(4) intensity_0 : f32,
    @align(16) colour_0 : vec3<f32>,
    @align(4) casts_shadows_0 : f32,
};

struct _Array_std140_DirectionalLightData4_0
{
    @align(16) data_0 : array<DirectionalLightData_std140_0, i32(4)>,
};

struct LightParams_std140_0
{
    @align(16) directional_0 : _Array_std140_DirectionalLightData4_0,
    @align(16) ambient_0 : vec4<f32>,
    @align(16) counts_0 : vec4<u32>,
};

@binding(1) @group(0) var<uniform> lights_0 : LightParams_std140_0;
struct _MatrixStorage_float4x4_ColMajorstd140_0
{
    @align(16) data_1 : array<vec4<f32>, i32(4)>,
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
const TOON_RAMP_0 : array<f32, i32(4)> = array<f32, i32(4)>( 0.15000000596046448f, 0.34999999403953552f, 0.64999997615814209f, 1.0f );
fn builtin_diffuse_0( world_normal_0 : vec3<f32>,  toward_light_0 : vec3<f32>) -> f32
{
    return saturate(dot(normalize(world_normal_0), toward_light_0));
}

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

struct DirectionalLightData_0
{
     direction_0 : vec3<f32>,
     intensity_0 : f32,
     colour_0 : vec3<f32>,
     casts_shadows_0 : f32,
};

@fragment
fn fs_main( _S1 : pixelInput_0, @builtin(position) sv_position_1 : vec4<f32>) -> PixelOutput_0
{
    var _S2 : LitVaryings_0 = LitVaryings_0( _S1.tangent_space_position_0, _S1.vertex_texture_coords_0, _S1.TBN_tangent_0, _S1.TBN_bitangent_0, _S1.TBN_normal_0, _S1.world_position_1, sv_position_1 );
    var result_0 : PixelOutput_0;
    var sampled_0 : vec4<f32> = (textureSample((color_texture_0), (color_sampler_0), (_S1.vertex_texture_coords_0)));
    var albedo_0 : vec3<f32> = sampled_0.xyz * material_0.base_color_0.xyz;
    var _S3 : vec3<f32> = lights_0.ambient_0.xyz * vec3<f32>(lights_0.ambient_0.w);
    var _S4 : u32 = lights_0.counts_0.x;
    var light_index_0 : u32 = u32(0);
    var light_1 : vec3<f32> = _S3;
    for(;;)
    {
        if(light_index_0 < _S4)
        {
        }
        else
        {
            break;
        }
        var directional_1 : DirectionalLightData_std140_0 = lights_0.directional_0.data_0[light_index_0];
        var _S5 : DirectionalLightData_0 = DirectionalLightData_0( lights_0.directional_0.data_0[light_index_0].direction_0, lights_0.directional_0.data_0[light_index_0].intensity_0, lights_0.directional_0.data_0[light_index_0].colour_0, lights_0.directional_0.data_0[light_index_0].casts_shadows_0 );
        var diffuse_0 : f32 = builtin_diffuse_0(_S1.TBN_normal_0, directional_1.direction_0);
        var band_0 : i32 = i32(min(diffuse_0 * 4.0f, 3.0f));
        var light_2 : vec3<f32> = light_1 + directional_1.colour_0 * vec3<f32>(directional_1.intensity_0) * vec3<f32>(TOON_RAMP_0[band_0]);
        var light_index_1 : u32 = light_index_0 + u32(1);
        light_index_0 = light_index_1;
        light_1 = light_2;
    }
    var colour_1 : vec3<f32> = apply_fog_0(albedo_0 * light_1, _S1.world_position_1);
    var _S6 : vec3<f32> = storable_light_0(colour_1);
    var _S7 : vec4<f32> = vec4<f32>(_S6, sampled_0.w);
    result_0.output_0 = _S7;
    return result_0;
}

