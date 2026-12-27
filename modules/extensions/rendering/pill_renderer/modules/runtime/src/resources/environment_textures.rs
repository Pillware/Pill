//! The panorama's diffuse and specular light as textures the lit shaders sample.
//! # Responsibilities: work them out with `environment_compute.hlsl`, and stand in for them with black

// External crates
use pill_renderer_api::gpu::AssetFile;
use wgpu::util::DeviceExt;

// Current crate
use crate::error::{try_run_gpu_work_capturing_errors, RendererError, Result};
use crate::gpu::{
    pass_pipelines::{
        bindings_read_from, compute_layouts, compute_pipeline, read_wgsl, shader_module,
    },
    texture::{create_texture_2d, create_texture_with_view},
};

const SHADER: AssetFile = AssetFile::engine("shaders/sky/environment_compute.hlsl");

/// The group the shader's own bindings are in.
const GROUP: u32 = 2;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const USAGE: wgpu::TextureUsages = wgpu::TextureUsages::TEXTURE_BINDING
    .union(wgpu::TextureUsages::STORAGE_BINDING)
    .union(wgpu::TextureUsages::COPY_SRC);

const DIFFUSE_SIZE: (u32, u32) = (32, 16);

/// The size of the sharpest specular level; each next one is half as wide. The panorama is shrunk
/// to at most this before anything reads it.
const SPECULAR_SIZE: (u32, u32) = (512, 256);

/// Specular levels, from roughness 0 to roughness 1 in even steps. `pbr_surface.hlsl` picks
/// the level as `roughness * 5`.
const SPECULAR_LEVEL_COUNT: u32 = 6;

/// Samples per texel of specular level 1. Each next level blurs wider and takes twice as many.
const SPECULAR_SAMPLE_COUNT: u32 = 64;

/// How many texels each way one group of the shader's threads writes.
const GROUP_EDGE: u32 = 8;

/// One panorama's light, as the camera's bind group binds it.
#[derive(Clone, Debug, PartialEq)]
pub struct EnvironmentTextures {
    pub(crate) diffuse: wgpu::TextureView,
    pub(crate) specular: wgpu::TextureView,
    pub(crate) panorama_size: (u32, u32),
}

impl EnvironmentTextures {
    /// Creates both textures and records the work that fills them from `panorama` into `encoder`.
    pub(crate) fn new(
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        name: &str,
        panorama: &wgpu::Texture,
    ) -> Result<Self> {
        let wgsl = read_wgsl(&SHADER)?;
        let record = || Self::record(device, encoder, name, panorama, &wgsl);
        try_run_gpu_work_capturing_errors(device, record).map_err(|detail| RendererError::Other {
            detail: format!("the light of `{name}` was refused: {detail}"),
        })
    }

    fn record(
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        name: &str,
        panorama: &wgpu::Texture,
        wgsl: &str,
    ) -> Self {
        // Step 1: The panorama's copies, each half the size of the one before, and the results.
        let texture = |part: &str, size: (u32, u32), level_count: u32| {
            let label = format!("{name} {part}");
            create_texture_2d(device, &label, size, level_count, FORMAT, USAGE)
        };
        let size = (
            panorama.width().min(SPECULAR_SIZE.0),
            panorama.height().min(SPECULAR_SIZE.1),
        );
        let copies = texture("copies", size, size.0.min(size.1).ilog2() + 1);
        let diffuse = texture("diffuse light", DIFFUSE_SIZE, 1);
        let specular = texture("specular light", SPECULAR_SIZE, SPECULAR_LEVEL_COUNT);

        // Step 2: One step of the shader for each level of each texture.
        let module = shader_module(device, SHADER.path.as_ref(), wgsl);
        let step = |entry| BakeStep::new(device, &module, wgsl, entry);
        let sampler = wgpu::BindingResource::Sampler(&environment_sampler(device));
        let pass_descriptor = wgpu::ComputePassDescriptor {
            label: Some("environment light"),
            timestamp_writes: None,
        };
        let mut pass = encoder.begin_compute_pass(&pass_descriptor);
        let shrink = step("cs_shrink");
        shrink.run(
            device,
            &mut pass,
            &level_view(panorama, 0),
            (&copies, 0),
            &[],
        );
        for level in 1..copies.mip_level_count() {
            let before = level_view(&copies, level - 1);
            shrink.run(device, &mut pass, &before, (&copies, level), &[]);
        }
        let copies = whole_view(&copies);
        let target = (&diffuse, 0);
        step("cs_diffuse").run(device, &mut pass, &copies, target, &[sampler.clone()]);
        let blur = step("cs_specular");
        for level in 0..SPECULAR_LEVEL_COUNT {
            let roughness = level as f32 / (SPECULAR_LEVEL_COUNT - 1) as f32;
            let lobe = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("environment light lobe"),
                contents: bytemuck::cast_slice(&[
                    roughness.to_bits(),
                    SPECULAR_SAMPLE_COUNT << level.saturating_sub(1),
                    0,
                    0,
                ]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let rest = [sampler.clone(), lobe.as_entire_binding()];
            blur.run(device, &mut pass, &copies, (&specular, level), &rest);
        }
        Self {
            diffuse: whole_view(&diffuse),
            specular: whole_view(&specular),
            panorama_size: (panorama.width(), panorama.height()),
        }
    }

    /// One black texel each, for a scene with no sky. wgpu clears a texture nothing wrote.
    pub(crate) fn black(device: &wgpu::Device) -> Self {
        let (_, view) =
            create_texture_with_view(device, "no environment light", (1, 1), FORMAT, USAGE);
        Self {
            diffuse: view.clone(),
            specular: view,
            panorama_size: (0, 0),
        }
    }
}

/// One entry point of the shader, ready to write a level of a texture.
struct BakeStep {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
}

impl BakeStep {
    fn new(device: &wgpu::Device, module: &wgpu::ShaderModule, wgsl: &str, entry: &str) -> Self {
        let mut layouts = compute_layouts(device, &bindings_read_from(wgsl, entry));
        let pipeline = compute_pipeline(device, entry, module, entry, &layouts);
        let layout = layouts[GROUP as usize].take();
        Self {
            layout: layout.expect("every entry point reads a texture and writes one"),
            pipeline,
        }
    }

    /// Writes one level of `target`; `rest` are the bindings after the source and the target.
    fn run(
        &self,
        device: &wgpu::Device,
        pass: &mut wgpu::ComputePass<'_>,
        source: &wgpu::TextureView,
        (target, level): (&wgpu::Texture, u32),
        rest: &[wgpu::BindingResource<'_>],
    ) {
        let written = level_view(target, level);
        let first = [source, &written].map(wgpu::BindingResource::TextureView);
        let entries: Vec<wgpu::BindGroupEntry<'_>> = (0..)
            .zip(first.into_iter().chain(rest.iter().cloned()))
            .map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource })
            .collect();
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("environment light"),
            layout: &self.layout,
            entries: &entries,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(GROUP, &bind_group, &[]);
        let groups = |size: u32| (size >> level).max(1).div_ceil(GROUP_EDGE);
        pass.dispatch_workgroups(groups(target.width()), groups(target.height()), 1);
    }
}

fn whole_view(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

fn level_view(texture: &wgpu::Texture, level: u32) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        base_mip_level: level,
        mip_level_count: Some(1),
        ..Default::default()
    })
}

/// Reads both maps: round the seam, held at the poles, blended between roughness levels.
pub(crate) fn environment_sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("environment sampler"),
        address_mode_u: wgpu::AddressMode::Repeat,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use glam::Vec3;
    use pill_rendering::{assets::equirect_direction, assets::equirect_uv, Texture, TextureType};

    use super::*;
    use crate::gpu::{
        readback::read_buffers_blocking, texture_uploader::TextureUploader, windowless_device,
    };
    use crate::resources::RendererTexture;

    /// What the diffuse texture's `brightest` may hold: a sun counts as a hundred.
    const MAX_RADIANCE: f32 = 100.0;

    const PANORAMA_SIZE: (u32, u32) = (64, 32);

    /// The red a level of a texture holds along a direction.
    fn red_at(map: &Texture, direction: Vec3) -> f32 {
        let (u, v) = equirect_uv(direction);
        let column = (u * map.width as f32) as u32 % map.width;
        let row = ((v * map.height as f32) as u32).min(map.height - 1);
        map.radiance_at(column, row)[0]
    }

    fn assert_uniform(map: &Texture, expected: f32) {
        for index in 0..map.width * map.height {
            let [red, ..] = map.radiance_at(index % map.width, index / map.width);
            assert!(
                (red - expected).abs() < expected * 2.0e-3,
                "{red} in the {}x{} map, expected {expected}",
                map.width,
                map.height
            );
        }
    }

    /// The diffuse texture, then each level of the specular one.
    fn maps_of(panorama: &Texture) -> Option<Vec<Texture>> {
        let (device, queue) = windowless_device()?;
        pill_rendering_shaders::declare_crate_roots();
        let uploader = TextureUploader::new(&device);
        let mut encoder = device.create_command_encoder(&Default::default());
        let uploaded = RendererTexture::new_texture(
            &device,
            &uploader,
            &mut encoder,
            Some("sky"),
            &panorama.rgba,
            panorama.width,
            panorama.height,
            panorama.texture_type,
            None,
        )
        .expect("the panorama uploads");
        let light = EnvironmentTextures::new(&device, &mut encoder, "sky", &uploaded.texture)
            .expect("its light is worked out");
        queue.submit([encoder.finish()]);
        let diffuse = read_level(&device, &queue, light.diffuse.texture(), 0);
        let specular = (0..SPECULAR_LEVEL_COUNT)
            .map(|level| read_level(&device, &queue, light.specular.texture(), level));
        Some(std::iter::once(diffuse).chain(specular).collect())
    }

    fn read_level(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        level: u32,
    ) -> Texture {
        let size = texture
            .size()
            .mip_level_size(level, wgpu::TextureDimension::D2);
        let row_bytes = (size.width * 8).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let byte_count = u64::from(row_bytes * size.height);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("environment light level"),
            size: byte_count,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                mip_level: level,
                ..texture.as_image_copy()
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes),
                    rows_per_image: None,
                },
            },
            size,
        );
        queue.submit([encoder.finish()]);
        let sources = [(&buffer, byte_count)];
        let texels = read_buffers_blocking(device, queue, "level", &sources, |read| {
            let rows = read[0].chunks_exact(row_bytes as usize);
            rows.flat_map(|row| &row[..size.width as usize * 8])
                .copied()
                .collect()
        });
        let texels: Vec<u8> = texels.expect("the level is read back");
        let (width, height) = (size.width, size.height);
        Texture::from_rgba("level", TextureType::Equirect, texels, width, height).expect("whole")
    }

    /// A panorama holding `radiance` of each direction.
    fn panorama(radiance: impl Fn(Vec3) -> f32) -> Texture {
        let (width, height) = PANORAMA_SIZE;
        let rgba: Vec<f32> = (0..width * height)
            .flat_map(|index| {
                let place = ((index % width) as f32 + 0.5, (index / width) as f32 + 0.5);
                let direction = equirect_direction(place.0 / width as f32, place.1 / height as f32);
                [radiance(direction), 0.0, 0.0, 1.0]
            })
            .collect();
        Texture::from_rgba_f32("sky", TextureType::Equirect, &rgba, width, height).unwrap()
    }

    #[test]
    fn uniform_sky_of_2_every_map_is_2() {
        let Some(maps) = maps_of(&panorama(|_| 2.0)) else {
            return;
        };
        assert_eq!(maps.len(), 1 + SPECULAR_LEVEL_COUNT as usize);
        maps.iter().for_each(|map| assert_uniform(map, 2.0));
    }

    #[test]
    fn texel_above_the_cap_counts_as_the_cap() {
        let Some(maps) = maps_of(&panorama(|_| 5000.0)) else {
            return;
        };
        maps.iter()
            .for_each(|map| assert_uniform(map, MAX_RADIANCE));
    }

    #[test]
    fn half_bright_sky_lights_the_side_that_faces_it() {
        for bright in [Vec3::Y, Vec3::X, Vec3::NEG_Z] {
            let sky = panorama(|direction| f32::from(direction.dot(bright) > 0.0));
            let Some(maps) = maps_of(&sky) else {
                return;
            };
            for map in &maps {
                let (facing, away) = (red_at(map, bright), red_at(map, -bright));
                assert!(facing > 0.95, "{bright}: {facing} at width {}", map.width);
                assert!(away < 0.05, "{bright}: {away} at width {}", map.width);
            }
            let edge = red_at(&maps[0], bright.any_orthonormal_vector());
            assert!((edge - 0.5).abs() < 0.1, "{bright}: {edge} at the edge");
        }
    }

    #[test]
    fn rougher_level_spreads_a_small_lamp_wider() {
        let sky = panorama(|direction| 10.0 * f32::from(direction.dot(Vec3::X) > 0.95));
        let Some(maps) = maps_of(&sky) else {
            return;
        };
        let specular = &maps[1..];
        let towards_lamp: Vec<f32> = specular
            .iter()
            .map(|level| red_at(level, Vec3::X))
            .collect();
        assert!(
            towards_lamp.is_sorted_by(|sharper, rougher| sharper >= rougher),
            "{towards_lamp:?}"
        );
        let beside_lamp = Vec3::new(1.0, 1.0, 0.0);
        assert_eq!(red_at(&specular[0], beside_lamp), 0.0);
        assert!(red_at(&specular[5], beside_lamp) > 0.1);
    }
}
