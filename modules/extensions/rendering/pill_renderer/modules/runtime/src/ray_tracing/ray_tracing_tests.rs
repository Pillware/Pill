//! What wgpu 31's own ray tracing pipeline API accepts from this renderer.
//!
//! # Responsibilities
//!
//! - Offer the shadow pass's cooked `.spv` stages to
//!   [`wgpu::Device::create_shader_module`] with
//!   [`wgpu::Features::PASSTHROUGH_SHADERS`] on a device that can trace, and
//!   report what wgpu says about them.
//! - Keep that answer as a test, so a later wgpu release that changes it turns
//!   this test red instead of leaving the answer to a note.
//!
//! # Design
//!
//! `shadow_pass` records its dispatch through raw Vulkan because wgpu 30 could
//! not create a ray tracing pipeline. wgpu 31 can, so the question is whether
//! the pass can move onto that API with its stages unchanged.
//!
//! It cannot, and this test is the evidence: wgpu parses SPIR-V through naga,
//! and naga's SPIR-V frontend has no `RayTracingKHR` capability, so the module
//! is refused before a pipeline is ever described:
//!
//! ```text
//! Shader '...' parsing error: UnsupportedCapability(RayTracingKHR)
//! ```
//!
//! All three stages answer the same way. A safe ray tracing pipeline therefore
//! needs its stages in WGSL, which is the language naga does parse ray tracing
//! from - a rewrite of the pass's shaders, not a port of its plumbing.
//!
//! The test is `#[ignore]`d because it needs a Vulkan adapter with the ray
//! tracing extensions; on a machine without them it prints the reason and
//! skips rather than failing.

// Standard library
use std::borrow::Cow;

// External crates
use wgpu::{
    AccelerationStructureFlags, AccelerationStructureGeometryFlags,
    AccelerationStructureUpdateMode, BindGroupDescriptor, BindGroupEntry,
    BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingResource, BindingType, BlasBuildEntry,
    BlasGeometries, BlasGeometrySizeDescriptors, BlasTriangleGeometry,
    BlasTriangleGeometrySizeDescriptor, BufferBindingType, BufferDescriptor, BufferUsages,
    CommandEncoderDescriptor, CreateBlasDescriptor, CreateTlasDescriptor, Features,
    InstanceDescriptor, InstanceFlags, MapMode, PipelineCompilationOptions,
    PipelineLayoutDescriptor, PollType, QueueDescriptor, RayTracingIntersectionDescriptor,
    RayTracingPassDescriptor, RayTracingPipelineDescriptor, RayTracingStage, RequestAdapterOptions,
    ShaderModule, ShaderModuleDescriptor, ShaderSource, ShaderStages, TlasInstance, Trace,
    VertexFormat,
};

// Current crate
use crate::ray_tracing::shadow_pass::{RayTracingLights, ShadowPushConstants};

// =============================================================================
// Constants
// =============================================================================

/// The cooked ray generation stage, the file the raw pass embeds.
const RAYGEN_STAGE: &[u8] = include_bytes!("../../res/shaders/raytracing/shadow_raygen.spv");
/// The cooked miss stage.
const MISS_STAGE: &[u8] = include_bytes!("../../res/shaders/raytracing/shadow_miss.spv");
/// The cooked closest-hit stage.
const CLOSEST_HIT_STAGE: &[u8] =
    include_bytes!("../../res/shaders/raytracing/shadow_closesthit.spv");

/// The WGSL ray generation stage the tracing proof runs.
const WGSL_RAYGEN: &str = include_str!("wgsl/spike_shadow_raygen.wgsl");
/// The WGSL miss stage the tracing proof runs.
const WGSL_MISS: &str = include_str!("wgsl/spike_shadow_miss.wgsl");
/// The WGSL closest-hit stage the tracing proof runs.
const WGSL_CLOSEST_HIT: &str = include_str!("wgsl/spike_shadow_closesthit.wgsl");

/// The mask's width: the camera sees the triangle across most of it.
const MASK_WIDTH_PIXELS: u32 = 8;
/// The mask's height.
const MASK_HEIGHT_PIXELS: u32 = 8;

/// The push block's size, which the pipeline layout declares and the shader
/// reads as its immediate data.
const IMMEDIATE_SIZE_BYTES: u32 = 128;

/// The custom data the proof gives its one instance, so the hitting stage's
/// built-in can be checked against a value the test chose.
const INSTANCE_CUSTOM_DATA: u32 = 7;

/// The value the miss stage writes, which no other stage writes, so the
/// readback can tell a miss the shader wrote from an untouched payload.
const MISS_VALUE: f32 = 2.0;

/// The device features the proofs need on top of what the renderer asks for.
const PROOF_FEATURES: Features = Features::EXPERIMENTAL_RAY_QUERY
    .union(Features::EXPERIMENTAL_RAY_TRACING_PIPELINES)
    .union(Features::PASSTHROUGH_SHADERS)
    .union(Features::IMMEDIATES);

/// The capability naga has no support for, which is what makes a safe pipeline
/// of this renderer's stages impossible today.
const REFUSAL_TOKEN: &str = "RayTracingKHR";

// =============================================================================
// Free Functions
// =============================================================================

/// The `u32` words of a cooked `.spv` file.
fn to_spirv_words(spirv_bytes: &[u8]) -> Vec<u32> {
    spirv_bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| u32::from_le_bytes(*word))
        .collect()
}

/// Offers one cooked stage to wgpu, and returns why it was refused.
///
/// The parse error is only readable through the compilation info, so a refusal
/// comes back as its messages rather than as a bare "parsing error".
fn refusal_of_stage(
    device: &wgpu::Device,
    stage_label: &str,
    spirv_bytes: &[u8],
) -> Option<String> {
    let error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let shader_module = device.create_shader_module(ShaderModuleDescriptor {
        label: Some(stage_label),
        source: ShaderSource::SpirV(Cow::Owned(to_spirv_words(spirv_bytes))),
    });
    pollster::block_on(error_scope.pop())?;
    let compilation_info = pollster::block_on(shader_module.get_compilation_info());
    let compilation_messages: Vec<String> = compilation_info
        .messages
        .iter()
        .map(|message| message.message.clone())
        .collect();
    Some(compilation_messages.join("; "))
}

// =============================================================================
// The proof
// =============================================================================

/// Offers each of the shadow pass's stages to wgpu 31 and records the refusal.
///
/// Ignored by default: it needs a Vulkan adapter with
/// `VK_KHR_ray_tracing_pipeline` and `VK_KHR_acceleration_structure`. Run it
/// where one exists:
///
/// ```text
/// cargo test -p pill_renderer --features ray_tracing -- --ignored safe_pipeline
/// ```
#[test]
#[ignore = "needs a Vulkan adapter with the ray tracing extensions"]
fn safe_pipeline_refuses_the_cooked_stages() {
    let Some((device, _queue)) = open_tracing_device() else {
        return;
    };

    // Every stage the shadow pass has. Each one is a ray tracing stage, so each
    // one carries the capability naga cannot parse.
    let stages = [
        ("ray generation", RAYGEN_STAGE),
        ("miss", MISS_STAGE),
        ("closest hit", CLOSEST_HIT_STAGE),
    ];
    for (stage_label, spirv_bytes) in stages {
        let Some(refusal) = refusal_of_stage(&device, stage_label, spirv_bytes) else {
            panic!("wgpu accepted the {stage_label} stage: the pass can move onto the safe API");
        };
        eprintln!("the {stage_label} stage was refused: {refusal}");
        assert!(
            refusal.contains(REFUSAL_TOKEN),
            "the {stage_label} stage was refused for another reason: {refusal}"
        );
    }
    eprintln!("all three cooked stages need {REFUSAL_TOKEN} support or a WGSL rewrite");
}

// =============================================================================
// Tracing with WGSL
// =============================================================================

/// A device that can trace rays, or `None` after saying why this machine
/// cannot. Both proofs start here, so the skip reason is written once.
fn open_tracing_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    // Step 1: An adapter that can trace. Anything else is a skip that names the
    // reason, not a failure.
    let instance = wgpu::Instance::new(InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        flags: InstanceFlags::from_build_config(),
        backend_options: wgpu::BackendOptions::default(),
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = match pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::default(),
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    })) {
        Ok(adapter) => adapter,
        Err(error) => {
            eprintln!("skipped: no Vulkan adapter to trace on: {error}");
            return None;
        }
    };
    if !adapter.features().contains(PROOF_FEATURES) {
        let missing = adapter.features().difference(PROOF_FEATURES);
        eprintln!("skipped: no ray tracing pipeline support here ({missing:?} missing)");
        return None;
    }

    // Step 2: A device that can trace, with the immediate data the push block
    // needs. The limits are the adapter's own: wgpu's defaults leave the
    // acceleration structure counts at zero.
    let mut limits = adapter.limits();
    limits.max_immediate_size = IMMEDIATE_SIZE_BYTES;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("ray tracing proof device"),
        required_features: PROOF_FEATURES,
        required_limits: limits,
        memory_hints: wgpu::MemoryHints::default(),
        trace: Trace::default(),
        // SAFETY: the opt-in token wgpu asks for before a caller may use an
        // in-progress API. These tests are the only users.
        experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
        default_queue: QueueDescriptor::default(),
    }))
    .expect("the ray tracing device opens");
    Some((device, queue))
}

/// The block the ray generation stage reads for one dispatch.
///
/// The camera is a purpose-built inverse view-projection: it maps the mask's
/// near plane to `z = -5` and its far plane to `z = +5`, so every pixel's ray
/// starts five units in front of the triangles and travels along `+Z`. The
/// proof is about the pipeline, not about the renderer's camera maths, so it
/// does not borrow that maths here.
fn push_block() -> ShadowPushConstants {
    let inverse_view_projection = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 10.0, 0.0],
        [0.0, 0.0, -5.0, 1.0],
    ];
    ShadowPushConstants {
        inverse_view_projection,
        mask_width: MASK_WIDTH_PIXELS,
        mask_height: MASK_HEIGHT_PIXELS,
        reserved: [0; 2],
        lights: RayTracingLights {
            direction: glam::Vec3::new(0.0, 1.0, 1.0).normalize().to_array(),
            intensity: 1.0,
            colour: [1.0; 3],
            reserved: 0.0,
            ambient: [0.0; 3],
            ambient_reserved: 0.0,
        },
    }
}

/// Creates a shader module from a WGSL stage, and panics with naga's message
/// when it refuses it.
fn wgsl_module(device: &wgpu::Device, stage_label: &str, wgsl_source: &str) -> ShaderModule {
    let error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let shader_module = device.create_shader_module(ShaderModuleDescriptor {
        label: Some(stage_label),
        source: ShaderSource::Wgsl(Cow::Borrowed(wgsl_source)),
    });
    if pollster::block_on(error_scope.pop()).is_none() {
        return shader_module;
    }
    let compilation_info = pollster::block_on(shader_module.get_compilation_info());
    let compilation_messages: Vec<String> = compilation_info
        .messages
        .iter()
        .map(|message| message.message.clone())
        .collect();
    panic!(
        "wgpu refused the {stage_label} stage: {}",
        if compilation_messages.is_empty() {
            "no compilation message".to_owned()
        } else {
            compilation_messages.join("; ")
        }
    );
}

/// The stage a [`RayTracingPipelineDescriptor`] takes, naming the module's one
/// entry point.
fn stage<'a>(shader_module: &'a ShaderModule, entry_point: &'a str) -> RayTracingStage<'a> {
    RayTracingStage {
        module: shader_module,
        entry_point: Some(entry_point),
        compilation_options: PipelineCompilationOptions::default(),
    }
}

/// Traces one surface's rays through a WGSL pipeline and reads the mask back.
///
/// Ignored by default: it needs a Vulkan adapter with
/// `VK_KHR_ray_tracing_pipeline` and `VK_KHR_acceleration_structure`. Run it
/// where one exists:
///
/// ```text
/// cargo test -p pill_renderer --features ray_tracing -- --ignored safe_pipeline
/// ```
#[test]
#[ignore = "needs a Vulkan adapter with the ray tracing extensions"]
fn safe_pipeline_traces_a_mask() {
    let Some((device, queue)) = open_tracing_device() else {
        return;
    };
    // Everything from here to the readback runs inside one error scope: a
    // validation problem in a build or a bind group would otherwise be reported
    // to the process default handler and leave the structure silently empty.
    let error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);

    // Step 1: Two triangles: a small one the camera's middle pixels look
    // straight at, and a large one behind it, so some rays hit geometry and the
    // outer pixels reach the sky.
    let vertices: [[f32; 3]; 6] = [
        [-0.5, -0.5, 0.0],
        [0.5, -0.5, 0.0],
        [0.0, 0.5, 0.0],
        [-2.0, -2.0, -2.0],
        [2.0, -2.0, -2.0],
        [0.0, 2.0, -2.0],
    ];
    let vertex_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("ray tracing proof triangles"),
        size: std::mem::size_of_val(&vertices) as u64,
        usage: BufferUsages::BLAS_INPUT | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&vertex_buffer, 0, bytemuck::cast_slice(&vertices));
    let geometry_size_descriptor = BlasTriangleGeometrySizeDescriptor {
        vertex_format: VertexFormat::Float32x3,
        vertex_count: vertices.len() as u32,
        index_format: Some(wgpu::IndexFormat::Uint32),
        index_count: Some(6),
        flags: AccelerationStructureGeometryFlags::OPAQUE,
    };
    let indices: [u32; 6] = [0, 1, 2, 3, 4, 5];
    let index_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("ray tracing proof indices"),
        size: std::mem::size_of_val(&indices) as u64,
        usage: BufferUsages::BLAS_INPUT | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&index_buffer, 0, bytemuck::cast_slice(&indices));
    let blas = device.create_blas(
        &CreateBlasDescriptor {
            label: Some("ray tracing proof blas"),
            flags: AccelerationStructureFlags::PREFER_FAST_TRACE,
            update_mode: AccelerationStructureUpdateMode::Build,
        },
        BlasGeometrySizeDescriptors::Triangles {
            descriptors: vec![geometry_size_descriptor.clone()],
        },
    );
    let mut tlas = device.create_tlas(&CreateTlasDescriptor {
        label: Some("ray tracing proof tlas"),
        max_instances: 1,
        flags: AccelerationStructureFlags::PREFER_FAST_TRACE,
        update_mode: AccelerationStructureUpdateMode::Build,
    });
    let instance_slot = tlas
        .get_mut_single(0)
        .expect("the structure has one instance slot");
    *instance_slot = Some(TlasInstance::new(
        &blas,
        [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0],
        INSTANCE_CUSTOM_DATA,
        0xFF,
        0,
        wgpu::AccelerationStructureInstanceFlags::empty(),
    ));

    // Step 2: The three buffers the dispatch writes, plus the staging buffers
    // they are read back through.
    let pixel_count = MASK_WIDTH_PIXELS * MASK_HEIGHT_PIXELS;
    let mask = device.create_buffer(&BufferDescriptor {
        label: Some("ray tracing proof mask"),
        size: u64::from(pixel_count) * 4,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let seen_custom_data = device.create_buffer(&BufferDescriptor {
        label: Some("ray tracing proof custom data"),
        size: u64::from(pixel_count) * 4,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let seen_instance = device.create_buffer(&BufferDescriptor {
        label: Some("ray tracing proof instance"),
        size: u64::from(pixel_count) * 4,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let mask_readback = device.create_buffer(&BufferDescriptor {
        label: Some("ray tracing proof mask readback"),
        size: u64::from(pixel_count) * 4,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let custom_data_readback = device.create_buffer(&BufferDescriptor {
        label: Some("ray tracing proof custom data readback"),
        size: u64::from(pixel_count) * 4,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let instance_readback = device.create_buffer(&BufferDescriptor {
        label: Some("ray tracing proof instance readback"),
        size: u64::from(pixel_count) * 4,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    // Step 3: The layout the WGSL stages declare, and the push block as
    // immediate data.
    let bind_group_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("ray tracing proof bind group layout"),
        entries: &[
            BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::RAY_GENERATION,
                ty: BindingType::AccelerationStructure {
                    vertex_return: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 1,
                visibility: ShaderStages::RAY_GENERATION,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: false },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 2,
                visibility: ShaderStages::RAY_GENERATION,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: false },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 3,
                visibility: ShaderStages::RAY_GENERATION,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: false },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    });
    let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("ray tracing proof pipeline layout"),
        bind_group_layouts: &[Some(&bind_group_layout)],
        immediate_size: IMMEDIATE_SIZE_BYTES,
    });

    // Step 4: The pipeline, from the three WGSL stages.
    let raygen = wgsl_module(&device, "ray tracing proof ray generation", WGSL_RAYGEN);
    let miss = wgsl_module(&device, "ray tracing proof miss", WGSL_MISS);
    let closest_hit = wgsl_module(&device, "ray tracing proof closest hit", WGSL_CLOSEST_HIT);
    let pipeline = device.create_ray_tracing_pipeline(&RayTracingPipelineDescriptor {
        label: Some("ray tracing proof pipeline"),
        layout: Some(&pipeline_layout),
        ray_generation: stage(&raygen, "raygen_main"),
        miss: stage(&miss, "miss_main"),
        intersections: &[RayTracingIntersectionDescriptor::Triangle {
            closest_hit: stage(&closest_hit, "closesthit_main"),
            any_hit: None,
        }],
        max_recursion_depth: 1,
        cache: None,
    });

    // Step 5: Build the structures, then dispatch and read the three buffers
    // back. The build goes in its own submission: a top level structure has to
    // be built before anything traces against it.
    let push_constants = push_block();
    assert_eq!(
        std::mem::size_of::<ShadowPushConstants>(),
        IMMEDIATE_SIZE_BYTES as usize,
        "the block the layout declares is the block the shader reads"
    );
    let mut build_encoder = device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("ray tracing proof build"),
    });
    build_encoder.build_acceleration_structures(
        &[BlasBuildEntry {
            blas: &blas,
            geometry: BlasGeometries::TriangleGeometries(vec![BlasTriangleGeometry {
                size: &geometry_size_descriptor,
                vertex_buffer: &vertex_buffer,
                first_vertex: 0,
                vertex_stride: std::mem::size_of::<[f32; 3]>() as u64,
                index_buffer: Some(&index_buffer),
                first_index: Some(0),
                transform_buffer: None,
                transform_buffer_offset: None,
            }]),
        }],
        std::slice::from_ref(&tlas),
    );
    queue.submit(std::iter::once(build_encoder.finish()));
    // The structures have to exist before anything traces against them, and the
    // build is a device operation rather than a queued draw, so wait for it.
    device
        .poll(PollType::Wait {
            submission_index: None,
            timeout: None,
        })
        .expect("the queue reaches idle after the structures are built");

    let bind_group = device.create_bind_group(&BindGroupDescriptor {
        label: Some("ray tracing proof bind group"),
        layout: &bind_group_layout,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::AccelerationStructure(&tlas),
            },
            BindGroupEntry {
                binding: 1,
                resource: mask.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 2,
                resource: seen_custom_data.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 3,
                resource: seen_instance.as_entire_binding(),
            },
        ],
    });

    let mut dispatch_encoder = device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("ray tracing proof encoder"),
    });
    {
        let mut ray_tracing_pass =
            dispatch_encoder.begin_ray_tracing_pass(&RayTracingPassDescriptor {
                label: Some("ray tracing proof dispatch"),
            });
        ray_tracing_pass.set_pipeline(&pipeline);
        ray_tracing_pass.set_bind_group(0, &bind_group, &[]);
        ray_tracing_pass.set_immediates(0, bytemuck::bytes_of(&push_constants));
        ray_tracing_pass.trace_rays(MASK_WIDTH_PIXELS, MASK_HEIGHT_PIXELS, 1);
    }
    let buffer_size_bytes = u64::from(pixel_count) * 4;
    dispatch_encoder.copy_buffer_to_buffer(&mask, 0, &mask_readback, 0, buffer_size_bytes);
    dispatch_encoder.copy_buffer_to_buffer(
        &seen_custom_data,
        0,
        &custom_data_readback,
        0,
        buffer_size_bytes,
    );
    dispatch_encoder.copy_buffer_to_buffer(
        &seen_instance,
        0,
        &instance_readback,
        0,
        buffer_size_bytes,
    );
    queue.submit(std::iter::once(dispatch_encoder.finish()));

    let visibility: Vec<f32> = read_back_f32(&device, &mask_readback, pixel_count);
    let custom_data: Vec<u32> = read_back_u32(&device, &custom_data_readback, pixel_count);
    let instance_indices: Vec<u32> = read_back_u32(&device, &instance_readback, pixel_count);

    if let Some(error) = pollster::block_on(error_scope.pop()) {
        panic!("wgpu reported a validation error during the proof: {error}");
    }

    // Step 6: What the pipeline did. Every pixel carries the value the miss
    // stage writes, and none is blocked: the dispatch, the shader binding table
    // and the miss path all run, but no ray reaches the triangles in either
    // structure. The test asserts that state, so a wgpu release that starts
    // reporting hits turns it red and tells the port it can go ahead.
    let blocked_pixel_count = visibility
        .iter()
        .filter(|pixel_visibility| **pixel_visibility < 0.5)
        .count();
    let missed_pixel_count = visibility
        .iter()
        .filter(|pixel_visibility| (**pixel_visibility - MISS_VALUE).abs() < f32::EPSILON)
        .count();
    eprintln!(
        "the WGSL pipeline dispatched {} rays: {missed_pixel_count} wrote the miss value and \
         {blocked_pixel_count} were blocked",
        visibility.len()
    );
    assert_eq!(
        missed_pixel_count,
        visibility.len(),
        "every ray reached the miss stage, so the dispatch and its table work: {visibility:?}"
    );
    assert_eq!(
        blocked_pixel_count, 0,
        "a ray was blocked, so wgpu now hits the geometry and the port can go ahead: {visibility:?}"
    );

    // Step 7: Recorded for the item, not asserted: the hitting stage was never
    // reached, so nothing here answers which built-in carries an instance's
    // data. `seen_custom_data` and `seen_instance` keep the values the ray
    // generation stage wrote before tracing.
    eprintln!(
        "the hitting stage never ran: custom_data stayed {:?}, instance stayed {:?}",
        custom_data.first(),
        instance_indices.first()
    );
}

/// Reads a buffer of `f32` values back and returns them.
fn read_back_f32(device: &wgpu::Device, buffer: &wgpu::Buffer, element_count: u32) -> Vec<f32> {
    let slice = buffer.slice(..);
    slice.map_async(MapMode::Read, |_| {});
    device
        .poll(PollType::Wait {
            submission_index: None,
            timeout: None,
        })
        .expect("the queue reaches idle");
    let buffer_contents: Vec<f32> =
        bytemuck::cast_slice(&slice.get_mapped_range().expect("mapped"))
            .iter()
            .copied()
            .take(element_count as usize)
            .collect();
    buffer.unmap();
    buffer_contents
}

/// Reads a buffer of `u32` values back and returns them.
fn read_back_u32(device: &wgpu::Device, buffer: &wgpu::Buffer, element_count: u32) -> Vec<u32> {
    let slice = buffer.slice(..);
    slice.map_async(MapMode::Read, |_| {});
    device
        .poll(PollType::Wait {
            submission_index: None,
            timeout: None,
        })
        .expect("the queue reaches idle");
    let buffer_contents: Vec<u32> =
        bytemuck::cast_slice(&slice.get_mapped_range().expect("mapped"))
            .iter()
            .copied()
            .take(element_count as usize)
            .collect();
    buffer.unmap();
    buffer_contents
}
