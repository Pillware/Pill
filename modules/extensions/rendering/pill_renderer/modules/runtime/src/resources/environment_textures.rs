//! The panorama's diffuse and specular light as textures the lit shaders sample.
//! # Responsibilities: bake them on the GPU one dispatch per step, and stand in for them with black

// Standard library
use std::collections::VecDeque;

// External crates
use pill_renderer_api::gpu::AssetFile;

// Current crate
use crate::error::{try_run_gpu_work_capturing_errors, ErrorContext, RendererError, Result};
use crate::gpu::{
    pass_pipelines::{bind_group_layout, compute_pipeline, read_wgsl, shader_module},
    texture::{create_texture_2d, create_texture_with_view, level_view},
    uniform_buffer::create_uniform_buffer_with_contents,
};

const SHRINK_SHADER: AssetFile = AssetFile::engine("shaders/sky/environment_shrink_compute.hlsl");
const SPECULAR_SHADER: AssetFile =
    AssetFile::engine("shaders/sky/environment_specular_compute.hlsl");
const GATHER_SHADER: AssetFile = AssetFile::engine("shaders/sky/environment_gather_compute.hlsl");

/// The group the shaders' own bindings are in.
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

/// The first specular level too small to fill a GPU at one thread per texel (32 groups of 64);
/// from here on a group of threads gathers each texel.
const FIRST_GATHERED_LEVEL: u32 = 3;

/// How many texels each way one group of the shrink and specular shaders writes.
const GROUP_EDGE: u32 = 8;

/// The roughness that makes the gather shader sum the diffuse grid.
const DIFFUSE_ROUGHNESS: f32 = -1.0;

/// One panorama's light, as the camera's bind group binds it.
#[derive(Clone, Debug, PartialEq)]
pub struct EnvironmentTextures {
    pub(crate) diffuse: wgpu::TextureView,
    pub(crate) specular: wgpu::TextureView,
    pub(crate) panorama_size: (u32, u32),
}

impl EnvironmentTextures {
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

/// A panorama's light and the steps that fill it, each its own command buffer with no more GPU
/// work than one halving of the panorama, so a frame submits one step and none waits on the bake.
pub(crate) struct EnvironmentBake {
    light: EnvironmentTextures,
    steps: VecDeque<wgpu::CommandBuffer>,
}

impl EnvironmentBake {
    /// Creates both textures and records the steps that fill them from `panorama`, compiling only
    /// the shaders `shaders` does not hold yet.
    pub(crate) fn new(
        device: &wgpu::Device,
        name: &str,
        panorama: &wgpu::Texture,
        shaders: &mut BakeShaders,
    ) -> Result<Self> {
        let record = || {
            while shaders.compile_next(device)? {}
            let BakeShaders {
                shrink: Some(shrink),
                specular: Some(specular),
                gather: Some(gather),
            } = shaders
            else {
                unreachable!("every bake shader is compiled");
            };
            Ok(Self::record(
                device,
                name,
                panorama,
                [shrink, specular, gather],
            ))
        };
        try_run_gpu_work_capturing_errors(device, record).map_err(|detail| {
            RendererError::Other {
                detail: format!("the light of `{name}` was refused: {detail}"),
            }
        })?
    }

    /// The next step, to submit after every step taken before it.
    pub(crate) fn take_step(&mut self) -> Option<wgpu::CommandBuffer> {
        self.steps.pop_front()
    }

    /// The light, once every step was taken.
    pub(crate) fn light(&self) -> Option<&EnvironmentTextures> {
        self.steps.is_empty().then_some(&self.light)
    }

    fn record(
        device: &wgpu::Device,
        name: &str,
        panorama: &wgpu::Texture,
        [shrink, per_texel, gather]: [&BakeShader; 3],
    ) -> Self {
        let texture = |part: &str, size: (u32, u32), level_count: u32| {
            let label = format!("{name} {part}");
            create_texture_2d(device, &label, size, level_count, FORMAT, USAGE)
        };
        let label = Some("environment light");
        let new_step = || device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label });
        let chain = shrink_chain((panorama.width(), panorama.height()));
        let (copies_size, halves) = chain.split_last().expect("the chain ends at the copies");
        let copies = texture(
            "copies",
            *copies_size,
            copies_size.0.min(copies_size.1).ilog2() + 1,
        );
        let diffuse = texture("diffuse light", DIFFUSE_SIZE, 1);
        let specular = texture("specular light", SPECULAR_SIZE, SPECULAR_LEVEL_COUNT);
        let sampler = environment_sampler(device);
        let diffuse_lobe = lobe(device, DIFFUSE_ROUGHNESS, 0);
        let level_lobes: Vec<wgpu::Buffer> = (0..SPECULAR_LEVEL_COUNT)
            .map(|level| {
                let roughness = level as f32 / (SPECULAR_LEVEL_COUNT - 1) as f32;
                lobe(
                    device,
                    roughness,
                    SPECULAR_SAMPLE_COUNT << level.saturating_sub(1),
                )
            })
            .collect();

        // Step 1: The panorama halved down to the copies' size, a step for each half.
        let mut steps = VecDeque::new();
        let mut source = level_view(panorama, 0);
        for &size in halves {
            let half = texture("half", size, 1);
            let mut step = new_step();
            shrink.record(device, &mut step, &source, (&half, 0), &[]);
            steps.push_back(step.finish());
            source = level_view(&half, 0);
        }

        // Step 2: The copies, each half the one before, and the mirror level read from them; all
        // of it is less work than one half.
        let mut step = new_step();
        shrink.record(device, &mut step, &source, (&copies, 0), &[]);
        for level in 1..copies.mip_level_count() {
            let before = level_view(&copies, level - 1);
            shrink.record(device, &mut step, &before, (&copies, level), &[]);
        }
        let copies = whole_view(&copies);
        let specular_level = |step: &mut wgpu::CommandEncoder, level: u32| {
            let shader = if level < FIRST_GATHERED_LEVEL {
                per_texel
            } else {
                gather
            };
            let rest = lobe_bindings(&sampler, &level_lobes[level as usize]);
            shader.record(device, step, &copies, (&specular, level), &rest);
        };
        specular_level(&mut step, 0);
        steps.push_back(step.finish());

        // Step 3: Each level with a thread per texel alone, then the diffuse light and the
        // gathered levels, which have few texels, together.
        for level in 1..FIRST_GATHERED_LEVEL {
            let mut step = new_step();
            specular_level(&mut step, level);
            steps.push_back(step.finish());
        }
        let mut step = new_step();
        let rest = lobe_bindings(&sampler, &diffuse_lobe);
        gather.record(device, &mut step, &copies, (&diffuse, 0), &rest);
        for level in FIRST_GATHERED_LEVEL..SPECULAR_LEVEL_COUNT {
            specular_level(&mut step, level);
        }
        steps.push_back(step.finish());
        Self {
            light: EnvironmentTextures {
                diffuse: whole_view(&diffuse),
                specular: whole_view(&specular),
                panorama_size: (panorama.width(), panorama.height()),
            },
            steps,
        }
    }
}

/// The sizes the panorama is shrunk through, each at least half the one before, ending at the
/// copies' size; one even when the panorama is no larger, so its texels are capped.
fn shrink_chain(panorama: (u32, u32)) -> Vec<(u32, u32)> {
    let copies = (
        panorama.0.min(SPECULAR_SIZE.0),
        panorama.1.min(SPECULAR_SIZE.1),
    );
    let mut sizes = Vec::new();
    let mut size = panorama;
    loop {
        size = (copies.0.max(size.0 / 2), copies.1.max(size.1 / 2));
        sizes.push(size);
        if size == copies {
            return sizes;
        }
    }
}

/// The bindings after the source and the target: the sampler, then what a shader reads about
/// the light it gathers.
fn lobe_bindings<'a>(
    sampler: &'a wgpu::Sampler,
    lobe: &'a wgpu::Buffer,
) -> [wgpu::BindingResource<'a>; 2] {
    [
        wgpu::BindingResource::Sampler(sampler),
        lobe.as_entire_binding(),
    ]
}

/// What the specular and gather shaders read about the light they gather.
fn lobe(device: &wgpu::Device, roughness: f32, sample_count: u32) -> wgpu::Buffer {
    let words = [roughness.to_bits(), sample_count, 0, 0];
    create_uniform_buffer_with_contents(
        device,
        "environment light lobe",
        bytemuck::cast_slice(&words),
    )
}

/// The bake's shaders compiled so far.
#[derive(Default)]
pub(crate) struct BakeShaders {
    shrink: Option<BakeShader>,
    specular: Option<BakeShader>,
    gather: Option<BakeShader>,
}

impl BakeShaders {
    /// Compiles one more of the shaders; `false` when all were compiled already.
    pub(crate) fn compile_next(&mut self, device: &wgpu::Device) -> Result<bool> {
        let shaders = [
            (&mut self.shrink, &SHRINK_SHADER, GROUP_EDGE),
            (&mut self.specular, &SPECULAR_SHADER, GROUP_EDGE),
            (&mut self.gather, &GATHER_SHADER, 1),
        ];
        for (shader, file, texels_per_group) in shaders {
            if shader.is_none() {
                *shader = Some(BakeShader::new(device, file, texels_per_group)?);
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// A sky's bake in progress and the newest one behind it. The running one is never replaced, so a
/// sky that changes every frame still gets its light.
pub(crate) struct SkyBakes {
    running: EnvironmentBake,
    next: Option<EnvironmentBake>,
}

impl SkyBakes {
    /// Starts with `bake`.
    pub(crate) fn new(bake: EnvironmentBake) -> Self {
        Self {
            running: bake,
            next: None,
        }
    }

    /// Runs `bake` after the running one, instead of any other that waits.
    pub(crate) fn queue(&mut self, bake: EnvironmentBake) {
        self.next = Some(bake);
    }

    /// The running bake's next step, and its light when that was the last one.
    pub(crate) fn take_step(
        &mut self,
    ) -> (Option<wgpu::CommandBuffer>, Option<EnvironmentTextures>) {
        let step = self.running.take_step();
        (step, self.running.light().cloned())
    }

    /// Goes on with the waiting bake; `false` when there is none.
    pub(crate) fn start_next(&mut self) -> bool {
        let Some(next) = self.next.take() else {
            return false;
        };
        self.running = next;
        true
    }
}

/// One of the bake's shaders, ready to record a pass that writes a level of a texture.
struct BakeShader {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    texels_per_group: u32,
}

impl BakeShader {
    fn new(device: &wgpu::Device, file: &AssetFile, texels_per_group: u32) -> Result<Self> {
        let wgsl = read_wgsl(file)?;
        let label = file.path.as_ref();
        let layout = bind_group_layout(device, &[&wgsl], GROUP, wgpu::ShaderStages::COMPUTE, &[])
            .context("an environment light shader declares its bindings")?;
        let module = shader_module(device, label, &wgsl);
        let layouts = [None, None, Some(layout.clone()), None];
        Ok(Self {
            pipeline: compute_pipeline(device, label, &module, "cs_main", &layouts),
            layout,
            texels_per_group,
        })
    }

    /// Records a pass into `encoder` that writes one level of `target`; `rest` are the bindings
    /// after the source and the target.
    fn record(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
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
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("environment light"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(GROUP, &bind_group, &[]);
        let size = target
            .size()
            .mip_level_size(level, wgpu::TextureDimension::D2);
        let groups = |size: u32| size.div_ceil(self.texels_per_group);
        pass.dispatch_workgroups(groups(size.width), groups(size.height), 1);
    }
}

fn whole_view(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor::default())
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
        readback::read_texture_level, texture_uploader::TextureUploader, windowless_device,
    };
    use crate::resources::RendererTexture;

    /// `MAX_RADIANCE` of `environment_common.hlsl`.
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

    /// The bake of `panorama` on a windowless device, its upload already submitted.
    fn bake_of(panorama: &Texture) -> Option<(wgpu::Device, wgpu::Queue, EnvironmentBake)> {
        let (device, queue) = windowless_device()?;
        pill_rendering_shaders::declare_crate_roots();
        let uploader = TextureUploader::new(&device, &queue);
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
        queue.submit([encoder.finish()]);
        let shaders = &mut BakeShaders::default();
        let bake = EnvironmentBake::new(&device, "sky", &uploaded.texture, shaders)
            .expect("its light is baked");
        Some((device, queue, bake))
    }

    /// The diffuse texture, then each level of the specular one, after every step.
    fn maps_of(panorama: &Texture) -> Option<Vec<Texture>> {
        let (device, queue, mut bake) = bake_of(panorama)?;
        while let Some(step) = bake.take_step() {
            queue.submit([step]);
        }
        let light = &bake.light;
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
        let texels = read_texture_level(device, queue, texture, level);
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
    fn shrink_chain_4096_panorama_three_halvings_to_the_copies() {
        assert_eq!(
            shrink_chain((4096, 2048)),
            vec![(2048, 1024), (1024, 512), (512, 256)]
        );
        assert_eq!(shrink_chain((1000, 500)), vec![(512, 256)]);
        assert_eq!(shrink_chain(PANORAMA_SIZE), vec![PANORAMA_SIZE]);
    }

    #[test]
    fn bake_take_step_baked_only_after_the_last() {
        let Some((_device, queue, mut bake)) = bake_of(&panorama(|_| 1.0)) else {
            return;
        };
        let mut baked_after = Vec::new();
        while let Some(step) = bake.take_step() {
            queue.submit([step]);
            baked_after.push(bake.light().is_some());
        }

        // The 64x32 copies with the mirror level, specular levels 1 and 2, then the gathered rest.
        assert_eq!(baked_after.len(), 4);
        assert_eq!(baked_after.iter().filter(|baked| **baked).count(), 1);
        assert_eq!(baked_after.last(), Some(&true));
    }

    #[test]
    fn sky_changed_every_step_running_bake_still_ends() {
        let sky = panorama(|_| 1.0);
        let Some((_, _, bake)) = bake_of(&sky) else {
            return;
        };
        let mut bakes = SkyBakes::new(bake);
        let mut lights = 0;
        for _ in 0..8 {
            let (_, _, newer) = bake_of(&sky).expect("a device was there before");
            bakes.queue(newer);
            let (step, light) = bakes.take_step();
            drop(step);
            if light.is_some() {
                lights += 1;
                assert!(bakes.start_next());
            }
        }
        assert_eq!(lights, 2);
        assert!(!bakes.start_next());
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
