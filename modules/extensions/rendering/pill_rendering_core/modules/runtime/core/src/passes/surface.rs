//! # Responsibilities
//! - Draws the lit meshes ahead of their shading: their depth, and what later passes mirror in.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{RenderPipelineDescriptor, TextureFormat};
use pill_renderer_api::pass::{
    DrawInto, FrameContext, InitContext, Pass, PassIo, QueryHandle, Target,
};
use pill_renderer_api::pipeline::Pipeline;

// Current crate
use super::opaque::{self, MaterialPipelines};
use crate::queries::SceneQuery;

/// What the pass reads.
pub struct SurfaceInputs {
    pub scene: QueryHandle<SceneQuery>,
}

/// Where the nearest surface of each pixel faces, how rough it is and how much it mirrors.
#[derive(Clone, Copy)]
pub struct SurfaceMaterial {
    pub normal_and_roughness: Target,
    pub reflectance: Target,
}

impl SurfaceMaterial {
    /// Adds both targets to a pipeline.
    pub fn add(pipeline: &mut Pipeline) -> Self {
        Self {
            normal_and_roughness: pipeline.target("surface_normal", TextureFormat::Rgba16Float),
            reflectance: pipeline.target("surface_reflectance", TextureFormat::Rgba16Float),
        }
    }
}

/// What the pass writes. Without `material` it draws depth alone.
pub struct SurfaceOutputs {
    pub depth: Target,
    pub material: Option<SurfaceMaterial>,
}

/// Draws the meshes [`super::OpaquePass`] shades, which then finds their depth in place.
pub struct SurfacePass {
    pub inputs: SurfaceInputs,
    pub outputs: SurfaceOutputs,
}

impl Pass for SurfacePass {
    type Gpu = MaterialPipelines;

    fn io(&self, io: &mut PassIo) {
        io.query(self.inputs.scene);
        if let Some(material) = self.outputs.material {
            io.write(material.normal_and_roughness);
            io.write(material.reflectance);
        }
        io.write(self.outputs.depth);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<MaterialPipelines> {
        let mut color_formats = Vec::new();
        for target in self.colors() {
            color_formats.push(ctx.format(target)?);
        }
        let entries = match self.outputs.material {
            Some(_) => ["fs_solid", "fs_cutout"],
            None => ["fs_solid_depth", "fs_cutout_depth"],
        };
        let depth = ctx.format(self.outputs.depth)?;
        let fragment = "shaders/pbr_pipeline/surface_fragment.hlsl";
        opaque::material_pipelines(ctx.gpu, fragment, entries, |shader, materials| {
            RenderPipelineDescriptor {
                color_formats: color_formats.clone(),
                ..RenderPipelineDescriptor::depth_only(shader, materials, depth)
            }
        })
    }

    fn draw(&mut self, gpu: &mut MaterialPipelines, frame: &mut FrameContext<'_>) -> Result<()> {
        let view = frame.view();
        let draws = frame.query(self.inputs.scene)?.draws(frame.gpu, &view);
        let instances = frame.query_gpu(self.inputs.scene)?.id;
        let pipelines = opaque::pipelines_by_shader(frame.gpu, *gpu);
        let colors: Vec<DrawInto> = self.colors().map(DrawInto::from).collect();
        let viewport = Some(view.viewport);
        let depth = Some(self.outputs.depth);
        let mut pass = frame.begin("surface", &colors, depth, viewport, viewport)?;
        pass.set_vertex_buffer(1, instances);
        opaque::draw_lit_meshes(pass.as_mut(), &draws, &pipelines);
        Ok(())
    }
}

impl SurfacePass {
    fn colors(&self) -> impl Iterator<Item = Target> {
        let material = self.outputs.material.into_iter();
        material.flat_map(|material| [material.normal_and_roughness, material.reflectance])
    }
}
