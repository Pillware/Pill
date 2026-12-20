//! # Responsibilities
//! - Draws the scene's sky where no mesh covered the target.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{
    Bindings, DepthUse, PipelineId, RenderPipelineDescriptor, ShaderSource, TextureFormat,
};
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, Target};
use pill_renderer_api::AssetKey;

/// What the pass reads.
pub struct SkyInputs {
    pub depth: Target,
}

/// What the pass writes.
pub struct SkyOutputs {
    pub color: Target,
}

/// Draws the sky behind the meshes.
pub struct SkyPass {
    pub inputs: SkyInputs,
    pub outputs: SkyOutputs,
}

/// One pipeline per shader a sky material was drawn with.
pub struct SkyGpu {
    format: TextureFormat,
    pipelines: Vec<(AssetKey, PipelineId)>,
}

impl Pass for SkyPass {
    type Gpu = SkyGpu;

    fn io(&self, io: &mut PassIo) {
        io.read(self.inputs.depth);
        io.write(self.outputs.color);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<SkyGpu> {
        Ok(SkyGpu {
            format: ctx.format(self.outputs.color)?,
            pipelines: Vec::new(),
        })
    }

    fn draw(&mut self, gpu: &mut SkyGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let sky = frame.data.sky;
        let Some(material) = sky.and_then(|sky| frame.gpu.material(sky.material)) else {
            return Ok(());
        };
        let Some(shader) = material.shader else {
            return Ok(());
        };
        let known = gpu.pipelines.iter().find(|(known, _)| *known == shader);
        let pipeline = match known {
            Some((_, pipeline)) => *pipeline,
            None => {
                let pipeline = frame
                    .gpu
                    .create_render_pipeline(&sky_pipeline(shader, gpu.format))?;
                gpu.pipelines.push((shader, pipeline));
                pipeline
            }
        };

        let mut pass =
            frame.begin_fullscreen_pass("sky", self.outputs.color, Some(self.inputs.depth))?;
        pass.set_pipeline(pipeline);
        pass.set_material(&material);
        pass.draw(0..3, 0..1);
        Ok(())
    }
}

/// The sky's triangle lies at the far plane, so the depth test keeps it behind every mesh.
fn sky_pipeline(shader: AssetKey, color_format: TextureFormat) -> RenderPipelineDescriptor {
    RenderPipelineDescriptor {
        bindings: Bindings::Material,
        depth: DepthUse::Test,
        ..RenderPipelineDescriptor::fullscreen(ShaderSource::Asset(shader), color_format)
    }
}
