//! # Responsibilities
//! - Tells how far what each pixel shows moved since the frame before: the camera, then meshes.

// External crates
use glam::{DMat4, Mat4};
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{
    engine_shader, BindGroupId, Binding, Bindings, DepthUse, PipelineId, RenderPipelineDescriptor,
    ShaderFile, VertexInput,
};
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, QueryHandle, Target, View};
use pill_renderer_api::CullMode;

// Current crate
use super::FrameValues;
use crate::camera::CameraParameters;
use crate::queries::{InstanceBuffer, SceneQuery};

const CAMERA: ShaderFile = engine_shader(
    "shaders/post_processing/fullscreen_vertex.hlsl",
    "shaders/post_processing/motion_fragment.hlsl",
);
const MOVED_MESH: ShaderFile = engine_shader(
    "shaders/post_processing/moved_mesh_vertex.hlsl",
    "shaders/post_processing/moved_mesh_fragment.hlsl",
);

/// How many matrices the buffer of the last ones grows by.
const LAST_GROWTH_STEP: u32 = 1024;

/// What the pass reads. Meshes have a motion of their own when the query was made by
/// [`SceneQuery::with_last_matrices`].
pub struct MotionInputs {
    pub scene: QueryHandle<SceneQuery>,
    pub depth: Target,
}

/// What the pass writes: two numbers per pixel, in texture coordinates.
pub struct MotionOutputs {
    pub motion: Target,
}

/// Writes motion vectors. A material that moves its vertices counts as still.
pub struct MotionPass {
    pub inputs: MotionInputs,
    pub outputs: MotionOutputs,
}

/// What the pass holds on the GPU, and the surface's camera at the scene's sync it drew last.
pub struct MotionGpu {
    camera: PipelineId,
    moved_mesh: PipelineId,
    values: FrameValues,
    camera_groups: [BindGroupId; 2],
    moved_mesh_groups: [BindGroupId; 2],
    last_matrices: Option<InstanceBuffer>,
    last_camera: Option<(u64, Mat4)>,
}

/// `MotionParams` of `motion.hlsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct MotionValues {
    last_from_clip: Mat4,
    last_view_projection: Mat4,
    viewport: [f32; 4],
}

impl MotionValues {
    fn new(view: &View, view_projection: Mat4, last_view_projection: Mat4) -> Self {
        // A camera that stood still moved nothing, whatever the digits of an inverse say.
        let last_from_clip = if view_projection == last_view_projection {
            Mat4::IDENTITY
        } else {
            let from_clip = view_projection.as_dmat4().inverse();
            let last_from_clip: DMat4 = last_view_projection.as_dmat4() * from_clip;
            last_from_clip.as_mat4()
        };
        let viewport = view.viewport;
        let corners = [viewport.x, viewport.y, viewport.width, viewport.height];
        Self {
            last_from_clip,
            last_view_projection,
            viewport: corners.map(|pixels| pixels as f32),
        }
    }
}

impl Pass for MotionPass {
    type Gpu = MotionGpu;

    fn io(&self, io: &mut PassIo) {
        io.query(self.inputs.scene);
        io.read(self.inputs.depth);
        io.write(self.outputs.motion);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<MotionGpu> {
        let camera = ctx.fullscreen_pipeline(CAMERA, self.outputs.motion)?;
        let format = ctx.format(self.outputs.motion)?;
        let moved_mesh = ctx.gpu.create_render_pipeline(&RenderPipelineDescriptor {
            vertex_input: VertexInput::MovedMeshes,
            bindings: Bindings::Pass,
            depth: DepthUse::Ignore,
            cull: CullMode::None,
            ..RenderPipelineDescriptor::meshes(MOVED_MESH, format)
        })?;
        let values = FrameValues::new::<MotionValues>(ctx, "motion values")?;
        let depth = [Binding::Texture(ctx.texture(self.inputs.depth)?)];
        let mut groups = |pipeline| -> Result<[BindGroupId; 2]> {
            let values = values.bind(ctx, pipeline)?;
            Ok([values, ctx.gpu.create_bind_group(pipeline, 3, &depth)?])
        };
        Ok(MotionGpu {
            camera,
            moved_mesh,
            camera_groups: groups(camera)?,
            moved_mesh_groups: groups(moved_mesh)?,
            values,
            last_matrices: None,
            last_camera: None,
        })
    }

    fn draw(&mut self, gpu: &mut MotionGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let view = frame.view();
        let view_projection = CameraParameters::of_view(&view).view_projection_matrix;
        let scene = frame.query(self.inputs.scene)?;
        let sync = scene.scene().syncs();
        // Meshes moved since the last sync. Without a camera from then too, nothing moves.
        let last_camera = gpu.last_camera.replace((sync, view_projection));
        let last_camera = last_camera.filter(|(last_sync, _)| last_sync + 1 == sync);
        let last_view_projection = last_camera.map_or(view_projection, |(_, last)| last);
        let values = MotionValues::new(&view, view_projection, last_view_projection);
        gpu.values.write(frame.gpu, &values);
        let [values, textures] = gpu.camera_groups;
        let motion = self.outputs.motion;
        frame.draw_fullscreen("camera motion", motion, gpu.camera, values, textures)?;

        let scene = frame.query(self.inputs.scene)?;
        let last_matrices = last_camera.and(scene.scene().last_matrices());
        let Some(last_matrices) = last_matrices else {
            return Ok(());
        };
        let mut draws = scene.moving_draws(frame.gpu, &view);
        draws.retain(|draw| !draw.material.moves_vertices);
        if draws.is_empty() {
            return Ok(());
        }
        InstanceBuffer::reserve(
            &mut gpu.last_matrices,
            frame.gpu,
            "last matrices",
            last_matrices.len() as u32,
            LAST_GROWTH_STEP,
        )?;
        let Some(last) = &gpu.last_matrices else {
            return Ok(());
        };
        for draw in &draws {
            let slots = draw.instances.start as usize..draw.instances.end as usize;
            last.write(frame.gpu, draw.instances.start, &last_matrices[slots]);
        }

        let instances = frame.query_gpu(self.inputs.scene)?.id;
        let viewport = Some(view.viewport);
        let mut pass = frame.begin("mesh motion", &[motion.into()], None, viewport, viewport)?;
        let [values, textures] = gpu.moved_mesh_groups;
        pass.set_pipeline(gpu.moved_mesh);
        pass.set_bind_group(2, values);
        pass.set_bind_group(3, textures);
        pass.set_vertex_buffer(1, instances);
        pass.set_vertex_buffer(2, last.id);
        for draw in &draws {
            pass.draw_mesh(&draw.mesh, draw.instances.clone());
        }
        Ok(())
    }
}
