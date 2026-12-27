//! # Responsibilities
//! - Adds what smooth surfaces mirror: the rest of the picture where it shows it, and the sky.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{engine_shader, BindGroupId, Binding, PipelineId, ShaderFile};
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, Target};
use pill_renderer_api::Role;

// Current crate
use super::{FrameValues, SurfaceMaterial};
use crate::camera::distance_from_depth;

const SHADER: ShaderFile = engine_shader(
    "shaders/post_processing/fullscreen_vertex.hlsl",
    "shaders/reflections/reflections_fragment.hlsl",
);

/// What the pass reads. `color` comes from an [`super::OpaquePass`] whose inputs say that its
/// reflections follow.
pub struct ReflectionsInputs {
    pub color: Target,
    pub depth: Target,
    pub material: SurfaceMaterial,
}

/// What the pass writes.
pub struct ReflectionsOutputs {
    pub color: Target,
}

/// A ray takes `steps` along the screen and then `refinements` around the place it went behind
/// something, which hides it for `thickness` metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReflectionsSettings {
    pub steps: u32,
    pub refinements: u32,
    pub thickness: f32,
    /// The share of the picture along its border where reflections fade out.
    pub edge_fade: f32,
    /// Shows what surfaces mirror without the picture it is added to.
    pub is_alone: bool,
    /// Rougher surfaces mirror the sky alone, fading from the first value to the second.
    pub roughness_fade: [f32; 2],
}

impl Default for ReflectionsSettings {
    fn default() -> Self {
        Self {
            steps: 16,
            refinements: 6,
            thickness: 0.25,
            edge_fade: 0.05,
            is_alone: false,
            roughness_fade: [0.3, 0.5],
        }
    }
}

/// Adds reflections to a picture that was shaded without them.
pub struct ReflectionsPass {
    pub inputs: ReflectionsInputs,
    pub outputs: ReflectionsOutputs,
    pub settings: ReflectionsSettings,
}

/// What the pass holds on the GPU.
pub struct ReflectionsGpu {
    pipeline: PipelineId,
    values: FrameValues,
    values_group: BindGroupId,
    textures: BindGroupId,
}

/// `ReflectionsParams` of `reflections_fragment.hlsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ReflectionsValues {
    distance_unpack: [f32; 4],
    viewport: [f32; 4],
    thickness: f32,
    steps: f32,
    refinements: f32,
    edge_fade: f32,
    roughness_fade: [f32; 2],
    is_on: f32,
    is_alone: f32,
}

impl Pass for ReflectionsPass {
    type Gpu = ReflectionsGpu;

    fn io(&self, io: &mut PassIo) {
        io.read(self.inputs.color);
        io.read(self.inputs.depth);
        io.read(self.inputs.material.normal_and_roughness);
        io.read(self.inputs.material.reflectance);
        io.write(self.outputs.color);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<ReflectionsGpu> {
        let pipeline = ctx.fullscreen_pipeline(SHADER, self.outputs.color)?;
        let values = FrameValues::new::<ReflectionsValues>(ctx, "reflections values")?;
        let textures = [
            Binding::Texture(ctx.texture(self.inputs.color)?),
            Binding::Texture(ctx.texture(self.inputs.material.normal_and_roughness)?),
            Binding::Texture(ctx.texture(self.inputs.material.reflectance)?),
            Binding::Texture(ctx.texture(self.inputs.depth)?),
        ];
        Ok(ReflectionsGpu {
            pipeline,
            values_group: values.bind(ctx, pipeline)?,
            values,
            textures: ctx.gpu.create_bind_group(pipeline, 3, &textures)?,
        })
    }

    fn draw(&mut self, gpu: &mut ReflectionsGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let settings = &self.settings;
        let view = frame.view();
        // Traced reflections are already in the picture.
        let is_on = !frame.gpu.is_traced(Role::ReflectionColour);
        let values = ReflectionsValues {
            distance_unpack: distance_from_depth(&view.camera),
            viewport: view.viewport.as_floats(),
            thickness: settings.thickness.max(1e-3),
            steps: settings.steps as f32,
            refinements: settings.refinements as f32,
            edge_fade: settings.edge_fade,
            roughness_fade: settings.roughness_fade,
            is_on: if is_on { 1.0 } else { 0.0 },
            is_alone: if settings.is_alone { 1.0 } else { 0.0 },
        };
        gpu.values.write(frame.gpu, &values);
        frame.draw_fullscreen(
            "reflections",
            self.outputs.color,
            gpu.pipeline,
            gpu.values_group,
            gpu.textures,
        )
    }
}
