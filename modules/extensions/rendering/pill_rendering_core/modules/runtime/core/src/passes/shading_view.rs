//! # Responsibilities
//! - Draws the scene's meshes with one part of their light alone, to check a scene's lights.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::RenderPipelineDescriptor;
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo};

// Current crate
use super::opaque::{self, MaterialPipelines};
use super::{OpaqueInputs, OpaqueOutputs};

/// What a [`ShadingViewPass`] shows of each mesh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShadingView {
    /// All light on white surfaces that do not shine.
    Lighting,
    /// [`Self::Lighting`] with the materials' normal maps.
    DetailLighting,
    /// The base colour.
    Unlit,
    /// How many lamps may reach a pixel: blue for 1, then green, and red for 32 and up.
    LampCount,
    /// Light that comes from all around: the probes' where there are any, and else the sky's.
    Bounced,
}

impl ShadingView {
    /// Every view, in the order to go through them.
    pub const ALL: [Self; 5] = [
        Self::Lighting,
        Self::DetailLighting,
        Self::Unlit,
        Self::LampCount,
        Self::Bounced,
    ];

    /// Whether it shows light, which an eye gets used to, and not colours with a meaning.
    pub fn is_light(self) -> bool {
        !matches!(self, Self::Unlit | Self::LampCount)
    }

    /// The entry points for solid materials and for cutout materials.
    fn entries(self) -> [&'static str; 2] {
        match self {
            Self::Lighting => ["fs_lighting", "fs_lighting_cutout"],
            Self::DetailLighting => ["fs_detail_lighting", "fs_detail_lighting_cutout"],
            Self::Unlit => ["fs_unlit", "fs_unlit_cutout"],
            Self::LampCount => ["fs_lamp_count", "fs_lamp_count_cutout"],
            Self::Bounced => ["fs_bounced", "fs_bounced_cutout"],
        }
    }
}

/// Draws what [`super::OpaquePass`] would, in its place.
pub struct ShadingViewPass {
    pub inputs: OpaqueInputs,
    pub outputs: OpaqueOutputs,
    pub settings: ShadingView,
}

impl Pass for ShadingViewPass {
    type Gpu = MaterialPipelines;

    fn io(&self, io: &mut PassIo) {
        self.inputs.io(io);
        io.write(self.outputs.color);
        io.write(self.outputs.depth);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<MaterialPipelines> {
        let color = ctx.format(self.outputs.color)?;
        let fragment = "shaders/pbr_pipeline/shading_view_fragment.hlsl";
        let entries = self.settings.entries();
        opaque::material_pipelines(ctx.gpu, fragment, entries, |shader, bindings| {
            RenderPipelineDescriptor {
                bindings,
                ..RenderPipelineDescriptor::meshes(shader, color)
            }
        })
    }

    fn draw(&mut self, gpu: &mut MaterialPipelines, frame: &mut FrameContext<'_>) -> Result<()> {
        let pipelines = opaque::pipelines_by_shader(frame.gpu, *gpu);
        opaque::draw_scene(
            frame,
            "shading view",
            &self.inputs,
            &self.outputs,
            &pipelines,
        )
    }
}
