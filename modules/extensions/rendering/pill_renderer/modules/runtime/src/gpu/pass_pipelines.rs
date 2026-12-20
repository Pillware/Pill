//! # Responsibilities
//! - Compiles the pipelines of passes as jobs, and shares them between equal descriptors.

// Standard library
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;

// External crates
use indexmap::{IndexMap, IndexSet};
use pill_core::jobs::JobSet;
use pill_core::slot_map::SlotMap;
use pill_core::telemetry::telemetry_target;
use pill_core::warn;
use pill_renderer_api::gpu::{
    AssetFile, Bindings, Blend, ComputeFile, DepthBias, DepthUse, PipelineStatus,
    RenderPipelineDescriptor, ShaderFile, ShaderSource, VertexInput, FRAGMENT_ENTRY,
};

// Current crate
use crate::assets::{ShaderParameterSlot, ShaderTextureSlot};
use crate::error::{try_run_gpu_work_capturing_errors, ErrorContext, RendererError, Result};
use crate::frame::CullMode;
use crate::gpu::formats::to_wgpu_format;
use crate::gpu::layout_entries::{
    sampler_entry_of_type, storage_buffer_entry, texture_entry, uniform_buffer_entry,
};
use crate::resources::{
    RendererMesh, RendererResourceStorage, RendererShader, RendererShaderHandle, Vertex,
};
use crate::Instance;

/// The rows of an instance's matrix of the frame before, at the locations after its own.
const LAST_MATRIX_ATTRIBUTES: [wgpu::VertexAttribute; 3] =
    wgpu::vertex_attr_array![8 => Float32x4, 9 => Float32x4, 10 => Float32x4];

/// Everything one compile needs, so it can run on another thread.
pub(crate) struct RenderPipelineSource {
    pub(crate) name: String,
    pub(crate) vertex_wgsl: String,
    pub(crate) fragment_wgsl: String,
    pub(crate) fragment_entry: &'static str,
    /// Groups 0 to 3; a group the shader does not use gets an empty layout.
    pub(crate) layouts: [Option<wgpu::BindGroupLayout>; 4],
    pub(crate) vertex_input: VertexInput,
    pub(crate) cull: CullMode,
    pub(crate) depth: DepthUse,
    pub(crate) blend: Blend,
    pub(crate) target_formats: Vec<wgpu::TextureFormat>,
    pub(crate) depth_format: wgpu::TextureFormat,
    pub(crate) depth_bias: DepthBias,
    pub(crate) clamp_depth: bool,
}

impl RenderPipelineSource {
    /// Builds the pipeline. It takes long enough to be run on a thread of its own.
    pub(crate) fn compile(&self, device: &wgpu::Device) -> Result<wgpu::RenderPipeline> {
        let vertex_module = shader_module(device, "pass_vertex_shader", &self.vertex_wgsl);
        let fragment_module = shader_module(device, "pass_fragment_shader", &self.fragment_wgsl);
        let pipeline_layout = pipeline_layout(device, &self.name, &self.layouts);
        let vertex_layouts: &[Option<wgpu::VertexBufferLayout>] = match self.vertex_input {
            VertexInput::Fullscreen => &[],
            VertexInput::Meshes => &[
                Some(RendererMesh::vertex_buffer_layout()),
                Some(Instance::vertex_buffer_layout()),
            ],
            VertexInput::MovedMeshes => &[
                Some(RendererMesh::vertex_buffer_layout()),
                Some(Instance::vertex_buffer_layout()),
                Some(wgpu::VertexBufferLayout {
                    attributes: &LAST_MATRIX_ATTRIBUTES,
                    ..Instance::vertex_buffer_layout()
                }),
            ],
        };
        let blend = match self.blend {
            Blend::Off => wgpu::BlendState::REPLACE,
            Blend::Alpha => wgpu::BlendState::ALPHA_BLENDING,
            Blend::Premultiplied => wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        };
        let color_targets: Vec<Option<wgpu::ColorTargetState>> = self
            .target_formats
            .iter()
            .map(|format| {
                Some(wgpu::ColorTargetState {
                    format: *format,
                    blend: Some(blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })
            })
            .collect();
        // Less or equal: a sky at the far plane fills what no mesh covered, and a mesh a depth
        // prepass already drew passes at its own depth.
        let tested = match self.depth {
            DepthUse::Ignore => None,
            DepthUse::Test => Some((false, wgpu::CompareFunction::LessEqual)),
            DepthUse::TestAndWrite => Some((true, wgpu::CompareFunction::LessEqual)),
            DepthUse::Overwrite => Some((true, wgpu::CompareFunction::Always)),
        };
        let depth_stencil = tested.map(|(writes, compare)| wgpu::DepthStencilState {
            format: self.depth_format,
            depth_write_enabled: Some(writes),
            depth_compare: Some(compare),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState {
                constant: self.depth_bias.constant,
                slope_scale: self.depth_bias.slope,
                clamp: 0.0,
            },
        });
        try_run_gpu_work_capturing_errors(device, || {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(&format!("{}_pipeline", self.name)),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &vertex_module,
                    entry_point: Some("vs_main"),
                    buffers: vertex_layouts,
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &fragment_module,
                    entry_point: Some(self.fragment_entry),
                    targets: &color_targets,
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    cull_mode: match self.cull {
                        CullMode::Back => Some(wgpu::Face::Back),
                        CullMode::Front => Some(wgpu::Face::Front),
                        CullMode::None => None,
                    },
                    unclipped_depth: self.clamp_depth,
                    ..Default::default()
                },
                depth_stencil,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        })
        .map_err(|detail| RendererError::Other { detail })
    }
}

/// One shader stage, or several in one text.
pub(crate) fn shader_module(device: &wgpu::Device, label: &str, wgsl: &str) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(wgsl.into()),
    })
}

/// The layout of groups 0 to 3; a missing one becomes an empty one.
pub(crate) fn pipeline_layout(
    device: &wgpu::Device,
    name: &str,
    layouts: &[Option<wgpu::BindGroupLayout>; 4],
) -> wgpu::PipelineLayout {
    let empty = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("pass_empty_bind_group_layout"),
        entries: &[],
    });
    device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(&format!("{name}_pipeline_layout")),
        bind_group_layouts: &layouts
            .each_ref()
            .map(|layout| Some(layout.as_ref().unwrap_or(&empty))),
        immediate_size: 0,
    })
}

/// A compute shader's entry point with its groups.
pub(crate) fn compute_pipeline(
    device: &wgpu::Device,
    name: &str,
    module: &wgpu::ShaderModule,
    entry_point: &str,
    layouts: &[Option<wgpu::BindGroupLayout>; 4],
) -> wgpu::ComputePipeline {
    let layout = pipeline_layout(device, name, layouts);
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(name),
        layout: Some(&layout),
        module,
        entry_point: Some(entry_point),
        compilation_options: Default::default(),
        cache: None,
    })
}

pill_core::define_slot_key!(PassPipelineHandle);

/// A pipeline ready to be set.
#[derive(Clone)]
pub(crate) enum ReadyPipeline {
    Render(wgpu::RenderPipeline),
    Compute(wgpu::ComputePipeline),
}

#[derive(Clone, PartialEq)]
enum Descriptor {
    Render(RenderPipelineDescriptor),
    Compute(ComputeFile),
}

/// What the text came from.
#[derive(Clone, Copy, PartialEq)]
enum SourceVersion {
    Files,
    Shader(RendererShaderHandle),
    /// The shader asset is not on the GPU yet.
    Waiting,
}

/// The values and textures a shader asset's materials fill.
type ShaderSlots = (
    IndexMap<String, ShaderParameterSlot>,
    IndexMap<String, ShaderTextureSlot>,
);

/// The bindings of groups 0 to 3 that a file declares and reads. A shader asset has none here.
type BindingNumbers = [Vec<u32>; 4];

/// A render shader's text, and the layouts of its groups 0 to 3.
struct ShaderText {
    version: SourceVersion,
    vertex_wgsl: String,
    fragment_wgsl: String,
    layouts: [Option<wgpu::BindGroupLayout>; 4],
    binding_numbers: BindingNumbers,
    slots: ShaderSlots,
}

enum State {
    Compiling,
    Ready(ReadyPipeline),
    Failed(String),
}

/// An `outdated` one draws on for the passes that have it, and no other gets it.
struct PassPipeline {
    descriptor: Descriptor,
    outdated: bool,
    was_ready: bool,
    version: SourceVersion,
    layouts: [Option<wgpu::BindGroupLayout>; 4],
    binding_numbers: BindingNumbers,
    slots: ShaderSlots,
    state: State,
    users: u32,
}

/// The device objects and formats every compile shares.
pub(crate) struct PipelineContext<'a> {
    pub(crate) device: &'a wgpu::Device,
    pub(crate) storage: &'a RendererResourceStorage,
    pub(crate) camera_layout: &'a wgpu::BindGroupLayout,
    pub(crate) depth_format: wgpu::TextureFormat,
}

impl PipelineContext<'_> {
    fn engine_and_camera_layouts(&self) -> [Option<wgpu::BindGroupLayout>; 2] {
        let engine_layout = &self
            .storage
            .engine_parameters
            .engine_parameters_bind_group_layout;
        [
            Some(engine_layout.clone()),
            Some(self.camera_layout.clone()),
        ]
    }

    /// What a descriptor is compiled from. `None` while the shader asset it needs is not loaded.
    fn read(&self, descriptor: &RenderPipelineDescriptor) -> Result<Option<ShaderText>> {
        let text = match (&descriptor.shader, &descriptor.bindings) {
            (ShaderSource::File(file), Bindings::Pass) => {
                return self.read_files(file, &descriptor.depth_bindings).map(Some);
            }
            (ShaderSource::File(file), Bindings::MaterialOf(material_shader)) => {
                let text = self.read_files(file, &descriptor.depth_bindings)?;
                let material = self.read_shader_asset(&fragment_source(material_shader));
                material.map(|material| ShaderText {
                    vertex_wgsl: text.vertex_wgsl,
                    fragment_wgsl: text.fragment_wgsl,
                    ..material
                })
            }
            (shader, _) => self.read_shader_asset(shader),
        };
        if let (None, Some(ShaderSource::File(file))) = (&text, layout_asset(descriptor)) {
            // The asset may still load, unless there is no such file.
            read_wgsl(&file.fragment)?;
        }
        Ok(text)
    }

    /// Two cooked files, with groups 2 and 3 laid out as their entry points read them.
    fn read_files(&self, file: &ShaderFile, depth_bindings: &[u32]) -> Result<ShaderText> {
        let vertex_wgsl = read_wgsl(&file.vertex)?;
        let fragment_wgsl = read_wgsl(&file.fragment)?;
        let vertex_bindings = bindings_read_from(&vertex_wgsl, "vs_main");
        let fragment_bindings = bindings_read_from(&fragment_wgsl, file.fragment_entry);
        let stages = [vertex_bindings.as_str(), fragment_bindings.as_str()];
        let own_layout = |group, depth_bindings| {
            let visibility = wgpu::ShaderStages::VERTEX_FRAGMENT;
            bind_group_layout(self.device, &stages, group, visibility, depth_bindings)
        };
        let [engine, camera] = self.engine_and_camera_layouts();
        Ok(ShaderText {
            version: SourceVersion::Files,
            layouts: [
                engine,
                camera,
                own_layout(2, &[]),
                own_layout(3, depth_bindings),
            ],
            binding_numbers: binding_numbers(&stages),
            slots: Default::default(),
            vertex_wgsl,
            fragment_wgsl,
        })
    }

    /// A shader asset, whose groups 2 and 3 are the ones its materials fill.
    fn read_shader_asset(&self, source: &ShaderSource) -> Option<ShaderText> {
        let (handle, shader) = find_shader(self.storage, source)?;
        let [engine, camera] = self.engine_and_camera_layouts();
        Some(ShaderText {
            version: SourceVersion::Shader(handle),
            vertex_wgsl: shader.vertex_wgsl.clone(),
            fragment_wgsl: shader.fragment_wgsl.clone(),
            layouts: [
                engine,
                camera,
                shader.parameters_bind_group_layout.clone(),
                shader.textures_bind_group_layout.clone(),
            ],
            binding_numbers: Default::default(),
            slots: (shader.parameter_slots.clone(), shader.texture_slots.clone()),
        })
    }
}

/// The shader asset that lays out a pipeline's groups 2 and 3, or `None` when its files do.
fn layout_asset(descriptor: &RenderPipelineDescriptor) -> Option<ShaderSource> {
    match (&descriptor.shader, &descriptor.bindings) {
        (ShaderSource::File(_), Bindings::Pass) => None,
        (_, Bindings::MaterialOf(fragment)) => Some(fragment_source(fragment)),
        (shader, _) => Some(shader.clone()),
    }
}

/// The shader asset made from this fragment file; its vertex stage plays no part in finding it.
fn fragment_source(fragment: &AssetFile) -> ShaderSource {
    ShaderSource::File(ShaderFile::new(fragment.clone(), fragment.clone()))
}

/// The GPU copy of a shader asset. A file names the asset made from its fragment stage.
pub(crate) fn find_shader<'a>(
    storage: &'a RendererResourceStorage,
    source: &ShaderSource,
) -> Option<(RendererShaderHandle, &'a RendererShader)> {
    storage.shaders.iter().find(|(_, shader)| match source {
        ShaderSource::File(file) => shader.name == file.fragment.path,
        ShaderSource::Asset(key) => shader.asset_key == Some(key.0),
    })
}

/// The version tells a late compile of replaced text from the current one.
type Compiled = (
    PassPipelineHandle,
    SourceVersion,
    std::result::Result<ReadyPipeline, String>,
);

/// Every pipeline a pass asked for and has not released.
#[derive(Default)]
pub(crate) struct PassPipelines {
    entries: SlotMap<PassPipelineHandle, PassPipeline>,
    compiles: JobSet<Compiled>,
}

impl PassPipelines {
    pub(crate) fn create_render(
        &mut self,
        context: &PipelineContext<'_>,
        descriptor: &RenderPipelineDescriptor,
    ) -> Result<PassPipelineHandle> {
        let shared = Descriptor::Render(descriptor.clone());
        if let Some(handle) = self.share(&shared) {
            return Ok(handle);
        }
        let text = context.read(descriptor)?;
        let version = text
            .as_ref()
            .map_or(SourceVersion::Waiting, |text| text.version);
        let handle = self.insert(shared, version, Default::default(), Default::default());
        if let Some(text) = text {
            self.compile_render(context, handle, text);
        }
        Ok(handle)
    }

    /// Starts compiling one step of a compute file, or returns the pipeline an equal one made.
    pub(crate) fn create_compute(
        &mut self,
        device: &wgpu::Device,
        shader: &ComputeFile,
    ) -> Result<PassPipelineHandle> {
        let descriptor = Descriptor::Compute(shader.clone());
        if let Some(handle) = self.share(&descriptor) {
            return Ok(handle);
        }
        let wgsl = read_wgsl(&shader.file)?;
        let version = SourceVersion::Files;
        let bindings = bindings_read_from(&wgsl, shader.entry);
        let layouts = compute_layouts(device, &bindings);
        let numbers = binding_numbers(&[&bindings]);
        let handle = self.insert(descriptor, version, layouts.clone(), numbers);
        let name = format!("{} {}", shader.file.path, shader.entry);
        let entry = shader.entry;
        let job_device = device.clone();
        self.compiles.spawn("pass pipeline compile", move || {
            let compiled = catch_compile(|| {
                let module = shader_module(&job_device, &name, &wgsl);
                try_run_gpu_work_capturing_errors(&job_device, || {
                    compute_pipeline(&job_device, &name, &module, entry, &layouts)
                })
                .map(ReadyPipeline::Compute)
            });
            (handle, version, compiled)
        });
        Ok(handle)
    }

    /// Takes in finished compiles and compiles again what a rebuilt shader asset replaced.
    /// Once per frame.
    pub(crate) fn update(&mut self, context: &PipelineContext<'_>) {
        // The job catches its own panic, so every result carries its handle.
        for (handle, version, compiled) in self.compiles.take_finished().into_iter().flatten() {
            let entry = self.entries.get_mut(handle);
            let Some(entry) = entry.filter(|entry| entry.version == version) else {
                continue;
            };
            let reason = match compiled {
                Ok(pipeline) => {
                    entry.state = State::Ready(pipeline);
                    entry.was_ready = true;
                    continue;
                }
                Err(reason) => reason,
            };
            let was_ready = entry.was_ready;
            let outcome = if matches!(entry.state, State::Ready(_)) {
                "drawn as before"
            } else {
                entry.state = State::Failed(reason.clone());
                "not drawn"
            };
            // A pass asks only until its pipeline was ready once.
            if was_ready {
                let shader = self.shader_files(context.storage, handle).pop();
                let shader = shader.map_or_else(String::new, |(_, name)| name);
                warn!(
                    target: telemetry_target::RENDERING,
                    shader = shader.as_str(),
                    "an edited shader does not fit its pass, which is {outcome}: {reason}"
                );
            }
        }
        let outdated: Vec<(PassPipelineHandle, ShaderText)> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.version != SourceVersion::Files)
            .filter_map(|(handle, entry)| {
                let Descriptor::Render(descriptor) = &entry.descriptor else {
                    return None;
                };
                let (built, _) = find_shader(context.storage, &layout_asset(descriptor)?)?;
                let is_current = entry.version == SourceVersion::Shader(built);
                let text = (!is_current).then(|| context.read(descriptor).ok().flatten());
                Some((handle, text??))
            })
            .collect();
        for (handle, text) in outdated {
            self.compile_render(context, handle, text);
        }
    }

    /// Whether any pipeline is still being compiled.
    #[cfg(test)]
    pub(crate) fn is_compiling(&self) -> bool {
        self.entries
            .iter()
            .any(|(_, entry)| matches!(entry.state, State::Compiling))
    }

    /// How far a pipeline got, with the reason when it failed.
    pub(crate) fn status(&self, handle: PassPipelineHandle) -> PipelineStatus {
        match self.entries.get(handle).map(|entry| &entry.state) {
            Some(State::Ready(_)) => PipelineStatus::Ready,
            Some(State::Compiling) => PipelineStatus::Compiling,
            Some(State::Failed(reason)) => PipelineStatus::Failed(reason.clone()),
            None => PipelineStatus::Failed("the pipeline was released".to_owned()),
        }
    }

    /// The compiled pipeline, or `None` while it is not ready.
    pub(crate) fn ready(&self, handle: PassPipelineHandle) -> Option<&ReadyPipeline> {
        match &self.entries.get(handle)?.state {
            State::Ready(pipeline) => Some(pipeline),
            _ => None,
        }
    }

    /// The shader files and the stage each one is, for tools that show a frame.
    pub(crate) fn shader_files(
        &self,
        storage: &RendererResourceStorage,
        handle: PassPipelineHandle,
    ) -> Vec<(&'static str, String)> {
        let file = |file: &AssetFile| file.path.to_string();
        match self.entries.get(handle).map(|entry| &entry.descriptor) {
            Some(Descriptor::Compute(shader)) => vec![("compute", file(&shader.file))],
            Some(Descriptor::Render(descriptor)) => match &descriptor.shader {
                ShaderSource::File(shader) => vec![
                    ("vertex", file(&shader.vertex)),
                    ("fragment", file(&shader.fragment)),
                ],
                source => {
                    let shader = find_shader(storage, source);
                    let name = shader.map(|(_, shader)| shader.name.clone());
                    let name = name.unwrap_or_default();
                    vec![("vertex", name.clone()), ("fragment", name)]
                }
            },
            None => Vec::new(),
        }
    }

    /// The layout of one of the bind groups the shader declares.
    pub(crate) fn layout(
        &self,
        handle: PassPipelineHandle,
        group: u32,
    ) -> Result<&wgpu::BindGroupLayout> {
        self.entries
            .get(handle)
            .and_then(|entry| entry.layouts.get(group as usize)?.as_ref())
            .context(format!(
                "the pipeline's shader declares no bind group {group}"
            ))
    }

    /// The number a bind group's binding at this place in its list has in the shader.
    pub(crate) fn binding_number(
        &self,
        handle: PassPipelineHandle,
        group: u32,
        place: usize,
    ) -> u32 {
        let numbers = self.entries.get(handle).map(|entry| &entry.binding_numbers);
        let number = numbers.and_then(|numbers| numbers.get(group as usize)?.get(place));
        number.copied().unwrap_or(place as u32)
    }

    /// One user fewer; the last one frees the pipeline.
    pub(crate) fn release(&mut self, handle: PassPipelineHandle) {
        if let Some(entry) = self.entries.get_mut(handle) {
            entry.users -= 1;
            if entry.users == 0 {
                self.entries.remove(handle);
            }
        }
    }

    /// Has the next pass that names this file compile it again. A shader asset needs no word of
    /// it: `update` follows its GPU copy.
    pub(crate) fn file_edited(&mut self, file: &AssetFile) {
        let reads = |entry: &PassPipeline| match &entry.descriptor {
            Descriptor::Compute(shader) => shader.file == *file,
            Descriptor::Render(descriptor) => match (&descriptor.shader, &descriptor.bindings) {
                (_, Bindings::Material) | (ShaderSource::Asset(_), _) => false,
                (ShaderSource::File(shader), _) => {
                    shader.vertex == *file || shader.fragment == *file
                }
            },
        };
        let readers: Vec<PassPipelineHandle> = self
            .entries
            .iter()
            .filter(|(_, entry)| reads(entry))
            .map(|(handle, _)| handle)
            .collect();
        for handle in readers {
            if let Some(entry) = self.entries.get_mut(handle) {
                entry.outdated = true;
            }
        }
    }

    fn share(&mut self, descriptor: &Descriptor) -> Option<PassPipelineHandle> {
        let (handle, _) = self
            .entries
            .iter()
            .find(|(_, entry)| !entry.outdated && entry.descriptor == *descriptor)?;
        self.entries.get_mut(handle)?.users += 1;
        Some(handle)
    }

    fn insert(
        &mut self,
        descriptor: Descriptor,
        version: SourceVersion,
        layouts: [Option<wgpu::BindGroupLayout>; 4],
        binding_numbers: BindingNumbers,
    ) -> PassPipelineHandle {
        self.entries.insert(PassPipeline {
            descriptor,
            outdated: false,
            was_ready: false,
            version,
            layouts,
            binding_numbers,
            slots: Default::default(),
            state: State::Compiling,
            users: 1,
        })
    }

    /// Starts compiling `text`. A pipeline that is ready draws on until then, unless the
    /// shader's slots changed: its materials then no longer fit it.
    fn compile_render(
        &mut self,
        context: &PipelineContext<'_>,
        handle: PassPipelineHandle,
        text: ShaderText,
    ) {
        let Some(entry) = self.entries.get_mut(handle) else {
            return;
        };
        let Descriptor::Render(descriptor) = &entry.descriptor else {
            return;
        };
        if entry.slots != text.slots || !matches!(entry.state, State::Ready(_)) {
            entry.state = State::Compiling;
        }
        entry.version = text.version;
        entry.slots = text.slots;
        entry.layouts = text.layouts.clone();
        entry.binding_numbers = text.binding_numbers;
        let (name, fragment_entry) = match &descriptor.shader {
            ShaderSource::File(file) => (file.fragment.path.to_string(), file.fragment_entry),
            ShaderSource::Asset(key) => (format!("shader asset {}", key.0), FRAGMENT_ENTRY),
        };
        let source = RenderPipelineSource {
            name,
            vertex_wgsl: text.vertex_wgsl,
            fragment_wgsl: text.fragment_wgsl,
            fragment_entry,
            layouts: text.layouts,
            vertex_input: descriptor.vertex_input,
            cull: descriptor.cull,
            depth: descriptor.depth,
            blend: descriptor.blend,
            target_formats: descriptor
                .color_formats
                .iter()
                .map(|format| to_wgpu_format(*format))
                .collect(),
            depth_format: descriptor
                .depth_format
                .map_or(context.depth_format, to_wgpu_format),
            depth_bias: descriptor.depth_bias,
            clamp_depth: descriptor.clamp_depth,
        };
        let device = context.device.clone();
        let version = text.version;
        self.compiles.spawn("pass pipeline compile", move || {
            let compiled = catch_compile(|| {
                source
                    .compile(&device)
                    .map(ReadyPipeline::Render)
                    .map_err(|error| error.to_string())
            });
            (handle, version, compiled)
        });
    }
}

/// A panic fails this pipeline alone, and its pass hears back.
fn catch_compile(
    compile: impl FnOnce() -> std::result::Result<ReadyPipeline, String>,
) -> std::result::Result<ReadyPipeline, String> {
    catch_unwind(AssertUnwindSafe(compile))
        .unwrap_or_else(|payload| Err(pill_core::jobs::panic_text(payload.as_ref())))
}

/// The WGSL cooked beside a shader file.
pub(crate) fn read_wgsl(file: &AssetFile) -> Result<String> {
    let path = Path::new(file.path.as_ref()).with_extension("wgsl");
    let bytes = pill_engine::asset_store::read_from(file.scope, &path)
        .context(format!("shader `{}`", file.path))?;
    String::from_utf8(bytes).context(format!("shader `{}`", file.path))
}

/// The `@group`/`@binding` lines of what an entry point reads, itself or in functions it calls.
pub(crate) fn bindings_read_from(wgsl: &str, entry_point: &str) -> String {
    let items: HashMap<&str, &str> = module_items(wgsl)
        .into_iter()
        .filter_map(|item| Some((item_name(item)?, item)))
        .collect();
    let mut names = IndexSet::from([entry_point]);
    let mut bindings = String::new();
    let mut place = 0;
    while let Some(name) = names.get_index(place) {
        place += 1;
        let Some(item) = items.get(name) else {
            continue;
        };
        if item.contains("@binding(") {
            bindings.push_str(item);
        }
        names.extend(words(item));
    }
    bindings
}

/// A module's functions, structs and variables, one text each.
fn module_items(wgsl: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    for (at, character) in wgsl.char_indices() {
        match character {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        if depth == 0 && matches!(character, '}' | ';') {
            items.push(&wgsl[start..=at]);
            start = at + 1;
        }
    }
    items
}

/// The name of a function or of a variable with a binding.
fn item_name(item: &str) -> Option<&str> {
    let declaration = match item.split_once("@binding(") {
        Some((_, variable)) => variable.split_once("var")?.1.split_once(':')?.0,
        None => item.split_once("fn ")?.1.split_once('(')?.0,
    };
    words(declaration).last()
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|character: char| !character.is_alphanumeric() && character != '_')
        .filter(|word| !word.is_empty())
}

/// The numbers of the bindings the stages declare in groups 0 to 3, in order.
fn binding_numbers(stages: &[&str]) -> BindingNumbers {
    [0, 1, 2, 3].map(|group| {
        layout_entries(stages, group, wgpu::ShaderStages::empty(), &[])
            .iter()
            .map(|entry| entry.binding)
            .collect()
    })
}

/// The layouts of groups 0 to 3 that the `bindings` of a compute step declare.
pub(crate) fn compute_layouts(
    device: &wgpu::Device,
    bindings: &str,
) -> [Option<wgpu::BindGroupLayout>; 4] {
    let visibility = wgpu::ShaderStages::COMPUTE;
    [0, 1, 2, 3].map(|group| bind_group_layout(device, &[bindings], group, visibility, &[]))
}

/// The layout of one bind group, as the stages' `@group`/`@binding` lines declare it.
pub(crate) fn bind_group_layout(
    device: &wgpu::Device,
    stages: &[&str],
    group: u32,
    visibility: wgpu::ShaderStages,
    depth_bindings: &[u32],
) -> Option<wgpu::BindGroupLayout> {
    let entries = layout_entries(stages, group, visibility, depth_bindings);
    (!entries.is_empty()).then(|| {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pass_bind_group_layout"),
            entries: &entries,
        })
    })
}

fn layout_entries(
    stages: &[&str],
    group: u32,
    visibility: wgpu::ShaderStages,
    depth_bindings: &[u32],
) -> Vec<wgpu::BindGroupLayoutEntry> {
    let mut entries: Vec<wgpu::BindGroupLayoutEntry> = Vec::new();
    let mut statements = stages.iter().flat_map(|wgsl| wgsl.split(';'));
    let has_sampler = statements.any(|statement| {
        statement.contains("@binding(") && statement.trim_end().ends_with("sampler")
    });
    for statement in stages.iter().flat_map(|wgsl| wgsl.split(';')) {
        let Some((binding, declared_type)) = declared_binding(statement, group) else {
            continue;
        };
        if entries.iter().any(|entry| entry.binding == binding) {
            continue;
        }
        // A texture no sampler reads may have a format that cannot be blended.
        let is_unfiltered = depth_bindings.contains(&binding) || !has_sampler;
        entries.extend(layout_entry(
            binding,
            visibility,
            declared_type,
            is_unfiltered,
        ));
    }
    entries.sort_by_key(|entry| entry.binding);
    entries
}

/// The binding and type of `@group(g) @binding(b) var<space> name : type`, in either order.
fn declared_binding(statement: &str, group: u32) -> Option<(u32, &str)> {
    let attribute = |name: &str| -> Option<u32> {
        let (_, rest) = statement.split_once(name)?;
        rest.split_once(')')?.0.trim().parse().ok()
    };
    if attribute("@group(")? != group {
        return None;
    }
    let binding = attribute("@binding(")?;
    let (_, after_attributes) = statement.split_once('@')?;
    let (_, declaration) = after_attributes.split_once("var")?;
    Some((binding, declaration))
}

/// The entry of `<space> name : type`, or of `name : type` for a texture or a sampler.
fn layout_entry(
    binding: u32,
    visibility: wgpu::ShaderStages,
    declaration: &str,
    is_unfiltered: bool,
) -> Option<wgpu::BindGroupLayoutEntry> {
    let (name, declared_type) = declaration.split_once(':')?;
    let declared_type = declared_type.trim();
    if let Some(space) = name.trim().strip_prefix('<') {
        if space.starts_with("uniform") {
            return Some(uniform_buffer_entry(binding, visibility));
        }
        let read_only = !space.contains("write");
        // No vertex stage may write a storage buffer.
        let visibility = if read_only {
            visibility
        } else {
            visibility - wgpu::ShaderStages::VERTEX
        };
        return Some(storage_buffer_entry(binding, visibility, read_only));
    }
    if declared_type == "sampler_comparison" {
        let comparison = wgpu::SamplerBindingType::Comparison;
        return Some(sampler_entry_of_type(binding, visibility, comparison));
    }
    if declared_type == "sampler" {
        let sampler_type = if is_unfiltered {
            wgpu::SamplerBindingType::NonFiltering
        } else {
            wgpu::SamplerBindingType::Filtering
        };
        return Some(sampler_entry_of_type(binding, visibility, sampler_type));
    }
    if let Some(storage) = declared_type.strip_prefix("texture_storage_2d<") {
        let (format, access) = storage.trim_end_matches('>').split_once(',')?;
        return Some(wgpu::BindGroupLayoutEntry {
            binding,
            visibility: visibility - wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::StorageTexture {
                access: match access.trim() {
                    "read" => wgpu::StorageTextureAccess::ReadOnly,
                    "read_write" => wgpu::StorageTextureAccess::ReadWrite,
                    _ => wgpu::StorageTextureAccess::WriteOnly,
                },
                format: storage_format(format.trim())?,
                view_dimension: wgpu::TextureViewDimension::D2,
            },
            count: None,
        });
    }
    let sample_type = if declared_type.starts_with("texture_depth") {
        wgpu::TextureSampleType::Depth
    } else if declared_type.ends_with("<u32>") {
        wgpu::TextureSampleType::Uint
    } else if declared_type.ends_with("<i32>") {
        wgpu::TextureSampleType::Sint
    } else {
        wgpu::TextureSampleType::Float {
            filterable: !is_unfiltered,
        }
    };
    let shape = declared_type.split('<').next().unwrap_or(declared_type);
    let view_dimension = match shape.trim_start_matches("texture_depth_") {
        "texture_2d" | "2d" => wgpu::TextureViewDimension::D2,
        "texture_2d_array" | "2d_array" => wgpu::TextureViewDimension::D2Array,
        "texture_cube" | "cube" => wgpu::TextureViewDimension::Cube,
        "texture_3d" => wgpu::TextureViewDimension::D3,
        _ => return None,
    };
    Some(texture_entry(
        binding,
        visibility,
        sample_type,
        view_dimension,
    ))
}

fn storage_format(name: &str) -> Option<wgpu::TextureFormat> {
    Some(match name {
        "r32float" => wgpu::TextureFormat::R32Float,
        "r32uint" => wgpu::TextureFormat::R32Uint,
        "rg32float" => wgpu::TextureFormat::Rg32Float,
        "rgba8unorm" => wgpu::TextureFormat::Rgba8Unorm,
        "rgba16float" => wgpu::TextureFormat::Rgba16Float,
        "rgba32float" => wgpu::TextureFormat::Rgba32Float,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAGMENT: &str = "
        @binding(0) @group(3) var depth_texture_0 : texture_2d<f32>;
        @binding(1) @group(3) var depth_sampler_0 : sampler;
        @binding(2) @group(3) var sky_0 : texture_cube<f32>;
        @binding(0) @group(2) var<uniform> material_0 : MaterialParams;
        @group(2) @binding(1) var<storage, read> lights : array<vec4<f32>>;
        fn fs_main() { var x : f32 = 0.0; }";

    fn types(group: u32, depth_bindings: &[u32]) -> Vec<(u32, wgpu::BindingType)> {
        layout_entries(
            &[FRAGMENT, FRAGMENT],
            group,
            wgpu::ShaderStages::VERTEX_FRAGMENT,
            depth_bindings,
        )
        .into_iter()
        .map(|entry| (entry.binding, entry.ty))
        .collect()
    }

    #[test]
    fn a_group_is_laid_out_as_its_shader_declares_it() {
        let buffer = |ty| wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        assert_eq!(
            types(2, &[]),
            [
                (0, buffer(wgpu::BufferBindingType::Uniform)),
                (
                    1,
                    buffer(wgpu::BufferBindingType::Storage { read_only: true })
                ),
            ]
        );
        let texture = |view_dimension| wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension,
            multisampled: false,
        };
        assert_eq!(
            types(3, &[]),
            [
                (0, texture(wgpu::TextureViewDimension::D2)),
                (
                    1,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)
                ),
                (2, texture(wgpu::TextureViewDimension::Cube)),
            ]
        );
        assert!(types(1, &[]).is_empty());
    }

    #[test]
    fn an_entry_point_gets_the_bindings_it_reads_itself_or_in_calls() {
        let wgsl = "
            @binding(0) @group(3) var color_0 : texture_2d<f32>;
            @binding(1) @group(3) var depth_0 : texture_depth_2d;
            struct Params_0 { @align(16) scale_0 : f32, };
            @binding(0) @group(2) var<uniform> params_0 : Params_0;
            @binding(4) @group(3) var layers_0 : texture_2d<f32>;
            fn scaled_0(value : f32) -> f32 { if (value > 0.0) { return value; } return params_0.scale_0; }
            fn nearer_0() -> f32 { return scaled_0(textureLoad(depth_0, vec2(0), 0)); }
            @fragment fn fs_near() -> @location(0) vec4<f32> { return vec4(nearer_0()); }
            @fragment fn fs_both() -> @location(0) vec4<f32>
            { return textureLoad(color_0, vec2(0), 0) + textureLoad(layers_0, vec2(0), 0); }";
        let numbers = |entry| {
            let [_, _, values, textures] = binding_numbers(&[&bindings_read_from(wgsl, entry)]);
            (values, textures)
        };
        assert_eq!(numbers("fs_near"), (vec![0], vec![1]));
        assert_eq!(numbers("fs_both"), (vec![], vec![0, 4]));
        assert_eq!(numbers("fs_missing"), (vec![], vec![]));
    }

    #[test]
    fn a_depth_binding_is_read_unfiltered() {
        assert_eq!(
            types(3, &[0, 1])[..2],
            [
                (
                    0,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    }
                ),
                (
                    1,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::NonFiltering)
                ),
            ]
        );
    }
}
