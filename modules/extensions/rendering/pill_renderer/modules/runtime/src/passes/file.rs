//! # Responsibilities
//! - Draws any `.render_pass` file: its shader, values, inputs and outputs are the file's.

// Standard library
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

// External crates
use pill_core::telemetry::telemetry_target;
use pill_core::warn;
use pill_renderer_api::gpu::{
    BindGroupId, Bindings, Blend, DepthBias, DepthUse, GpuObject, PipelineId,
    RenderPipelineDescriptor, SamplerDescriptor, SamplerId, ShaderSource, TextureFormat, TextureId,
    VertexInput,
};
use pill_renderer_api::pass::{
    DrawInto, FrameContext, InitContext, Pass, PassIo, QueryHandle, Target,
};
use pill_renderer_api::pipeline::{PassHandle, Pipeline};
use pill_renderer_api::{
    is_reserved_target_name, AppendPass, AssetKey, CullMode, PassKind, PassSurfaces, PassTarget,
    ResolvedPass, DEPTH_INPUT,
};
use pill_rendering_core::queries::SceneQuery;

// Current crate
use super::renderer;
use crate::assets::ShaderTextureKind;
use crate::error::{ErrorContext, RendererError, Result};
use crate::resources::shader_bindings::shader_bind_groups;
use crate::resources::{check_slot_shape, RendererShaderHandle, RendererTextureHandle};
use crate::Renderer;

/// What every target between pass files holds. Lit colours go well above 1.
const TARGET_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

/// The pass files of one pipeline, in the order they run.
pub(crate) struct FilePasses {
    files: Vec<AppendPass>,
    handles: Vec<PassHandle<FilePass>>,
    scene: QueryHandle<SceneQuery>,
    rest_is_drawn: Arc<AtomicBool>,
}

impl FilePasses {
    /// Adds one pass per file, and the targets the files name.
    pub(crate) fn add(pipeline: &mut Pipeline, files: Vec<AppendPass>) -> Self {
        let scene = pipeline.query(SceneQuery::default());
        let rest_is_drawn = Arc::default();
        let passes = file_passes(
            pipeline,
            &files,
            scene,
            &mut BTreeMap::new(),
            &rest_is_drawn,
        );
        Self {
            handles: passes.into_iter().map(|pass| pipeline.pass(pass)).collect(),
            files,
            scene,
            rest_is_drawn,
        }
    }

    /// Goes before every draw: the first pass that can draw then takes the unclaimed meshes.
    pub(crate) fn start_surface(&self) {
        self.rest_is_drawn.store(false, Ordering::Relaxed);
    }

    /// Takes over edited files, so each pass draws on until its new version is built. Returns
    /// `false` when a pass or a target came, went or moved, which takes a new pipeline.
    pub(crate) fn update(&mut self, pipeline: &mut Pipeline, files: &[AppendPass]) -> bool {
        if self.files == files {
            return true;
        }
        let pairs = || self.files.iter().zip(files);
        if self.files.len() != files.len() || !pairs().all(|(old, new)| same_wiring(old, new)) {
            return false;
        }
        let mut targets = BTreeMap::new();
        for file in files {
            for name in offscreen_targets(&file.pass) {
                if let Some(target) = pipeline.find_target(name) {
                    targets.insert(name.to_owned(), target);
                }
            }
        }
        let claims_moved = pairs().any(|(old, new)| old.pass.shader != new.pass.shader);
        let changed: Vec<bool> = pairs()
            .map(|(old, new)| claims_moved || old != new)
            .collect();
        let passes = file_passes(
            pipeline,
            files,
            self.scene,
            &mut targets,
            &self.rest_is_drawn,
        );
        for ((handle, pass), changed) in self.handles.iter().zip(passes).zip(changed) {
            if changed {
                pipeline.edit(*handle, |edited| *edited = pass);
            }
        }
        self.files = files.to_vec();
        true
    }
}

fn same_wiring(old: &AppendPass, new: &AppendPass) -> bool {
    let (old_settings, new_settings) = (&old.pass.settings, &new.pass.settings);
    old.pass.name == new.pass.name
        && old.pass.shader.is_some() == new.pass.shader.is_some()
        && old.pass.inputs == new.pass.inputs
        && old_settings.kind == new_settings.kind
        && old_settings.target == new_settings.target
        && old_settings.extra_targets == new_settings.extra_targets
        && old_settings.target_scale == new_settings.target_scale
}

/// The pass's own target first, then the ones it writes beside it.
fn outputs(pass: &ResolvedPass) -> impl Iterator<Item = &PassTarget> {
    std::iter::once(&pass.settings.target).chain(&pass.settings.extra_targets)
}

fn offscreen_targets(pass: &ResolvedPass) -> impl Iterator<Item = &str> {
    outputs(pass).filter_map(|target| match target {
        PassTarget::Surface => None,
        PassTarget::Offscreen(name) => Some(name.as_str()),
    })
}

/// Builds a pass per file. A target named first by a file gets that file's scale; a pass may
/// read only what files before it write.
fn file_passes(
    pipeline: &mut Pipeline,
    files: &[AppendPass],
    scene: QueryHandle<SceneQuery>,
    targets: &mut BTreeMap<String, Target>,
    rest_is_drawn: &Arc<AtomicBool>,
) -> Vec<FilePass> {
    let claimed: Vec<AssetKey> = files
        .iter()
        .filter(|file| file.pass.settings.kind == PassKind::Geometry)
        .filter_map(|file| file.pass.shader)
        .collect();
    let mut written: BTreeMap<String, Target> = BTreeMap::new();
    let mut passes = Vec::with_capacity(files.len());
    for file in files {
        let pass = &file.pass;
        let refusal = refusal(pass, &written);
        let mut inputs = Vec::new();
        let mut output_targets = Vec::new();
        if refusal.is_none() {
            for (slot, name) in &pass.inputs {
                let is_depth = name == DEPTH_INPUT;
                let target = if is_depth {
                    pipeline.depth()
                } else {
                    written[name]
                };
                inputs.push((slot.clone(), target));
            }
            for output in outputs(pass) {
                output_targets.push(match output {
                    PassTarget::Surface => pipeline.surface(),
                    PassTarget::Offscreen(name) => {
                        *targets.entry(name.clone()).or_insert_with(|| {
                            let divisor = pass.settings.target_scale;
                            pipeline.scaled_target(name, TARGET_FORMAT, divisor)
                        })
                    }
                });
            }
            for name in offscreen_targets(pass) {
                written.insert(name.to_owned(), targets[name]);
            }
        }
        // A material's own pipeline draws into the surface, so only a pass that does may take
        // the meshes whose shader no pass draws.
        let may_take_rest = refusal.is_none()
            && pass.settings.kind == PassKind::Geometry
            && pass.shader.is_some()
            && offscreen_targets(pass).next().is_none();
        passes.push(FilePass {
            file: file.clone(),
            scene,
            inputs,
            outputs: output_targets,
            depth: pipeline.depth(),
            rest: may_take_rest.then(|| Rest {
                claimed: claimed.clone(),
                is_drawn: rest_is_drawn.clone(),
            }),
            has_checked_slots: false,
            refusal,
        });
    }
    passes
}

/// Whether the files draw the meshes of this shader and write their depth.
pub(super) fn files_draw_opaque(files: &[ResolvedPass], shader: Option<AssetKey>) -> bool {
    let of_meshes = || {
        let kind = PassKind::Geometry;
        files.iter().filter(move |file| file.settings.kind == kind)
    };
    let is_claimed = of_meshes().any(|file| file.shader.is_some() && file.shader == shader);
    let takes_rest =
        of_meshes().find(|file| file.shader.is_some() && offscreen_targets(file).next().is_none());
    of_meshes()
        .filter(|file| file.settings.depth_write && !file.settings.blend)
        .any(|file| {
            file.shader.is_none()
                || is_claimed && file.shader == shader
                || !is_claimed && takes_rest.is_some_and(|rest| std::ptr::eq(rest, file))
        })
}

/// Why a file cannot be drawn as written.
fn refusal(pass: &ResolvedPass, written: &BTreeMap<String, Target>) -> Option<String> {
    let uses_depth = pass.settings.kind != PassKind::Fullscreen;
    if uses_depth && pass.settings.target_scale > 1 {
        return Some(format!(
            "it uses the full-size depth buffer, so it cannot write a target scaled by {}",
            pass.settings.target_scale
        ));
    }
    if let Some(name) = offscreen_targets(pass).find(|name| is_reserved_target_name(name)) {
        return Some(format!(
            "it writes target '{name}', which uses the reserved gbuffer. or role. prefix"
        ));
    }
    if let Some(name) = pass
        .inputs
        .values()
        .find(|name| *name != DEPTH_INPUT && !written.contains_key(*name))
    {
        return Some(format!("it reads `{name}`, which no earlier pass writes"));
    }
    if pass.shader.is_some() {
        return None;
    }
    match pass.settings.kind {
        PassKind::Fullscreen => Some("it names no shader the renderer loaded".to_owned()),
        PassKind::Geometry => offscreen_targets(pass).next().map(|name| {
            format!(
                "it names no shader, so it draws with each material's pipeline, which is built \
                 for the surface and not for target '{name}'"
            )
        }),
        PassKind::Sky => None,
    }
}

/// The meshes whose shader is none of `claimed`. The first pass that draws them sets `is_drawn`.
struct Rest {
    claimed: Vec<AssetKey>,
    is_drawn: Arc<AtomicBool>,
}

/// One pass file. `rest` is set on each pass that may draw the meshes no pass claims.
pub(crate) struct FilePass {
    file: AppendPass,
    scene: QueryHandle<SceneQuery>,
    inputs: Vec<(String, Target)>,
    outputs: Vec<Target>,
    depth: Target,
    rest: Option<Rest>,
    has_checked_slots: bool,
    refusal: Option<String>,
}

/// `pipeline` is `None` for a pass whose meshes draw with their own materials' pipelines.
pub(crate) struct FileGpu {
    pipeline: Option<PipelineId>,
    linear: SamplerId,
    nearest: SamplerId,
    groups: Option<Groups>,
}

/// What the groups were built from. An edited shader or texture has another handle.
#[derive(Clone, PartialEq)]
struct GroupSource {
    shader: RendererShaderHandle,
    textures: Vec<Option<RendererTextureHandle>>,
}

struct Groups {
    source: GroupSource,
    values: Option<BindGroupId>,
    textures: Option<BindGroupId>,
}

impl Pass for FilePass {
    type Gpu = FileGpu;

    fn name(&self) -> &str {
        &self.file.pass.name
    }

    fn io(&self, io: &mut PassIo) {
        if self.refusal.is_some() {
            return;
        }
        for (_, target) in &self.inputs {
            io.read(*target);
        }
        match self.file.pass.settings.kind {
            PassKind::Geometry => {
                io.query(self.scene);
                io.write(self.depth);
            }
            PassKind::Sky => io.read(self.depth),
            PassKind::Fullscreen => {}
        }
        for target in &self.outputs {
            io.write(*target);
        }
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<FileGpu> {
        if let Some(refusal) = &self.refusal {
            return Err(RendererError::Other {
                detail: refusal.clone(),
            });
        }
        if self.file.pass.settings.kind == PassKind::Fullscreen {
            // Its groups hold the inputs, so a resized surface takes new ones.
            for (_, input) in &self.inputs {
                ctx.texture(*input)?;
            }
        }
        let pipeline = match self.file.pass.shader {
            Some(shader) => {
                let descriptor = self.pipeline_descriptor(shader, ctx)?;
                Some(ctx.gpu.create_render_pipeline(&descriptor)?)
            }
            None => None,
        };
        Ok(FileGpu {
            pipeline,
            linear: ctx.gpu.create_sampler(SamplerDescriptor::default())?,
            nearest: ctx.gpu.create_sampler(SamplerDescriptor {
                nearest: true,
                ..SamplerDescriptor::default()
            })?,
            groups: None,
        })
    }

    fn draw(&mut self, gpu: &mut FileGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let surface = frame.view().surface;
        if self.file.surfaces == PassSurfaces::EditorViews
            && !frame.data.editor_views.contains(&surface)
        {
            frame.gpu.pass_skipped("it draws on editor views only");
            return Ok(());
        }
        if frame.data.gbuffer_view_on(surface).is_some() {
            frame.gpu.pass_skipped("a G-buffer view takes its place");
            return Ok(());
        }
        match self.file.pass.settings.kind {
            PassKind::Geometry => self.draw_meshes(gpu, frame),
            PassKind::Sky => self.draw_sky(gpu, frame),
            PassKind::Fullscreen => self.draw_fullscreen(gpu, frame),
        }
    }
}

impl FilePass {
    fn pipeline_descriptor(
        &self,
        shader: AssetKey,
        ctx: &InitContext<'_>,
    ) -> Result<RenderPipelineDescriptor> {
        let settings = &self.file.pass.settings;
        let is_geometry = settings.kind == PassKind::Geometry;
        let mut color_formats = Vec::with_capacity(self.outputs.len());
        for target in &self.outputs {
            color_formats.push(ctx.format(*target)?);
        }
        Ok(RenderPipelineDescriptor {
            shader: ShaderSource::Asset(shader),
            vertex_input: if is_geometry {
                VertexInput::Meshes
            } else {
                VertexInput::Fullscreen
            },
            bindings: if settings.kind == PassKind::Fullscreen {
                Bindings::Pass
            } else {
                Bindings::Material
            },
            color_formats,
            blend: if settings.blend {
                Blend::Alpha
            } else {
                Blend::Off
            },
            depth: match settings.kind {
                PassKind::Geometry if settings.depth_write => DepthUse::TestAndWrite,
                PassKind::Geometry | PassKind::Sky => DepthUse::Test,
                PassKind::Fullscreen => DepthUse::Ignore,
            },
            depth_format: None,
            depth_bias: DepthBias::default(),
            clamp_depth: false,
            cull: if is_geometry {
                settings.cull
            } else {
                CullMode::None
            },
            depth_bindings: Vec::new(),
        })
    }

    fn colors(&self) -> Vec<DrawInto> {
        self.outputs.iter().copied().map(DrawInto::from).collect()
    }

    /// The meshes of the pass's own shader, then the ones no pass claimed, through their
    /// materials' pipelines. Without a shader, every mesh that way.
    fn draw_meshes(&self, gpu: &FileGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let view = frame.view();
        let draws = frame.query(self.scene)?.draws(frame.gpu, &view);
        let instances = frame.query_gpu(self.scene)?.id;
        let mut pass = frame.begin(
            self.name(),
            &self.colors(),
            Some(self.depth),
            Some(view.viewport),
            Some(view.viewport),
        )?;
        pass.set_vertex_buffer(1, instances);
        let own_shader = self.file.pass.shader;
        for draw in &draws {
            if own_shader.is_none() || draw.material.shader == own_shader {
                pass.set_pipeline(gpu.pipeline.unwrap_or(draw.material.pipeline));
                pass.set_material(&draw.material);
                pass.draw_mesh(&draw.mesh, draw.instances.clone());
            }
        }
        let Some(Rest { claimed, is_drawn }) = &self.rest else {
            return Ok(());
        };
        if is_drawn.swap(true, Ordering::Relaxed) {
            return Ok(());
        }
        for draw in &draws {
            let shader = draw.material.shader;
            if !shader.is_some_and(|shader| claimed.contains(&shader)) {
                pass.set_pipeline(draw.material.pipeline);
                pass.set_material(&draw.material);
                pass.draw_mesh(&draw.mesh, draw.instances.clone());
            }
        }
        Ok(())
    }

    fn draw_sky(&self, gpu: &FileGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let sky = frame.data.sky;
        let material = sky.and_then(|sky| frame.gpu.material(sky.material));
        let (Some(pipeline), Some(material)) = (gpu.pipeline, material) else {
            return Ok(());
        };
        let mut pass = frame.begin_fullscreen(self.name(), &self.colors(), Some(self.depth))?;
        pass.set_pipeline(pipeline);
        pass.set_material(&material);
        pass.draw(0..3, 0..1);
        Ok(())
    }

    fn draw_fullscreen(&mut self, gpu: &mut FileGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let (Some(pipeline), Some(shader)) = (gpu.pipeline, self.file.pass.shader) else {
            return Ok(());
        };
        self.prepare_groups(gpu, shader, frame)?;
        let Some(groups) = &gpu.groups else {
            return Ok(());
        };
        let values = frame.profile_values_of(shader).or(groups.values);
        let mut pass = frame.begin_fullscreen(self.name(), &self.colors(), None)?;
        pass.set_pipeline(pipeline);
        if let Some(values) = values {
            pass.set_bind_group(2, values);
        }
        if let Some(textures) = groups.textures {
            pass.set_bind_group(3, textures);
        }
        pass.draw(0..3, 0..1);
        Ok(())
    }

    /// Builds groups 2 and 3 from the file's values and textures, again when the shader or a
    /// texture was rebuilt. Does nothing while the shader is not on the GPU.
    fn prepare_groups(
        &mut self,
        gpu: &mut FileGpu,
        shader: AssetKey,
        frame: &mut FrameContext<'_>,
    ) -> Result<()> {
        let mut inputs: Vec<(&str, TextureId, SamplerId)> = Vec::with_capacity(self.inputs.len());
        for (slot, target) in &self.inputs {
            let sampler = if *target == self.depth {
                gpu.nearest
            } else {
                gpu.linear
            };
            inputs.push((slot, frame.texture(*target)?, sampler));
        }
        let pass = &self.file.pass;
        let renderer = renderer(frame.gpu)?;
        let assets = &renderer.rendering_resources_manager;
        let Some(shader) = assets.shader_of_key(shader.0) else {
            return Ok(());
        };
        let source = GroupSource {
            shader,
            textures: pass
                .textures
                .values()
                .map(|texture| assets.texture_of_key(texture.0))
                .collect(),
        };
        let built = gpu.groups.as_ref();
        if built.is_some_and(|groups| groups.source == source) {
            return Ok(());
        }
        let checks_slots = !std::mem::replace(&mut self.has_checked_slots, true);
        let textures: Vec<(String, RendererTextureHandle)> = pass
            .textures
            .keys()
            .zip(&source.textures)
            .filter_map(|(slot, texture)| Some((slot.clone(), (*texture)?)))
            .collect();
        let [values, textures] =
            renderer.file_pass_groups(pass, shader, &inputs, &textures, checks_slots)?;
        let groups = Groups {
            source,
            values,
            textures,
        };
        if let Some(replaced) = gpu.groups.replace(groups) {
            for group in [replaced.values, replaced.textures].into_iter().flatten() {
                frame.gpu.release(GpuObject::BindGroup(group));
            }
        }
        Ok(())
    }
}

impl Renderer {
    /// Groups 2 and 3 of a pass file. Slots it names and its shader lacks are logged once.
    fn file_pass_groups(
        &mut self,
        pass: &ResolvedPass,
        shader: RendererShaderHandle,
        inputs: &[(&str, TextureId, SamplerId)],
        textures: &[(String, RendererTextureHandle)],
        report_unknown_slots: bool,
    ) -> Result<[Option<BindGroupId>; 2]> {
        let storage = &self.state.renderer_resource_storage;
        let Some(shader) = storage.shaders.get(shader) else {
            return Ok([None, None]);
        };
        let label = format!("pass {}", pass.name);
        let groups = shader_bind_groups(
            &self.state.device,
            &self.state.queue,
            storage,
            &label,
            shader,
            &pass.parameters,
            textures,
            |slot_name, slot| {
                let Some((_, texture, sampler)) = inputs.iter().find(|input| input.0 == slot_name)
                else {
                    return Ok(None);
                };
                if slot.kind != ShaderTextureKind::Depth {
                    let dimension = wgpu::TextureViewDimension::D2;
                    check_slot_shape(&label, slot_name, slot.kind, dimension)?;
                }
                let sampler = self.objects.sampler(*sampler);
                let sampler = sampler.context("a pass keeps its samplers")?;
                Ok(Some((self.view(*texture)?, sampler)))
            },
        )?;
        if report_unknown_slots {
            let named = pass.inputs.keys().chain(pass.textures.keys());
            for slot in named.filter(|slot| !shader.texture_slots.contains_key(*slot)) {
                warn!(
                    target: telemetry_target::RENDERING,
                    pass = pass.name.as_str(),
                    slot = slot.as_str(),
                    "pass fills a texture slot its shader does not have"
                );
            }
        }
        let groups = [groups.parameters, groups.textures];
        Ok(groups.map(|group| group.map(|group| self.keep_bind_group(group))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, kind: PassKind, shader: Option<u64>, target: PassTarget) -> AppendPass {
        let mut pass = ResolvedPass {
            name: name.to_owned(),
            shader: shader.map(AssetKey),
            ..ResolvedPass::builtin()
        };
        pass.settings.kind = kind;
        pass.settings.target = target;
        AppendPass {
            pass,
            surfaces: PassSurfaces::Every,
        }
    }

    fn offscreen(name: &str) -> PassTarget {
        PassTarget::Offscreen(name.to_owned())
    }

    fn passes_of(files: &[AppendPass]) -> Vec<FilePass> {
        let mut pipeline = Pipeline::new("test");
        let scene = pipeline.query(SceneQuery::default());
        let rest_is_drawn = Arc::default();
        file_passes(
            &mut pipeline,
            files,
            scene,
            &mut BTreeMap::new(),
            &rest_is_drawn,
        )
    }

    #[test]
    fn only_a_surface_pass_may_take_the_meshes_no_pass_claims() {
        let passes = passes_of(&[
            file("offscreen", PassKind::Geometry, Some(1), offscreen("hdr")),
            file("first", PassKind::Geometry, Some(2), PassTarget::Surface),
            file("second", PassKind::Geometry, Some(3), PassTarget::Surface),
        ]);
        let claims: Vec<Option<usize>> = passes
            .iter()
            .map(|pass| pass.rest.as_ref().map(|rest| rest.claimed.len()))
            .collect();
        assert_eq!(claims, [None, Some(3), Some(3)]);
    }

    #[test]
    fn a_file_that_cannot_draw_says_why_and_uses_nothing() {
        let mut scaled = file("scaled", PassKind::Geometry, Some(1), offscreen("hdr"));
        scaled.pass.settings.target_scale = 2;
        let mut reader = file("reader", PassKind::Fullscreen, Some(1), PassTarget::Surface);
        reader.pass.inputs = [("picture".to_owned(), "nowhere".to_owned())].into();
        let cases = [
            (scaled, "full-size depth"),
            (reader, "no earlier pass writes"),
            (
                file("reserved", PassKind::Geometry, Some(1), offscreen("role.x")),
                "reserved",
            ),
            (
                file("plain", PassKind::Geometry, None, offscreen("hdr")),
                "target 'hdr'",
            ),
            (
                file("empty", PassKind::Fullscreen, None, PassTarget::Surface),
                "no shader",
            ),
        ];
        for (file, reason) in cases {
            let pass = passes_of(&[file]).remove(0);
            let refusal = pass.refusal.as_deref().unwrap_or_default();
            assert!(refusal.contains(reason), "{refusal}");
            let mut io = PassIo::default();
            pass.io(&mut io);
            assert_eq!(io, PassIo::default());
        }
    }

    #[test]
    fn an_edited_value_keeps_the_pipeline_and_a_new_target_does_not() {
        let mut pipeline = Pipeline::new("test");
        let mut files = vec![
            file("lit", PassKind::Geometry, Some(1), offscreen("hdr")),
            file("show", PassKind::Fullscreen, Some(2), PassTarget::Surface),
        ];
        files[1].pass.inputs = [("picture".to_owned(), "hdr".to_owned())].into();
        let mut passes = FilePasses::add(&mut pipeline, files.clone());

        files[0].pass.settings.blend = true;
        files[1].pass.shader = Some(AssetKey(3));
        assert!(passes.update(&mut pipeline, &files));
        pipeline
            .check()
            .expect("the edited passes keep their targets");

        files[0].pass.settings.target = offscreen("light");
        assert!(!passes.update(&mut pipeline, &files));
        files.pop();
        assert!(!passes.update(&mut pipeline, &files));
    }
}
