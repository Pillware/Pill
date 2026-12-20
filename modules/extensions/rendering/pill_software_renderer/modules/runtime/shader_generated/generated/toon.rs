// The toon shader, generated from its two stages.
//
// Written by pill_shader_translator: regenerate it, never edit it.

// External crates
use pill_shader_runtime::{BindingKind, Mat3, Mat4, ShaderBinding, ShaderInfo, Texture2d, Vec2, Vec3, Vec4, clamp_scalar, dot, exp, length, min, mix, normalize};

/// The `CameraParams_std140_0` struct.
#[repr(C)]
#[allow(non_camel_case_types, non_snake_case)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CameraParams_std140_0 {
    /// The `camera_position_0` member.
    pub camera_position_0: Vec3,
    /// The `camera_view_projection_0` member.
    pub camera_view_projection_0: Mat4,
    /// The `camera_inverse_view_projection_0` member.
    pub camera_inverse_view_projection_0: Mat4,
}

/// The `LitVaryings_0` struct.
#[repr(C)]
#[allow(non_camel_case_types, non_snake_case)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LitVaryings_0 {
    /// The `tangent_space_position_0` member.
    pub tangent_space_position_0: Vec3,
    /// The `vertex_texture_coords_0` member.
    pub vertex_texture_coords_0: Vec2,
    /// The `TBN_tangent_0` member.
    pub TBN_tangent_0: Vec3,
    /// The `TBN_bitangent_0` member.
    pub TBN_bitangent_0: Vec3,
    /// The `TBN_normal_0` member.
    pub TBN_normal_0: Vec3,
    /// The `world_position_0` member.
    pub world_position_0: Vec3,
    /// The `sv_position_0` member.
    pub sv_position_0: Vec4,
}

/// The `vertexInput_0` struct.
#[repr(C)]
#[allow(non_camel_case_types, non_snake_case)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct vertexInput_0 {
    /// The `vertex_position_0` member.
    pub vertex_position_0: Vec3,
    /// The `vertex_texture_coords_1` member.
    pub vertex_texture_coords_1: Vec2,
    /// The `vertex_normal_0` member.
    pub vertex_normal_0: Vec3,
    /// The `vertex_tangent_0` member.
    pub vertex_tangent_0: Vec3,
    /// The `vertex_bitangent_0` member.
    pub vertex_bitangent_0: Vec3,
    /// The `model_row_0_0` member.
    pub model_row_0_0: Vec4,
    /// The `model_row_1_0` member.
    pub model_row_1_0: Vec4,
    /// The `model_row_2_0` member.
    pub model_row_2_0: Vec4,
}

/// The `VertexInput_0` struct.
#[repr(C)]
#[allow(non_camel_case_types, non_snake_case)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VertexInput_0 {
    /// The `vertex_position_1` member.
    pub vertex_position_1: Vec3,
    /// The `vertex_texture_coords_2` member.
    pub vertex_texture_coords_2: Vec2,
    /// The `vertex_normal_1` member.
    pub vertex_normal_1: Vec3,
    /// The `vertex_tangent_1` member.
    pub vertex_tangent_1: Vec3,
    /// The `vertex_bitangent_1` member.
    pub vertex_bitangent_1: Vec3,
    /// The `model_row_0_1` member.
    pub model_row_0_1: Vec4,
    /// The `model_row_1_1` member.
    pub model_row_1_1: Vec4,
    /// The `model_row_2_1` member.
    pub model_row_2_1: Vec4,
}

/// The `MaterialParams_std140_0` struct.
#[repr(C)]
#[allow(non_camel_case_types, non_snake_case)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MaterialParams_std140_0 {
    /// The `base_color_0` member.
    pub base_color_0: Vec4,
}

/// The `DirectionalLightData_std140_0` struct.
#[repr(C)]
#[allow(non_camel_case_types, non_snake_case)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DirectionalLightData_std140_0 {
    /// The `direction_0` member.
    pub direction_0: Vec3,
    /// The `intensity_0` member.
    pub intensity_0: f32,
    /// The `colour_0` member.
    pub colour_0: Vec3,
    /// The `casts_shadows_0` member.
    pub casts_shadows_0: f32,
}

/// The `_Array_std140_DirectionalLightData4_0` struct.
#[repr(C)]
#[allow(non_camel_case_types, non_snake_case)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct _Array_std140_DirectionalLightData4_0 {
    /// The `data_0` member.
    pub data_0: [DirectionalLightData_std140_0; 4],
}

/// The `LightParams_std140_0` struct.
#[repr(C)]
#[allow(non_camel_case_types, non_snake_case)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LightParams_std140_0 {
    /// The `directional_0` member.
    pub directional_0: _Array_std140_DirectionalLightData4_0,
    /// The `ambient_0` member.
    pub ambient_0: Vec4,
    /// The `counts_0` member.
    pub counts_0: [u32; 4],
}

/// The `FogParams_std140_0` struct.
#[repr(C)]
#[allow(non_camel_case_types, non_snake_case)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FogParams_std140_0 {
    /// The `color_0` member.
    pub color_0: Vec3,
    /// The `density_0` member.
    pub density_0: f32,
    /// The `wetness_0` member.
    pub wetness_0: f32,
}

/// The `PixelOutput_0` struct.
#[repr(C)]
#[allow(non_camel_case_types, non_snake_case)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PixelOutput_0 {
    /// The `output_0` member.
    pub output_0: Vec4,
}

/// The `pixelInput_0` struct.
#[repr(C)]
#[allow(non_camel_case_types, non_snake_case)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct pixelInput_0 {
    /// The `tangent_space_position_0` member.
    pub tangent_space_position_0: Vec3,
    /// The `vertex_texture_coords_0` member.
    pub vertex_texture_coords_0: Vec2,
    /// The `TBN_tangent_0` member.
    pub TBN_tangent_0: Vec3,
    /// The `TBN_bitangent_0` member.
    pub TBN_bitangent_0: Vec3,
    /// The `TBN_normal_0` member.
    pub TBN_normal_0: Vec3,
    /// The `world_position_1` member.
    pub world_position_1: Vec3,
}

/// The `DirectionalLightData_0` struct.
#[repr(C)]
#[allow(non_camel_case_types, non_snake_case)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DirectionalLightData_0 {
    /// The `direction_0` member.
    pub direction_0: Vec3,
    /// The `intensity_0` member.
    pub intensity_0: f32,
    /// The `colour_0` member.
    pub colour_0: Vec3,
    /// The `casts_shadows_0` member.
    pub casts_shadows_0: f32,
}

/// The inverse_mat3_0 function.
#[allow(clippy::all, unused)]
pub fn inverse_mat3_0(
    m_0: Mat3,
) -> Mat3 {
    let mut inv_0: Mat3 = Default::default();
    let _s1 = ((m_0.columns[1].y * m_0.columns[2].z) - (m_0.columns[1].z * m_0.columns[2].y));
    let _s2 = ((m_0.columns[1].x * m_0.columns[2].z) - (m_0.columns[1].z * m_0.columns[2].x));
    let _s3 = ((m_0.columns[1].x * m_0.columns[2].y) - (m_0.columns[1].y * m_0.columns[2].x));
    let det_0 = (((m_0.columns[0].x * _s1) - (m_0.columns[0].y * _s2)) + (m_0.columns[0].z * _s3));
    let _s4 = (det_0.abs() < 1e-6_f32);
    if _s4 {
        return Mat3::from_columns([Vec3::new(1.0_f32, 0.0_f32, 0.0_f32), Vec3::new(0.0_f32, 1.0_f32, 0.0_f32), Vec3::new(0.0_f32, 0.0_f32, 1.0_f32)]);
    }
    let invdet_0 = (1.0_f32 / det_0);
    let _s5 = (_s1 * invdet_0);
    inv_0.columns[0].x = _s5;
    let _s6 = ((-((m_0.columns[0].y * m_0.columns[2].z) - (m_0.columns[0].z * m_0.columns[2].y))) * invdet_0);
    inv_0.columns[0].y = _s6;
    let _s7 = (((m_0.columns[0].y * m_0.columns[1].z) - (m_0.columns[0].z * m_0.columns[1].y)) * invdet_0);
    inv_0.columns[0].z = _s7;
    let _s8 = ((-_s2) * invdet_0);
    inv_0.columns[1].x = _s8;
    let _s9 = (((m_0.columns[0].x * m_0.columns[2].z) - (m_0.columns[0].z * m_0.columns[2].x)) * invdet_0);
    inv_0.columns[1].y = _s9;
    let _s10 = ((-((m_0.columns[0].x * m_0.columns[1].z) - (m_0.columns[0].z * m_0.columns[1].x))) * invdet_0);
    inv_0.columns[1].z = _s10;
    let _s11 = (_s3 * invdet_0);
    inv_0.columns[2].x = _s11;
    let _s12 = ((-((m_0.columns[0].x * m_0.columns[2].y) - (m_0.columns[0].y * m_0.columns[2].x))) * invdet_0);
    inv_0.columns[2].y = _s12;
    let _s13 = (((m_0.columns[0].x * m_0.columns[1].y) - (m_0.columns[0].y * m_0.columns[1].x)) * invdet_0);
    inv_0.columns[2].z = _s13;
    return inv_0;
}

/// The vertex function.
#[allow(clippy::all, unused)]
pub fn vertex(
    input: &vertexInput_0,
    camera_0: &CameraParams_std140_0,
) -> LitVaryings_0 {
    let mut output_0: LitVaryings_0 = Default::default();
    let model_matrix_0 = Mat4::from_columns([input.model_row_0_0, input.model_row_1_0, input.model_row_2_0, Vec4::new(0.0_f32, 0.0_f32, 0.0_f32, 1.0_f32)]);
    let _s16 = Mat3::from_columns([Vec3::new(model_matrix_0.columns[0].x, model_matrix_0.columns[0].y, model_matrix_0.columns[0].z), Vec3::new(model_matrix_0.columns[1].x, model_matrix_0.columns[1].y, model_matrix_0.columns[1].z), Vec3::new(model_matrix_0.columns[2].x, model_matrix_0.columns[2].y, model_matrix_0.columns[2].z)]);
    let _s17 = inverse_mat3_0(_s16);
    let normal_matrix_0 = _s17.transpose();
    let tangent_0 = normalize(normal_matrix_0.mul_row_vec(input.vertex_tangent_0));
    let bitangent_0 = normalize(normal_matrix_0.mul_row_vec(input.vertex_bitangent_0));
    let normal_0 = normalize(normal_matrix_0.mul_row_vec(input.vertex_normal_0));
    let tbn_matrix_0 = Mat3::from_columns([tangent_0, bitangent_0, normal_0]);
    let world_position_1 = model_matrix_0.mul_row_vec(Vec4::new(input.vertex_position_0.x, input.vertex_position_0.y, input.vertex_position_0.z, 1.0_f32));
    output_0.TBN_tangent_0 = tbn_matrix_0.columns[0];
    output_0.TBN_bitangent_0 = tbn_matrix_0.columns[1];
    output_0.TBN_normal_0 = tbn_matrix_0.columns[2];
    let _s18 = Vec3::new(world_position_1.x, world_position_1.y, world_position_1.z);
    let _s19 = tbn_matrix_0.mul_row_vec(_s18);
    output_0.tangent_space_position_0 = _s19;
    output_0.world_position_0 = _s18;
    output_0.vertex_texture_coords_0 = input.vertex_texture_coords_1;
    let _s20 = Mat4::from_columns([Vec4::new(camera_0.camera_view_projection_0.columns[0].x, camera_0.camera_view_projection_0.columns[1].x, camera_0.camera_view_projection_0.columns[2].x, camera_0.camera_view_projection_0.columns[3].x), Vec4::new(camera_0.camera_view_projection_0.columns[0].y, camera_0.camera_view_projection_0.columns[1].y, camera_0.camera_view_projection_0.columns[2].y, camera_0.camera_view_projection_0.columns[3].y), Vec4::new(camera_0.camera_view_projection_0.columns[0].z, camera_0.camera_view_projection_0.columns[1].z, camera_0.camera_view_projection_0.columns[2].z, camera_0.camera_view_projection_0.columns[3].z), Vec4::new(camera_0.camera_view_projection_0.columns[0].w, camera_0.camera_view_projection_0.columns[1].w, camera_0.camera_view_projection_0.columns[2].w, camera_0.camera_view_projection_0.columns[3].w)]).mul_row_vec(world_position_1);
    output_0.sv_position_0 = _s20;
    return output_0;
}

/// The builtin_diffuse_0 function.
#[allow(clippy::all, unused)]
pub fn builtin_diffuse_0(
    world_normal_0: Vec3,
    toward_light_0: Vec3,
) -> f32 {
    return clamp_scalar(dot(normalize(world_normal_0), toward_light_0), 0.0_f32, 1.0_f32);
}

/// The fog_over_0 function.
#[allow(clippy::all, unused)]
pub fn fog_over_0(
    distance_0: f32,
    fog_0: &FogParams_std140_0,
) -> f32 {
    return clamp_scalar((1.0_f32 - exp(((((-fog_0.density_0) * fog_0.density_0) * distance_0) * distance_0))), 0.0_f32, 1.0_f32);
}

/// The apply_fog_0 function.
#[allow(clippy::all, unused)]
pub fn apply_fog_0(
    color_1: Vec3,
    world_position_0: Vec3,
    camera_0: &CameraParams_std140_0,
    fog_0: &FogParams_std140_0,
) -> Vec3 {
    let share_0 = fog_over_0(length((camera_0.camera_position_0 - world_position_0)), fog_0);
    return mix(color_1, fog_0.color_0, share_0);
}

/// The storable_light_0 function.
#[allow(clippy::all, unused)]
pub fn storable_light_0(
    light_0: Vec3,
) -> Vec3 {
    return min(light_0, Vec3::new(65504.0_f32, 65504.0_f32, 65504.0_f32));
}

/// The fragment function.
#[allow(clippy::all, unused)]
pub fn fragment(
    input: &pixelInput_0,
    sv_position_1: Vec4,
    color_texture_0: &Texture2d<'_>,
    material_0: &MaterialParams_std140_0,
    lights_0: &LightParams_std140_0,
    camera_0: &CameraParams_std140_0,
    fog_0: &FogParams_std140_0,
) -> PixelOutput_0 {
    let mut result_0: PixelOutput_0 = Default::default();
    let mut light_index_0: u32 = 0_u32;
    let mut light_1: Vec3 = Default::default();
    let mut directional_1: DirectionalLightData_std140_0 = Default::default();
    let mut diffuse_0: f32 = Default::default();
    let mut band_0: i32 = Default::default();
    let mut light_2: Vec3 = Default::default();
    let mut light_index_1: u32 = Default::default();
    let sampled_0 = color_texture_0.sample_nearest(input.vertex_texture_coords_0);
    let albedo_0 = (Vec3::new(sampled_0.x, sampled_0.y, sampled_0.z) * Vec3::new(material_0.base_color_0.x, material_0.base_color_0.y, material_0.base_color_0.z));
    let _s3 = (Vec3::new(lights_0.ambient_0.x, lights_0.ambient_0.y, lights_0.ambient_0.z) * Vec3::new(lights_0.ambient_0.w, lights_0.ambient_0.w, lights_0.ambient_0.w));
    let _s4 = lights_0.counts_0[0];
    light_1 = _s3;
    loop {
            if (light_index_0 < _s4) {
            } else {
                break;
            }
            directional_1 = lights_0.directional_0.data_0.get(light_index_0 as usize).copied().unwrap_or_default();
            diffuse_0 = builtin_diffuse_0(input.TBN_normal_0, directional_1.direction_0);
            band_0 = ((diffuse_0 * 4.0_f32).min(3.0_f32) as i32);
            light_2 = (light_1 + ((directional_1.colour_0 * Vec3::new(directional_1.intensity_0, directional_1.intensity_0, directional_1.intensity_0)) * Vec3::new([0.15_f32, 0.35_f32, 0.65_f32, 1.0_f32].get(band_0 as usize).copied().unwrap_or_default(), [0.15_f32, 0.35_f32, 0.65_f32, 1.0_f32].get(band_0 as usize).copied().unwrap_or_default(), [0.15_f32, 0.35_f32, 0.65_f32, 1.0_f32].get(band_0 as usize).copied().unwrap_or_default())));
            light_index_1 = (light_index_0 + 1_u32);
            light_index_0 = light_index_1;
            light_1 = light_2;
    }
    let colour_1 = apply_fog_0((albedo_0 * light_1), input.world_position_1, camera_0, fog_0);
    let _s6 = storable_light_0(colour_1);
    let _s7 = Vec4::new(_s6.x, _s6.y, _s6.z, sampled_0.w);
    result_0.output_0 = _s7;
    return result_0;
}

/// What the toon shader is.
pub const SHADER_INFO: ShaderInfo = ShaderInfo {
    name: "toon",
    vertex: "vertex",
    fragment: "fragment",
    bindings: &[
        ShaderBinding {
            stage: "vertex",
            group: 1,
            binding: 0,
            kind: BindingKind::Uniform,
            name: "camera_0",
        },
        ShaderBinding {
            stage: "fragment",
            group: 3,
            binding: 0,
            kind: BindingKind::Texture,
            name: "color_texture_0",
        },
        ShaderBinding {
            stage: "fragment",
            group: 3,
            binding: 1,
            kind: BindingKind::Sampler,
            name: "color_sampler_0",
        },
        ShaderBinding {
            stage: "fragment",
            group: 2,
            binding: 0,
            kind: BindingKind::Uniform,
            name: "material_0",
        },
        ShaderBinding {
            stage: "fragment",
            group: 0,
            binding: 1,
            kind: BindingKind::Uniform,
            name: "lights_0",
        },
        ShaderBinding {
            stage: "fragment",
            group: 1,
            binding: 0,
            kind: BindingKind::Uniform,
            name: "camera_0",
        },
        ShaderBinding {
            stage: "fragment",
            group: 0,
            binding: 2,
            kind: BindingKind::Uniform,
            name: "fog_0",
        },
    ],
    reads_fragment_position: false,
};
