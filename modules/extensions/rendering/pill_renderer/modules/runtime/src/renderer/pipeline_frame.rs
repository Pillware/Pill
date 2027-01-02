//! # Responsibilities
//! - Draws one frame: chooses the pipeline of the picture and what goes before and over it.

// Standard library
use std::sync::Arc;

// External crates
use pill_engine::World;
use pill_renderer_api::editor::GBufferDebugView;
use pill_renderer_api::pass::{SurfaceFrame, View};
use pill_renderer_api::pipeline::{
    active_pipeline, edited_files, lock_pipeline, Pipeline, SharedPipeline, SharedQueries,
};
use pill_renderer_api::{AppendPass, GBUFFER_PREFIX};
use pill_rendering_core::default_pipeline::default_pipeline;
use pill_rendering_core::passes::FilePasses;
use pill_rendering_core::queries::OutlinedQuery;

// Current crate
use super::capture::DrawnSurface;
use super::gpu_interface::{Part, RecordedPass};
use super::*;
use crate::gpu::pass_objects::{SURFACE_COLOR, SURFACE_DEPTH};
use crate::gpu::pass_pipelines::PassPipelines;
use crate::light_pipeline::{light_pipeline, LightOptions, LightPipeline, TracedRoles};
use crate::passes::{OverlayPass, UiPass};

/// What draws a frame. `replaced` pipelines wait until their successor drew once, so what both
/// use is not compiled again.
#[derive(Default)]
pub(super) struct FramePipelines {
    light_options: LightOptions,
    light: Option<LightPipeline>,
    picture: Option<PicturePipeline>,
    appended: Option<(Pipeline, FilePasses)>,
    over: Option<Pipeline>,
    shared: SharedQueries,
    #[cfg(ray_tracing_enabled)]
    structures_failure: ChangeLog<Option<String>>,
    replaced: Vec<PicturePipeline>,
    replaced_own: Vec<Pipeline>,
    files_generation: Option<u64>,
    edits_seen: Option<usize>,
    logged_chain: ChangeLog<String>,
}

/// The pipeline that draws the scene.
enum PicturePipeline {
    /// The one the World chose.
    Chosen(SharedPipeline),
    /// The pass files of the pipeline asset a project selected.
    Files(Pipeline, FilePasses),
    Default(Pipeline),
}

impl PicturePipeline {
    fn with<R>(&mut self, work: impl FnOnce(&mut Pipeline) -> R) -> R {
        match self {
            Self::Chosen(shared) => work(&mut lock_pipeline(shared)),
            Self::Files(pipeline, _) | Self::Default(pipeline) => work(pipeline),
        }
    }

    fn read<R>(&self, work: impl FnOnce(&Pipeline) -> R) -> R {
        match self {
            Self::Chosen(shared) => work(&lock_pipeline(shared)),
            Self::Files(pipeline, _) | Self::Default(pipeline) => work(pipeline),
        }
    }
}

/// The overlay and the UI, in a pipeline of their own, so none a game sets can lose them.
fn over_pipeline() -> Pipeline {
    let mut pipeline = Pipeline::new("over the picture");
    let outlined = pipeline.query(OutlinedQuery::default());
    let (surface, depth) = (pipeline.surface(), pipeline.depth());
    pipeline.pass(OverlayPass {
        outlined,
        depth,
        surface,
    });
    pipeline.pass(UiPass { surface });
    pipeline
}

impl FramePipelines {
    /// Follows the World's choice of pipeline, its files and their edits, then lets the queries
    /// read the World.
    pub(super) fn sync(
        &mut self,
        gpu: &SharedGpuState,
        compiled: &mut PassPipelines,
        world: &World,
        assets: &AssetManager,
        frame: &RenderFrame,
        light: LightOptions,
    ) {
        let generation = Some(frame.rendering_chain_generation);
        let files_changed = std::mem::replace(&mut self.files_generation, generation) != generation;
        self.follow_choice(world, frame, files_changed);
        self.follow_appended(frame, files_changed);
        self.follow_light(gpu, light);
        let edited = edited_files(world);
        let unseen = self
            .edits_seen
            .map_or(&[][..], |seen| edited.get(seen..).unwrap_or(edited));
        self.edits_seen = Some(edited.len());
        for file in unseen {
            compiled.file_edited(file);
        }
        let mut wanted = Vec::new();
        self.each_part(|_, pipeline| wanted.extend(pipeline.shared_queries()));
        self.shared.follow(&wanted);
        self.shared.sync(world, assets);
        self.each(|pipeline| {
            for file in unseen {
                pipeline.file_changed(file);
            }
            pipeline.sync(world, assets);
        });
    }

    /// The pipelines in the order they draw.
    fn each(&mut self, mut work: impl FnMut(&mut Pipeline)) {
        if let Some(light) = &mut self.light {
            work(&mut light.pipeline);
        }
        if let Some(picture) = &mut self.picture {
            picture.with(&mut work);
        }
        if let Some((appended, _)) = &mut self.appended {
            work(appended);
        }
        if let Some(over) = &mut self.over {
            work(over);
        }
    }

    /// Every pipeline with its part of the frame, in the order they draw.
    pub(super) fn each_part(&self, mut work: impl FnMut(Part, &Pipeline)) {
        if let Some(light) = &self.light {
            work(Part::Light, &light.pipeline);
        }
        if let Some(picture) = &self.picture {
            picture.read(|pipeline| work(Part::Picture, pipeline));
        }
        if let Some((appended, _)) = &self.appended {
            work(Part::Appended, appended);
        }
        if let Some(over) = &self.over {
            work(Part::Over, over);
        }
    }

    fn follow_choice(&mut self, world: &World, frame: &RenderFrame, files_changed: bool) {
        let chosen = active_pipeline(world);
        let files = || {
            let every_surface = frame.passes.iter().map(AppendPass::on_every_surface);
            every_surface.collect::<Vec<_>>()
        };
        let next = match (&mut self.picture, chosen) {
            (Some(PicturePipeline::Chosen(current)), Some(chosen))
                if Arc::ptr_eq(current, &chosen) =>
            {
                return
            }
            (_, Some(chosen)) => PicturePipeline::Chosen(chosen),
            (picture, None) if selects_files(frame) => {
                if let Some(PicturePipeline::Files(pipeline, passes)) = picture {
                    if !files_changed || passes.update(pipeline, &files()) {
                        return;
                    }
                }
                let mut pipeline = Pipeline::new("files");
                let passes = FilePasses::add(&mut pipeline, files());
                PicturePipeline::Files(pipeline, passes)
            }
            (Some(PicturePipeline::Default(_)), None) => return,
            (_, None) => PicturePipeline::Default(default_pipeline()),
        };
        self.replaced.extend(self.picture.replace(next));
    }

    fn follow_appended(&mut self, frame: &RenderFrame, files_changed: bool) {
        self.over.get_or_insert_with(over_pipeline);
        let is_current = match &mut self.appended {
            Some((pipeline, files)) => {
                !files_changed || files.update(pipeline, &frame.append_passes)
            }
            None => frame.append_passes.is_empty(),
        };
        if !is_current {
            let next = (!frame.append_passes.is_empty()).then(|| {
                let mut pipeline = Pipeline::new("appended");
                let files = FilePasses::add(&mut pipeline, frame.append_passes.clone());
                (pipeline, files)
            });
            let replaced = std::mem::replace(&mut self.appended, next);
            self.replaced_own
                .extend(replaced.map(|(pipeline, _)| pipeline));
        }
    }

    /// A signal that is off has no pass, so other signals take another pipeline. Another view does
    /// not: the light traced so far stays.
    fn follow_light(&mut self, gpu: &SharedGpuState, options: LightOptions) {
        let previous = std::mem::replace(&mut self.light_options, options);
        if previous == options {
            return;
        }
        log_role_switches(previous.roles, options.roles);
        let other_view = LightOptions {
            view: options.view,
            ..previous
        };
        match &mut self.light {
            Some(light) if other_view == options && options.any() => light.show(options.view),
            _ => {
                let replaced = self.light.take();
                self.replaced_own
                    .extend(replaced.map(|light| light.pipeline));
                if !options.any() {
                    return;
                }
                match light_pipeline(gpu, options, previous.roles) {
                    Ok(light) => self.light = Some(light),
                    Err(error) => {
                        pill_core::warn!(
                            target: telemetry_target::RENDERING,
                            "the G-buffer and traced light are not drawn: {error}"
                        );
                        return;
                    }
                }
            }
        }
        let view = options.view.map_or("off", GBufferDebugView::name);
        info!(target: telemetry_target::RENDERING, mode = view, "gbuffer prepass");
    }

    /// Frees what every pipeline holds for a surface that closed.
    pub(super) fn forget_surface(&mut self, renderer: &mut Renderer, surface: SurfaceId) {
        self.each(|pipeline| pipeline.forget_surface(renderer, surface));
    }

    fn release_replaced(&mut self, renderer: &mut Renderer) {
        for mut picture in self.replaced.drain(..) {
            picture.with(|pipeline| pipeline.release(renderer));
        }
        for mut pipeline in self.replaced_own.drain(..) {
            pipeline.release(renderer);
        }
    }

    /// Names the passes and what each drew, when a pass came, went, started or stopped drawing.
    fn log_chain(&mut self, passes: &[&RecordedPass]) {
        let line = |count: fn(&RecordedPass) -> u32| {
            let entry = |pass: &RecordedPass| format!("{}({})", pass.name, count(pass));
            passes
                .iter()
                .copied()
                .map(entry)
                .collect::<Vec<_>>()
                .join(" ")
        };
        let drawing = line(|pass| pass.draws.min(1));
        if self.logged_chain.record_if_changed(drawing) {
            let counts = line(|pass| pass.instances);
            info!(target: telemetry_target::RENDERING, "rendering chain: {counts}");
        }
    }
}

/// Names each traced signal that went on or off.
fn log_role_switches(previous: TracedRoles, roles: TracedRoles) {
    for (signal, was_on, is_on) in [
        ("shadows", previous.shadow, roles.shadow),
        ("reflections", previous.reflection, roles.reflection),
        ("indirect lighting", previous.indirect, roles.indirect),
    ] {
        if was_on != is_on {
            info!(
                target: telemetry_target::RENDERING,
                enabled = is_on,
                "ray traced {signal} switch"
            );
        }
    }
}

/// Whether the project selected a pipeline file.
fn selects_files(frame: &RenderFrame) -> bool {
    let source = frame.rendering_chain_source.as_ref();
    source.is_some_and(|source| source.pipeline.is_some())
}

impl Renderer {
    /// Builds the acceleration structures from the scene the G-buffer draws, so a ray finds an
    /// instance under the number the G-buffer wrote.
    #[cfg(ray_tracing_enabled)]
    fn build_structures(
        &mut self,
        scene: &pill_rendering_core::scene::SceneData,
        frame: &RenderFrame,
    ) -> Result<()> {
        use crate::error::ErrorContext;

        let queue = self
            .rendering_resources_manager
            .build_scene_queue(scene, frame, &self.state);
        let SharedGpuState {
            ray_tracing,
            device,
            queue: gpu_queue,
            renderer_resource_storage: storage,
            ..
        } = &mut self.state;
        let Some(structures) = ray_tracing else {
            return Ok(());
        };
        let built = structures
            .build_frame(device, gpu_queue, storage, &queue, scene, frame)
            .context("the acceleration structures are not built")?;
        if built.mesh_count > 0 {
            pill_core::debug!(
                target: telemetry_target::RENDERING,
                meshes = built.mesh_count,
                instances = built.instance_count,
                "acceleration structures built"
            );
        }
        Ok(())
    }

    /// The traced roles, G-buffer view and prepass this frame asks of the light pipeline.
    pub(super) fn light_options(&self, frame: &RenderFrame) -> LightOptions {
        LightOptions {
            roles: TracedRoles::wanted(&self.state.provider_host, frame),
            view: frame
                .gbuffer_debug_view
                .filter(|view| *view != GBufferDebugView::GraphSummary),
            forces_prepass: self.state.force_depth_prepass,
        }
    }

    /// Draws every surface. Fails when the primary surface does; another surface's failure is
    /// logged.
    pub(super) fn draw_pipelines(
        &mut self,
        surfaces: &[(u32, &CameraComponent, &TransformComponent)],
        frame: &RenderFrame,
        assets: &AssetManager,
    ) -> Result<FrameOutcome> {
        // The passes get the whole renderer, so the pipelines are not in it while they draw.
        let mut pipelines = std::mem::take(&mut self.pipelines);
        let outcome = self.draw_with(&mut pipelines, surfaces, frame, assets);
        self.pipelines = pipelines;
        outcome
    }

    fn draw_with(
        &mut self,
        pipelines: &mut FramePipelines,
        surfaces: &[(u32, &CameraComponent, &TransformComponent)],
        frame: &RenderFrame,
        assets: &AssetManager,
    ) -> Result<FrameOutcome> {
        let upload_zone = pill_core::profile_scope!("renderer: upload queries");
        self.update_pass_pipelines();
        self.written_buffer_bytes = 0;
        pipelines.shared.upload(self, frame, assets);
        #[cfg(ray_tracing_enabled)]
        if pipelines.light.is_some() && pipelines.light_options.roles.any() {
            if let Some(scene) = pipelines
                .shared
                .get::<pill_rendering_core::queries::SceneQuery>()
            {
                let failure = self.build_structures(scene.scene(), frame).err();
                let failure = failure.map(|error| error.to_string());
                if pipelines
                    .structures_failure
                    .record_if_changed(failure.clone())
                {
                    if let Some(reason) = failure {
                        pill_core::warn!(
                            target: telemetry_target::RENDERING,
                            reason = %reason,
                            "the acceleration structures did not build"
                        );
                    }
                }
            }
        }
        pipelines.each(|pipeline| pipeline.upload(self, frame, assets));
        let shared = &pipelines.shared;
        let picture = pipelines.picture.as_ref();
        let drawables = picture.map_or(0, |picture| picture.read(|p| p.drawables(shared)));
        self.metrics.instances = drawables as u32;
        self.metrics.instance_bytes = self.written_buffer_bytes;
        drop(upload_zone);

        let _submit_zone = pill_core::profile_scope!("renderer: submit");
        self.drawn_surfaces.clear();
        let mut outcome = FrameOutcome::Skipped;
        for (id, camera, transform) in surfaces {
            let drawn = self.draw_surface(pipelines, *id, camera, transform, frame);
            match drawn {
                Ok(None) => {}
                Ok(Some(drawn)) => {
                    if outcome == FrameOutcome::Skipped {
                        outcome = FrameOutcome::Presented;
                        let passes = drawn.passes.iter();
                        let picture: Vec<&RecordedPass> =
                            passes.filter(|pass| pass.part == Part::Picture).collect();
                        self.metrics.passes = picture.len() as u32;
                        self.metrics.passes_with_draws =
                            picture.iter().filter(|pass| pass.draws > 0).count() as u32;
                        pipelines.log_chain(&picture);
                    }
                    self.log_graph_change(pipelines, *id, &drawn.passes);
                    self.drawn_surfaces.insert(*id, drawn);
                }
                Err(error) if *id == SurfaceId::PRIMARY.0 => return Err(error),
                Err(error) => pill_core::warn!(
                    target: telemetry_target::RENDERING,
                    "surface {id} was not drawn: {error}"
                ),
            }
        }
        if outcome == FrameOutcome::Presented {
            pipelines.release_replaced(self);
        }
        Ok(outcome)
    }

    /// Names the passes that ran, the ones that did not and the G-buffer channels, when any of
    /// them changed on this surface.
    fn log_graph_change(
        &mut self,
        pipelines: &FramePipelines,
        surface: u32,
        passes: &[RecordedPass],
    ) {
        let Some(target) = self.surface_targets.get_mut(&surface) else {
            return;
        };
        let names = |ran: bool| {
            let passes = passes.iter().filter(|pass| pass.skipped.is_none() == ran);
            let names = passes.map(|pass| pass.part.pass_name(&pass.name));
            names.collect::<Vec<_>>().join(",")
        };
        let (ran, dropped) = (names(true), names(false));
        if !target
            .graph_change_log
            .record_if_changed(format!("{ran}|{dropped}"))
        {
            return;
        }
        let mut channels = Vec::new();
        pipelines.each_part(|part, pipeline| {
            let did_run = |name: &str| {
                let mut passes = passes.iter().filter(|pass| pass.part == part);
                passes.any(|pass| pass.name == name && pass.skipped.is_none())
            };
            for pass in pipeline.passes() {
                if did_run(pass.name) {
                    let written = pass.writes.iter();
                    let written = written.filter(|name| name.starts_with(GBUFFER_PREFIX));
                    channels.extend(written.map(|name| (*name).to_owned()));
                }
            }
        });
        let channels = channels.join(",");
        info!(
            target: telemetry_target::RENDERING,
            surface,
            ran = ran.as_str(),
            dropped = dropped.as_str(),
            channels = channels.as_str(),
            "render graph change"
        );
    }

    /// Returns what the passes drew, when the surface got a new picture.
    fn draw_surface(
        &mut self,
        pipelines: &mut FramePipelines,
        id: u32,
        camera: &CameraComponent,
        transform: &TransformComponent,
        frame: &RenderFrame,
    ) -> Result<Option<DrawnSurface>> {
        let Some(target) = self.surface_targets.get_mut(&id) else {
            return Ok(None);
        };
        Self::note_append_passes(target, &appended_passes_for(frame, SurfaceId(id)));
        let Some(opened) = self.state.open_surface(target, frame, camera, transform)? else {
            return Ok(None);
        };
        let storage = &self.state.renderer_resource_storage;
        let renderer_camera = storage.camera(opened.camera_handle)?;
        self.recording = Some(Recording {
            encoder: self
                .state
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("render_encoder"),
                }),
            color_view: opened.view.clone(),
            color_format: target.surface.render_format(),
            depth_view: target.depth_texture.texture_view.clone(),
            size: opened.size,
            camera: opened.camera_handle,
            camera_bind_group: renderer_camera.bind_group.clone(),
            passes: Vec::new(),
            part: Part::default(),
            is_captured: self.state.render_graph_capture_frames_remaining > 0,
            earlier: Vec::new(),
            roles: Vec::new(),
        });
        let depth_generation = target.depth_generation;
        // A transparent clear keeps what else paints a window this surface only shares.
        let covers_window = covers_target(opened.viewport, opened.size.0, opened.size.1);
        let clear_color = if covers_window || !target.surface.composites() {
            frame.background
        } else {
            [0.0; 4]
        };
        let view = View {
            surface: SurfaceId(id),
            camera: *camera,
            transform: *transform,
            viewport: opened.viewport,
            size: opened.size,
        };
        let is_captured = self.state.render_graph_capture_frames_remaining > 0;
        let context = is_captured.then(|| self.frame_context(frame, &view));
        let mut surface_frame = SurfaceFrame::new(view, SURFACE_COLOR, SURFACE_DEPTH, clear_color);
        surface_frame.generation = depth_generation;
        let drawn = self.record_pipelines(pipelines, frame, &mut surface_frame);
        let Some(recording) = self.recording.take() else {
            return Ok(None);
        };
        drawn?;
        let submission = self.state.finish_surface_frame(
            recording.earlier,
            recording.encoder,
            id,
            opened.image,
            opened.viewport,
        )?;
        if let Some(target) = self.surface_targets.get_mut(&id) {
            target.frame_gate.submitted(submission);
            target.note_presented();
        }
        Ok(Some(DrawnSurface {
            size: opened.size,
            passes: recording.passes,
            context,
        }))
    }

    /// Records every pipeline the surface needs.
    fn record_pipelines(
        &mut self,
        pipelines: &mut FramePipelines,
        frame: &RenderFrame,
        surface: &mut SurfaceFrame,
    ) -> Result<()> {
        let id = surface.view.surface;
        let shared = &pipelines.shared;
        if let Some(light) = &mut pipelines.light {
            if pipelines.light_options.concern(frame, id) {
                light.pipeline.draw(self, frame, shared, surface)?;
            }
        }
        self.bind_traced_light()?;
        if let Some(picture) = &mut pipelines.picture {
            if frame.gbuffer_view_on(id).is_none() {
                // Only files say which meshes they draw. The depth of one that another picture
                // leaves out would hide what is behind it.
                if !matches!(picture, PicturePipeline::Files(..)) {
                    surface.clear_again(SURFACE_DEPTH);
                }
                self.start_part(Part::Picture);
                picture.with(|pipeline| pipeline.draw(self, frame, shared, surface))?;
            }
        }
        if let Some((appended, _)) = &mut pipelines.appended {
            self.start_part(Part::Appended);
            appended.draw(self, frame, shared, surface)?;
        }
        if let Some(over) = &mut pipelines.over {
            self.start_part(Part::Over);
            over.draw(self, frame, shared, surface)?;
        }
        if let Some(recording) = &mut self.recording {
            recording.end_pass();
        }
        surface.finish(self, frame)
    }

    fn start_part(&mut self, part: Part) {
        if let Some(recording) = &mut self.recording {
            recording.part = part;
        }
    }

    /// Has the passes after this read the light that was traced, and nothing for the rest.
    fn bind_traced_light(&mut self) -> Result<()> {
        let recording = self.recording.as_mut().ok_or_else(not_drawing)?;
        let SharedGpuState {
            device,
            queue,
            renderer_resource_storage,
            ..
        } = &mut self.state;
        let camera = renderer_resource_storage.cameras.get_mut(recording.camera);
        let camera = camera.ok_or(RendererError::RendererResourceNotFound)?;
        for role in [
            Role::ShadowVisibility,
            Role::ReflectionColour,
            Role::AmbientOcclusion,
            Role::IndirectDiffuse,
        ] {
            let traced = recording.roles.iter().find(|(traced, _)| *traced == role);
            let values = traced.map(|(_, values)| values);
            camera.bind_role(device, queue, role, values, recording.size);
        }
        recording.camera_bind_group = camera.bind_group.clone();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_view_keeps_what_was_traced_and_other_passes_do_not() {
        let Ok(renderer) = Renderer::without_window((64, 64)) else {
            return;
        };
        let mut pipelines = FramePipelines::default();
        let mut options = LightOptions {
            forces_prepass: true,
            ..Default::default()
        };
        pipelines.follow_light(&renderer.state, options);
        for (view, read) in [
            (GBufferDebugView::Normals, "gbuffer.normals"),
            (GBufferDebugView::Motion, "gbuffer.motion"),
        ] {
            options.view = Some(view);
            pipelines.follow_light(&renderer.state, options);
            let light = pipelines.light.as_ref().expect("its shaders compile");
            let passes = light.pipeline.passes();
            assert_eq!(passes.len(), 2);
            assert_eq!(passes[1].reads, [read]);
        }
        assert!(pipelines.replaced_own.is_empty());

        options.forces_prepass = false;
        pipelines.follow_light(&renderer.state, options);
        assert_eq!(pipelines.replaced_own.len(), 1);
    }
}
