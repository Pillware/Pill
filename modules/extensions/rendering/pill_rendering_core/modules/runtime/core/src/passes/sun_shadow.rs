//! # Responsibilities
//! - Draws what stands between one directional light and the view into that light's shadow map.

// External crates
use glam::camera::rh::{proj::directx::orthographic, view::look_to_mat4};
use glam::{Mat4, Quat, Vec3};
use pill_engine::common_components::rotation_or_identity;
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{
    engine_shader, BindGroupId, Bindings, BufferId, BufferUsage, DepthBias, PipelineId,
    RenderPipelineDescriptor, ShaderFile, TextureFormat,
};
use pill_renderer_api::pass::{
    FrameContext, InitContext, Pass, PassIo, PixelBuffer, QueryHandle, Target, View,
};
use pill_renderer_api::pipeline::Pipeline;
use pill_renderer_api::{CullMode, DirectionalLightBlock, LightBlock};

// Current crate
use super::opaque;
use crate::camera::{sanitize_orthographic_height, sanitize_projection_inputs, CameraParameters};
use crate::queries::SceneQuery;
use crate::scene::visibility::ViewFrustum;
use crate::scene::Aabb;

const CASTER: ShaderFile = engine_shader(
    "shaders/sun_shadow/caster_vertex.hlsl",
    "shaders/sun_shadow/caster_fragment.hlsl",
);
const CUTOUT_CASTER: ShaderFile = engine_shader(
    "shaders/sun_shadow/cutout_caster_vertex.hlsl",
    "shaders/sun_shadow/cutout_caster_fragment.hlsl",
);

/// What the pass reads.
pub struct SunShadowInputs {
    pub scene: QueryHandle<SceneQuery>,
}

/// What the pass writes: the map, and a uniform buffer that says how to read it.
#[derive(Clone, Copy)]
pub struct SunShadowOutputs {
    pub map: Target,
    pub values: PixelBuffer,
}

impl SunShadowOutputs {
    /// Adds the map and its values to a pipeline.
    pub fn add(pipeline: &mut Pipeline, settings: &SunShadowSettings) -> Self {
        let size = (settings.map_size, settings.map_size);
        let values_size = size_of::<SunShadowValues>() as u64;
        Self {
            map: pipeline.fixed_target("sun_shadow", TextureFormat::Depth16Unorm, size),
            values: pipeline.fixed_buffer("sun_shadow_values", values_size, BufferUsage::Uniform),
        }
    }
}

/// How many texels the map has along each side, how far from the camera shadows reach, and what
/// keeps a surface from shading itself: a depth bias, and `normal_bias` texels along its normal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SunShadowSettings {
    pub map_size: u32,
    pub distance: f32,
    pub depth_bias: DepthBias,
    pub normal_bias: f32,
}

impl Default for SunShadowSettings {
    fn default() -> Self {
        Self {
            map_size: 2048,
            distance: 30.0,
            depth_bias: DepthBias {
                constant: 2,
                slope: 2.0,
            },
            normal_bias: 1.5,
        }
    }
}

/// Draws the shadow map of the first directional light that casts shadows.
pub struct SunShadowPass {
    pub inputs: SunShadowInputs,
    pub outputs: SunShadowOutputs,
    pub settings: SunShadowSettings,
}

/// What the pass holds on the GPU.
pub struct SunShadowGpu {
    solid: PipelineId,
    cutout: PipelineId,
    camera_values: BufferId,
    camera: BindGroupId,
}

/// `SunShadowParams` of `sun_shadow.hlsl`.
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct SunShadowValues {
    view_projection: Mat4,
    normal_offset: f32,
    distance: f32,
    map_size: f32,
    light_index: u32,
}

impl Pass for SunShadowPass {
    type Gpu = SunShadowGpu;

    fn io(&self, io: &mut PassIo) {
        io.query(self.inputs.scene);
        io.write(self.outputs.map);
        io.write(self.outputs.values);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<SunShadowGpu> {
        let format = ctx.format(self.outputs.map)?;
        let solid = RenderPipelineDescriptor {
            depth_bias: self.settings.depth_bias,
            ..RenderPipelineDescriptor::depth_only(CASTER, Bindings::Pass, format)
        };
        let materials = Bindings::MaterialOf(opaque::CUTOUT_SHADER.fragment);
        let cutout = RenderPipelineDescriptor {
            depth_bias: self.settings.depth_bias,
            cull: CullMode::None,
            ..RenderPipelineDescriptor::depth_only(CUTOUT_CASTER, materials, format)
        };
        let size = size_of::<CameraParameters>() as u64;
        let camera_values =
            ctx.gpu
                .create_buffer("sun shadow camera", size, BufferUsage::Uniform)?;
        Ok(SunShadowGpu {
            solid: ctx.gpu.create_render_pipeline(&solid)?,
            cutout: ctx.gpu.create_render_pipeline(&cutout)?,
            camera_values,
            camera: ctx.gpu.create_camera(camera_values)?,
        })
    }

    fn draw(&mut self, gpu: &mut SunShadowGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let map_size = frame.gpu.texture_size(frame.texture(self.outputs.map)?).0;
        let scene = frame.query(self.inputs.scene)?;
        let mut values = SunShadowValues::default();
        let mut casters = Vec::new();
        if let Some((light_index, light)) = casting_light(&frame.data.lights) {
            let slice = ViewSlice::of_view(&frame.view(), self.settings.distance);
            let fit = LightFit::new(&slice, -Vec3::from(light.direction), map_size);
            casters = scene.draws_in(frame.gpu, &fit.caster_frustum());
            let slots = casters.iter().flat_map(|draw| draw.instances.clone());
            let bounds = slots.map(|slot| &scene.scene().bounds()[slot as usize]);
            values = SunShadowValues {
                view_projection: fit.view_projection(fit.nearest_to_light(bounds)),
                normal_offset: self.settings.normal_bias * fit.texel_size,
                distance: slice.far,
                map_size: map_size as f32,
                light_index,
            };
        }
        // With nothing to draw the map says nothing, so the shaders are told not to read it.
        if casters.is_empty() {
            values.distance = 0.0;
        }
        let values_buffer = frame.buffer(self.outputs.values)?;
        frame
            .gpu
            .write_buffer(values_buffer, 0, bytemuck::bytes_of(&values));
        if casters.is_empty() {
            frame.takes_first_use(self.outputs.map)?;
            return Ok(());
        }

        let mut camera = CameraParameters::new();
        camera.update_from_matrices([0.0; 3], values.view_projection);
        frame
            .gpu
            .write_buffer(gpu.camera_values, 0, bytemuck::bytes_of(&camera));
        let instances = frame.query_gpu(self.inputs.scene)?.id;
        let solid = frame.gpu.shader_key(&opaque::SHADER);
        let cutout = frame.gpu.shader_key(&opaque::CUTOUT_SHADER);

        let mut pass = frame.begin("sun shadow", &[], Some(self.outputs.map), None, None)?;
        pass.set_bind_group(1, gpu.camera);
        pass.set_vertex_buffer(1, instances);
        pass.set_pipeline(gpu.solid);
        for draw in &casters {
            if draw.material.shader.is_some() && draw.material.shader == solid {
                pass.draw_mesh(&draw.mesh, draw.instances.clone());
            }
        }
        pass.set_pipeline(gpu.cutout);
        for draw in &casters {
            if draw.material.shader.is_some() && draw.material.shader == cutout {
                pass.set_material(&draw.material);
                pass.draw_mesh(&draw.mesh, draw.instances.clone());
            }
        }
        Ok(())
    }
}

/// The light the map is drawn for, and its place in the block.
fn casting_light(lights: &LightBlock) -> Option<(u32, &DirectionalLightBlock)> {
    let live = &lights.directional[..lights.directional_count()];
    (0..)
        .zip(live)
        .find(|(_, light)| light.casts_shadows != 0.0 && light.intensity > 0.0)
}

/// The part of a view that shows shadows: from `near` to `far` along `forward`. A corner is how
/// far the view's corners are from that line, at each end.
struct ViewSlice {
    position: Vec3,
    forward: Vec3,
    near: f32,
    far: f32,
    near_corner: f32,
    far_corner: f32,
}

impl ViewSlice {
    fn of_view(view: &View, distance: f32) -> Self {
        let (vertical_fov, near, far, _) = sanitize_projection_inputs(&view.camera);
        let far = far.min(distance).max(near + 1e-3);
        let aspect_ratio = view.viewport.width as f32 / view.viewport.height as f32;
        let half_height = |distance: f32| {
            if view.camera.orthographic {
                sanitize_orthographic_height(&view.camera).0 * 0.5
            } else {
                distance * (vertical_fov.to_radians() * 0.5).tan()
            }
        };
        let corner = |distance| half_height(distance) * aspect_ratio.hypot(1.0);
        let rotation = Quat::from_array(rotation_or_identity(view.transform.rotation));
        Self {
            position: Vec3::from(view.transform.translation),
            forward: rotation * Vec3::NEG_Z,
            near,
            far,
            near_corner: corner(near),
            far_corner: corner(far),
        }
    }
}

/// The box a shadow map covers, in the light's own space. That looks along -Z, so `max.z` is the
/// side nearest to the light.
struct LightFit {
    view: Mat4,
    min: Vec3,
    max: Vec3,
    texel_size: f32,
}

impl LightFit {
    /// The box around the sphere around the slice. The sphere is as large whichever way the
    /// camera turns, and the box moves by whole texels, so the edges of shadows stand still.
    fn new(slice: &ViewSlice, direction: Vec3, map_size: u32) -> Self {
        let direction = direction.normalize_or(Vec3::NEG_Y);
        let ViewSlice { near, far, .. } = *slice;
        let [near_squared, far_squared] =
            [slice.near_corner, slice.far_corner].map(|corner| corner * corner);
        // The point on the view's line as far from the near corners as from the far ones.
        let between = (near + far + (far_squared - near_squared) / (far - near)) * 0.5;
        let center = between.min(far);
        let radius = (center - near)
            .hypot(slice.near_corner)
            .max((far - center).hypot(slice.far_corner));
        // Rounded up, so the last digits of the sum do not change the size of a texel.
        let radius = (radius * 16.0).ceil() / 16.0;

        let view = look_to_mat4(Vec3::ZERO, direction, light_up(direction));
        let texel_size = 2.0 * radius / map_size.max(1) as f32;
        let mut center = view.transform_point3(slice.position + slice.forward * center);
        center.x = (center.x / texel_size).floor() * texel_size;
        center.y = (center.y / texel_size).floor() * texel_size;
        Self {
            view,
            min: center - Vec3::splat(radius),
            max: center + Vec3::splat(radius),
            texel_size,
        }
    }

    /// From light-space height `nearest` down to the far side of the box.
    fn view_projection(&self, nearest: f32) -> Mat4 {
        let Self { min, max, .. } = self;
        orthographic(min.x, max.x, min.y, max.y, -nearest, -min.z) * self.view
    }

    /// Everything that can throw a shadow into the box, however near to the light it is.
    fn caster_frustum(&self) -> ViewFrustum {
        ViewFrustum::from_view_projection(&self.view_projection(self.max.z)).without_near_plane()
    }

    /// The light-space height of the nearest of these world boxes, or of the box itself.
    fn nearest_to_light<'a>(&self, bounds: impl Iterator<Item = &'a Aabb>) -> f32 {
        let height = self.view.row(2);
        let heights = bounds.map(|bounds| {
            let (min, max) = (Vec3::from(bounds.min), Vec3::from(bounds.max));
            let (center, extent) = ((min + max) * 0.5, (max - min) * 0.5);
            let normal = height.truncate();
            normal.dot(center) + normal.abs().dot(extent) + height.w
        });
        heights.fold(self.max.z, f32::max)
    }
}

/// The light view's up: -Z, turned as straight down turns to `direction`. A sun that crosses the
/// sky never flips it.
fn light_up(direction: Vec3) -> Vec3 {
    Quat::from_rotation_arc(Vec3::NEG_Y, direction) * Vec3::NEG_Z
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOWN_AND_ASIDE: Vec3 = Vec3::new(0.3, -0.9, 0.3);

    fn slice(forward: Vec3) -> ViewSlice {
        let corner = 30_f32.to_radians().tan() * (16.0_f32 / 9.0).hypot(1.0);
        ViewSlice {
            position: Vec3::new(0.0, 2.0, 5.0),
            forward: forward.normalize(),
            near: 0.1,
            far: 20.0,
            near_corner: 0.1 * corner,
            far_corner: 20.0 * corner,
        }
    }

    fn lies_in(matrix: Mat4, point: Vec3) -> bool {
        let point = matrix.project_point3(point);
        point.x.abs() <= 1.0 && point.y.abs() <= 1.0 && (0.0..=1.0).contains(&point.z)
    }

    #[test]
    fn box_holds_every_corner_of_the_slice() {
        let view = slice(Vec3::new(0.2, -0.1, -1.0));
        let fit = LightFit::new(&view, DOWN_AND_ASIDE, 2048);
        let matrix = fit.view_projection(fit.max.z);
        let side = view.forward.any_orthonormal_vector();
        for (distance, corner) in [(view.near, view.near_corner), (view.far, view.far_corner)] {
            for turn in 0..8 {
                let around = Quat::from_axis_angle(view.forward, turn as f32);
                let point = view.position + view.forward * distance + around * side * corner;
                assert!(lies_in(matrix, point), "{point}");
            }
        }
    }

    #[test]
    fn camera_turns_texel_size_stays() {
        let [ahead, aside] = [Vec3::NEG_Z, Vec3::new(1.0, -0.3, 0.2)]
            .map(|forward| LightFit::new(&slice(forward), DOWN_AND_ASIDE, 2048));
        assert_eq!(ahead.texel_size, aside.texel_size);
    }

    #[test]
    fn box_moves_by_whole_texels() {
        let fit = LightFit::new(&slice(Vec3::NEG_Z), DOWN_AND_ASIDE, 1024);
        let texels = (fit.min.x + fit.max.x) * 0.5 / fit.texel_size;
        assert!((texels - texels.round()).abs() < 1e-2, "{texels}");
    }

    #[test]
    fn casters_above_the_box_are_kept_and_beyond_or_beside_it_are_not() {
        let fit = LightFit::new(&slice(Vec3::NEG_Z), Vec3::NEG_Y, 1024);
        let to_world = fit.view.inverse();
        let cube = |x: f32, z: f32| {
            let place = to_world.transform_point3(Vec3::new(x, (fit.min.y + fit.max.y) * 0.5, z));
            Aabb {
                min: (place - 1.0).to_array(),
                max: (place + 1.0).to_array(),
            }
        };
        let middle = (fit.min.x + fit.max.x) * 0.5;
        let above = cube(middle, fit.max.z + 10.0);
        let frustum = fit.caster_frustum();
        assert!(frustum.intersects(&above));
        assert!(!frustum.intersects(&cube(middle, fit.min.z - 10.0)));
        assert!(!frustum.intersects(&cube(fit.max.x + 10.0, fit.max.z)));

        let nearest = fit.nearest_to_light([above, Aabb::EMPTY].iter());
        assert!((nearest - fit.max.z - 11.0).abs() < 1e-3, "{nearest}");
        assert!(lies_in(
            fit.view_projection(nearest),
            Vec3::from(above.max) - 1.0
        ));
    }

    #[test]
    fn light_up_is_at_a_right_angle_and_steady_near_the_zenith() {
        for direction in [Vec3::NEG_Y, Vec3::X, DOWN_AND_ASIDE.normalize()] {
            assert!(light_up(direction).dot(direction).abs() < 1e-5);
        }
        let near_zenith = |angle: f32| light_up(Vec3::new(angle.sin(), -angle.cos(), 0.0));
        assert!(near_zenith(-1e-3).abs_diff_eq(near_zenith(1e-3), 1e-2));
    }

    #[test]
    fn first_light_that_casts_shadows_is_chosen() {
        let light = |casts_shadows| DirectionalLightBlock {
            intensity: 1.0,
            casts_shadows,
            ..Default::default()
        };
        let mut lights = LightBlock::new();
        lights.push_directional(light(0.0));
        assert!(casting_light(&lights).is_none());
        lights.push_directional(light(1.0));
        assert_eq!(casting_light(&lights).map(|(index, _)| index), Some(1));
    }
}
