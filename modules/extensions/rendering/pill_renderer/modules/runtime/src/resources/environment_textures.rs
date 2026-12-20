//! The panorama's diffuse and specular light as textures the lit shaders sample.
//! # Responsibilities: upload `EnvironmentMaps`, and stand in for them with black

// External crates
use pill_rendering::{assets::half_float_bytes, Texture};
use pill_rendering_core::environment::{EnvironmentMaps, RadianceMap};

// Current crate
use crate::gpu::{
    texture::{create_texture_2d, create_texture_with_view},
    texture_uploader::record_level_copy,
};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const USAGE: wgpu::TextureUsages =
    wgpu::TextureUsages::TEXTURE_BINDING.union(wgpu::TextureUsages::COPY_DST);

/// One panorama's light, as the camera's bind group binds it.
#[derive(Clone, Debug, PartialEq)]
pub struct EnvironmentTextures {
    pub(crate) diffuse: wgpu::TextureView,
    pub(crate) specular: wgpu::TextureView,
    pub(crate) panorama_size: (u32, u32),
}

impl EnvironmentTextures {
    /// Creates both textures and records the copies that fill them into `encoder`.
    pub(crate) fn new(
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        panorama: &Texture,
        maps: &EnvironmentMaps,
    ) -> Self {
        let mut upload = |part: &str, levels: &[RadianceMap]| {
            let size = (levels[0].width, levels[0].height);
            let label = format!("{} {part} light", panorama.name);
            let mip_count = levels.len() as u32;
            let texture = create_texture_2d(device, &label, size, mip_count, FORMAT, USAGE);
            for (level, map) in levels.iter().enumerate() {
                let rgba: Vec<f32> = map
                    .texels
                    .iter()
                    .flat_map(|radiance| radiance.extend(1.0).to_array())
                    .collect();
                record_level_copy(
                    device,
                    encoder,
                    &texture,
                    level as u32,
                    &half_float_bytes(&rgba),
                    None,
                );
            }
            texture.create_view(&wgpu::TextureViewDescriptor::default())
        };
        Self {
            diffuse: upload("diffuse", std::slice::from_ref(&maps.diffuse)),
            specular: upload("specular", &maps.specular),
            panorama_size: (panorama.width, panorama.height),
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
