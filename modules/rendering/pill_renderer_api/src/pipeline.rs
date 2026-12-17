//! # Responsibilities
//! - Runs a [`Pipeline`]: passes in order, the targets between them, and their World queries.

// Standard library
use std::any::{Any, TypeId};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, PoisonError};

// External crates
use pill_core::telemetry::telemetry_target;
use pill_core::warn;
use pill_engine::{resource, AssetManager, PlayState, Resource, World};

// Current crate
use crate::error::{RendererError, Result};
use crate::gpu::*;
use crate::pass::*;
use crate::{RenderFrame, SurfaceId};

/// Runs a pass's or a query's own code. A panic in it fails that one, and the others go on.
fn contained<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|payload| {
        Err(RendererError::Other {
            detail: pill_core::jobs::panic_text(payload.as_ref()),
        })
    })
}

/// A query of any type, with what it holds on the GPU.
pub(crate) trait ErasedQuery: Send {
    fn query(&self) -> &dyn Any;
    /// An `Option` of the query's own GPU type.
    fn gpu(&self) -> &dyn Any;
    fn sync(&mut self, world: &World, assets: &AssetManager);
    /// Fails also when the `sync` before it did, and warns once per new reason.
    fn upload(&mut self, ctx: &mut UploadContext<'_>, pipeline: &str);
    /// Why the last `upload` failed.
    fn failure(&self) -> Option<&str>;
    fn forget(&mut self) -> Vec<GpuObject>;
    fn drawables(&self) -> usize;
}

struct QuerySlot<Q: WorldQuery> {
    query: Q,
    gpu: Option<Q::Gpu>,
    objects: Vec<GpuObject>,
    synced: Result<()>,
    failure: Option<String>,
}

impl<Q: WorldQuery> ErasedQuery for QuerySlot<Q> {
    fn query(&self) -> &dyn Any {
        &self.query
    }

    fn gpu(&self) -> &dyn Any {
        &self.gpu
    }

    fn sync(&mut self, world: &World, assets: &AssetManager) {
        self.synced = contained(|| {
            self.query.sync(world, assets);
            Ok(())
        });
    }

    fn upload(&mut self, ctx: &mut UploadContext<'_>, pipeline: &str) {
        let uploaded = std::mem::replace(&mut self.synced, Ok(())).and_then(|()| {
            let uploaded = contained(|| self.query.upload(&mut self.gpu, ctx));
            ctx.gpu.take_scope().settle(&mut self.objects);
            uploaded
        });
        let failure = uploaded.err().map(|error| error.to_string());
        let previous = std::mem::replace(&mut self.failure, failure);
        if let Some(reason) = self
            .failure
            .as_ref()
            .filter(|reason| previous.as_ref() != Some(reason))
        {
            warn!(
                target: telemetry_target::RENDERING,
                pipeline,
                "a world query failed: {reason}"
            );
        }
    }

    fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    fn forget(&mut self) -> Vec<GpuObject> {
        self.gpu = None;
        std::mem::take(&mut self.objects)
    }

    fn drawables(&self) -> usize {
        self.query.drawables()
    }
}

impl<Q: WorldQuery> QuerySlot<Q> {
    fn boxed(query: Q) -> Box<dyn ErasedQuery> {
        Box::new(Self {
            query,
            gpu: None,
            objects: Vec::new(),
            synced: Ok(()),
            failure: None,
        })
    }
}

/// A query of the pipeline's own, or one of the frame's [`SharedQueries`].
pub(crate) enum QueryEntry {
    Own(Box<dyn ErasedQuery>),
    Shared(SharedQuery),
}

impl QueryEntry {
    /// `None` for a shared query the frame does not hold.
    pub(crate) fn slot<'a>(&'a self, shared: &'a SharedQueries) -> Option<&'a dyn ErasedQuery> {
        match self {
            Self::Own(slot) => Some(slot.as_ref()),
            Self::Shared(query) => shared.slot(query.type_id),
        }
    }
}

/// A query type that pipelines read together, and how to make it.
#[derive(Clone, Copy)]
pub struct SharedQuery {
    type_id: TypeId,
    make: fn() -> Box<dyn ErasedQuery>,
}

/// The queries a frame's pipelines share, one of each type: synced and uploaded once a frame,
/// however many pipelines read them.
#[derive(Default)]
pub struct SharedQueries {
    slots: Vec<(TypeId, Box<dyn ErasedQuery>)>,
    retired: Vec<GpuObject>,
}

impl SharedQueries {
    /// Makes the queries in `wanted` that are missing. Those no longer wanted are freed on the next
    /// [`Self::upload`].
    pub fn follow(&mut self, wanted: &[SharedQuery]) {
        let is_wanted = |type_id| {
            wanted
                .iter()
                .any(|query: &SharedQuery| query.type_id == type_id)
        };
        let (kept, retired): (Vec<_>, Vec<_>) = std::mem::take(&mut self.slots)
            .into_iter()
            .partition(|(type_id, _)| is_wanted(*type_id));
        self.slots = kept;
        for (_, mut query) in retired {
            self.retired.extend(query.forget());
        }
        for query in wanted {
            if self.slot(query.type_id).is_none() {
                self.slots.push((query.type_id, (query.make)()));
            }
        }
    }

    /// Brings every shared query up to date with the World. Once per frame.
    pub fn sync(&mut self, world: &World, assets: &AssetManager) {
        for (_, query) in &mut self.slots {
            query.sync(world, assets);
        }
    }

    /// Brings their GPU data up to date. Once per frame, after [`Self::sync`].
    pub fn upload(&mut self, gpu: &mut dyn Gpu, data: &RenderFrame, assets: &AssetManager) {
        release_all(gpu, std::mem::take(&mut self.retired));
        for (_, query) in &mut self.slots {
            let mut ctx = UploadContext {
                gpu: &mut *gpu,
                data,
                assets,
            };
            query.upload(&mut ctx, "shared");
        }
    }

    /// The shared query of type `Q`, when this frame's sync and upload of it succeeded.
    pub fn get<Q: WorldQuery>(&self) -> Option<&Q> {
        let query = self.slot(TypeId::of::<Q>())?;
        query
            .failure()
            .is_none()
            .then(|| query.query().downcast_ref())?
    }

    fn slot(&self, type_id: TypeId) -> Option<&dyn ErasedQuery> {
        let (_, query) = self.slots.iter().find(|(held, _)| *held == type_id)?;
        Some(query.as_ref())
    }
}

trait ErasedPass: Send {
    fn pass(&mut self) -> &mut dyn Any;
    fn name(&self) -> &str;
    fn io(&self) -> PassIo;
    /// Builds what is missing or stale.
    fn prepare(&mut self, ctx: &mut InitContext<'_>) -> Prepared;
    fn draw(&mut self, surface: SurfaceId, frame: &mut FrameContext<'_>) -> Result<()>;
    fn note_resize(&mut self, surface: SurfaceId);
    fn rebuild_everywhere(&mut self);
    fn reads(&self, file: &AssetFile) -> bool;
    fn rebuild_readers_of(&mut self, file: &AssetFile);
    fn forget(&mut self, surface: SurfaceId) -> Vec<GpuObject>;
}

/// Whether a pass can draw, and why its last build failed. After a failed edit it draws as before.
struct Prepared {
    can_draw: bool,
    failure: Option<String>,
}

/// What one run of [`Pass::init`] left, and what its draws made since. `drawn_pipelines` are
/// those of the draws, which the pass leaves out of its frames until they are compiled.
struct Built<G> {
    gpu: G,
    objects: Vec<GpuObject>,
    drawn_pipelines: Vec<GpuObject>,
}

/// One pass on one surface. `next` takes over from `current` when its pipelines are compiled.
/// Both are `outgrown` when they hold targets that are gone.
struct PassState<G> {
    current: Option<Built<G>>,
    next: Option<Built<G>>,
    failure: Option<String>,
    files: Vec<AssetFile>,
    follows_size: bool,
    stale: bool,
    outgrown: bool,
}

struct PassSlot<P: Pass> {
    pass: P,
    states: BTreeMap<SurfaceId, PassState<P::Gpu>>,
}

impl<P: Pass> ErasedPass for PassSlot<P> {
    fn pass(&mut self) -> &mut dyn Any {
        &mut self.pass
    }

    fn name(&self) -> &str {
        self.pass.name()
    }

    fn io(&self) -> PassIo {
        let mut io = PassIo::default();
        self.pass.io(&mut io);
        io
    }

    fn prepare(&mut self, ctx: &mut InitContext<'_>) -> Prepared {
        let state = self.states.entry(ctx.surface).or_insert(PassState {
            current: None,
            next: None,
            failure: None,
            files: Vec::new(),
            follows_size: false,
            stale: true,
            outgrown: false,
        });
        // Freed last, so what is built now can share its pipelines.
        let outgrown = if std::mem::take(&mut state.outgrown) {
            [state.current.take(), state.next.take()]
        } else {
            [None, None]
        };
        if std::mem::take(&mut state.stale) {
            let built = contained(|| self.pass.init(ctx));
            let mut scope = ctx.gpu.take_scope();
            let mut objects = Vec::new();
            scope.settle(&mut objects);
            state.files = scope.files;
            state.follows_size = ctx.follows_size.get();
            state.failure = None;
            match built {
                Ok(gpu) => {
                    let next = Built {
                        gpu,
                        objects,
                        drawn_pipelines: Vec::new(),
                    };
                    if let Some(unused) = state.next.replace(next) {
                        release_all(ctx.gpu, unused.objects);
                    }
                }
                Err(error) => {
                    release_all(ctx.gpu, objects);
                    state.failure = Some(error.to_string());
                }
            }
        }
        if let Some(next) = &state.next {
            match compile_status(ctx.gpu, &next.objects) {
                PipelineStatus::Compiling => {}
                PipelineStatus::Ready => {
                    let replaced = std::mem::replace(&mut state.current, state.next.take());
                    release_all(ctx.gpu, replaced.map_or_else(Vec::new, |old| old.objects));
                }
                PipelineStatus::Failed(reason) => {
                    let failed = state.next.take();
                    release_all(ctx.gpu, failed.map_or_else(Vec::new, |next| next.objects));
                    state.failure = Some(reason);
                }
            }
        }
        for built in outgrown.into_iter().flatten() {
            release_all(ctx.gpu, built.objects);
        }
        Prepared {
            can_draw: state.current.is_some(),
            failure: state.failure.clone(),
        }
    }

    fn draw(&mut self, surface: SurfaceId, frame: &mut FrameContext<'_>) -> Result<()> {
        let Some(state) = self.states.get_mut(&surface) else {
            return Ok(());
        };
        let Some(current) = &mut state.current else {
            return Ok(());
        };
        let drawn = contained(|| self.pass.draw(&mut current.gpu, frame));
        let mut scope = frame.gpu.take_scope();
        let pipelines = scope.objects.iter().copied();
        let is_pipeline = |object: &GpuObject| matches!(object, GpuObject::Pipeline(_));
        current
            .drawn_pipelines
            .extend(pipelines.filter(is_pipeline));
        scope.settle(&mut current.objects);
        for file in scope.files {
            if !state.files.contains(&file) {
                state.files.push(file);
            }
        }
        drawn?;
        let mut refused = None;
        current.drawn_pipelines.retain(|pipeline| {
            match compile_status(frame.gpu, std::slice::from_ref(pipeline)) {
                PipelineStatus::Compiling => true,
                PipelineStatus::Ready => false,
                PipelineStatus::Failed(detail) => {
                    refused = Some(RendererError::Other { detail });
                    false
                }
            }
        });
        refused.map_or(Ok(()), Err)
    }

    fn note_resize(&mut self, surface: SurfaceId) {
        if let Some(state) = self.states.get_mut(&surface) {
            state.stale |= state.follows_size;
            state.outgrown |= state.follows_size;
        }
    }

    fn rebuild_everywhere(&mut self) {
        for state in self.states.values_mut() {
            state.stale = true;
        }
    }

    fn reads(&self, file: &AssetFile) -> bool {
        self.states.values().any(|state| state.files.contains(file))
    }

    fn rebuild_readers_of(&mut self, file: &AssetFile) {
        for state in self.states.values_mut() {
            state.stale |= state.files.contains(file);
        }
    }

    fn forget(&mut self, surface: SurfaceId) -> Vec<GpuObject> {
        let Some(state) = self.states.remove(&surface) else {
            return Vec::new();
        };
        [state.current, state.next]
            .into_iter()
            .flatten()
            .flat_map(|built| built.objects)
            .collect()
    }
}

/// Draws a pass that is built. What it reads is cleared first when its writer drew nothing.
fn draw_pass(pass: &mut dyn ErasedPass, frame: &mut FrameContext<'_>) -> Result<()> {
    for resource in &frame.targets.io.reads {
        if let PassResource::Target(target) = resource {
            frame.clear_if_unwritten(*target)?;
        }
    }
    pass.draw(frame.surface.view.surface, frame)
}

/// Compiling while any pipeline still is, and failed as soon as one did.
fn compile_status(gpu: &dyn Gpu, objects: &[GpuObject]) -> PipelineStatus {
    let mut status = PipelineStatus::Ready;
    for object in objects {
        let GpuObject::Pipeline(pipeline) = object else {
            continue;
        };
        match gpu.pipeline_status(*pipeline) {
            PipelineStatus::Ready => {}
            PipelineStatus::Compiling => status = PipelineStatus::Compiling,
            failed => return failed,
        }
    }
    status
}

/// Frees objects no pass or query owns any more, so none of them has to hear of it.
fn release_all(gpu: &mut dyn Gpu, objects: Vec<GpuObject>) {
    for object in objects {
        gpu.release(object);
    }
    gpu.take_scope();
}

/// A target's texture on one surface: the surface's size divided by `divisor`.
#[derive(Clone, Copy)]
struct TargetShape {
    format: TextureFormat,
    divisor: u32,
}

/// A buffer with a value for every pixel of the surface.
#[derive(Clone, Copy)]
struct BufferShape {
    bytes_per_pixel: u64,
    keeps_last: bool,
}

struct PassEntry {
    name: String,
    io: PassIo,
    pass: Box<dyn ErasedPass>,
    reported: Option<String>,
}

/// The targets and buffers of one surface, and what they were made for.
struct SurfaceTargets {
    size: (u32, u32),
    generation: u64,
    formats: (TextureFormat, TextureFormat),
    textures: Vec<TextureId>,
    buffers: Vec<FrameBuffers>,
}

/// One pass, with the names of what it reads and writes.
pub struct PassInfo<'a> {
    pub name: &'a str,
    pub reads: Vec<&'a str>,
    pub writes: Vec<&'a str>,
}

/// A target or pixel buffer, as one surface holds it.
pub struct ResourceInfo<'a> {
    pub name: &'a str,
    pub held: HeldResource,
}

/// `last` differs from `current` in a buffer that keeps its last frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldResource {
    Texture(TextureId),
    Buffer { current: BufferId, last: BufferId },
}

/// Names a pass of one pipeline, and its type.
pub struct PassHandle<P> {
    index: usize,
    pass_type: PhantomData<fn() -> P>,
}

impl<P> Clone for PassHandle<P> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<P> Copy for PassHandle<P> {}

/// Passes, the targets between them and the queries they read. Passes run in the order added.
/// `shapes` holds the targets after the surface and its depth buffer.
pub struct Pipeline {
    name: String,
    names: ResourceNames,
    shapes: Vec<TargetShape>,
    buffer_shapes: Vec<BufferShape>,
    queries: Vec<QueryEntry>,
    passes: Vec<PassEntry>,
    surfaces: BTreeMap<SurfaceId, SurfaceTargets>,
    device: Option<u64>,
}

impl Pipeline {
    /// A pipeline with no passes, which shows the frame's background.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            names: ResourceNames {
                targets: vec!["surface".to_owned(), "depth".to_owned()],
                buffers: Vec::new(),
            },
            shapes: Vec::new(),
            buffer_shapes: Vec::new(),
            queries: Vec::new(),
            passes: Vec::new(),
            surfaces: BTreeMap::new(),
            device: None,
        }
    }

    /// The name given when it was built, for logs and the frame capture.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The passes in the order they run, for tools that show a pipeline.
    pub fn passes(&self) -> Vec<PassInfo<'_>> {
        let passes = self.passes.iter().map(|entry| PassInfo {
            name: &entry.name,
            reads: self.name_all(&entry.io.reads),
            writes: self.name_all(&entry.io.writes),
        });
        passes.collect()
    }

    fn name_all(&self, resources: &[PassResource]) -> Vec<&str> {
        let names = resources.iter().map(|resource| self.names.name(*resource));
        names.map(Option::unwrap_or_default).collect()
    }

    /// What the pipeline holds for a surface it drew, the surface itself and its depth first.
    pub fn resources(&self, surface: SurfaceId) -> Vec<ResourceInfo<'_>> {
        let Some(targets) = self.surfaces.get(&surface) else {
            return Vec::new();
        };
        let textures = self.names.targets.iter().zip(&targets.textures);
        let textures = textures.map(|(name, texture)| ResourceInfo {
            name,
            held: HeldResource::Texture(*texture),
        });
        let buffers = self.names.buffers.iter().zip(&targets.buffers);
        let buffers = buffers.map(|(name, buffers)| ResourceInfo {
            name,
            held: HeldResource::Buffer {
                current: buffers.current,
                last: buffers.last,
            },
        });
        textures.chain(buffers).collect()
    }

    /// The picture the window shows.
    pub fn surface(&self) -> Target {
        Target::SURFACE
    }

    /// The surface's depth buffer. The first pass to use it in a frame clears it.
    pub fn depth(&self) -> Target {
        Target::DEPTH
    }

    /// Adds a colour target of the surface's size.
    pub fn target(&mut self, name: &str, format: TextureFormat) -> Target {
        self.scaled_target(name, format, 1)
    }

    /// Adds a colour target of the surface's size divided by `divisor`.
    pub fn scaled_target(&mut self, name: &str, format: TextureFormat, divisor: u32) -> Target {
        self.names.targets.push(name.to_owned());
        self.shapes.push(TargetShape {
            format,
            divisor: divisor.max(1),
        });
        Target(self.names.targets.len() - 1)
    }

    /// Adds a storage buffer with this many bytes for every pixel of the surface.
    pub fn pixel_buffer(&mut self, name: &str, bytes_per_pixel: u64) -> PixelBuffer {
        self.add_buffer(name, bytes_per_pixel, false)
    }

    /// Adds a pixel buffer whose last frame can still be read while this one is written.
    pub fn history_buffer(&mut self, name: &str, bytes_per_pixel: u64) -> PixelBuffer {
        self.add_buffer(name, bytes_per_pixel, true)
    }

    fn add_buffer(&mut self, name: &str, bytes_per_pixel: u64, keeps_last: bool) -> PixelBuffer {
        self.names.buffers.push(name.to_owned());
        self.buffer_shapes.push(BufferShape {
            bytes_per_pixel,
            keeps_last,
        });
        PixelBuffer(self.buffer_shapes.len() - 1)
    }

    /// A target added under this name.
    pub fn find_target(&self, name: &str) -> Option<Target> {
        let place = self.names.targets[2..]
            .iter()
            .position(|held| held == name)?;
        Some(Target(place + 2))
    }

    /// Adds a way of reading the World. Passes that hold the same handle share its work.
    pub fn query<Q: WorldQuery>(&mut self, query: Q) -> QueryHandle<Q> {
        self.add_query(QueryEntry::Own(QuerySlot::boxed(query)))
    }

    /// The `Q` that every pipeline of the frame reads, which the renderer syncs and uploads once.
    pub fn shared_query<Q: WorldQuery + Default>(&mut self) -> QueryHandle<Q> {
        let type_id = TypeId::of::<Q>();
        let held = self.queries.iter().position(
            |entry| matches!(entry, QueryEntry::Shared(query) if query.type_id == type_id),
        );
        if let Some(index) = held {
            return QueryHandle::new(index);
        }
        self.add_query(QueryEntry::Shared(SharedQuery {
            type_id,
            make: || QuerySlot::boxed(Q::default()),
        }))
    }

    /// The shared queries its passes read, for [`SharedQueries::follow`].
    pub fn shared_queries(&self) -> Vec<SharedQuery> {
        let used = self.used_queries().into_iter();
        let shared = used.filter_map(|index| match &self.queries[index] {
            QueryEntry::Shared(query) => Some(*query),
            QueryEntry::Own(_) => None,
        });
        shared.collect()
    }

    fn add_query<Q>(&mut self, entry: QueryEntry) -> QueryHandle<Q> {
        self.queries.push(entry);
        QueryHandle::new(self.queries.len() - 1)
    }

    /// Adds a pass after the ones already there.
    pub fn pass<P: Pass>(&mut self, pass: P) -> PassHandle<P> {
        let slot = PassSlot {
            pass,
            states: BTreeMap::new(),
        };
        self.passes.push(PassEntry {
            name: slot.name().to_owned(),
            io: slot.io(),
            pass: Box::new(slot),
            reported: None,
        });
        PassHandle {
            index: self.passes.len() - 1,
            pass_type: PhantomData,
        }
    }

    /// Changes a pass, such as its settings. It is built again, and draws as before until then.
    pub fn edit<P: Pass>(&mut self, pass: PassHandle<P>, change: impl FnOnce(&mut P)) {
        let Some(entry) = self.passes.get_mut(pass.index) else {
            return;
        };
        let Some(edited) = entry.pass.pass().downcast_mut::<P>() else {
            return;
        };
        change(edited);
        entry.io = entry.pass.io();
        entry.pass.rebuild_everywhere();
        entry.reported = None;
    }

    /// Refuses a pass that reads what no earlier pass wrote, or uses another pipeline's target.
    pub fn check(&self) -> Result<()> {
        // The depth buffer is cleared when nothing wrote it, so it can always be read.
        let mut written = vec![PassResource::Target(Target::DEPTH)];
        for entry in &self.passes {
            let refuse = |what: String| RendererError::Other {
                detail: format!("pipeline `{}`: pass `{}` {what}", self.name, entry.name),
            };
            for resource in entry.io.reads.iter().chain(&entry.io.writes) {
                if self.names.describe(*resource).is_none() {
                    let kind = match resource {
                        PassResource::Target(_) => "target",
                        PassResource::Buffer(_) => "buffer",
                    };
                    return Err(refuse(format!("uses a {kind} of another pipeline")));
                }
            }
            if entry
                .io
                .queries
                .iter()
                .any(|index| *index >= self.queries.len())
            {
                return Err(refuse("uses a query of another pipeline".to_owned()));
            }
            for resource in &entry.io.reads {
                if !written.contains(resource) {
                    return Err(refuse(format!(
                        "reads {}, which no earlier pass writes",
                        self.names.describe(*resource).unwrap_or_default()
                    )));
                }
                if *resource == PassResource::Target(Target::SURFACE) {
                    return Err(refuse(
                        "reads the surface, which can only be written".to_owned(),
                    ));
                }
            }
            written.extend(&entry.io.writes);
        }
        Ok(())
    }

    /// Brings every query a pass uses up to date with the World. Once per frame.
    pub fn sync(&mut self, world: &World, assets: &AssetManager) {
        for index in self.used_queries() {
            if let QueryEntry::Own(query) = &mut self.queries[index] {
                query.sync(world, assets);
            }
        }
    }

    /// Brings the queries' GPU data up to date. Once per frame, after [`Self::sync`].
    pub fn upload(&mut self, gpu: &mut dyn Gpu, data: &RenderFrame, assets: &AssetManager) {
        self.follow_device(gpu);
        for index in self.used_queries() {
            let QueryEntry::Own(query) = &mut self.queries[index] else {
                continue;
            };
            let mut ctx = UploadContext {
                gpu: &mut *gpu,
                data,
                assets,
            };
            query.upload(&mut ctx, &self.name);
        }
    }

    /// Draws its part of one surface's frame, which [`SurfaceFrame::finish`] ends. A pass that
    /// fails is named in the log and left out; only targets that cannot be created fail the call.
    pub fn draw(
        &mut self,
        gpu: &mut dyn Gpu,
        data: &RenderFrame,
        shared: &SharedQueries,
        surface: &mut SurfaceFrame,
    ) -> Result<()> {
        self.follow_device(gpu);
        self.prepare_targets(gpu, surface)?;
        let surface_id = surface.view.surface;
        let Some(targets) = self.surfaces.get_mut(&surface_id) else {
            return Ok(());
        };
        for entry in &mut self.passes {
            let _pass_scope = pill_core::profile_scope!("renderer pass: {}", entry.name);
            gpu.pass_started(&entry.name);
            let targets = PassTargets {
                pass: &entry.name,
                io: &entry.io,
                names: &self.names,
                textures: &targets.textures,
                buffers: &targets.buffers,
            };
            let mut ctx = InitContext {
                gpu: &mut *gpu,
                surface: surface_id,
                targets,
                follows_size: Cell::new(false),
            };
            let Prepared { can_draw, failure } = entry.pass.prepare(&mut ctx);
            let drawn = if can_draw {
                let mut frame = FrameContext {
                    gpu: &mut *gpu,
                    data,
                    surface: &mut *surface,
                    targets,
                    queries: &self.queries,
                    shared,
                };
                draw_pass(entry.pass.as_mut(), &mut frame)
            } else {
                let compiling = "its pipelines are still compiling";
                gpu.pass_skipped(failure.as_deref().unwrap_or(compiling));
                Ok(())
            };
            let drawn = drawn.map_err(|error| error.to_string());
            if let Err(reason) = &drawn {
                gpu.pass_skipped(reason);
            }
            let is_drawn = can_draw && drawn.is_ok();
            let Some(reason) = failure.or(drawn.err()) else {
                continue;
            };
            let outcome = if is_drawn {
                "pass is drawn as before"
            } else {
                "pass is not drawn"
            };
            let report = format!("{outcome}: {reason}");
            if entry.reported.as_ref() != Some(&report) {
                warn!(
                    target: telemetry_target::RENDERING,
                    pipeline = self.name.as_str(),
                    pass = entry.name.as_str(),
                    "{outcome}: {reason}"
                );
                entry.reported = Some(report);
            }
        }
        for buffers in &mut targets.buffers {
            std::mem::swap(&mut buffers.current, &mut buffers.last);
        }
        Ok(())
    }

    /// Rebuilds the passes that read this file, on every surface.
    pub fn file_changed(&mut self, file: &AssetFile) {
        for entry in &mut self.passes {
            entry.pass.rebuild_readers_of(file);
            entry.reported = None;
        }
    }

    /// Frees what was built for a surface that is gone.
    pub fn forget_surface(&mut self, gpu: &mut dyn Gpu, surface: SurfaceId) {
        for entry in &mut self.passes {
            release_all(gpu, entry.pass.forget(surface));
        }
        if let Some(targets) = self.surfaces.remove(&surface) {
            release_targets(gpu, &targets);
        }
    }

    /// Frees everything, for a renderer that is done with this pipeline.
    pub fn release(&mut self, gpu: &mut dyn Gpu) {
        self.follow_device(gpu);
        for surface in self.surfaces.keys().copied().collect::<Vec<_>>() {
            self.forget_surface(gpu, surface);
        }
        for entry in &mut self.queries {
            if let QueryEntry::Own(query) = entry {
                release_all(gpu, query.forget());
            }
        }
    }

    /// How many drawables the queries in use hold, the shared ones included.
    pub fn drawables(&self, shared: &SharedQueries) -> usize {
        let used = self.used_queries().into_iter();
        let slots = used.filter_map(|index| self.queries[index].slot(shared));
        slots.map(|query| query.drawables()).sum()
    }

    fn used_queries(&self) -> Vec<usize> {
        (0..self.queries.len())
            .filter(|index| {
                self.passes
                    .iter()
                    .any(|entry| entry.io.queries.contains(index))
            })
            .collect()
    }

    /// Ids of another device are worthless, so on a new one everything is built again.
    fn follow_device(&mut self, gpu: &dyn Gpu) {
        let device = Some(gpu.device_id());
        if self.device == device {
            return;
        }
        self.device = device;
        for surface in std::mem::take(&mut self.surfaces).keys() {
            for entry in &mut self.passes {
                entry.pass.forget(*surface);
            }
        }
        for entry in &mut self.queries {
            if let QueryEntry::Own(query) = entry {
                query.forget();
            }
        }
    }

    /// Makes the surface's targets, again when its size, formats or own textures changed.
    fn prepare_targets(&mut self, gpu: &mut dyn Gpu, surface: &SurfaceFrame) -> Result<()> {
        let surface_id = surface.view.surface;
        let size = surface.view.size;
        let formats = (
            gpu.texture_format(surface.color),
            gpu.texture_format(surface.depth),
        );
        let generation = surface.generation;
        let previous = self.surfaces.get(&surface_id);
        if previous.is_some_and(|targets| {
            (targets.size, targets.generation, targets.formats) == (size, generation, formats)
        }) {
            return Ok(());
        }
        // A pipeline built for another format cannot draw; one built for another size can.
        if previous.is_some_and(|targets| targets.formats != formats) {
            self.forget_surface(gpu, surface_id);
        }
        let created = self.create_targets(gpu, surface);
        // The pipeline frees its targets itself.
        let made = gpu.take_scope().objects;
        let (textures, buffers) = match created {
            Ok(created) => created,
            Err(error) => {
                release_all(gpu, made);
                return Err(error);
            }
        };
        let targets = SurfaceTargets {
            size,
            generation,
            formats,
            textures,
            buffers,
        };
        if let Some(replaced) = self.surfaces.insert(surface_id, targets) {
            release_targets(gpu, &replaced);
        }
        for entry in &mut self.passes {
            entry.pass.note_resize(surface_id);
        }
        Ok(())
    }

    fn create_targets(
        &self,
        gpu: &mut dyn Gpu,
        surface: &SurfaceFrame,
    ) -> Result<(Vec<TextureId>, Vec<FrameBuffers>)> {
        let size = surface.view.size;
        let mut textures = vec![surface.color, surface.depth];
        for (shape, name) in self.shapes.iter().zip(&self.names.targets[2..]) {
            textures.push(gpu.create_texture(&TextureDescriptor {
                label: name,
                size: (
                    (size.0 / shape.divisor).max(1),
                    (size.1 / shape.divisor).max(1),
                ),
                format: shape.format,
                usage: TextureUsage::RenderTarget,
            })?);
        }
        let mut buffers = Vec::with_capacity(self.buffer_shapes.len());
        for (shape, name) in self.buffer_shapes.iter().zip(&self.names.buffers) {
            let pixels = u64::from(size.0.max(1)) * u64::from(size.1.max(1));
            let byte_count = pixels * shape.bytes_per_pixel;
            let mut create = || gpu.create_buffer(name, byte_count, BufferUsage::Storage);
            let current = create()?;
            buffers.push(FrameBuffers {
                current,
                last: if shape.keeps_last { create()? } else { current },
            });
        }
        Ok((textures, buffers))
    }
}

/// The surface and its depth buffer are the renderer's, the rest the pipeline's.
fn release_targets(gpu: &mut dyn Gpu, targets: &SurfaceTargets) {
    let textures = targets.textures[2..].iter().copied();
    let mut objects: Vec<GpuObject> = textures.map(GpuObject::Texture).collect();
    for buffers in &targets.buffers {
        objects.push(GpuObject::Buffer(buffers.current));
        if buffers.last != buffers.current {
            objects.push(GpuObject::Buffer(buffers.last));
        }
    }
    release_all(gpu, objects);
}

/// Clears a texture whose writer drew nothing this frame, so nobody sees the last frame's.
pub(crate) fn clear_if_unwritten(
    gpu: &mut dyn Gpu,
    data: &RenderFrame,
    surface: &mut SurfaceFrame,
    texture: TextureId,
) -> Result<()> {
    if !surface.begins(texture) {
        return Ok(());
    }
    let is_depth = gpu.texture_format(texture) == TextureFormat::Depth32Float;
    let color = ColorAttachment {
        texture,
        clear: Some(if texture == surface.color {
            surface.clear_color
        } else {
            data.background
        }),
    };
    gpu.begin_render_pass(&RenderPassDescriptor {
        label: "clear",
        color: if is_depth {
            &[]
        } else {
            std::slice::from_ref(&color)
        },
        depth: is_depth.then_some(DepthAttachment {
            texture,
            clear: true,
        }),
        viewport: None,
        scissor: None,
    })
    .map(drop)
}

/// A pipeline the World and the renderer both hold. The renderer locks it while it draws.
pub type SharedPipeline = Arc<Mutex<Pipeline>>;

/// The World's choice of pipeline: the builder's key and what it built. Without one the renderer
/// draws its own default.
#[resource(shared = "pill_renderer_api::ActivePipeline", play_state = "keep")]
#[derive(Default)]
pub struct ActivePipeline(Option<ChosenPipeline>);

struct ChosenPipeline {
    key: &'static str,
    pipeline: SharedPipeline,
}

impl ActivePipeline {
    /// Whether a pipeline is chosen, which then wins over the pipeline files a project selected.
    pub fn is_set(&self) -> bool {
        self.0.is_some()
    }
}

/// Draws with what `build` returns until the game sets another; `Err` if [`Pipeline::check`]
/// refuses it. A `#[pipeline]` fn passed itself, not wrapped in a closure, is rebuilt on reload.
pub fn set_pipeline<F>(world: &mut World, build: F) -> Result<()>
where
    F: Fn(&AssetManager) -> Pipeline,
{
    let pipeline = build_checked(world, build)?;
    let chosen = ChosenPipeline {
        key: std::any::type_name::<F>(),
        pipeline: Arc::new(Mutex::new(pipeline)),
    };
    // Inserted only when missing, so the caller's generation never registers it and its reload
    // never drops it.
    if !world.has_resource::<ActivePipeline>() {
        world.insert_resource(ActivePipeline::default());
    }
    world
        .get_resource_mut::<ActivePipeline>()
        .expect("inserted above")
        .0 = Some(chosen);
    Ok(())
}

/// Called by `#[pipeline]` on every reload: rebuilds the chosen pipeline if `build` is its builder.
/// A rebuild that [`Pipeline::check`] refuses is logged, and the pipeline in use stays.
#[doc(hidden)]
pub fn publish_pipeline<F>(world: &mut World, build: F)
where
    F: Fn(&AssetManager) -> Pipeline,
{
    let key = std::any::type_name::<F>();
    let chosen = world
        .get_resource::<ActivePipeline>()
        .and_then(|active| active.0.as_ref());
    if chosen.is_none_or(|chosen| chosen.key != key) {
        return;
    }
    match build_checked(world, build) {
        Ok(pipeline) => {
            pill_core::info!(
                target: telemetry_target::RENDERING,
                pipeline = pipeline.name(),
                "the chosen pipeline is built again with the reloaded code"
            );
            let active = world
                .get_resource_mut::<ActivePipeline>()
                .expect("chosen above");
            if let Some(chosen) = &mut active.0 {
                chosen.pipeline = Arc::new(Mutex::new(pipeline));
            }
        }
        Err(error) => pill_core::error!(
            target: telemetry_target::RENDERING,
            pipeline = key,
            "the rebuilt pipeline is refused and the one in use stays: {error}"
        ),
    }
}

fn build_checked(world: &World, build: impl Fn(&AssetManager) -> Pipeline) -> Result<Pipeline> {
    let assets = world.get_resource::<AssetManager>();
    let assets = assets.ok_or_else(|| RendererError::Other {
        detail: "a pipeline is built from the World's assets, and it has none".to_owned(),
    })?;
    let pipeline = build(assets);
    pipeline.check()?;
    Ok(pipeline)
}

/// Hands the choice back to the renderer.
pub fn clear_pipeline(world: &mut World) {
    if let Some(active) = world.get_resource_mut::<ActivePipeline>() {
        active.0 = None;
    }
}

/// The pipeline the World chose.
pub fn active_pipeline(world: &World) -> Option<SharedPipeline> {
    let chosen = world.get_resource::<ActivePipeline>()?.0.as_ref()?;
    Some(chosen.pipeline.clone())
}

/// The asset files edited since the engine started, oldest first.
#[derive(Default)]
pub struct EditedFiles(Vec<AssetFile>);

impl Resource for EditedFiles {
    /// About files on disk, not game state: Play and Stop leave it alone.
    fn play_state() -> PlayState {
        PlayState::Keep
    }

    fn shared_name() -> Option<&'static str> {
        Some("pill_renderer_api::EditedFiles")
    }
}

/// Tells the renderer that a file changed, so it builds the passes that read it again. Returns
/// whether the pipeline in use has one.
pub fn file_edited(world: &mut World, file: AssetFile) -> bool {
    let is_read = active_pipeline(world).is_some_and(|pipeline| {
        let pipeline = lock_pipeline(&pipeline);
        pipeline.passes.iter().any(|entry| entry.pass.reads(&file))
    });
    match world.get_resource_mut::<EditedFiles>() {
        Some(edited) => edited.0.push(file),
        None => {
            world.insert_resource(EditedFiles(vec![file]));
        }
    }
    is_read
}

/// The files [`file_edited`] named so far.
pub fn edited_files(world: &World) -> &[AssetFile] {
    let edited = world.get_resource::<EditedFiles>();
    edited.map_or(&[], |edited| &edited.0)
}

/// Locks a pipeline, also after a pass panicked while it was locked.
pub fn lock_pipeline(pipeline: &SharedPipeline) -> std::sync::MutexGuard<'_, Pipeline> {
    pipeline.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod pipeline_tests;
