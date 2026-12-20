//! # Responsibilities
//! - Moves the vertices of animated meshes, so every later pass draws them in their pose.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{engine_compute, Binding, ComputeFile, PipelineId};
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, QueryHandle};

// Current crate
use super::{release_steps, run_steps, ComputeStep};
use crate::queries::AnimatedQuery;

const fn shader(entry: &'static str) -> ComputeFile {
    engine_compute("shaders/skinning/skinning_compute.hlsl", entry)
}

/// How many vertices or triangles one group of threads moves.
const THREADS: u32 = 64;

/// What the pass reads.
pub struct SkinningInputs {
    pub animated: QueryHandle<AnimatedQuery>,
}

/// Writes the vertices of each animated mesh into the buffer the mesh is drawn from.
pub struct SkinningPass {
    pub inputs: SkinningInputs,
}

/// What the pass holds on the GPU. A mesh's buffer can be replaced at any time, so the bindings
/// are made again each frame.
pub struct SkinningGpu {
    smooth: PipelineId,
    flat: PipelineId,
    steps: Vec<ComputeStep>,
}

impl Pass for SkinningPass {
    type Gpu = SkinningGpu;

    fn io(&self, io: &mut PassIo) {
        io.query(self.inputs.animated);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<SkinningGpu> {
        Ok(SkinningGpu {
            smooth: ctx.gpu.create_compute_pipeline(&shader("cs_smooth"))?,
            flat: ctx.gpu.create_compute_pipeline(&shader("cs_flat"))?,
            steps: Vec::new(),
        })
    }

    fn draw(&mut self, gpu: &mut SkinningGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        release_steps(frame.gpu, &mut gpu.steps);
        for (mesh, skin) in frame.query_gpu(self.inputs.animated)? {
            let Some(mesh) = frame.gpu.mesh(*mesh) else {
                continue;
            };
            let (pipeline, runs) = match skin.flat_normals {
                true => (gpu.flat, skin.vertex_count / 3),
                false => (gpu.smooth, skin.vertex_count),
            };
            let buffers = [skin.pose, skin.vertices, skin.influences, mesh.vertices];
            let bindings =
                frame
                    .gpu
                    .create_bind_group(pipeline, 0, &buffers.map(Binding::Buffer))?;
            gpu.steps.push(ComputeStep {
                pipeline,
                bindings: vec![(0, bindings)],
                groups: [runs.div_ceil(THREADS), 1, 1],
            });
        }
        if gpu.steps.is_empty() {
            return Ok(());
        }
        run_steps(frame, "skinning", &gpu.steps)
    }
}
