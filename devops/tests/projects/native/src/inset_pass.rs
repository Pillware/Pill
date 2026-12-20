//! # Responsibilities
//! - Shows a target in the lower left corner of another one, with a frame around it.

// External crates
use pill_renderer_api::components::RenderViewport;
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{AssetFile, BindGroupId, PipelineId, SamplerDescriptor, ShaderFile};
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, Target};

/// The engine's vertex stage with this project's fragment stage.
const SHADER: ShaderFile = ShaderFile {
    vertex: AssetFile::engine("shaders/post_processing/fullscreen_vertex.hlsl"),
    fragment: AssetFile::game("shaders/inset_fragment.hlsl"),
};

pub struct InsetInputs {
    pub picture: Target,
}

pub struct InsetOutputs {
    pub color: Target,
}

/// `size` is the share of the camera's view the picture takes, `frame` the frame's of the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InsetSettings {
    pub size: f32,
    pub frame: f32,
    pub frame_colour: [f32; 4],
}

impl Default for InsetSettings {
    fn default() -> Self {
        Self {
            size: 0.3,
            frame: 0.02,
            frame_colour: [1.0; 4],
        }
    }
}

/// Draws one picture inside another.
pub struct InsetPass {
    pub inputs: InsetInputs,
    pub outputs: InsetOutputs,
    pub settings: InsetSettings,
}

/// What the pass holds on the GPU.
pub struct InsetGpu {
    pipeline: PipelineId,
    values: BindGroupId,
    textures: BindGroupId,
}

impl Pass for InsetPass {
    type Gpu = InsetGpu;

    fn io(&self, io: &mut PassIo) {
        io.read(self.inputs.picture);
        io.write(self.outputs.color);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<InsetGpu> {
        let InsetSettings {
            frame,
            frame_colour,
            ..
        } = self.settings;
        let pipeline = ctx.fullscreen_pipeline(SHADER, self.outputs.color)?;
        let picture = ctx.texture(self.inputs.picture)?;
        let (width, height) = ctx.size(self.inputs.picture)?;
        let frame_size = [frame * height as f32 / width as f32, frame, 0.0, 0.0];
        let sampler = ctx.gpu.create_sampler(SamplerDescriptor::default())?;
        Ok(InsetGpu {
            pipeline,
            values: ctx.values(pipeline, &[frame_colour, frame_size])?,
            textures: ctx.textures(pipeline, &[(picture, sampler)])?,
        })
    }

    fn draw(&mut self, gpu: &mut InsetGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let view = frame.view().viewport;
        let share = |length: u32| ((length as f32 * self.settings.size) as u32).max(1);
        let corner = RenderViewport {
            y: view.y + view.height - share(view.height),
            width: share(view.width),
            height: share(view.height),
            ..view
        };
        let color = [self.outputs.color.into()];
        let mut pass = frame.begin("inset", &color, None, Some(corner), Some(corner))?;
        pass.set_pipeline(gpu.pipeline);
        pass.set_bind_group(2, gpu.values);
        pass.set_bind_group(3, gpu.textures);
        pass.draw(0..3, 0..1);
        Ok(())
    }
}
