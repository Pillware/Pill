//! The temporal accumulation compute pipelines and their parameters.
//!
//! # Responsibilities
//!
//! - Build the wgpu compute pipelines (shadow, indirect and reflection
//!   accumulation and their spatial filters) from the WGSL shader and their
//!   bind group layouts ([`TemporalPipelines`]).
//! - Define [`TemporalParams`], the uniform block one dispatch reads.
//! - Name the reset modes the uniform carries.
//!
//! # Design
//!
//! The raw ray tracing passes dispatch through Vulkan, but the temporal pass
//! only reads and writes wgpu storage buffers, so it is an ordinary wgpu
//! compute pass recorded into the main frame encoder after the provider's
//! commands and before the raster rendering chain. The WGSL shader is compiled when the
//! renderer first records a temporal pass, so a build without ray tracing
//! never touches it.

// Current crate
use crate::gpu::layout_entries::{storage_buffer_entry, uniform_buffer_entry};
use crate::gpu::uniform_buffer::create_uniform_buffer_with_contents;

// =============================================================================
// Constants
// =============================================================================

/// The temporal compute shader.
const TEMPORAL_SHADER: &str = include_str!("../../../res/shaders/raytracing/temporal_compute.wgsl");

/// The reset mode that leaves history alone.
pub(crate) const RESET_MODE_NONE: u32 = 0;
/// The reset mode that rejects history for every pixel.
pub(crate) const RESET_MODE_FULL: u32 = 1;
/// The reset mode that caps the history length low after a relight.
pub(crate) const RESET_MODE_RELIGHT: u32 = 2;

/// The longest history a converged pixel keeps.
#[allow(dead_code)]
pub(crate) const HISTORY_LENGTH_MAXIMUM: u32 = 64;
/// The history cap after a relight.
pub(crate) const HISTORY_LENGTH_RELIGHT_CAP: u32 = 4;

// =============================================================================
// Parameters
// =============================================================================

/// The uniform block the temporal shader reads for one dispatch.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct TemporalParams {
    /// Surface width in pixels.
    pub(crate) width: u32,
    /// Surface height in pixels.
    pub(crate) height: u32,
    /// Weight of the new frame.
    pub(crate) feedback: f32,
    /// One of the reset modes.
    pub(crate) reset_mode: u32,
    /// The history length cap after a relight.
    pub(crate) history_cap: u32,
    /// Which casting lights this frame traced.
    pub(crate) traced_mask: u32,
    /// Which directional lights cast shadows at all.
    pub(crate) casting_mask: u32,
    /// Spatial filter radius in pixels; zero copies.
    pub(crate) denoise_radius: u32,
}

impl TemporalParams {
    /// Builds the block for one surface and one reset mode.
    pub(crate) fn new(surface_size: (u32, u32), feedback: f32, reset_mode: u32) -> Self {
        Self {
            width: surface_size.0.max(1),
            height: surface_size.1.max(1),
            feedback: feedback.clamp(0.02, 1.0),
            reset_mode,
            history_cap: HISTORY_LENGTH_RELIGHT_CAP,
            traced_mask: 0xFFFF_FFFF,
            casting_mask: 0xFFFF_FFFF,
            denoise_radius: 0,
        }
    }

    /// Sets which lights cast and which this frame traces.
    pub(crate) fn with_shadow_lights(mut self, traced_mask: u32, casting_mask: u32) -> Self {
        self.traced_mask = traced_mask;
        self.casting_mask = casting_mask;
        self
    }

    /// Sets the spatial filter radius.
    pub(crate) fn with_denoise_radius(mut self, denoise_radius: u32) -> Self {
        self.denoise_radius = denoise_radius;
        self
    }
}

// =============================================================================
// Pipelines
// =============================================================================

/// The temporal compute pipelines and the layouts their bind groups follow.
pub(crate) struct TemporalPipelines {
    /// The shadow accumulation layout.
    shadow_layout: wgpu::BindGroupLayout,
    /// The indirect accumulation layout.
    indirect_layout: wgpu::BindGroupLayout,
    /// The shadow accumulation pipeline.
    shadow_pipeline: wgpu::ComputePipeline,
    /// The indirect accumulation pipeline.
    indirect_pipeline: wgpu::ComputePipeline,
    /// The shadow spatial filter layout.
    spatial_shadow_layout: wgpu::BindGroupLayout,
    /// The indirect spatial filter layout.
    spatial_indirect_layout: wgpu::BindGroupLayout,
    /// The shadow spatial filter pipeline.
    spatial_shadow_pipeline: wgpu::ComputePipeline,
    /// The indirect spatial filter pipeline.
    spatial_indirect_pipeline: wgpu::ComputePipeline,
    /// The reflection history layout.
    reflection_layout: wgpu::BindGroupLayout,
    /// The reflection history pipeline.
    reflection_pipeline: wgpu::ComputePipeline,
    /// The reflection spatial filter layout.
    spatial_reflection_layout: wgpu::BindGroupLayout,
    /// The reflection spatial filter pipeline.
    spatial_reflection_pipeline: wgpu::ComputePipeline,
}

impl TemporalPipelines {
    /// Builds both pipelines on `device`.
    ///
    /// # Errors
    ///
    /// Returns the wgpu error description when the shader or a pipeline cannot
    /// be created.
    pub(crate) fn new(device: &wgpu::Device) -> Result<Self, String> {
        let shader_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("temporal_compute"),
            source: wgpu::ShaderSource::Wgsl(TEMPORAL_SHADER.into()),
        });

        let uniform_layout_entry =
            |binding: u32| uniform_buffer_entry(binding, wgpu::ShaderStages::COMPUTE);
        let storage_layout_entry = |binding: u32, read_only: bool| {
            storage_buffer_entry(binding, wgpu::ShaderStages::COMPUTE, read_only)
        };

        // Shared bindings: 0 params, 1 geometry, 2 surface, 3 previous, 4
        // lengths in, 5 lengths out.
        let mut shadow_entries = vec![
            uniform_layout_entry(0),
            storage_layout_entry(1, true),
            storage_layout_entry(2, true),
            storage_layout_entry(3, true),
            storage_layout_entry(4, true),
            storage_layout_entry(5, false),
        ];
        shadow_entries.extend([
            storage_layout_entry(6, true),
            storage_layout_entry(7, true),
            storage_layout_entry(8, false),
        ]);
        let shadow_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("temporal_shadow_layout"),
            entries: &shadow_entries,
        });
        let shadow_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("temporal_shadow_pipeline_layout"),
                bind_group_layouts: &[Some(&shadow_layout)],
                immediate_size: 0,
            });
        let shadow_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("temporal_shadow_pipeline"),
            layout: Some(&shadow_pipeline_layout),
            module: &shader_module,
            entry_point: Some("shadow_main"),
            compilation_options: Default::default(),
            cache: None,
        });

        let mut indirect_entries = vec![
            uniform_layout_entry(0),
            storage_layout_entry(1, true),
            storage_layout_entry(2, true),
            storage_layout_entry(3, true),
            storage_layout_entry(4, true),
            storage_layout_entry(5, false),
        ];
        indirect_entries.extend([
            storage_layout_entry(12, true),
            storage_layout_entry(14, true),
            storage_layout_entry(15, false),
        ]);
        let indirect_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("temporal_indirect_layout"),
            entries: &indirect_entries,
        });
        let indirect_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("temporal_indirect_pipeline_layout"),
                bind_group_layouts: &[Some(&indirect_layout)],
                immediate_size: 0,
            });
        let indirect_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("temporal_indirect_pipeline"),
            layout: Some(&indirect_pipeline_layout),
            module: &shader_module,
            entry_point: Some("indirect_main"),
            compilation_options: Default::default(),
            cache: None,
        });

        let spatial_shadow_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("spatial_shadow_layout"),
                entries: &[
                    uniform_layout_entry(0),
                    storage_layout_entry(20, true),
                    storage_layout_entry(21, true),
                    storage_layout_entry(22, true),
                    storage_layout_entry(23, false),
                    storage_layout_entry(24, true),
                ],
            });
        let spatial_shadow_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("spatial_shadow_pipeline_layout"),
                bind_group_layouts: &[Some(&spatial_shadow_layout)],
                immediate_size: 0,
            });
        let spatial_shadow_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("spatial_shadow_pipeline"),
                layout: Some(&spatial_shadow_pipeline_layout),
                module: &shader_module,
                entry_point: Some("spatial_shadow_main"),
                compilation_options: Default::default(),
                cache: None,
            });

        let spatial_indirect_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("spatial_indirect_layout"),
                entries: &[
                    uniform_layout_entry(0),
                    storage_layout_entry(30, true),
                    storage_layout_entry(31, true),
                    storage_layout_entry(32, true),
                    storage_layout_entry(33, false),
                    storage_layout_entry(35, true),
                ],
            });
        let spatial_indirect_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("spatial_indirect_pipeline_layout"),
                bind_group_layouts: &[Some(&spatial_indirect_layout)],
                immediate_size: 0,
            });
        let spatial_indirect_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("spatial_indirect_pipeline"),
                layout: Some(&spatial_indirect_pipeline_layout),
                module: &shader_module,
                entry_point: Some("spatial_indirect_main"),
                compilation_options: Default::default(),
                cache: None,
            });

        let reflection_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("temporal_reflection_layout"),
            entries: &[
                uniform_layout_entry(0),
                storage_layout_entry(1, true),
                storage_layout_entry(2, true),
                storage_layout_entry(3, true),
                storage_layout_entry(4, true),
                storage_layout_entry(5, false),
                storage_layout_entry(40, true),
                storage_layout_entry(41, true),
                storage_layout_entry(42, false),
            ],
        });
        let reflection_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("temporal_reflection_pipeline_layout"),
                bind_group_layouts: &[Some(&reflection_layout)],
                immediate_size: 0,
            });
        let reflection_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("temporal_reflection_pipeline"),
                layout: Some(&reflection_pipeline_layout),
                module: &shader_module,
                entry_point: Some("reflection_main"),
                compilation_options: Default::default(),
                cache: None,
            });

        let spatial_reflection_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("spatial_reflection_layout"),
                entries: &[
                    uniform_layout_entry(0),
                    storage_layout_entry(50, true),
                    storage_layout_entry(51, true),
                    storage_layout_entry(52, true),
                    storage_layout_entry(53, false),
                    storage_layout_entry(54, true),
                ],
            });
        let spatial_reflection_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("spatial_reflection_pipeline_layout"),
                bind_group_layouts: &[Some(&spatial_reflection_layout)],
                immediate_size: 0,
            });
        let spatial_reflection_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("spatial_reflection_pipeline"),
                layout: Some(&spatial_reflection_pipeline_layout),
                module: &shader_module,
                entry_point: Some("spatial_reflection_main"),
                compilation_options: Default::default(),
                cache: None,
            });

        Ok(Self {
            shadow_layout,
            indirect_layout,
            shadow_pipeline,
            indirect_pipeline,
            spatial_shadow_layout,
            spatial_indirect_layout,
            spatial_shadow_pipeline,
            spatial_indirect_pipeline,
            reflection_layout,
            reflection_pipeline,
            spatial_reflection_layout,
            spatial_reflection_pipeline,
        })
    }

    /// Creates the shadow dispatch's bind group.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn shadow_bind_group(
        &self,
        device: &wgpu::Device,
        params: &wgpu::Buffer,
        geometry: &wgpu::Buffer,
        surface: &wgpu::Buffer,
        previous: &wgpu::Buffer,
        lengths_prev: &wgpu::Buffer,
        lengths_out: &wgpu::Buffer,
        current_shadow: &wgpu::Buffer,
        history_prev: &wgpu::Buffer,
        history_out: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        fn bind_group_entry<'a>(
            binding: u32,
            buffer: &'a wgpu::Buffer,
        ) -> wgpu::BindGroupEntry<'a> {
            wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            }
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("temporal_shadow_bind_group"),
            layout: &self.shadow_layout,
            entries: &[
                bind_group_entry(0, params),
                bind_group_entry(1, geometry),
                bind_group_entry(2, surface),
                bind_group_entry(3, previous),
                bind_group_entry(4, lengths_prev),
                bind_group_entry(5, lengths_out),
                bind_group_entry(6, current_shadow),
                bind_group_entry(7, history_prev),
                bind_group_entry(8, history_out),
            ],
        })
    }

    /// Creates the indirect dispatch's bind group.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn indirect_bind_group(
        &self,
        device: &wgpu::Device,
        params: &wgpu::Buffer,
        geometry: &wgpu::Buffer,
        surface: &wgpu::Buffer,
        previous: &wgpu::Buffer,
        lengths_prev: &wgpu::Buffer,
        lengths_out: &wgpu::Buffer,
        raw_indirect: &wgpu::Buffer,
        history_prev: &wgpu::Buffer,
        history_out: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        fn bind_group_entry<'a>(
            binding: u32,
            buffer: &'a wgpu::Buffer,
        ) -> wgpu::BindGroupEntry<'a> {
            wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            }
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("temporal_indirect_bind_group"),
            layout: &self.indirect_layout,
            entries: &[
                bind_group_entry(0, params),
                bind_group_entry(1, geometry),
                bind_group_entry(2, surface),
                bind_group_entry(3, previous),
                bind_group_entry(4, lengths_prev),
                bind_group_entry(5, lengths_out),
                bind_group_entry(12, raw_indirect),
                bind_group_entry(14, history_prev),
                bind_group_entry(15, history_out),
            ],
        })
    }

    /// Creates the shadow spatial filter's bind group.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spatial_shadow_bind_group(
        &self,
        device: &wgpu::Device,
        params: &wgpu::Buffer,
        geometry: &wgpu::Buffer,
        surface: &wgpu::Buffer,
        history_in: &wgpu::Buffer,
        shadow_out: &wgpu::Buffer,
        lengths: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        fn bind_group_entry<'a>(
            binding: u32,
            buffer: &'a wgpu::Buffer,
        ) -> wgpu::BindGroupEntry<'a> {
            wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            }
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spatial_shadow_bind_group"),
            layout: &self.spatial_shadow_layout,
            entries: &[
                bind_group_entry(0, params),
                bind_group_entry(20, geometry),
                bind_group_entry(21, surface),
                bind_group_entry(22, history_in),
                bind_group_entry(23, shadow_out),
                bind_group_entry(24, lengths),
            ],
        })
    }

    /// Creates the indirect spatial filter's bind group.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spatial_indirect_bind_group(
        &self,
        device: &wgpu::Device,
        params: &wgpu::Buffer,
        geometry: &wgpu::Buffer,
        surface: &wgpu::Buffer,
        history_in: &wgpu::Buffer,
        indirect_out: &wgpu::Buffer,
        lengths: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        fn bind_group_entry<'a>(
            binding: u32,
            buffer: &'a wgpu::Buffer,
        ) -> wgpu::BindGroupEntry<'a> {
            wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            }
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spatial_indirect_bind_group"),
            layout: &self.spatial_indirect_layout,
            entries: &[
                bind_group_entry(0, params),
                bind_group_entry(30, geometry),
                bind_group_entry(31, surface),
                bind_group_entry(32, history_in),
                bind_group_entry(33, indirect_out),
                bind_group_entry(35, lengths),
            ],
        })
    }

    /// Records the shadow accumulation dispatch into `encoder`.
    pub(crate) fn record_shadow(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        shadow_bind_group: &wgpu::BindGroup,
        surface_size: (u32, u32),
    ) {
        let workgroup_count_x = surface_size.0.max(1).div_ceil(8);
        let workgroup_count_y = surface_size.1.max(1).div_ceil(8);
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("temporal shadow pass"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.shadow_pipeline);
        pass.set_bind_group(0, shadow_bind_group, &[]);
        pass.dispatch_workgroups(workgroup_count_x, workgroup_count_y, 1);
    }

    /// Records the indirect accumulation dispatch into `encoder`.
    pub(crate) fn record_indirect(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        indirect_bind_group: &wgpu::BindGroup,
        surface_size: (u32, u32),
    ) {
        let workgroup_count_x = surface_size.0.max(1).div_ceil(8);
        let workgroup_count_y = surface_size.1.max(1).div_ceil(8);
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("temporal indirect pass"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.indirect_pipeline);
        pass.set_bind_group(0, indirect_bind_group, &[]);
        pass.dispatch_workgroups(workgroup_count_x, workgroup_count_y, 1);
    }

    /// Creates the reflection history dispatch's bind group.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn reflection_bind_group(
        &self,
        device: &wgpu::Device,
        params: &wgpu::Buffer,
        geometry: &wgpu::Buffer,
        surface: &wgpu::Buffer,
        previous: &wgpu::Buffer,
        lengths_prev: &wgpu::Buffer,
        lengths_out: &wgpu::Buffer,
        raw_reflection: &wgpu::Buffer,
        history_prev: &wgpu::Buffer,
        history_out: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        fn bind_group_entry<'a>(
            binding: u32,
            buffer: &'a wgpu::Buffer,
        ) -> wgpu::BindGroupEntry<'a> {
            wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            }
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("temporal_reflection_bind_group"),
            layout: &self.reflection_layout,
            entries: &[
                bind_group_entry(0, params),
                bind_group_entry(1, geometry),
                bind_group_entry(2, surface),
                bind_group_entry(3, previous),
                bind_group_entry(4, lengths_prev),
                bind_group_entry(5, lengths_out),
                bind_group_entry(40, raw_reflection),
                bind_group_entry(41, history_prev),
                bind_group_entry(42, history_out),
            ],
        })
    }

    /// Records the reflection history dispatch into `encoder`.
    pub(crate) fn record_reflection(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        bind_group: &wgpu::BindGroup,
        surface_size: (u32, u32),
    ) {
        let workgroup_count_x = surface_size.0.max(1).div_ceil(8);
        let workgroup_count_y = surface_size.1.max(1).div_ceil(8);
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("temporal reflection pass"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.reflection_pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.dispatch_workgroups(workgroup_count_x, workgroup_count_y, 1);
    }

    /// Records the shadow spatial filter dispatch into `encoder`.
    pub(crate) fn record_spatial_shadow(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        bind_group: &wgpu::BindGroup,
        surface_size: (u32, u32),
    ) {
        let workgroup_count_x = surface_size.0.max(1).div_ceil(8);
        let workgroup_count_y = surface_size.1.max(1).div_ceil(8);
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("spatial shadow pass"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.spatial_shadow_pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.dispatch_workgroups(workgroup_count_x, workgroup_count_y, 1);
    }

    /// Records the indirect spatial filter dispatch into `encoder`.
    pub(crate) fn record_spatial_indirect(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        bind_group: &wgpu::BindGroup,
        surface_size: (u32, u32),
    ) {
        let workgroup_count_x = surface_size.0.max(1).div_ceil(8);
        let workgroup_count_y = surface_size.1.max(1).div_ceil(8);
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("spatial indirect pass"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.spatial_indirect_pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.dispatch_workgroups(workgroup_count_x, workgroup_count_y, 1);
    }

    /// Creates the reflection spatial filter's bind group.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spatial_reflection_bind_group(
        &self,
        device: &wgpu::Device,
        params: &wgpu::Buffer,
        geometry: &wgpu::Buffer,
        surface: &wgpu::Buffer,
        history_in: &wgpu::Buffer,
        reflection_out: &wgpu::Buffer,
        lengths: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        fn bind_group_entry<'a>(
            binding: u32,
            buffer: &'a wgpu::Buffer,
        ) -> wgpu::BindGroupEntry<'a> {
            wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            }
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spatial_reflection_bind_group"),
            layout: &self.spatial_reflection_layout,
            entries: &[
                bind_group_entry(0, params),
                bind_group_entry(50, geometry),
                bind_group_entry(51, surface),
                bind_group_entry(52, history_in),
                bind_group_entry(53, reflection_out),
                bind_group_entry(54, lengths),
            ],
        })
    }

    /// Records the reflection spatial filter dispatch into `encoder`.
    pub(crate) fn record_spatial_reflection(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        bind_group: &wgpu::BindGroup,
        surface_size: (u32, u32),
    ) {
        let workgroup_count_x = surface_size.0.max(1).div_ceil(8);
        let workgroup_count_y = surface_size.1.max(1).div_ceil(8);
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("spatial reflection pass"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.spatial_reflection_pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.dispatch_workgroups(workgroup_count_x, workgroup_count_y, 1);
    }

    /// Creates the per-surface uniform buffer holding one dispatch's params.
    pub(crate) fn create_temporal_params_buffer(device: &wgpu::Device) -> wgpu::Buffer {
        create_uniform_buffer_with_contents(
            device,
            "temporal_params",
            bytemuck::bytes_of(&TemporalParams::new((1, 1), 0.1, RESET_MODE_NONE)),
        )
    }
}
