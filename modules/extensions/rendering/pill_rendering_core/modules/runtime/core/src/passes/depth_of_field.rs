//! # Responsibilities
//! - Blurs what is nearer or farther than the distance the camera focuses on.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{
    AssetFile, BindGroupId, Binding, PipelineId, SamplerDescriptor, ShaderFile, TextureDescriptor,
    TextureFormat, TextureId, TextureUsage,
};
use pill_renderer_api::pass::{DrawInto, FrameContext, InitContext, Pass, PassIo, Target};

// Current crate
use super::FrameValues;
use crate::camera::distance_from_depth;

/// One step of the pass: an entry point of its shader file.
const fn step_shader(entry: &'static str) -> ShaderFile {
    ShaderFile {
        vertex: AssetFile::engine("shaders/post_processing/fullscreen_vertex.hlsl"),
        fragment: AssetFile::engine("shaders/post_processing/depth_of_field_fragment.hlsl"),
        fragment_entry: entry,
    }
}

/// The blurred layers hold light and how much of the picture they replace.
const LAYER: TextureFormat = TextureFormat::Rgba16Float;

/// How far the near blur spreads when `near_blur` is 1, in pixels of its texture. Past the second
/// number its samples lie too far apart to look smooth.
const NEAR_SPREAD: f32 = 2.7;
const LARGEST_NEAR_SPREAD: f32 = 4.0;

/// What the pass reads.
pub struct DepthOfFieldInputs {
    pub color: Target,
    pub depth: Target,
}

/// What the pass writes.
pub struct DepthOfFieldOutputs {
    pub focused: Target,
}

/// `focus_scale` is how fast things blur away from `focus_distance`. Things count as near once
/// they are blurred by `near_cut`, from 0 to 1. `squeeze` below 1 makes far highlights narrow.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DepthOfFieldSettings {
    pub focus_distance: f32,
    pub focus_scale: f32,
    pub near_blur: f32,
    pub near_cut: f32,
    pub squeeze: f32,
}

impl Default for DepthOfFieldSettings {
    fn default() -> Self {
        Self {
            focus_distance: 6.0,
            focus_scale: 2.0,
            near_blur: 1.0,
            near_cut: 0.9,
            squeeze: 1.0,
        }
    }
}

/// Blurs what is out of focus.
pub struct DepthOfFieldPass {
    pub inputs: DepthOfFieldInputs,
    pub outputs: DepthOfFieldOutputs,
    pub settings: DepthOfFieldSettings,
}

/// One fullscreen draw.
struct Step {
    label: &'static str,
    output: DrawInto,
    pipeline: PipelineId,
    values: Option<BindGroupId>,
    textures: BindGroupId,
}

/// What the pass holds on the GPU.
pub struct DepthOfFieldGpu {
    values: FrameValues,
    steps: Vec<Step>,
}

/// `DepthOfFieldParams` of `depth_of_field_fragment.hlsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct DepthOfFieldValues {
    distance_unpack: [f32; 4],
    focus_distance: f32,
    focus_scale: f32,
    squeeze: f32,
    near_cut: f32,
    near_spread: f32,
    unused: [f32; 3],
}

impl Pass for DepthOfFieldPass {
    type Gpu = DepthOfFieldGpu;

    fn io(&self, io: &mut PassIo) {
        io.read(self.inputs.color);
        io.read(self.inputs.depth);
        io.write(self.outputs.focused);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<DepthOfFieldGpu> {
        let values = FrameValues::new::<DepthOfFieldValues>(ctx, "depth of field values")?;
        let (width, height) = ctx.size(self.inputs.color)?;
        let mut layer = |label, format, divisor: u32| -> Result<TextureId> {
            ctx.gpu.create_texture(&TextureDescriptor {
                label,
                size: ((width / divisor).max(1), (height / divisor).max(1)),
                format,
                usage: TextureUsage::RenderTarget,
            })
        };
        let distance = layer("focus distance", TextureFormat::R16Float, 1)?;
        let quarter = layer("focus quarter", LAYER, 4)?;
        let far = layer("focus far", LAYER, 4)?;
        let near = layer("focus near", LAYER, 8)?;
        let near_blurred = layer("focus near blurred", LAYER, 8)?;
        let layers = layer("focus layers", LAYER, 4)?;

        let sampler = Binding::Sampler(ctx.gpu.create_sampler(SamplerDescriptor::default())?);
        let color = Binding::Texture(ctx.texture(self.inputs.color)?);
        let depth = Binding::Texture(ctx.texture(self.inputs.depth)?);
        let read = Binding::Texture;
        // Textures and samplers are in the order the shader file declares them.
        let steps: [(&str, &str, DrawInto, &[Binding]); 7] = [
            ("focus distance", "fs_distance", distance.into(), &[depth]),
            ("focus quarter", "fs_quarter", quarter.into(), &[color]),
            (
                "focus far",
                "fs_far",
                far.into(),
                &[sampler, read(distance), read(quarter)],
            ),
            (
                "focus near",
                "fs_near",
                near.into(),
                &[color, read(distance)],
            ),
            (
                "focus near blur",
                "fs_near_blur",
                near_blurred.into(),
                &[sampler, read(near)],
            ),
            (
                "focus layers",
                "fs_layers",
                layers.into(),
                &[sampler, read(far), read(near_blurred)],
            ),
            (
                "depth of field",
                "fs_focused",
                self.outputs.focused.into(),
                &[color, sampler, read(layers)],
            ),
        ];
        let mut built = Vec::with_capacity(steps.len());
        for (label, entry, output, textures) in steps {
            let reads_values = !matches!(entry, "fs_quarter" | "fs_focused");
            let pipeline = ctx.fullscreen_pipeline(step_shader(entry), output)?;
            built.push(Step {
                label,
                output,
                pipeline,
                values: match reads_values {
                    true => Some(values.bind(ctx, pipeline)?),
                    false => None,
                },
                textures: ctx.gpu.create_bind_group(pipeline, 3, textures)?,
            });
        }
        Ok(DepthOfFieldGpu {
            values,
            steps: built,
        })
    }

    fn draw(&mut self, gpu: &mut DepthOfFieldGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let settings = &self.settings;
        let values = DepthOfFieldValues {
            distance_unpack: distance_from_depth(&frame.view().camera),
            focus_distance: settings.focus_distance.max(1e-4),
            focus_scale: settings.focus_scale,
            squeeze: settings.squeeze,
            near_cut: settings.near_cut,
            near_spread: (NEAR_SPREAD * settings.near_blur).clamp(0.0, LARGEST_NEAR_SPREAD),
            unused: [0.0; 3],
        };
        gpu.values.write(frame.gpu, &values);
        for step in &gpu.steps {
            frame.draw_fullscreen(
                step.label,
                step.output,
                step.pipeline,
                step.values,
                step.textures,
            )?;
        }
        Ok(())
    }
}
