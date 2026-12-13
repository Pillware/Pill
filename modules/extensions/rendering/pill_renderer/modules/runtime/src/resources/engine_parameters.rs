//! The engine-wide uniform blocks a pass may read.
//!
//! # Responsibilities
//!
//! - Re-export the layouts the GPU reads ([`EngineParametersData`],
//!   [`FogParametersData`]) and hold the CPU-side copies the renderer updates
//!   every frame, so both carry the same values.
//! - Own the uniform buffers that carry those values and the frame's lights,
//!   together with their bind group layout and bind group ([`EngineParameters`]).
//!
//! # Design
//!
//! One instance lives on the renderer and is refilled once for each surface
//! frame. [`EngineParameters::update`] rewrites every buffer, so the CPU copies
//! and the GPU buffers always match and no code has to track which fields
//! changed.
//!
//! The bindings follow the HLSL header in the shared shader crate
//! (`res/shaders/common_shaders/include/common.hlsl`): the engine values at
//! binding 0 (frame size and time), the frame's lights at binding 1, and the fog
//! at binding 2. Every lit shader already binds this group, so a shader that
//! reads any of them needs no group of its own.

// External crates
use pill_renderer_api::lights::LightBlock;
use wgpu::util::DeviceExt;

/// The engine-wide uniform block a pass may read, in its GPU layout.
///
/// The layout and the code that fills it live in the shared shader crate
/// ([`pill_rendering_shaders::layouts::EngineBlock`]), next to the HLSL header
/// that declares it, because both renderers read the same bytes. This module
/// owns the buffer that carries them.
pub use pill_rendering_shaders::layouts::EngineBlock as EngineParametersData;
/// The fog block a pass reads, in its GPU layout.
pub use pill_rendering_shaders::layouts::FogBlock as FogParametersData;

// =============================================================================
// Engine Parameters
// =============================================================================

/// The engine parameters as the renderer owns them: the values, the buffers
/// they are uploaded to, and the bindings that expose them.
///
/// Built once when the renderer starts and refilled every frame through
/// [`update`](EngineParameters::update). Every pass that reads engine
/// parameters binds this one group, so all of them see the same fog and frame
/// state.
#[derive(Debug)]
pub struct EngineParameters {
    /// The values currently held in the buffer, kept CPU-side so `update` can
    /// rewrite the buffer.
    pub parameters_data: EngineParametersData,
    /// Uniform buffer holding one [`EngineParametersData`], bound at binding 0
    /// of the group below.
    pub parameters_uniform_buffer: wgpu::Buffer,
    /// The frame's lights, kept CPU-side so `update` can rewrite their buffer.
    pub lights_data: LightBlock,
    /// The bytes of `lights_data`, written by the block itself. They are kept
    /// between frames so the buffer is not allocated again.
    light_block_bytes: Vec<u8>,
    /// Uniform buffer holding one `LightBlock`, bound at binding 1 of the group
    /// below.
    pub lights_uniform_buffer: wgpu::Buffer,
    /// The fog this frame draws, kept CPU-side so `update` can rewrite its
    /// buffer.
    pub fog_data: FogParametersData,
    /// Uniform buffer holding one [`FogParametersData`], bound at binding 2 of
    /// the group below.
    pub fog_uniform_buffer: wgpu::Buffer,
    /// The bind group layout a pipeline must declare for the engine group, so
    /// the one group below works for every pass that reads these values.
    pub bind_group_layout: wgpu::BindGroupLayout,
    /// The group binding every buffer, built from the layout above.
    pub bind_group: wgpu::BindGroup,
}

impl EngineParameters {
    /// Creates the uniform buffers, their bind group layout and the bind group,
    /// all holding zero values.
    ///
    /// A pipeline that reads engine parameters must be built against
    /// [`bind_group_layout`](EngineParameters::bind_group_layout), which is
    /// what makes this one group bindable by every pass.
    pub fn new(device: &wgpu::Device) -> Self {
        let parameters_data = EngineParametersData::new();
        let lights_data = LightBlock::new();
        let fog_data = FogParametersData::new();

        let parameters_uniform_buffer =
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("engine_parameters_buffer"),
                contents: bytemuck::cast_slice(&[parameters_data]),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });
        let mut light_block_bytes = Vec::new();
        lights_data.write_bytes(&mut light_block_bytes);
        let lights_uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("engine_lights_buffer"),
            contents: &light_block_bytes,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let fog_uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("engine_fog_buffer"),
            contents: bytemuck::cast_slice(&[fog_data]),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let uniform_binding_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("engine_parameters_bind_group_layout"),
            entries: &[
                uniform_binding_entry(0), // (set = 0, binding = 0): the engine values
                uniform_binding_entry(1), // (set = 0, binding = 1): the frame's lights
                uniform_binding_entry(2), // (set = 0, binding = 2): the frame's fog
            ],
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            layout: &bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: parameters_uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: lights_uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: fog_uniform_buffer.as_entire_binding(),
                },
            ],
            label: Some("engine_parameters_bind_group"),
        });

        Self {
            parameters_data,
            parameters_uniform_buffer,
            lights_data,
            light_block_bytes: Vec::new(),
            lights_uniform_buffer,
            fog_data,
            fog_uniform_buffer,
            bind_group_layout,
            bind_group,
        }
    }

    /// Refills every buffer with one frame's values.
    ///
    /// The surface size comes in as pixels, and the block's `update` turns it
    /// into the form the shaders read. The writes are queued before any command
    /// buffer submitted after them, so every pass recorded later in the frame
    /// sees the new values.
    pub fn update(
        &mut self,
        queue: &wgpu::Queue,
        fog_density: f32,
        fog_color: [f32; 3],
        frame_size: [u32; 2],
        time: [f32; 4],
        lights: &LightBlock,
    ) {
        self.parameters_data.update(frame_size, time);
        queue.write_buffer(
            &self.parameters_uniform_buffer,
            0,
            bytemuck::cast_slice(&[self.parameters_data]),
        );
        self.lights_data = *lights;
        self.lights_data.write_bytes(&mut self.light_block_bytes);
        queue.write_buffer(&self.lights_uniform_buffer, 0, &self.light_block_bytes);
        self.fog_data = FogParametersData::with_color_and_density(fog_color, fog_density);
        queue.write_buffer(
            &self.fog_uniform_buffer,
            0,
            bytemuck::cast_slice(&[self.fog_data]),
        );
    }
}
