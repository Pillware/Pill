//! # Responsibilities
//! - Runs a [`Pipeline`]: passes in order, the targets between them, and their World queries.

// Standard library
use std::any::Any;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, PoisonError};

// External crates
use pill_core::telemetry::telemetry_target;
use pill_core::warn;
use pill_engine::{AssetManager, PlayState, Resource, World};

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
    /// Fails also when the `sync` before it did.
    fn upload(&mut self, ctx: &mut UploadContext<'_>) -> Result<()>;
    fn forget(&mut self) -> Vec<GpuObject>;
    fn drawables(&self) -> usize;
}

struct QuerySlot<Q: WorldQuery> {
    query: Q,
    gpu: Option<Q::Gpu>,
    objects: Vec<GpuObject>,
    synced: Result<()>,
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

    fn upload(&mut self, ctx: &mut UploadContext<'_>) -> Result<()> {
        std::mem::replace(&mut self.synced, Ok(()))?;
        let uploaded = contained(|| self.query.upload(&mut self.gpu, ctx));
        ctx.gpu.take_scope().settle(&mut self.objects);
        uploaded
    }

    fn forget(&mut self) -> Vec<GpuObject> {
        self.gpu = None;
        std::mem::take(&mut self.objects)
    }

    fn drawables(&self) -> usize {
        self.query.drawables()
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

/// How large a target's texture is on one surface.
#[derive(Clone, Copy)]
enum TargetSize {
    /// The surface's size divided by this.
    Divided(u32),
    Fixed(u32, u32),
}

#[derive(Clone, Copy)]
struct TargetShape {
    format: TextureFormat,
    size: TargetSize,
}

/// How large a buffer is on one surface.
#[derive(Clone, Copy)]
enum BufferSize {
    PerPixel(u64),
    Fixed(u64),
}

#[derive(Clone, Copy)]
struct BufferShape {
    size: BufferSize,
    usage: BufferUsage,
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

impl SurfaceTargets {
    /// What the pipeline made of them: the surface and its depth buffer are the renderer's.
    fn objects(&self) -> Vec<GpuObject> {
        let textures = self.textures[2..].iter().copied();
        let mut objects: Vec<GpuObject> = textures.map(GpuObject::Texture).collect();
        for buffers in &self.buffers {
            objects.push(GpuObject::Buffer(buffers.current));
            if buffers.last != buffers.current {
                objects.push(GpuObject::Buffer(buffers.last));
            }
        }
        objects
    }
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
    queries: Vec<Box<dyn ErasedQuery>>,
    query_failures: Vec<Option<String>>,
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
            query_failures: Vec::new(),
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

    /// Adds a target of the surface's size.
    pub fn target(&mut self, name: &str, format: TextureFormat) -> Target {
        self.scaled_target(name, format, 1)
    }

    /// Adds a target of the surface's size divided by `divisor`.
    pub fn scaled_target(&mut self, name: &str, format: TextureFormat, divisor: u32) -> Target {
        self.add_target(name, format, TargetSize::Divided(divisor.max(1)))
    }

    /// Adds a target that has this size on every surface, such as a shadow map.
    pub fn fixed_target(&mut self, name: &str, format: TextureFormat, size: (u32, u32)) -> Target {
        self.add_target(
            name,
            format,
            TargetSize::Fixed(size.0.max(1), size.1.max(1)),
        )
    }

    fn add_target(&mut self, name: &str, format: TextureFormat, size: TargetSize) -> Target {
        self.names.targets.push(name.to_owned());
        self.shapes.push(TargetShape { format, size });
        Target(self.names.targets.len() - 1)
    }

    /// Adds a storage buffer with this many bytes for every pixel of the surface.
    pub fn pixel_buffer(&mut self, name: &str, bytes_per_pixel: u64) -> PixelBuffer {
        self.add_buffer(
            name,
            BufferSize::PerPixel(bytes_per_pixel),
            BufferUsage::Storage,
            false,
        )
    }

    /// Adds a pixel buffer whose last frame can still be read while this one is written.
    pub fn history_buffer(&mut self, name: &str, bytes_per_pixel: u64) -> PixelBuffer {
        self.add_buffer(
            name,
            BufferSize::PerPixel(bytes_per_pixel),
            BufferUsage::Storage,
            true,
        )
    }

    /// Adds a buffer of this many bytes, whatever size the surface has.
    pub fn fixed_buffer(&mut self, name: &str, bytes: u64, usage: BufferUsage) -> PixelBuffer {
        self.add_buffer(name, BufferSize::Fixed(bytes), usage, false)
    }

    fn add_buffer(
        &mut self,
        name: &str,
        size: BufferSize,
        usage: BufferUsage,
        keeps_last: bool,
    ) -> PixelBuffer {
        self.names.buffers.push(name.to_owned());
        self.buffer_shapes.push(BufferShape {
            size,
            usage,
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
        self.queries.push(Box::new(QuerySlot {
            query,
            gpu: None,
            objects: Vec::new(),
            synced: Ok(()),
        }));
        self.query_failures.push(None);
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
            self.queries[index].sync(world, assets);
        }
    }

    /// Brings the queries' GPU data up to date. Once per frame, after [`Self::sync`].
    pub fn upload(&mut self, gpu: &mut dyn Gpu, data: &RenderFrame, assets: &AssetManager) {
        self.follow_device(gpu);
        for index in self.used_queries() {
            let mut ctx = UploadContext {
                gpu: &mut *gpu,
                data,
                assets,
            };
            let failure = self.queries[index].upload(&mut ctx).err();
            let failure = failure.map(|error| error.to_string());
            let reported = std::mem::replace(&mut self.query_failures[index], failure.clone());
            if let Some(reason) = failure.filter(|reason| reported.as_ref() != Some(reason)) {
                warn!(
                    target: telemetry_target::RENDERING,
                    pipeline = self.name.as_str(),
                    "a world query failed: {reason}"
                );
            }
        }
    }

    /// Draws its part of one surface's frame, which [`SurfaceFrame::finish`] ends. A pass that
    /// fails is named in the log and left out; only targets that cannot be created fail the call.
    pub fn draw(
        &mut self,
        gpu: &mut dyn Gpu,
        data: &RenderFrame,
        surface: &mut SurfaceFrame,
    ) -> Result<()> {
        self.follow_device(gpu);
        self.prepare_targets(gpu, surface)?;
        let surface_id = surface.view.surface;
        let Some(targets) = self.surfaces.get_mut(&surface_id) else {
            return Ok(());
        };
        let mut is_incomplete = false;
        for entry in &mut self.passes {
            let _pass_zone = pill_core::profile_scope!("renderer pass: {}", entry.name);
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
                    is_incomplete,
                    surface: &mut *surface,
                    targets,
                    queries: &self.queries,
                };
                draw_pass(entry.pass.as_mut(), &mut frame)
            } else {
                is_incomplete |= failure.is_none();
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
            release_all(gpu, targets.objects());
        }
    }

    /// Frees everything, for a renderer that is done with this pipeline.
    pub fn release(&mut self, gpu: &mut dyn Gpu) {
        self.follow_device(gpu);
        for surface in self.surfaces.keys().copied().collect::<Vec<_>>() {
            self.forget_surface(gpu, surface);
        }
        for query in &mut self.queries {
            release_all(gpu, query.forget());
        }
    }

    /// How many drawables the queries in use hold.
    pub fn drawables(&self) -> usize {
        let used = self.used_queries().into_iter();
        used.map(|index| self.queries[index].drawables()).sum()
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
        for query in &mut self.queries {
            query.forget();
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
        let kept = targets.objects();
        if let Some(replaced) = self.surfaces.insert(surface_id, targets) {
            let mut objects = replaced.objects();
            objects.retain(|object| !kept.contains(object));
            release_all(gpu, objects);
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
        // What has a size of its own stays, and what passes keep in it with it.
        let previous = self.surfaces.get(&surface.view.surface);
        let mut textures = vec![surface.color, surface.depth];
        for (shape, name) in self.shapes.iter().zip(&self.names.targets[2..]) {
            let held = previous.and_then(|held| held.textures.get(textures.len()));
            let size = match (shape.size, held) {
                (TargetSize::Divided(divisor), _) => {
                    ((size.0 / divisor).max(1), (size.1 / divisor).max(1))
                }
                (TargetSize::Fixed(..), Some(held)) => {
                    textures.push(*held);
                    continue;
                }
                (TargetSize::Fixed(width, height), None) => (width, height),
            };
            textures.push(gpu.create_texture(&TextureDescriptor {
                label: name,
                size,
                format: shape.format,
                usage: TextureUsage::RenderTarget,
            })?);
        }
        let mut buffers = Vec::with_capacity(self.buffer_shapes.len());
        for (shape, name) in self.buffer_shapes.iter().zip(&self.names.buffers) {
            let pixels = u64::from(size.0.max(1)) * u64::from(size.1.max(1));
            let held = previous.and_then(|held| held.buffers.get(buffers.len()));
            let byte_count = match (shape.size, held) {
                (BufferSize::PerPixel(bytes), _) => pixels * bytes,
                (BufferSize::Fixed(_), Some(held)) => {
                    buffers.push(*held);
                    continue;
                }
                (BufferSize::Fixed(bytes), None) => bytes,
            };
            let mut create = || gpu.create_buffer(name, byte_count, shape.usage);
            let current = create()?;
            buffers.push(FrameBuffers {
                current,
                last: if shape.keeps_last { create()? } else { current },
            });
        }
        Ok((textures, buffers))
    }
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
    let is_depth = gpu.texture_format(texture).is_depth();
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

/// The World's choice of pipeline. Without one the renderer draws its own default.
#[derive(Default)]
pub struct ActivePipeline(Option<SharedPipeline>);

impl Resource for ActivePipeline {
    /// The renderer's set-up, not game state: Play and Stop leave it alone.
    fn play_state() -> PlayState {
        PlayState::Keep
    }

    /// One identity in the host, the renderer and the game.
    fn shared_name() -> Option<&'static str> {
        Some("pill_renderer_api::ActivePipeline")
    }
}

impl ActivePipeline {
    /// Whether a pipeline is chosen, which then wins over the pipeline files a project selected.
    pub fn is_set(&self) -> bool {
        self.0.is_some()
    }

    /// [`set_pipeline`] for a system, which holds this resource and not the World.
    pub fn set(&mut self, pipeline: Pipeline) -> Result<()> {
        pipeline.check()?;
        self.0 = Some(Arc::new(Mutex::new(pipeline)));
        Ok(())
    }
}

/// Makes the renderer draw with this pipeline from the next frame on. One that
/// [`Pipeline::check`] refuses is not set, and the pipeline in use stays.
pub fn set_pipeline(world: &mut World, pipeline: Pipeline) -> Result<()> {
    let mut active = ActivePipeline::default();
    active.set(pipeline)?;
    // Inserted anew each time: a reload drops the resources a game did not insert again.
    world.insert_resource(active);
    Ok(())
}

/// Hands the choice back to the renderer.
pub fn clear_pipeline(world: &mut World) {
    if let Some(active) = world.get_resource_mut::<ActivePipeline>() {
        active.0 = None;
    }
}

/// The pipeline the World chose.
pub fn active_pipeline(world: &World) -> Option<SharedPipeline> {
    world.get_resource::<ActivePipeline>()?.0.clone()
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
