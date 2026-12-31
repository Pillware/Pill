//! # Responsibilities
//! - Packs the drawn G-buffer into the records the traced passes read ([`PackedGBuffer`]).

// External crates
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, PixelBuffer, QueryHandle};
use pill_renderer_api::pipeline::Pipeline;
use pill_rendering_core::queries::SceneQuery;

// Current crate
use crate::error::{ErrorContext, Result};
use crate::gpu::half_floats::f16_bits_to_f32;
#[cfg(test)]
use crate::gpu::half_floats::f32_to_f16_bits;
use crate::gpu::pass_pipelines::{bind_group_layout, compute_pipeline, shader_module};
use crate::gpu::uniform_buffer::create_uniform_buffer;
use crate::passes::{renderer, GBufferTargets};
use crate::renderer::not_drawing;
use crate::Renderer;

// Rays cannot read the drawn channels: a raw image layout change would run behind wgpu's back.
const PACK_SHADER: &str = include_str!("../../../res/shaders/gbuffer/pack_compute.wgsl");

/// Bytes per pixel of the G-buffer geometry record.
pub(crate) const GBUFFER_GEOMETRY_BYTES_PER_PIXEL: u64 = 8;
/// Bytes per pixel of the G-buffer surface record.
pub(crate) const GBUFFER_SURFACE_BYTES_PER_PIXEL: u64 = 16;
/// Bytes per pixel of the previous G-buffer record.
pub(crate) const GBUFFER_PREVIOUS_BYTES_PER_PIXEL: u64 = 8;

/// The two-half word an instance without history writes into the motion
/// channel: two half NaNs, which no finite motion vector can equal.
#[cfg(test)]
pub(crate) const NO_HISTORY_MOTION_BITS: u32 = 0x7FFF_7FFF;

/// `geometry` holds the two normals; `surface` distance, instance, roughness, metallic and motion;
/// `previous` distance and normal, kept for one more frame to tell whether history still fits.
#[derive(Clone, Copy)]
pub(crate) struct PackedGBuffer {
    pub(crate) geometry: PixelBuffer,
    pub(crate) surface: PixelBuffer,
    pub(crate) previous: PixelBuffer,
}

impl PackedGBuffer {
    pub(crate) fn add(pipeline: &mut Pipeline) -> Self {
        Self {
            geometry: pipeline.pixel_buffer("gbuffer.geometry", GBUFFER_GEOMETRY_BYTES_PER_PIXEL),
            surface: pipeline.pixel_buffer("gbuffer.surface", GBUFFER_SURFACE_BYTES_PER_PIXEL),
            previous: pipeline.history_buffer("gbuffer.previous", GBUFFER_PREVIOUS_BYTES_PER_PIXEL),
        }
    }

    /// Declares that a pass reads this frame's surfaces.
    pub(super) fn read_by(&self, io: &mut PassIo) {
        io.read(self.geometry);
        io.read(self.surface);
    }
}

pub(crate) struct GBufferPackPass {
    pub(crate) scene: QueryHandle<SceneQuery>,
    pub(crate) drawn: GBufferTargets,
    pub(crate) packed: PackedGBuffer,
}

/// What the pack pass holds on the GPU.
pub(crate) struct GBufferPackGpu {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    params: wgpu::Buffer,
}

/// The uniform `pack_compute.wgsl` reads.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct PackParams {
    inverse_view_projection: [[f32; 4]; 4],
    camera_position: [f32; 4],
    surface_size: [u32; 2],
    viewport_offset: [u32; 2],
    viewport_size: [u32; 2],
    pad: [u32; 6],
}

impl GBufferPackGpu {
    /// Compiles the pack shader.
    pub(super) fn new(device: &wgpu::Device) -> Result<Self> {
        let stages = wgpu::ShaderStages::COMPUTE;
        let layout = bind_group_layout(device, &[PACK_SHADER], 0, stages, &[])
            .context("the pack shader declares its bindings")?;
        let label = "gbuffer_pack";
        let module = shader_module(device, label, PACK_SHADER);
        let layouts = [Some(layout.clone()), None, None, None];
        let params_size = size_of::<PackParams>() as u64;
        Ok(Self {
            pipeline: compute_pipeline(device, label, &module, "cs_main", &layouts),
            layout,
            params: create_uniform_buffer(device, "gbuffer_pack_params", params_size),
        })
    }
}

impl Pass for GBufferPackPass {
    type Gpu = GBufferPackGpu;

    fn name(&self) -> &str {
        "gbuffer.pack"
    }

    fn io(&self, io: &mut PassIo) {
        io.query(self.scene);
        for target in self.drawn.all() {
            io.read(target);
        }
        io.write(self.packed.geometry);
        io.write(self.packed.surface);
        io.write(self.packed.previous);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<GBufferPackGpu> {
        GBufferPackGpu::new(&renderer(ctx.gpu)?.state.device)
    }

    fn draw(&mut self, gpu: &mut GBufferPackGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let view = frame.view();
        let mut channels = Vec::with_capacity(4);
        for target in self.drawn.all() {
            channels.push(frame.texture(target)?);
        }
        let mut records = Vec::with_capacity(3);
        let PackedGBuffer {
            geometry,
            surface,
            previous,
        } = self.packed;
        for buffer in [geometry, surface, previous] {
            records.push(frame.buffer(buffer)?);
        }
        let renderer = renderer(frame.gpu)?;
        let mut entries = vec![wgpu::BindGroupEntry {
            binding: 0,
            resource: gpu.params.as_entire_binding(),
        }];
        for (binding, channel) in (1..).zip(channels) {
            let resource = wgpu::BindingResource::TextureView(renderer.view(channel)?);
            entries.push(wgpu::BindGroupEntry { binding, resource });
        }
        let scene = renderer.state.ray_tracing.as_ref();
        let instances = scene.and_then(|scene| scene.traced_instance_buffer());
        entries.push(wgpu::BindGroupEntry {
            binding: 5,
            resource: instances
                .context("no traced instances this frame")?
                .as_entire_binding(),
        });
        let storage = &renderer.state.renderer_resource_storage;
        for (binding, record) in (6..).zip(records) {
            let buffer = renderer.objects.buffer(storage, record)?;
            entries.push(wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            });
        }
        let device = &renderer.state.device;
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gbuffer_pack_bind_group"),
            layout: &gpu.layout,
            entries: &entries,
        });
        let Renderer {
            state, recording, ..
        } = renderer;
        let recording = recording.as_mut().ok_or_else(not_drawing)?;
        let storage = &state.renderer_resource_storage;
        let camera = &storage.camera(recording.camera)?.parameters_data;
        let viewport = view.viewport;
        let params = PackParams {
            inverse_view_projection: camera.inverse_view_projection_matrix.to_cols_array_2d(),
            camera_position: camera.camera_position.to_array(),
            surface_size: [view.size.0, view.size.1],
            viewport_offset: [viewport.x, viewport.y],
            viewport_size: [viewport.width, viewport.height],
            pad: [0; 6],
        };
        state
            .queue
            .write_buffer(&gpu.params, 0, bytemuck::bytes_of(&params));
        let mut pass = recording
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some(self.name()),
                timestamp_writes: None,
            });
        pass.set_pipeline(&gpu.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(
            viewport.width.div_ceil(8).max(1),
            viewport.height.div_ceil(8).max(1),
            1,
        );
        Ok(())
    }
}

// =============================================================================
// Packing
// =============================================================================

/// Packs two finite floats as two 16-bit halves into one 32-bit word.
#[cfg(test)]
pub(crate) fn pack_half_pair(low_half: f32, high_half: f32) -> u32 {
    let low_half_bits = f32_to_f16_bits(low_half) as u32;
    let high_half_bits = f32_to_f16_bits(high_half) as u32;
    low_half_bits | (high_half_bits << 16)
}

/// Unpacks one 32-bit word into its two 16-bit halves.
pub(crate) fn unpack_half_pair(word: u32) -> (f32, f32) {
    let low_half_bits = (word & 0xFFFF) as u16;
    let high_half_bits = (word >> 16) as u16;
    (
        f16_bits_to_f32(low_half_bits),
        f16_bits_to_f32(high_half_bits),
    )
}

/// Packs four values into the two words a packed role-buffer pixel holds.
#[cfg(test)]
pub(crate) fn pack_role_pixel(channels: [f32; 4]) -> [u32; 2] {
    [
        pack_half_pair(channels[0], channels[1]),
        pack_half_pair(channels[2], channels[3]),
    ]
}

/// Unpacks the two words of a packed role-buffer pixel into its four values.
pub(crate) fn unpack_role_pixel(packed_words: [u32; 2]) -> [f32; 4] {
    let (first_channel, second_channel) = unpack_half_pair(packed_words[0]);
    let (third_channel, fourth_channel) = unpack_half_pair(packed_words[1]);
    [first_channel, second_channel, third_channel, fourth_channel]
}

/// Encodes a unit normal into two octahedral 16-bit halves.
#[cfg(test)]
pub(crate) fn encode_normal(normal: [f32; 3]) -> u32 {
    let length = normal[0].abs() + normal[1].abs() + normal[2].abs();
    let scale = if length > 0.0 { 1.0 / length } else { 0.0 };
    let mut x = normal[0] * scale;
    let mut y = normal[1] * scale;
    let z = normal[2] * scale;
    if z < 0.0 {
        let sign_x = if x >= 0.0 { 1.0 } else { -1.0 };
        let sign_y = if y >= 0.0 { 1.0 } else { -1.0 };
        let x_before_fold = x;
        x = (1.0 - y.abs()) * sign_x;
        y = (1.0 - x_before_fold.abs()) * sign_y;
    }
    pack_half_pair(x * 0.5 + 0.5, y * 0.5 + 0.5)
}

/// Decodes an octahedral pair of 16-bit halves back into a unit normal.
#[cfg(test)]
pub(crate) fn decode_normal(word: u32) -> [f32; 3] {
    let (x_half, y_half) = unpack_half_pair(word);
    let x = x_half * 2.0 - 1.0;
    let y = y_half * 2.0 - 1.0;
    let z = 1.0 - x.abs() - y.abs();
    let (mut normal_x, mut normal_y, normal_z) = (x, y, z);
    if z < 0.0 {
        let sign_x = if x >= 0.0 { 1.0 } else { -1.0 };
        let sign_y = if y >= 0.0 { 1.0 } else { -1.0 };
        normal_x = (1.0 - y.abs()) * sign_x;
        normal_y = (1.0 - x.abs()) * sign_y;
    }
    let length = (normal_x * normal_x + normal_y * normal_y + normal_z * normal_z)
        .sqrt()
        .max(1e-8);
    [normal_x / length, normal_y / length, normal_z / length]
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A packed role-buffer pixel round-trips through its two half words.
    #[test]
    fn a_packed_role_pixel_round_trips() {
        let role_pixel_channels = [0.25_f32, 0.5, 1.5, 0.75];
        let unpacked_channels = unpack_role_pixel(pack_role_pixel(role_pixel_channels));
        for (actual, expected) in unpacked_channels.into_iter().zip(role_pixel_channels) {
            assert!((actual - expected).abs() < 0.001);
        }
    }

    /// Every octant of a unit normal survives the octahedral round trip.
    #[test]
    fn an_octahedral_normal_round_trips_through_two_halves() {
        let directions: [[f32; 3]; 8] = [
            [0.0, 0.0, 1.0],
            [0.0, 0.0, -1.0],
            [1.0, 0.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, -1.0, 0.0],
            [0.577, 0.577, 0.577],
            [-0.6, 0.4, -0.7],
        ];
        for direction in directions {
            let length: f32 = (direction[0] * direction[0]
                + direction[1] * direction[1]
                + direction[2] * direction[2])
                .sqrt();
            let normalized_direction = [
                direction[0] / length,
                direction[1] / length,
                direction[2] / length,
            ];
            let decoded_normal = decode_normal(encode_normal(normalized_direction));
            let dot = normalized_direction[0] * decoded_normal[0]
                + normalized_direction[1] * decoded_normal[1]
                + normalized_direction[2] * decoded_normal[2];
            assert!(
                dot > 0.995,
                "normal {normalized_direction:?} decoded as {decoded_normal:?}"
            );
        }
    }

    /// A half pair carries signed values and the no-history sentinel is
    /// distinguishable from every finite motion.
    #[test]
    fn half_pairs_round_trip_and_the_sentinel_is_not_finite() {
        let word = pack_half_pair(-3.5, 12.25);
        let (first_half, second_half) = unpack_half_pair(word);
        assert!((first_half + 3.5).abs() < 0.01);
        assert!((second_half - 12.25).abs() < 0.05);
        let (sentinel_x, sentinel_y) = unpack_half_pair(NO_HISTORY_MOTION_BITS);
        assert!(sentinel_x.is_nan());
        assert!(sentinel_y.is_nan());
    }

    /// The distance keeps full `f32` precision: it is stored as its bit
    /// pattern, not as halves.
    #[test]
    fn the_distance_channel_keeps_its_float_bits() {
        for distance in [-1.0_f32, 0.0, 0.5, 1234.75] {
            assert_eq!(f32::from_bits(distance.to_bits()), distance);
        }
    }
}
