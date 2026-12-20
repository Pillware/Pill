//! # Responsibilities
//! - Draws what stands between one directional light and the view into that light's shadow map.

// External crates
use glam::camera::rh::{proj::directx::orthographic, view::look_to_mat4};
use glam::{Mat4, Quat, Vec3};
use pill_engine::common_components::rotation_or_identity;
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{
    engine_shader, BindGroupId, Bindings, BufferUsage, DepthBias, PipelineId,
    RenderPipelineDescriptor, ShaderFile, TextureFormat,
};
use pill_renderer_api::pass::{
    FrameContext, InitContext, Pass, PassIo, PixelBuffer, QueryHandle, Target, View,
};
use pill_renderer_api::pipeline::Pipeline;
use pill_renderer_api::{CullMode, DirectionalLightBlock, LightBlock, Role};

// Current crate
use super::{opaque, FrameValues};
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

/// Shadows reach `distance` from the camera. The biases keep a surface from shading itself, the
/// second in texels. `map_size` is for [`SunShadowOutputs::add`]; an edit of the pass ignores it.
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
    camera_values: FrameValues,
    camera: BindGroupId,
}

/// `SunShadowParams` of `sun_shadow.hlsl`.
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct SunShadowValues {
    view_projection: Mat4,
    forward: Vec3,
    distance: f32,
    normal_offset: f32,
    map_size: f32,
    light_index: u32,
    unused: u32,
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
        // A caster between the light and the box throws the same shadow from the box's near side.
        let clamp_depth = ctx.gpu.can_clamp_depth();
        let solid = RenderPipelineDescriptor {
            depth_bias: self.settings.depth_bias,
            clamp_depth,
            ..RenderPipelineDescriptor::depth_only(CASTER, Bindings::Pass, format)
        };
        let materials = Bindings::MaterialOf(opaque::CUTOUT_SHADER.fragment);
        let cutout = RenderPipelineDescriptor {
            depth_bias: self.settings.depth_bias,
            clamp_depth,
            cull: CullMode::None,
            ..RenderPipelineDescriptor::depth_only(CUTOUT_CASTER, materials, format)
        };
        let camera_values = FrameValues::new::<CameraParameters>(ctx, "sun shadow camera")?;
        Ok(SunShadowGpu {
            solid: ctx.gpu.create_render_pipeline(&solid)?,
            cutout: ctx.gpu.create_render_pipeline(&cutout)?,
            camera: ctx.gpu.create_camera(camera_values.buffer)?,
            camera_values,
        })
    }

    fn draw(&mut self, gpu: &mut SunShadowGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let map_size = frame.gpu.texture_size(frame.texture(self.outputs.map)?).0;
        let scene = frame.query(self.inputs.scene)?;
        let mut values = SunShadowValues::default();
        let mut casters = Vec::new();
        // The lit shaders read a traced shadow instead of the map.
        let light = casting_light(&frame.data.lights)
            .filter(|_| !frame.gpu.is_traced(Role::ShadowVisibility));
        if let Some((light_index, light)) = light {
            let part = ShadowedPart::of_view(&frame.view(), self.settings.distance);
            let fit = LightFit::new(&part, -Vec3::from(light.direction), map_size);
            casters = scene.draws_in(frame.gpu, &fit.caster_frustum());
            let nearest = if frame.gpu.can_clamp_depth() {
                fit.max.z
            } else {
                let slots = casters.iter().flat_map(|draw| draw.instances.clone());
                fit.nearest_to_light(slots.map(|slot| &scene.scene().bounds()[slot as usize]))
            };
            values = SunShadowValues {
                view_projection: fit.view_projection(nearest),
                forward: part.forward,
                distance: part.distance,
                normal_offset: self.settings.normal_bias * fit.texel_size,
                map_size: map_size as f32,
                light_index,
                unused: 0,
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
        gpu.camera_values.write(frame.gpu, &camera);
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

/// The sphere around the part of a view that shows shadows: up to `distance` from the eye. A view
/// without perspective shows them up to that depth along `forward`, which is zero otherwise.
struct ShadowedPart {
    center: Vec3,
    radius: f32,
    distance: f32,
    forward: Vec3,
}

impl ShadowedPart {
    fn of_view(view: &View, distance: f32) -> Self {
        let (vertical_fov, near, far, _) = sanitize_projection_inputs(&view.camera);
        let aspect_ratio = view.viewport.width as f32 / view.viewport.height as f32;
        // How far the view's corners are from its middle, next to half its height.
        let corner = aspect_ratio.hypot(1.0);
        let eye = Vec3::from(view.transform.translation);
        let rotation = Quat::from_array(rotation_or_identity(view.transform.rotation));
        let forward = rotation * Vec3::NEG_Z;
        if view.camera.orthographic {
            let corner = sanitize_orthographic_height(&view.camera).0 * 0.5 * corner;
            let distance = far.min(distance).max(near + 1e-3);
            return Self {
                center: eye + forward * ((near + distance) * 0.5),
                radius: ((distance - near) * 0.5).hypot(corner),
                distance,
                forward,
            };
        }
        let angle = ((vertical_fov.to_radians() * 0.5).tan() * corner).atan();
        let distance = distance.min(far / angle.cos()).max(near);
        // The sphere through the eye and the corners, or the one the corners are widest in.
        let ahead = distance * angle.cos();
        let half = distance * 0.5 / angle.cos();
        let (ahead, radius) = if half < ahead {
            (half, half)
        } else {
            (ahead, distance * angle.sin())
        };
        Self {
            center: eye + forward * ahead,
            radius,
            distance,
            forward: Vec3::ZERO,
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
    /// The box around the sphere. That is as large whichever way the camera turns, and the box
    /// moves by whole texels, so the edges of shadows stand still.
    fn new(part: &ShadowedPart, direction: Vec3, map_size: u32) -> Self {
        let direction = direction.normalize_or(Vec3::NEG_Y);
        // Rounded up, so the last digits of the sum do not change the size of a texel.
        let radius = (part.radius * 16.0).ceil() / 16.0;

        let view = look_to_mat4(Vec3::ZERO, direction, light_up(direction));
        let texel_size = 2.0 * radius / map_size.max(1) as f32;
        let mut center = view.transform_point3(part.center);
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
        let heights = bounds.map(|bounds| bounds.farthest_along(height));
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
    use pill_renderer_api::{RenderViewport, SurfaceId};
    use pill_rendering::{CameraComponent, TransformComponent};

    use super::*;
    use crate::camera::look_at_transform;

    const DOWN_AND_ASIDE: Vec3 = Vec3::new(0.3, -0.9, 0.3);

    const EYE: Vec3 = Vec3::new(0.0, 2.0, 5.0);
    const REACH: f32 = 20.0;

    /// A view 60 degrees high, or 30 units high without perspective.
    fn view(forward: Vec3, orthographic: bool) -> View {
        View {
            surface: SurfaceId::PRIMARY,
            camera: CameraComponent {
                vertical_fov: 60.0,
                orthographic,
                orthographic_height: 30.0,
                ..Default::default()
            },
            transform: TransformComponent {
                translation: EYE.to_array(),
                ..look_at_transform(Vec3::ZERO, forward)
            },
            viewport: RenderViewport::full(1600, 900),
            size: (1600, 900),
        }
    }

    fn part(forward: Vec3) -> ShadowedPart {
        ShadowedPart::of_view(&view(forward, false), REACH)
    }

    fn lies_in(matrix: Mat4, point: Vec3) -> bool {
        let point = matrix.project_point3(point);
        point.x.abs() <= 1.0 && point.y.abs() <= 1.0 && (0.0..=1.0).contains(&point.z)
    }

    #[test]
    fn box_holds_every_point_that_shows_a_shadow() {
        for orthographic in [false, true] {
            let view = view(Vec3::new(0.2, -0.1, -1.0), orthographic);
            let part = ShadowedPart::of_view(&view, REACH);
            let fit = LightFit::new(&part, DOWN_AND_ASIDE, 2048);
            let matrix = fit.view_projection(fit.max.z);
            let to_world = CameraParameters::of_view(&view).inverse_view_projection_matrix;
            let mut farthest = 0.0_f32;
            for step in 0..4000 {
                let along = |factor: f32| (step as f32 * factor).fract() * 2.0 - 1.0;
                let pixel =
                    |depth| to_world.project_point3(Vec3::new(along(0.7549), along(0.5698), depth));
                let (from, to) = (pixel(0.0), pixel(1.0));
                let point = if orthographic {
                    from + (to - from).normalize() * (REACH - 0.2) * along(0.4386).abs()
                } else {
                    EYE + (to - from).normalize() * REACH * along(0.4386).abs()
                };
                farthest = farthest.max((point - part.center).length());
                assert!(lies_in(matrix, point), "{point} of {orthographic}");
            }
            assert!(
                farthest > part.radius * 0.95,
                "{farthest} of {}",
                part.radius
            );
        }
    }

    #[test]
    fn camera_turns_texel_size_stays() {
        let [ahead, aside] = [Vec3::NEG_Z, Vec3::new(1.0, -0.3, 0.2)]
            .map(|forward| LightFit::new(&part(forward), DOWN_AND_ASIDE, 2048));
        assert_eq!(ahead.texel_size, aside.texel_size);
    }

    #[test]
    fn box_moves_by_whole_texels() {
        let fit = LightFit::new(&part(Vec3::NEG_Z), DOWN_AND_ASIDE, 1024);
        let texels = (fit.min.x + fit.max.x) * 0.5 / fit.texel_size;
        assert!((texels - texels.round()).abs() < 1e-2, "{texels}");
    }

    #[test]
    fn casters_above_the_box_are_kept_and_beyond_or_beside_it_are_not() {
        let fit = LightFit::new(&part(Vec3::NEG_Z), Vec3::NEG_Y, 1024);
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
