//! The rendering chain's GPU objects, and the plan each frame is recorded from.
//!
//! # Responsibilities
//!
//! - Decide when a rendering chain's pipelines, bind groups and offscreen targets must be
//!   rebuilt. Every frame checks one tuple: the frame's rendering chain generation, the
//!   resource epoch and the surface size. The rendering chain itself and the offscreen
//!   layout are compared only when that tuple changes.
//! - Build one pass object per pass of the rendering chain, and remember the reason for
//!   each pass it could not build.
//! - Plan each frame: which draws each pass takes, and which pass opens each
//!   target. A pass that cannot be recorded is named once, not once per frame.
//! - Write the rendering chain to the log once per change.
//!
//! # Design
//!
//! The frame hands this module a resolved rendering chain every frame, but the GPU objects
//! are built once and reused: an unchanged frame costs one tuple comparison.
//!
//! A game writes its rendering chain as a [`RenderingPipeline`] of [`RenderPass`]es. The
//! frame resolves that into [`ResolvedPass`]es, and this module turns each of
//! them into a GPU pass object. A [`RenderingChainContext`] carries what the rendering chain needs
//! from the renderer. Building one pass yields either its GPU object or the
//! reason there is none.
//!
//! [`RenderingPipeline`]: crate::RenderingPipeline
//! [`RenderPass`]: crate::RenderPass

// Standard library
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

// External crates
use pill_core::jobs::JobSet;
use pill_core::telemetry::telemetry_target;
use pill_core::{debug, info, warn};
use pill_engine::AssetManager;
use pill_renderer_api::{AssetKey, DEPTH_INPUT};

// Current crate
use crate::{
    assets::{asset_key, Shader},
    frame::{render_queue::QueuedDraw, CullMode, PassKind, PassTarget, ResolvedPass},
    gpu::change_log::ChangeLog,
    renderer::{SharedGpuState, OFFSCREEN_FORMAT},
    resources::{
        manager::{GpuObjectColumn, UploadLedger},
        PassPipelineSource, RendererMaterialHandle, RendererPass, RendererResourceStorage,
        RendererShader, RendererShaderHandle, RendererTexture, RendererTextureHandle,
    },
};

// =============================================================================
// Pass Output
// =============================================================================

/// Where a pass writes.
#[derive(Clone, Copy)]
pub(crate) enum PassOutput<'a> {
    /// The frame's own surface, which is the image the caller presents.
    Surface,
    /// An offscreen colour target, by the name the rendering chain gave it.
    Offscreen(&'a str),
}

// =============================================================================
// Pass Slot
// =============================================================================

/// A pass's GPU object, or the reason there is none.
pub(crate) enum PassSlot {
    /// Built and ready to record: a pipeline of its own, for the target it
    /// writes.
    Drawable(Box<RendererPass>),
    /// A geometry pass with no shader of its own. Each instance draws through
    /// the pipeline its own material names, so nothing is built for the pass;
    /// this is what the built-in rendering chain uses.
    Unshaded,
    /// A sky pass that names no shader. Nothing can be built for it and
    /// nothing is reported: a rendering chain whose sky pass names no shader draws no sky,
    /// which is a state, not a fault.
    ///
    /// Whether a sky pass that *does* name a shader draws anything is a
    /// frame fact, not a rendering chain fact, so it is decided in [`GpuRenderingChain::plan`].
    NoSky,
    /// Cannot be recorded, carrying the reason the log reports.
    Unsupported(String),
    /// Its shader or its pipeline is still being built. It draws nothing and
    /// is not reported.
    Pending,
    /// The pass as it was built before its shader changed, drawn until the
    /// pipeline for the new shader is built.
    Replacing(Box<RendererPass>),
}

impl PassSlot {
    /// The pass object to record, for a slot that has one.
    pub(crate) fn drawable(&self) -> Option<&RendererPass> {
        match self {
            PassSlot::Drawable(pass) | PassSlot::Replacing(pass) => Some(pass),
            _ => None,
        }
    }

    /// Whether the slot waits for a build, and is rebuilt when one lands.
    fn waits_for_build(&self) -> bool {
        matches!(self, PassSlot::Pending | PassSlot::Replacing(_))
    }
}

// =============================================================================
// Pass Pipelines
// =============================================================================

/// What a pass pipeline is built for. Equal keys share one pipeline, so a pass rebuilt for new
/// textures or same-format targets reuses it instead of compiling again.
#[derive(Clone, PartialEq)]
struct PassPipelineKey {
    /// The shader object the pipeline's layouts come from. A recompiled shader
    /// is a new object, so its pipelines are built again.
    shader: RendererShaderHandle,
    kind: PassKind,
    cull: CullMode,
    depth_write: bool,
    blend: bool,
    target_formats: Vec<wgpu::TextureFormat>,
    depth_format: wgpu::TextureFormat,
}

/// Where one pass pipeline is.
enum PassPipelineState {
    Compiling,
    Ready(wgpu::RenderPipeline),
    Failed(String),
}

/// The rendering chain's pass pipelines, built as jobs on the engine's pool.
#[derive(Default)]
struct PassPipelines {
    compiles: JobSet<(PassPipelineKey, Result<wgpu::RenderPipeline, String>)>,
    /// A handful of entries, one per distinct pass pipeline.
    entries: Vec<(PassPipelineKey, PassPipelineState)>,
}

impl PassPipelines {
    /// Takes in the pipelines built since the last call, and returns whether
    /// any landed.
    fn take_landed(&mut self) -> bool {
        let landed = self.compiles.take_finished();
        let any_landed = !landed.is_empty();
        // The job catches its own panic, so every result carries its key.
        for (key, result) in landed.into_iter().filter_map(Result::ok) {
            let state = match result {
                Ok(pipeline) => PassPipelineState::Ready(pipeline),
                Err(reason) => PassPipelineState::Failed(reason),
            };
            match self
                .entries
                .iter_mut()
                .find(|(entry_key, _)| *entry_key == key)
            {
                Some((_, entry_state)) => *entry_state = state,
                None => self.entries.push((key, state)),
            }
        }
        any_landed
    }

    /// The pipeline for `key`: built, still compiling (`None`), or refused.
    /// A key seen for the first time is sent to the thread.
    fn lookup(
        &mut self,
        key: PassPipelineKey,
        device: &wgpu::Device,
        source: impl FnOnce() -> PassPipelineSource,
    ) -> Option<Result<wgpu::RenderPipeline, String>> {
        if let Some((_, state)) = self.entries.iter().find(|(entry_key, _)| *entry_key == key) {
            return match state {
                PassPipelineState::Compiling => None,
                PassPipelineState::Ready(pipeline) => Some(Ok(pipeline.clone())),
                PassPipelineState::Failed(reason) => Some(Err(reason.clone())),
            };
        }
        let source = source();
        let device = device.clone();
        let job_key = key.clone();
        self.compiles.spawn("pass pipeline compile", move || {
            // A panic fails this pipeline alone and keeps its key, so its pass hears back.
            let result = catch_unwind(AssertUnwindSafe(|| source.compile(&device)))
                .map_err(|payload| pill_core::jobs::panic_text(payload.as_ref()))
                .and_then(|compiled| compiled.map_err(|error| error.to_string()));
            (job_key, result)
        });
        self.entries.push((key, PassPipelineState::Compiling));
        None
    }

    /// Drops the built pipelines no pass uses any more. Compiling entries
    /// stay, so their results have somewhere to land.
    fn retain_used(&mut self, used: &[PassPipelineKey]) {
        self.entries.retain(|(key, state)| {
            matches!(state, PassPipelineState::Compiling) || used.contains(key)
        });
    }
}

// =============================================================================
// Draw Range
// =============================================================================

/// One run of queue positions a geometry pass records, and which pipeline it
/// draws them through.
///
/// `uses_own_pipeline` is true for the instances the pass's own shader shades. It is
/// false for the instances no pass in the rendering chain claimed: those draw through the
/// pipeline their own material carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DrawRange {
    pub queue_range: Range<u32>,
    /// Whether the pass's own pipeline draws this run.
    pub uses_own_pipeline: bool,
}

impl DrawRange {
    /// The queue items this run covers; panics when it reaches past the queue.
    pub(crate) fn items<'a>(&self, render_queue: &'a [QueuedDraw]) -> &'a [QueuedDraw] {
        &render_queue[self.queue_range.start as usize..self.queue_range.end as usize]
    }
}

// =============================================================================
// Pass Material
// =============================================================================

/// The material a fullscreen pass draws with, and which of the pass's groups
/// the material supplies.
///
/// One binding for both kinds of fullscreen pass: a sky pass takes its material
/// from the scene's sky, and a post-processing pass takes its own from the
/// profile the scene names. What differs is only which groups the material
/// owns.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PassMaterial {
    /// The GPU object the store built for the material.
    pub(crate) handle: RendererMaterialHandle,
    /// Whether the material also supplies the texture group.
    ///
    /// A sky's material does: its textures are the panorama the sky draws. A
    /// post-processing material does not: the pass's texture group is what
    /// earlier passes wrote, and the material could only put its own stand-ins
    /// there.
    pub(crate) owns_textures: bool,
}

// =============================================================================
// Pass Plan
// =============================================================================

/// One pass the renderer will record.
pub(crate) enum PassPlan<'a> {
    /// Draws instances, batched by material, into the pass's targets.
    ///
    /// The pass draws the queue items that `ranges` point at, and each item names
    /// its own instances, so nothing is copied. A pass that takes the whole
    /// queue, which is the built-in rendering chain's shape, has one range. A
    /// pass filtered by shader has one range for each run of that shader.
    ///
    /// The first pass that names a shader and writes only the surface also
    /// takes the runs no pass in the rendering chain claimed, so an assigned material is
    /// never left off the screen.
    Geometry {
        label: &'a str,
        /// The frame's render queue, which `ranges` index into.
        render_queue: &'a [QueuedDraw],
        ranges: Vec<DrawRange>,
        outputs: Vec<PassOutput<'a>>,
        /// Target names this pass samples, as the graph declares them.
        reads: Vec<&'a str>,
        /// Whether this pass opens the targets it writes.
        clear: bool,
        /// Whether this pass writes the shared depth and does not blend, so
        /// the G-buffer prepass draws the same instances.
        opaque: bool,
        /// Index of the pass's own built object in the rendering chain's pass list, when
        /// there is one. `None` leaves each instance to the pipeline its
        /// material's shader carries.
        pass_index: Option<usize>,
    },
    /// Three vertices and no vertex buffers, reading what earlier passes wrote.
    Fullscreen {
        label: &'a str,
        pass_index: usize,
        outputs: Vec<PassOutput<'a>>,
        /// Target names this pass samples, as the graph declares them.
        reads: Vec<&'a str>,
        /// Whether this pass opens the targets it writes.
        clear: bool,
        /// Whether the triangle is tested against the depth buffer: a sky
        /// is, so it shows only where no mesh drew; a post-processing step is
        /// not.
        tests_depth: bool,
        /// The scene's material this pass draws with, if any.
        ///
        /// A sky pass takes the scene's sky; a post-processing pass takes the
        /// material whose shader equals its own. `None` leaves the pass drawing
        /// with its own values.
        material: Option<PassMaterial>,
    },
}

impl PassPlan<'_> {
    /// Pass name, used as the wgpu render-pass label and in the rendering chain log.
    pub(crate) fn label(&self) -> &str {
        match self {
            PassPlan::Geometry { label, .. } | PassPlan::Fullscreen { label, .. } => label,
        }
    }

    /// Where this pass writes, its own target first.
    pub(crate) fn outputs(&self) -> &[PassOutput<'_>] {
        match self {
            PassPlan::Geometry { outputs, .. } | PassPlan::Fullscreen { outputs, .. } => outputs,
        }
    }

    /// The target names this pass samples, depth included when the pass tests it.
    pub(crate) fn reads(&self) -> &[&str] {
        match self {
            PassPlan::Geometry { reads, .. } | PassPlan::Fullscreen { reads, .. } => reads,
        }
    }

    /// Whether this pass opens the targets it writes.
    pub(crate) fn clears(&self) -> bool {
        match self {
            PassPlan::Geometry { clear, .. } | PassPlan::Fullscreen { clear, .. } => *clear,
        }
    }

    /// The scene's material this pass draws with, when it draws with one.
    pub(crate) fn material(&self) -> Option<PassMaterial> {
        match self {
            PassPlan::Geometry { .. } => None,
            PassPlan::Fullscreen { material, .. } => *material,
        }
    }

    /// Keeps what the targets already hold instead of opening them.
    ///
    /// An appended pass draws over a surface the rendering chain already drew, so it never
    /// clears what is there: the rendering chain owns opening the frame.
    pub(crate) fn keep_existing_contents(&mut self) {
        match self {
            PassPlan::Geometry { clear, .. } | PassPlan::Fullscreen { clear, .. } => *clear = false,
        }
    }

    /// How many instances this pass draws. A fullscreen pass reports one, for
    /// its triangle.
    pub(crate) fn draw_count(&self) -> usize {
        match self {
            PassPlan::Geometry {
                ranges,
                render_queue,
                ..
            } => ranges
                .iter()
                .flat_map(|draw_range| draw_range.items(render_queue))
                .map(|item| item.instances.len())
                .sum(),
            PassPlan::Fullscreen { .. } => 1,
        }
    }
}

// =============================================================================
// Rendering Chain Context
// =============================================================================

/// What the rendering chain needs from the renderer to build its GPU objects.
///
/// The rendering chain names its shaders and textures by asset key, and the renderer
/// caches their GPU objects under the same key, so the rendering chain is handed the
/// caches instead of a way to look them up.
///
/// The fields travel as one struct because the rendering chain is changed while the
/// renderer's state is borrowed. Passing eight arguments at every call site
/// would make the rendering chain hard to read as one unit.
pub(crate) struct RenderingChainContext<'a> {
    /// The device, caches and layouts the passes are built from.
    pub(crate) state: &'a mut SharedGpuState,
    /// The colour format a pass writing the surface declares.
    pub(crate) surface_format: wgpu::TextureFormat,
    /// The surface size, in pixels: every offscreen target is sized from it.
    pub(crate) surface_size: (u32, u32),
    /// The depth buffer every geometry pass draws against.
    pub(crate) depth_texture: &'a RendererTexture,
    /// The offscreen colour targets the rendering chain declares, by name.
    pub(crate) offscreen_targets: &'a mut HashMap<String, RendererTexture>,
    /// Shader objects by asset key: a pass names its shader by key.
    pub(crate) shader_handles: &'a GpuObjectColumn<RendererShaderHandle>,
    /// The shaders still compiling, whose passes wait for them.
    pub(crate) shader_jobs: &'a UploadLedger,
    /// Texture objects by asset key: a pass's committed textures.
    pub(crate) texture_handles: &'a GpuObjectColumn<RendererTextureHandle>,
    /// Goes up whenever a shader or texture object is created, recreated, or
    /// dropped. It is compared in the tuple checked every frame and in the
    /// rendering chain the passes were built from, because a pass's bind groups
    /// reference those objects by handle.
    pub(crate) resource_epoch: u64,
}

// =============================================================================
// Offscreen Layout Key
// =============================================================================

/// What the offscreen targets were built for: the scale each pass asks for on
/// each target it names, and the surface size.
type OffscreenLayoutKey = (Vec<(String, u32)>, u32, u32);

// =============================================================================
// Gpu Rendering Chain
// =============================================================================

/// One GPU object per pass of a rendering chain, and the plan each frame is recorded from.
/// Passes rebuild only on a chain, shader, texture or surface size change, or when invalidated.
pub(crate) struct GpuRenderingChain {
    /// One entry per pass of the current rendering chain, in the rendering chain's order.
    passes: Vec<PassSlot>,
    /// The rendering chain those passes were built from, with the resource epoch they
    /// were built at.
    ///
    /// Held only for comparison: [`ResolvedPass`] derives equality, so a field
    /// added to it is compared here without any change in this file. A string
    /// built by hand could not promise that.
    source_rendering_chain: Option<(Vec<ResolvedPass>, u64)>,
    /// What `source_rendering_chain` was last checked against: the frame's rendering chain
    /// generation, the resource epoch and the surface size. One tuple comparison
    /// per frame, with no rendering chain cloned or compared, until one of those three
    /// changes.
    frame_dependency_key: Option<(u64, u64, u32, u32)>,
    /// The GPU texture behind each texture each pass binds, in rendering chain
    /// order, as of the last build.
    bound_textures: Vec<Vec<Option<RendererTextureHandle>>>,
    /// The offscreen layout the current targets were built for: each offscreen
    /// target a pass names, with that pass's scale, and the surface size.
    offscreen_layout_key: Option<OffscreenLayoutKey>,
    /// The names of the passes this rendering chain cannot record yet, remembered so each
    /// one is named once in the log instead of once per frame.
    skipped_pass_names: HashSet<String>,
    /// Signature of the rendering chain last written to the log, so a rendering chain that does
    /// not change does not write a line per frame.
    logged_rendering_chain_signature: ChangeLog<String>,
    /// The pass pipelines, built off the frame.
    pipelines: PassPipelines,
}

impl GpuRenderingChain {
    /// A rendering chain with nothing built and nothing planned.
    pub(crate) fn new() -> Self {
        Self {
            passes: Vec::new(),
            source_rendering_chain: None,
            frame_dependency_key: None,
            bound_textures: Vec::new(),
            offscreen_layout_key: None,
            skipped_pass_names: HashSet::new(),
            logged_rendering_chain_signature: ChangeLog::new(),
            pipelines: PassPipelines::default(),
        }
    }

    /// The built pass objects, in rendering chain order, for the frame recorder to index.
    pub(crate) fn passes(&self) -> &[PassSlot] {
        &self.passes
    }

    /// Build the GPU objects the rendering chain needs, when something they depend on
    /// changed.
    ///
    /// Two comparisons decide what to rebuild. The offscreen layout - every
    /// target the rendering chain declares, with its scale, at the surface size - decides
    /// the render target textures. The rest decides the pass pipelines and
    /// their bind groups: the rendering chain itself, compared field by field, and the
    /// resource epoch.
    ///
    /// An unchanged frame costs one tuple comparison. The rendering chain is copied and
    /// compared only after the rendering chain generation, the resource epoch or the
    /// surface size has changed.
    ///
    /// This never fails. A pass that would not build is stored as
    /// [`PassSlot::Unsupported`], which the next plan reports in the log, so
    /// one bad shader does not cost the frame the passes that would have
    /// drawn.
    pub(crate) fn ensure(
        &mut self,
        rendering_chain: &[ResolvedPass],
        assets: &AssetManager,
        rendering_chain_generation: u64,
        rendering_chain_context: RenderingChainContext<'_>,
    ) {
        // Step 1: Stop here when nothing the rendering chain depends on changed.
        let (width, height) = rendering_chain_context.surface_size;
        let frame_dependency_key = (
            rendering_chain_generation,
            rendering_chain_context.resource_epoch,
            width,
            height,
        );
        // The GPU objects behind the textures the passes bind. A texture that
        // only materials use changes none of them, so it rebuilds no pass.
        let bound_textures: Vec<Vec<Option<RendererTextureHandle>>> = rendering_chain
            .iter()
            .map(|pass| {
                pass.textures
                    .values()
                    .map(|key| rendering_chain_context.texture_handles.object_handle(key.0))
                    .collect()
            })
            .collect();
        let bound_textures_changed = self.bound_textures != bound_textures;
        // A pipeline that landed lets the passes waiting for it be built.
        let pipelines_landed = self.pipelines.take_landed();
        if self.frame_dependency_key == Some(frame_dependency_key)
            && !bound_textures_changed
            && !pipelines_landed
        {
            return;
        }

        let offscreen_layout_key = offscreen_layout(rendering_chain, width, height);
        let targets_changed = self.offscreen_layout_key.as_ref() != Some(&offscreen_layout_key);
        let source_rendering_chain = (
            rendering_chain.to_vec(),
            rendering_chain_context.resource_epoch,
        );
        if !targets_changed
            && !bound_textures_changed
            && !pipelines_landed
            && self.source_rendering_chain.as_ref() == Some(&source_rendering_chain)
        {
            self.frame_dependency_key = Some(frame_dependency_key);
            return;
        }

        // Step 2: Rebuild the offscreen targets when the layout or the surface
        // size changed.
        if targets_changed {
            ensure_offscreen_targets(
                &rendering_chain_context.state.device,
                rendering_chain_context.surface_size,
                rendering_chain_context.offscreen_targets,
                rendering_chain,
            );
            self.offscreen_layout_key = Some(offscreen_layout_key);
        }

        // Step 3: Rebuild only the passes a texture change or a landed build touches, else all.
        // A pass whose new pipeline still compiles keeps its old object while its targets stand.
        let reuse_unchanged = !targets_changed
            && self.source_rendering_chain.as_ref() == Some(&source_rendering_chain)
            && self.passes.len() == rendering_chain.len()
            && self.bound_textures.len() == bound_textures.len();
        let previous_chain: Vec<ResolvedPass> = self
            .source_rendering_chain
            .take()
            .map(|(passes, _)| passes)
            .unwrap_or_default();
        let previous_bound_textures = std::mem::take(&mut self.bound_textures);
        let mut previous_passes: Vec<Option<PassSlot>> = std::mem::take(&mut self.passes)
            .into_iter()
            .map(Some)
            .collect();
        if !reuse_unchanged {
            self.forget_passes();
        }

        // A pass builds its own pipeline from the shader's sources, and the
        // rendering chain names that shader by key while the asset store is walked by
        // handle. One pass over the shader column builds a map from key to
        // shader, so each pass looks its shader up without walking the store
        // again. Only a rebuild pays for it.
        let shaders_by_key: HashMap<u64, &Shader> = assets
            .iter_handles::<Shader>()
            .map(|(asset_handle, shader)| (asset_key(asset_handle), shader))
            .collect();

        // Passes are built in rendering chain order, and each one may only read targets
        // an earlier pass declares. The set grows as the rendering chain is walked, so a
        // pass that reads its own output, or a later pass's output, is refused
        // instead of binding whatever the map happens to hold.
        let mut declared_target_names: HashSet<String> = HashSet::new();
        let mut passes: Vec<PassSlot> = Vec::with_capacity(rendering_chain.len());
        let mut used_pipelines: Vec<PassPipelineKey> = Vec::new();
        for (pass_index, pass) in rendering_chain.iter().enumerate() {
            let previous = previous_passes
                .get_mut(pass_index)
                .and_then(Option::take)
                .filter(|_| {
                    previous_chain.get(pass_index).map(|old| &old.name) == Some(&pass.name)
                });
            let slot = match previous {
                Some(slot)
                    if reuse_unchanged
                        && !slot.waits_for_build()
                        && previous_bound_textures.get(pass_index)
                            == bound_textures.get(pass_index) =>
                {
                    slot
                }
                previous => match (
                    build_pass(
                        pass,
                        &mut self.pipelines,
                        &mut used_pipelines,
                        &shaders_by_key,
                        &declared_target_names,
                        &rendering_chain_context,
                    ),
                    previous,
                ) {
                    // The old pass keeps drawing only while the shader binds as it did and
                    // the pass records the same way: its pipeline fits only those attachments.
                    (
                        PassSlot::Pending,
                        Some(PassSlot::Drawable(old_pass) | PassSlot::Replacing(old_pass)),
                    ) if !targets_changed
                        && previous_chain
                            .get(pass_index)
                            .is_some_and(|old| old.settings == pass.settings)
                        && current_shader(pass, &rendering_chain_context)
                            .is_some_and(|shader| old_pass.binds_like(shader)) =>
                    {
                        PassSlot::Replacing(old_pass)
                    }
                    (built, _) => built,
                },
            };
            passes.push(slot);
            for target in
                std::iter::once(&pass.settings.target).chain(pass.settings.extra_targets.iter())
            {
                if let PassTarget::Offscreen(name) = target {
                    declared_target_names.insert(name.clone());
                }
            }
        }
        if !reuse_unchanged {
            self.pipelines.retain_used(&used_pipelines);
        }
        self.passes = passes;
        self.source_rendering_chain = Some(source_rendering_chain);
        self.frame_dependency_key = Some(frame_dependency_key);
        self.bound_textures = bound_textures;
    }

    /// Give each pass the draws it should record.
    ///
    /// A geometry pass that names a shader draws the instances shaded by that
    /// shader and leaves the rest to the other passes. One that names no
    /// shader draws every instance, each through the pipeline its own material
    /// names; that is what the built-in rendering chain does. The first pass that names a
    /// shader and writes only the surface also takes the instances no pass
    /// claimed. A fullscreen pass draws nothing but its triangle, and reads
    /// what earlier passes left in the targets it names.
    ///
    /// `materials` lists the scene's post-processing materials, each already
    /// resolved to the object the store built, beside the shader that names the
    /// pass it draws. A fullscreen pass that is not the sky takes the material
    /// whose shader equals its own, so nothing else has to agree.
    ///
    /// `sky_material` is the scene's sky as the frame carries it, already
    /// resolved to the object the store built. A sky pass draws only when
    /// there is one, and then binds it; with none, the pass plans nothing and
    /// the frame keeps the colour it starts from. That decision is made per
    /// frame because the scene can change its sky between any two of them, and
    /// nothing about the rendering chain changes when it does.
    pub(crate) fn plan<'a>(
        &mut self,
        rendering_chain: &'a [ResolvedPass],
        render_queue: &'a [QueuedDraw],
        shader_handles: &GpuObjectColumn<RendererShaderHandle>,
        materials: &[(AssetKey, RendererMaterialHandle)],
        sky_material: Option<RendererMaterialHandle>,
    ) -> Vec<PassPlan<'a>> {
        let mut plan = Vec::with_capacity(rendering_chain.len());
        // Step 1: Collect the shaders this rendering chain's geometry passes claim. A pass
        // that names a shader the renderer holds no handle for claims nothing.
        let mut claimed_shaders: std::collections::HashSet<RendererShaderHandle> =
            std::collections::HashSet::new();
        for pass in rendering_chain
            .iter()
            .filter(|pass| pass.settings.kind == PassKind::Geometry)
        {
            if let Some(key) = &pass.shader {
                if let Some(handle) = shader_handles.object_handle(key.0) {
                    claimed_shaders.insert(handle);
                }
            }
        }
        // Whether the runs no pass claimed have been handed to a pass yet. One
        // pass takes them, so nothing is drawn twice.
        let mut has_taken_unclaimed_runs = false;

        // Step 2: Build one plan entry per pass.
        for (index, pass) in rendering_chain.iter().enumerate() {
            // The pass's own target first, then the ones it writes beside it.
            let outputs: Vec<PassOutput<'_>> = std::iter::once(&pass.settings.target)
                .chain(pass.settings.extra_targets.iter())
                .map(|target| match target {
                    PassTarget::Surface => PassOutput::Surface,
                    PassTarget::Offscreen(name) => PassOutput::Offscreen(name.as_str()),
                })
                .collect();
            let tests_depth = pass.settings.kind == PassKind::Sky;
            let mut reads: Vec<&str> = Vec::new();
            for input in pass.inputs.values() {
                if !reads.contains(&input.as_str()) {
                    reads.push(input.as_str());
                }
            }
            let reads_depth = pass.settings.kind == PassKind::Geometry || tests_depth;
            if reads_depth && !reads.contains(&DEPTH_INPUT) {
                reads.push(DEPTH_INPUT);
            }

            match pass.settings.kind {
                PassKind::Geometry => {
                    let skip_reason = match self.passes.get(index) {
                        Some(PassSlot::Drawable(_) | PassSlot::Replacing(_)) => None,
                        Some(PassSlot::Unshaded) => None,
                        Some(PassSlot::Pending) => continue,
                        Some(PassSlot::Unsupported(reason)) => Some(reason.clone()),
                        _ => Some("it has no pipeline".to_owned()),
                    };
                    if let Some(skip_reason) = skip_reason {
                        self.report_skip(&pass.name, &skip_reason);
                        continue;
                    }

                    let mut ranges: Vec<DrawRange> = match pass.shader {
                        // The pass draws the instances shaded by the shader it
                        // names, if that shader is still loaded. If it is not,
                        // the pass draws nothing: falling back to the default
                        // shader would give this pass instances another pass
                        // already took.
                        Some(key) => match shader_handles.object_handle(key.0) {
                            Some(handle) => shader_ranges(render_queue, handle)
                                .into_iter()
                                .map(|queue_range| DrawRange {
                                    queue_range,
                                    uses_own_pipeline: true,
                                })
                                .collect(),
                            None => Vec::new(),
                        },
                        // No shader named: the pass draws every instance, each
                        // with the pipeline its own material names. This is the
                        // built-in rendering chain.
                        None => whole_queue_ranges(render_queue)
                            .into_iter()
                            .map(|queue_range| DrawRange {
                                queue_range,
                                uses_own_pipeline: false,
                            })
                            .collect(),
                    };
                    // The instances no pass in the rendering chain claimed are drawn here
                    // through the pipeline of their own material, so a material
                    // the game assigned still draws. Only a pass that writes the
                    // surface may take them, because a material's pipeline is
                    // built for the surface's formats.
                    let writes_surface_only = outputs
                        .iter()
                        .all(|pass_output| matches!(pass_output, PassOutput::Surface));
                    if pass.shader.is_some() && !has_taken_unclaimed_runs && writes_surface_only {
                        let unclaimed_runs = unclaimed_ranges(render_queue, &claimed_shaders);
                        if !unclaimed_runs.is_empty() {
                            // Per frame, so it stays at debug: the rendering chain's own
                            // line already reports the pass's draw count.
                            debug!(
                                target: telemetry_target::RENDERING,
                                pass = pass.name.as_str(),
                                instances = unclaimed_runs
                                    .iter()
                                    .map(|range| (range.end - range.start) as usize)
                                    .sum::<usize>(),
                                "pass draws the instances no pass in the rendering chain claimed"
                            );
                            ranges.extend(unclaimed_runs.into_iter().map(|queue_range| {
                                DrawRange {
                                    queue_range,
                                    uses_own_pipeline: false,
                                }
                            }));
                        }
                        has_taken_unclaimed_runs = true;
                    }
                    let pass_index = self
                        .passes
                        .get(index)
                        .and_then(PassSlot::drawable)
                        .map(|_| index);
                    plan.push(PassPlan::Geometry {
                        label: pass.name.as_str(),
                        render_queue,
                        ranges,
                        outputs,
                        reads,
                        clear: plan.is_empty(),
                        opaque: pass.settings.depth_write && !pass.settings.blend,
                        pass_index,
                    });
                }
                PassKind::Fullscreen | PassKind::Sky => {
                    // A sky pass draws the scene's sky, and a frame that has
                    // none plans nothing: the frame keeps the colour it starts
                    // from, and that is a state rather than a fault, so nothing
                    // is reported either. Checked before the pass's own state,
                    // because a rendering chain nobody asked for a sky from stays quiet
                    // whatever shape its sky pass is in.
                    let is_sky = pass.settings.kind == PassKind::Sky;
                    if is_sky && sky_material.is_none() {
                        continue;
                    }
                    let skip_reason = match self.passes.get(index) {
                        Some(PassSlot::Drawable(_) | PassSlot::Replacing(_)) => None,
                        // A rendering chain whose sky pass names no shader is quiet: no
                        // plan entry, no warning.
                        Some(PassSlot::NoSky) => continue,
                        Some(PassSlot::Pending) => continue,
                        Some(PassSlot::Unsupported(reason)) => Some(reason.clone()),
                        _ => Some("it has no fullscreen pipeline".to_owned()),
                    };
                    if let Some(skip_reason) = skip_reason {
                        self.report_skip(&pass.name, &skip_reason);
                        continue;
                    }
                    plan.push(PassPlan::Fullscreen {
                        label: pass.name.as_str(),
                        pass_index: index,
                        outputs,
                        reads,
                        clear: plan.is_empty(),
                        tests_depth: is_sky,
                        // A sky pass draws the scene's sky material; any other
                        // fullscreen pass takes the material whose shader it
                        // runs, and that material supplies the values only.
                        material: if is_sky {
                            sky_material.map(|handle| PassMaterial {
                                handle,
                                owns_textures: true,
                            })
                        } else {
                            pass.shader.and_then(|shader| {
                                materials
                                    .iter()
                                    .find(|(material_shader, _)| *material_shader == shader)
                                    .map(|(_, handle)| PassMaterial {
                                        handle: *handle,
                                        owns_textures: false,
                                    })
                            })
                        },
                    });
                }
            }
        }

        // Step 3: A rendering chain with nothing recordable in it still has to open the
        // frame's targets, because a swapchain image nobody cleared presents
        // whatever was in it.
        if plan.is_empty() {
            plan.push(PassPlan::Geometry {
                label: "frame.clear",
                render_queue,
                ranges: Vec::new(),
                outputs: vec![PassOutput::Surface],
                reads: vec![DEPTH_INPUT],
                clear: true,
                opaque: false,
                pass_index: None,
            });
        }
        plan
    }

    /// Forget the pass objects and what they were built from, so the next frame
    /// rebuilds them.
    ///
    /// The offscreen targets are kept on purpose: they depend on the rendering chain's
    /// layout and on the surface size, and an asset edit, which is what calls
    /// this, changes neither. Call
    /// [`invalidate_targets`](Self::invalidate_targets) when the surface size
    /// changed.
    pub(crate) fn invalidate_passes(&mut self) {
        self.forget_passes();
    }

    /// Drop the built passes, the keys they were built from, and the record of
    /// which broken passes were already reported.
    ///
    /// The skip set keeps the log quiet: a pass that stays broken is named
    /// once, not once per frame. It therefore has to be cleared together with
    /// the slots it describes, or a pass that breaks, is fixed and breaks again
    /// would stay silent. Every path that replaces the slots goes through here.
    fn forget_passes(&mut self) {
        self.passes.clear();
        self.source_rendering_chain = None;
        self.frame_dependency_key = None;
        self.skipped_pass_names.clear();
    }

    /// Forget the offscreen layout as well, so the targets are rebuilt too.
    ///
    /// Use this when the surface size changed: every target is built at the
    /// surface size, so a new size makes all of them wrong.
    pub(crate) fn invalidate_targets(&mut self) {
        self.invalidate_passes();
        self.offscreen_layout_key = None;
    }

    /// Write the rendering chain to the log, once per change.
    ///
    /// Each pass is named with the number of instances it was handed, and the
    /// material it draws with when it draws with one. That number shows whether
    /// the rendering chain runs the passes the game asked for, or quietly falls back to
    /// the built-in pass. A line per frame would hide everything else, and an
    /// unchanged rendering chain is the normal case.
    pub(crate) fn log(&mut self, plan: &[PassPlan], storage: &RendererResourceStorage) {
        let mut rendering_chain_signature = String::new();
        for pass_plan in plan {
            if !rendering_chain_signature.is_empty() {
                rendering_chain_signature.push(' ');
            }
            rendering_chain_signature.push_str(pass_plan.label());
            rendering_chain_signature.push('(');
            rendering_chain_signature.push_str(&pass_plan.draw_count().to_string());
            rendering_chain_signature.push(')');
            if let Some(material) = pass_plan
                .material()
                .and_then(|binding| storage.materials.get(binding.handle))
            {
                rendering_chain_signature.push('/');
                rendering_chain_signature.push_str(&material.name);
            }
        }
        if !self
            .logged_rendering_chain_signature
            .record_if_changed(rendering_chain_signature.clone())
        {
            return;
        }

        // Logged once per change, like the renderer's other diagnostics: this
        // line is what a reader has when the window shows the wrong thing.
        info!(target: telemetry_target::RENDERING, "rendering chain: {rendering_chain_signature}");
    }

    /// Name a pass the renderer cannot record, once rather than once per frame.
    fn report_skip(&mut self, pass_name: &str, skip_reason: &str) {
        if !self.skipped_pass_names.insert(pass_name.to_owned()) {
            return;
        }

        // Logged once per change, like the renderer's other diagnostics.
        warn!(
            target: telemetry_target::RENDERING,
            pass = pass_name,
            error = skip_reason,
            "pass not drawn; the rendering chain runs without it"
        );
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Why a pass cannot write a target that is smaller than the surface, or
/// `None` when it can.
///
/// Every attachment of one render pass must have the same size. The depth
/// buffer is the surface's size, and a geometry pass draws against it while a
/// sky reads it, so neither can pair it with a smaller colour target. A
/// fullscreen pass attaches no depth buffer, so it may write a scaled target.
fn scaled_target_refusal_reason(pass: &ResolvedPass) -> Option<String> {
    if pass.settings.target_scale.max(1) == 1 {
        return None;
    }
    let depth_buffer_use = match pass.settings.kind {
        PassKind::Geometry => "writes",
        PassKind::Sky => "reads",
        PassKind::Fullscreen => return None,
    };
    Some(format!(
        "it {depth_buffer_use} the full-size depth buffer, so it cannot write a target scaled by {}",
        pass.settings.target_scale
    ))
}

/// Why a pass cannot name a reserved target, or `None` when it names none.
fn reserved_target_refusal_reason(pass: &ResolvedPass) -> Option<String> {
    std::iter::once(&pass.settings.target)
        .chain(pass.settings.extra_targets.iter())
        .find_map(|target| match target {
            PassTarget::Surface => None,
            PassTarget::Offscreen(name) if pill_renderer_api::is_reserved_target_name(name) => {
                Some(format!(
                    "it writes target '{name}', which uses the reserved gbuffer. or role. prefix"
                ))
            }
            PassTarget::Offscreen(_) => None,
        })
}

/// Why a pass reads an unknown G-buffer channel, or `None` when every G-buffer
/// input names a channel the engine produces.
fn unknown_gbuffer_input_refusal_reason(pass: &ResolvedPass) -> Option<String> {
    pass.inputs.values().find_map(|input| {
        if input.starts_with(pill_renderer_api::GBUFFER_PREFIX)
            && pill_renderer_api::GBufferChannel::from_name(input).is_none()
        {
            Some(format!(
                "it reads '{input}', which names no G-buffer channel"
            ))
        } else {
            None
        }
    })
}

/// Why a pass with no shader of its own cannot draw into the targets it names,
/// or `None` when it can.
///
/// A geometry pass without a shader draws through each material's pipeline, and
/// those pipelines are built for the surface's formats. A target that is not
/// the surface would be recorded against the wrong format. The pass is refused
/// while the rendering chain is built, so the failure shows up there instead of at every
/// draw.
fn shaderless_target_refusal_reason(pass: &ResolvedPass) -> Option<String> {
    if pass.settings.kind != PassKind::Geometry || pass.shader.is_some() {
        return None;
    }
    // The first target that is not the surface, if any: that one has no
    // material pipeline behind it.
    std::iter::once(&pass.settings.target)
        .chain(pass.settings.extra_targets.iter())
        .find_map(|target| match target {
            PassTarget::Surface => None,
            PassTarget::Offscreen(name) => Some(format!(
                "it names no shader, so it draws through the material pipelines built for the surface, and target '{name}' is not the surface"
            )),
        })
}

/// One pass's GPU object, or the reason there is none.
///
/// `declared_target_names` holds the targets the earlier passes of the rendering chain
/// declared, and this pass may read only those. `rendering_chain_context` holds what the
/// renderer provides for building GPU objects.
fn build_pass(
    pass: &ResolvedPass,
    pipelines: &mut PassPipelines,
    used_pipelines: &mut Vec<PassPipelineKey>,
    shaders_by_key: &HashMap<u64, &Shader>,
    declared_target_names: &HashSet<String>,
    rendering_chain_context: &RenderingChainContext<'_>,
) -> PassSlot {
    // Step 1: Refuse the pass when its targets cannot work.
    // The depth buffer is the surface's size, so a pass that uses it cannot
    // write a smaller target. Checked before the shader lookup: a geometry pass
    // with no shader of its own attaches the same buffer.
    if let Some(reason) = scaled_target_refusal_reason(pass) {
        return PassSlot::Unsupported(reason);
    }
    if let Some(reason) = reserved_target_refusal_reason(pass) {
        return PassSlot::Unsupported(reason);
    }
    if let Some(reason) = unknown_gbuffer_input_refusal_reason(pass) {
        return PassSlot::Unsupported(reason);
    }
    // A geometry pass with no shader of its own draws through each material's
    // pipeline, and those are built for the surface's formats.
    if let Some(reason) = shaderless_target_refusal_reason(pass) {
        return PassSlot::Unsupported(reason);
    }
    // Step 2: Resolve the shader the pass draws with. A geometry pass with no
    // shader of its own is the only kind that needs no object built here: it
    // draws through each material's pipeline.
    //
    // A sky pass needs one too: it owns the pipeline its sky draws through,
    // and the scene's material supplies the values. Whether a sky is there to
    // draw is a frame fact, so a pass that names a shader is always built and
    // the plan decides whether it runs.
    let Some(shader_key) = pass.shader else {
        return match pass.settings.kind {
            PassKind::Geometry => PassSlot::Unshaded,
            PassKind::Fullscreen => {
                PassSlot::Unsupported("it names no shader the renderer loaded".to_owned())
            }
            PassKind::Sky => PassSlot::NoSky,
        };
    };

    let Some(shader) = shaders_by_key.get(&shader_key.0).copied() else {
        return PassSlot::Unsupported("it names no shader the renderer loaded".to_owned());
    };
    // A shader still compiling has no object yet, or an object built from an
    // older version, whose layouts the new source may not match.
    if rendering_chain_context
        .shader_jobs
        .is_building(shader_key.0)
    {
        return PassSlot::Pending;
    }
    let Some((shader_handle, renderer_shader)) = rendering_chain_context
        .shader_handles
        .object_handle(shader_key.0)
        .and_then(|shader_handle| {
            rendering_chain_context
                .state
                .renderer_resource_storage
                .shaders
                .get(shader_handle)
                .map(|renderer_shader| (shader_handle, renderer_shader))
        })
    else {
        return PassSlot::Unsupported("its shader has no pipeline".to_owned());
    };
    // Step 3: Collect the format of each target and the textures the pass
    // binds. One format per target the pass writes, in the order the shader's
    // `SV_TARGET` list names them. A target the pass writes beside its own is
    // what a geometry pass leaves a normal buffer in.
    let target_formats: Vec<wgpu::TextureFormat> = std::iter::once(&pass.settings.target)
        .chain(pass.settings.extra_targets.iter())
        .map(|target| match target {
            PassTarget::Surface => rendering_chain_context.surface_format,
            PassTarget::Offscreen(name) => rendering_chain_context
                .offscreen_targets
                .get(name)
                .map(|texture| texture.texture.format())
                .unwrap_or(OFFSCREEN_FORMAT),
        })
        .collect();

    // Step 4: Take the pipeline from the cache, or send it to be built.
    let state = &*rendering_chain_context.state;
    let renderer_resource_storage = &state.renderer_resource_storage;
    let pipeline_key = PassPipelineKey {
        shader: shader_handle,
        kind: pass.settings.kind,
        cull: pass.settings.cull,
        depth_write: pass.settings.depth_write,
        blend: pass.settings.blend,
        target_formats: target_formats.clone(),
        depth_format: state.depth_format,
    };
    used_pipelines.push(pipeline_key.clone());
    let pipeline = match pipelines.lookup(pipeline_key, &state.device, || PassPipelineSource {
        name: pass.name.clone(),
        vertex_wgsl: shader.vertex_wgsl.clone(),
        fragment_wgsl: shader.fragment_wgsl.clone(),
        parameters_layout: renderer_shader.parameters_bind_group_layout.clone(),
        textures_layout: renderer_shader.textures_bind_group_layout.clone(),
        engine_layout: renderer_resource_storage
            .engine_parameters
            .engine_parameters_bind_group_layout
            .clone(),
        camera_layout: state.camera_bind_group_layout.clone(),
        kind: pass.settings.kind,
        cull: pass.settings.cull,
        depth_write: pass.settings.depth_write,
        blend: pass.settings.blend,
        target_formats,
        depth_format: state.depth_format,
    }) {
        None => return PassSlot::Pending,
        Some(Err(reason)) => return PassSlot::Unsupported(reason),
        Some(Ok(pipeline)) => pipeline,
    };

    // The textures the pass binds itself, by slot name. They resolve to the
    // same GPU handles a material's textures do, so a pass and a material reach
    // one texture by one key. When a texture is not loaded, the slot gets the
    // binder's default texture, and the log names the slot instead of letting
    // the pass show the wrong map without a word.
    let mut textures: Vec<(String, RendererTextureHandle)> = Vec::new();
    for (slot, key) in &pass.textures {
        match rendering_chain_context.texture_handles.object_handle(key.0) {
            Some(handle) => textures.push((slot.clone(), handle)),
            None => warn!(
                target: telemetry_target::RENDERING,
                pass = pass.name.as_str(),
                slot = %slot,
                "pass binds a texture that is not loaded; the shader's default is used"
            ),
        }
    }

    // Step 5: Build the pass object around the pipeline.
    match RendererPass::new(
        &state.device,
        &state.queue,
        renderer_resource_storage,
        pass,
        renderer_shader,
        pipeline,
        rendering_chain_context.offscreen_targets,
        rendering_chain_context.depth_texture,
        &textures,
        declared_target_names,
    ) {
        Ok(value) => PassSlot::Drawable(Box::new(value)),
        Err(error) => PassSlot::Unsupported(error.to_string()),
    }
}

/// The shader object `pass` draws with now, when it names one that has an
/// object.
fn current_shader<'a>(
    pass: &ResolvedPass,
    rendering_chain_context: &'a RenderingChainContext<'_>,
) -> Option<&'a RendererShader> {
    let shader_handle = rendering_chain_context
        .shader_handles
        .object_handle(pass.shader?.0)?;
    rendering_chain_context
        .state
        .renderer_resource_storage
        .shaders
        .get(shader_handle)
}

/// The whole queue as one range, or none when the queue is empty.
fn whole_queue_ranges(render_queue: &[QueuedDraw]) -> Vec<Range<u32>> {
    if render_queue.is_empty() {
        Vec::new()
    } else {
        std::iter::once(0..render_queue.len() as u32).collect()
    }
}

/// The runs of the queue whose shader no pass in `claimed_shaders` names.
///
/// These are the draws that a material queued and no geometry pass takes.
/// Neighbouring items join one run even when their shaders differ, so a run is a
/// stretch of the queue, not one shader's items.
fn unclaimed_ranges(
    render_queue: &[QueuedDraw],
    claimed_shaders: &std::collections::HashSet<RendererShaderHandle>,
) -> Vec<Range<u32>> {
    let mut ranges: Vec<Range<u32>> = Vec::new();
    for (queue_position, item) in render_queue.iter().enumerate() {
        if claimed_shaders.contains(&item.shader) {
            continue;
        }
        let queue_position = queue_position as u32;
        match ranges.last_mut() {
            Some(run) if run.end == queue_position => run.end += 1,
            _ => ranges.push(queue_position..queue_position + 1),
        }
    }
    ranges
}

/// The runs of the queue drawn by `shader_handle`.
///
/// The queue keeps the scene's bins in order, by draw order first and shader second, so one
/// shader's items are one run per draw order they appear in: usually a single run.
fn shader_ranges(
    render_queue: &[QueuedDraw],
    shader_handle: RendererShaderHandle,
) -> Vec<Range<u32>> {
    let mut ranges: Vec<Range<u32>> = Vec::new();
    for (queue_position, item) in render_queue.iter().enumerate() {
        if item.shader != shader_handle {
            continue;
        }
        let queue_position = queue_position as u32;
        match ranges.last_mut() {
            // Adjacent to the run before it: extend that run.
            Some(run) if run.end == queue_position => run.end += 1,
            _ => ranges.push(queue_position..queue_position + 1),
        }
    }
    ranges
}

/// The layout of the offscreen targets a rendering chain needs: one entry per pass and
/// target it names, with that pass's scale, plus the surface size.
///
/// It is kept apart from the rendering chain on purpose. Editing an asset changes the
/// rendering chain, because a pass's parameters are part of it, but changes none of this,
/// so the offscreen textures survive an asset edit.
fn offscreen_layout(
    rendering_chain: &[ResolvedPass],
    width: u32,
    height: u32,
) -> OffscreenLayoutKey {
    let mut targets = Vec::new();
    for pass in rendering_chain {
        let scale = pass.settings.target_scale.max(1);
        for target in
            std::iter::once(&pass.settings.target).chain(pass.settings.extra_targets.iter())
        {
            if let PassTarget::Offscreen(name) = target {
                targets.push((name.clone(), scale));
            }
        }
    }
    (targets, width, height)
}

/// Create a target for every offscreen output the rendering chain declares.
///
/// The targets are rebuilt when the offscreen layout or the surface size
/// changes, and every one is sized from the surface. If a target kept its old
/// size, the pass that writes it would sample it at a different scale, so the
/// picture would shrink with the window instead of resizing with it.
fn ensure_offscreen_targets(
    device: &wgpu::Device,
    (width, height): (u32, u32),
    offscreen_targets: &mut HashMap<String, RendererTexture>,
    rendering_chain: &[ResolvedPass],
) {
    offscreen_targets.clear();
    for pass in rendering_chain {
        // The pass's own target comes first, then the ones it writes beside it.
        // The first pass that names a target sets its size: a target belongs to
        // the rendering chain, so that pass decides for all of them.
        let scale = pass.settings.target_scale.max(1);
        let written_targets =
            std::iter::once(&pass.settings.target).chain(pass.settings.extra_targets.iter());
        for target in written_targets {
            let PassTarget::Offscreen(name) = target else {
                continue;
            };
            if pill_renderer_api::is_reserved_target_name(name) {
                continue;
            }
            if offscreen_targets.contains_key(name) {
                continue;
            }
            match RendererTexture::new_render_target(
                device,
                name,
                (width / scale).max(1),
                (height / scale).max(1),
                OFFSCREEN_FORMAT,
            ) {
                Ok(texture) => {
                    offscreen_targets.insert(name.clone(), texture);
                }
                // The error is reported, not fatal. Each pass that reads the
                // target then reports that it is not drawn, which is what would
                // have happened if that pass had failed on its own.
                Err(error) => {
                    warn!(
                        target: telemetry_target::RENDERING,
                        "offscreen target `{name}` was not created: {error}"
                    );
                }
            }
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::{RendererMaterialHandle, RendererMeshHandle};
    use pill_renderer_api::frame::PassSettings;
    use pill_renderer_api::{AssetKey, MaterialParameter};

    fn pass(kind: PassKind, target: PassTarget) -> ResolvedPass {
        ResolvedPass {
            name: "p".to_owned(),
            shader: None,
            settings: PassSettings {
                kind,
                target,
                ..PassSettings::default()
            },
            parameters: std::collections::BTreeMap::new(),
            inputs: std::collections::BTreeMap::new(),
            textures: std::collections::BTreeMap::new(),
        }
    }

    /// A fullscreen plan carries the material it draws with, and the binding
    /// says whether the material also supplies the textures: a sky's material
    /// does, a post-processing material only supplies the parameters. A
    /// geometry plan never carries one.
    #[test]
    fn a_fullscreen_plan_carries_the_material_it_draws_with() {
        let handle = RendererMaterialHandle::new(0, std::num::NonZeroU32::new(1).unwrap());
        let mut fullscreen = PassPlan::Fullscreen {
            label: "post",
            pass_index: 0,
            outputs: vec![PassOutput::Surface],
            reads: Vec::new(),
            clear: true,
            tests_depth: false,
            material: Some(PassMaterial {
                handle,
                owns_textures: false,
            }),
        };

        let binding = fullscreen
            .material()
            .expect("the plan carries its material");
        assert_eq!(binding.handle, handle);
        assert!(
            !binding.owns_textures,
            "a post-processing material leaves the pass's textures alone"
        );

        fullscreen.keep_existing_contents();
        assert!(
            fullscreen.material().is_some(),
            "an appended pass keeps the material it was planned with"
        );

        let geometry = PassPlan::Geometry {
            label: "opaque",
            render_queue: &[],
            ranges: Vec::new(),
            outputs: vec![PassOutput::Surface],
            reads: Vec::new(),
            clear: true,
            opaque: true,
            pass_index: None,
        };
        assert!(
            geometry.material().is_none(),
            "a geometry pass draws with each instance's material"
        );
    }

    /// A pass that names a shader takes the runs no pass in the rendering chain claims,
    /// and draws them through their own materials rather than its pipeline.
    ///
    /// The shader this pass names is not loaded here (the handle map is empty),
    /// so the pass claims nothing and the queue's shader stays unclaimed. That
    /// is what happens to a material whose shader the rendering chain never mentions.
    #[test]
    fn a_pass_that_names_a_shader_takes_the_runs_no_pass_claims() {
        let mut naming_pass = pass(PassKind::Geometry, PassTarget::Surface);
        naming_pass.shader = Some(AssetKey(7));
        let rendering_chain = vec![naming_pass];
        let queue = vec![item_of_shader(3), item_of_shader(3), item_of_shader(3)];
        let mut gpu_rendering_chain = GpuRenderingChain::new();
        gpu_rendering_chain.passes.push(PassSlot::Unshaded);

        let plan = gpu_rendering_chain.plan(&rendering_chain, &queue, &no_shaders(), &[], None);

        assert_eq!(plan.len(), 1);
        match &plan[0] {
            PassPlan::Geometry { ranges, .. } => {
                assert_eq!(ranges.len(), 1, "the whole queue is one unclaimed run");
                assert_eq!(ranges[0].queue_range, 0..3);
                assert!(
                    !ranges[0].uses_own_pipeline,
                    "an unclaimed run draws through its material's pipeline"
                );
            }
            PassPlan::Fullscreen { .. } => panic!("a geometry pass planned as fullscreen"),
        }
    }

    /// A pass whose targets include an offscreen one takes no unclaimed runs: a
    /// material's pipeline is built for the surface's formats.
    #[test]
    fn an_offscreen_pass_leaves_the_unclaimed_runs_alone() {
        let mut naming_pass = pass(PassKind::Geometry, PassTarget::Offscreen("hdr".to_owned()));
        naming_pass.shader = Some(AssetKey(7));
        let rendering_chain = vec![naming_pass];
        let queue = vec![item_of_shader(3)];
        let mut gpu_rendering_chain = GpuRenderingChain::new();
        gpu_rendering_chain.passes.push(PassSlot::Unshaded);

        let plan = gpu_rendering_chain.plan(&rendering_chain, &queue, &no_shaders(), &[], None);

        match &plan[0] {
            PassPlan::Geometry { ranges, .. } => assert!(ranges.is_empty()),
            PassPlan::Fullscreen { .. } => panic!("a geometry pass planned as fullscreen"),
        }
    }

    /// The rebuild check compares the stored rendering chain as a whole, so a field added
    /// to [`ResolvedPass`] is compared without this file changing - including
    /// the ones a hand-built string could forget.
    #[test]
    fn the_stored_rendering_chain_covers_every_field_a_pass_has() {
        let surface = pass(PassKind::Geometry, PassTarget::Surface);
        let offscreen = pass(PassKind::Geometry, PassTarget::Offscreen("hdr".to_owned()));
        let mut reading = pass(PassKind::Geometry, PassTarget::Surface);
        reading.inputs.insert("hdr".to_owned(), "hdr".to_owned());
        let mut parameterised = pass(PassKind::Geometry, PassTarget::Surface);
        parameterised
            .parameters
            .insert("roughness".to_owned(), MaterialParameter::Scalar(0.5));

        let baseline = (vec![surface.clone()], 1u64);

        assert_eq!(baseline, (vec![surface.clone()], 1));
        assert_ne!(baseline, (vec![offscreen], 1), "the target is part of it");
        assert_ne!(baseline, (vec![reading], 1), "the inputs are part of it");
        assert_ne!(
            baseline,
            (vec![parameterised], 1),
            "the parameters are part of it"
        );
        assert_ne!(
            baseline,
            (vec![surface], 2),
            "the resource epoch is part of it"
        );
    }

    /// The offscreen layout ignores what a pass reads and what it is set to,
    /// because neither changes a target's size.
    #[test]
    fn the_offscreen_layout_counts_targets_scales_and_the_surface_size() {
        let mut surface = pass(PassKind::Geometry, PassTarget::Surface);
        surface
            .parameters
            .insert("roughness".to_owned(), MaterialParameter::Scalar(0.5));
        let hdr = pass(PassKind::Geometry, PassTarget::Offscreen("hdr".to_owned()));

        assert_eq!(offscreen_layout(&[surface.clone()], 1920, 1080).0, vec![]);
        assert_eq!(
            offscreen_layout(std::slice::from_ref(&hdr), 1920, 1080).0,
            vec![("hdr".to_owned(), 1)]
        );
        assert_ne!(
            offscreen_layout(std::slice::from_ref(&hdr), 1920, 1080),
            offscreen_layout(&[hdr], 1280, 720),
            "a surface size moves every target"
        );
    }

    #[test]
    fn a_rendering_chain_with_nothing_recordable_still_clears_the_frame() {
        // No pass object was built for this rendering chain, which is what happens on the
        // first frame after a rendering chain arrives. Even then the frame's targets have
        // to be opened, so the plan holds a clear pass instead of nothing.
        let rendering_chain = vec![pass(PassKind::Geometry, PassTarget::Surface)];
        let mut gpu_rendering_chain = GpuRenderingChain::new();

        let plan = gpu_rendering_chain.plan(&rendering_chain, &[], &no_shaders(), &[], None);

        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].label(), "frame.clear");
        assert!(plan[0].clears());
        assert_eq!(plan[0].draw_count(), 0);
        assert_eq!(plan[0].outputs().len(), 1);
    }

    #[test]
    fn a_geometry_pass_with_no_shader_takes_the_whole_queue() {
        let rendering_chain = vec![pass(PassKind::Geometry, PassTarget::Surface)];
        let queue = vec![
            QueuedDraw {
                instances: 0..3,
                ..item_of_shader(0)
            },
            QueuedDraw {
                instances: 8..10,
                ..item_of_shader(0)
            },
        ];
        let mut gpu_rendering_chain = GpuRenderingChain::new();
        gpu_rendering_chain.passes.push(PassSlot::Unshaded);

        let plan = gpu_rendering_chain.plan(&rendering_chain, &queue, &no_shaders(), &[], None);

        assert_eq!(plan.len(), 1);
        match &plan[0] {
            PassPlan::Geometry {
                ranges, pass_index, ..
            } => {
                assert_eq!(plan[0].draw_count(), 5, "instances, not queue items");
                // The whole queue as one range: nothing is copied.
                assert_eq!(ranges.len(), 1);
                assert_eq!(ranges[0].queue_range, 0..2);
                assert!(!ranges[0].uses_own_pipeline);
                // No pass pipeline of its own: each instance draws through the
                // pipeline its material names.
                assert!(pass_index.is_none());
            }
            PassPlan::Fullscreen { .. } => panic!("a geometry pass planned as fullscreen"),
        }
    }

    /// A queue item drawn by the shader in slot `shader_index`; only the
    /// shader handle matters to the ranges.
    fn item_of_shader(shader_index: u8) -> QueuedDraw {
        QueuedDraw {
            instances: 0..1,
            shader: shader_handle(shader_index),
            material: RendererMaterialHandle::new(0, std::num::NonZeroU32::new(1).unwrap()),
            mesh: RendererMeshHandle::new(0, std::num::NonZeroU32::new(1).unwrap()),
            cull_disabled: false,
        }
    }

    /// The handle of the shader in slot `shader_index`.
    fn shader_handle(shader_index: u8) -> RendererShaderHandle {
        RendererShaderHandle::new(
            u32::from(shader_index),
            std::num::NonZeroU32::new(1).unwrap(),
        )
    }

    /// No test registers a shader, so the planner gets an empty column to look
    /// shader keys up in.
    fn no_shaders() -> GpuObjectColumn<RendererShaderHandle> {
        GpuObjectColumn::new()
    }

    /// The runs no pass in the rendering chain claims hold the queue items whose shader
    /// no pass names, so an assigned material is drawn by whichever pass takes
    /// those runs.
    #[test]
    fn unclaimed_ranges_are_the_shaders_no_pass_names() {
        let queue = vec![
            item_of_shader(0),
            item_of_shader(0),
            item_of_shader(1),
            item_of_shader(2),
            item_of_shader(1),
        ];
        let claimed_shaders: std::collections::HashSet<RendererShaderHandle> =
            [shader_handle(0), shader_handle(1)].into_iter().collect();
        assert_eq!(unclaimed_ranges(&queue, &claimed_shaders), vec![3..4]);
        let no_claimed_shaders: std::collections::HashSet<RendererShaderHandle> =
            std::collections::HashSet::new();
        // Adjacent runs of unclaimed shaders join into one range.
        assert_eq!(unclaimed_ranges(&queue, &no_claimed_shaders), vec![0..5]);
        let every_shader_claimed: std::collections::HashSet<RendererShaderHandle> =
            [shader_handle(0), shader_handle(1), shader_handle(2)]
                .into_iter()
                .collect();
        assert_eq!(
            unclaimed_ranges(&queue, &every_shader_claimed),
            Vec::<Range<u32>>::new()
        );
    }

    #[test]
    fn a_shader_draws_each_run_of_its_items_and_nothing_else() {
        // Shader 2's items in two runs, as two draw orders would leave them.
        let queue = [1, 2, 2, 3, 2, 2, 2, 1].map(item_of_shader);

        assert_eq!(shader_ranges(&queue, shader_handle(2)), vec![1..3, 4..7]);
        assert_eq!(shader_ranges(&queue, shader_handle(1)), vec![0..1, 7..8]);
        assert_eq!(
            shader_ranges(&queue, shader_handle(9)),
            Vec::<Range<u32>>::new()
        );
    }

    #[test]
    fn a_pass_that_uses_the_shared_depth_buffer_refuses_a_scaled_target() {
        let scaled_pass_of_kind = |kind| {
            let mut scaled_pass = pass(kind, PassTarget::Offscreen("half".to_owned()));
            scaled_pass.settings.target_scale = 2;
            scaled_pass
        };

        assert!(
            scaled_target_refusal_reason(&scaled_pass_of_kind(PassKind::Geometry)).is_some(),
            "a geometry pass writes the surface-sized depth buffer"
        );
        assert!(
            scaled_target_refusal_reason(&scaled_pass_of_kind(PassKind::Sky)).is_some(),
            "a sky reads the surface-sized depth buffer"
        );
        assert!(
            scaled_target_refusal_reason(&scaled_pass_of_kind(PassKind::Fullscreen)).is_none(),
            "a post-processing pass reads no depth, so a scaled target is its own business"
        );
        assert!(
            scaled_target_refusal_reason(&pass(PassKind::Geometry, PassTarget::Surface)).is_none(),
            "a full-size target matches the depth buffer"
        );
    }

    #[test]
    fn an_empty_queue_draws_no_range() {
        assert!(whole_queue_ranges(&[]).is_empty());
        let ranges = whole_queue_ranges(&[item_of_shader(0)]);
        assert_eq!(ranges.len(), 1);
        assert_eq!(ranges[0], 0..1);
    }

    #[test]
    fn reserved_and_unknown_gbuffer_names_are_refused() {
        let reserved = pass(
            PassKind::Geometry,
            PassTarget::Offscreen("gbuffer.depth".to_owned()),
        );
        assert!(reserved_target_refusal_reason(&reserved).is_some());
        let role = pass(
            PassKind::Geometry,
            PassTarget::Offscreen("role.reflection_colour".to_owned()),
        );
        assert!(reserved_target_refusal_reason(&role).is_some());

        let mut reading = pass(PassKind::Fullscreen, PassTarget::Surface);
        reading
            .inputs
            .insert("depth".to_owned(), "gbuffer.unknown".to_owned());
        assert!(unknown_gbuffer_input_refusal_reason(&reading).is_some());
        reading
            .inputs
            .insert("depth".to_owned(), "gbuffer.normals".to_owned());
        assert!(unknown_gbuffer_input_refusal_reason(&reading).is_none());
    }

    #[test]
    fn a_shaderless_geometry_pass_that_writes_offscreen_is_refused() {
        let offscreen = pass(PassKind::Geometry, PassTarget::Offscreen("hdr".to_owned()));
        let reason = shaderless_target_refusal_reason(&offscreen).expect(
            "a material pipeline is built for the surface, so an offscreen target has none",
        );
        assert!(
            reason.contains("hdr"),
            "the reason names the target that has no pipeline: {reason}"
        );

        let mut pass_with_extra_target = pass(PassKind::Geometry, PassTarget::Surface);
        pass_with_extra_target
            .settings
            .extra_targets
            .push(PassTarget::Offscreen("normals".to_owned()));
        assert!(
            shaderless_target_refusal_reason(&pass_with_extra_target).is_some(),
            "a second target is offscreen even when the first is the surface"
        );
    }

    /// A pass that breaks, is fixed and breaks again has to be named twice. The
    /// dedupe keeps a still-broken pass from being named every frame; it must
    /// not hide a new breakage.
    #[test]
    fn a_pass_that_breaks_again_after_a_rebuild_is_named_again() {
        let mut gpu_rendering_chain = GpuRenderingChain::new();
        gpu_rendering_chain.report_skip("p", "it has no pipeline");
        assert!(gpu_rendering_chain.skipped_pass_names.contains("p"));

        // The rebuild replaces the passes the report described, so the report
        // goes with them.
        gpu_rendering_chain.invalidate_passes();
        assert!(
            gpu_rendering_chain.skipped_pass_names.is_empty(),
            "the report outlived the pass it was about"
        );
        gpu_rendering_chain.report_skip("p", "it has no pipeline");
        assert!(
            gpu_rendering_chain.skipped_pass_names.contains("p"),
            "the second breakage is named"
        );
    }

    #[test]
    fn a_shaderless_geometry_pass_that_writes_only_the_surface_is_allowed() {
        assert!(
            shaderless_target_refusal_reason(&pass(PassKind::Geometry, PassTarget::Surface))
                .is_none(),
            "the material pipelines are built for the surface format"
        );

        let mut shaded = pass(PassKind::Geometry, PassTarget::Offscreen("hdr".to_owned()));
        shaded.shader = Some(AssetKey(0));
        assert!(
            shaderless_target_refusal_reason(&shaded).is_none(),
            "a pass with a shader of its own gets a pipeline for its targets"
        );
    }

    /// A sky pass draws the sky the frame carries. With none it plans no
    /// pass at all and says nothing: the frame keeps the colour it starts
    /// from, and that is a state, not a fault.
    ///
    /// Whether a sky is there is a frame fact, so a rendering chain whose sky pass is
    /// sound and a rendering chain whose sky pass names no shader are both quiet until a
    /// scene declares a sky.
    #[test]
    fn a_sky_pass_draws_the_frame_s_sky_or_plans_nothing_quietly() {
        let mut sky = pass(PassKind::Sky, PassTarget::Offscreen("hdr".to_owned()));
        sky.shader = Some(AssetKey(1));
        let sky_material = RendererMaterialHandle::new(0, std::num::NonZeroU32::new(1).unwrap());

        for slot in [PassSlot::Unshaded, PassSlot::NoSky] {
            let mut gpu_rendering_chain = GpuRenderingChain::new();
            gpu_rendering_chain.passes.push(slot);
            let rendering_chain = [sky.clone()];
            let plan = gpu_rendering_chain.plan(&rendering_chain, &[], &no_shaders(), &[], None);
            assert!(
                matches!(
                    plan.as_slice(),
                    [PassPlan::Geometry {
                        label: "frame.clear",
                        ..
                    }]
                ),
                "no sky leaves the frame's own clear"
            );
            assert!(
                gpu_rendering_chain.skipped_pass_names.is_empty(),
                "a rendering chain with no sky reports nothing"
            );
        }

        // A post-processing pass is unaffected: it carries its own values and
        // never reads the frame's sky.
        let post = pass(PassKind::Fullscreen, PassTarget::Surface);
        let rendering_chain = [post];
        let mut gpu_rendering_chain = GpuRenderingChain::new();
        gpu_rendering_chain.passes.push(PassSlot::Unshaded);
        let plan = gpu_rendering_chain.plan(
            &rendering_chain,
            &[],
            &no_shaders(),
            &[],
            Some(sky_material),
        );
        assert_eq!(plan.len(), 1);
        assert!(
            gpu_rendering_chain.skipped_pass_names.contains("p"),
            "a fullscreen pass with no pipeline is still reported"
        );
    }
}
