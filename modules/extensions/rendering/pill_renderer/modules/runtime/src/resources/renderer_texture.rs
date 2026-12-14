//! The GPU textures the renderer samples and renders into.
//!
//! # Responsibilities
//!
//! - Own the texture, view, and sampler triple behind every texture handle,
//!   so a resource that exists is complete ([`RendererTexture`]).
//! - Turn decoded texels into a texture under the asset's name
//!   ([`RendererTexture::new_texture`]): RGBA8 colour and normal maps, a
//!   half-float equirectangular panorama, or a six-face half-float cubemap.
//! - Create offscreen colour targets at a caller-chosen format, and the
//!   surface-sized depth buffer ([`RendererTexture::new_render_target`],
//!   [`RendererTexture::new_depth_texture`]).
//!
//! # Design
//!
//! One type serves uploaded assets, offscreen passes, and depth, because every
//! consumer needs the same three handles. The three constructors differ only
//! in how they describe the texture and its sampler. Uploading an asset's
//! texels is the one extra step. The calls wgpu validates are creating the
//! texture, the upload and creating the sampler, and all three go through
//! `try_run_gpu_work_capturing_errors`. So a refusal the device reports comes back as an
//! error the caller can name this resource in, instead of a log line from the
//! device's uncaptured-error handler.
//!
//! An imported texture is uploaded with its whole mip chain, built here on the
//! processor. Without one, a surface that shows a tile smaller than its
//! texels - a wall seen along its length - reads single texels in a pattern
//! that changes every frame, and its normal map turns that into a sparkle.
//! Colour levels are filtered in linear light, because averaging the stored
//! sRGB values darkens every level below the first.

// Current crate
use crate::{
    assets::TextureType,
    error::{try_run_gpu_work_capturing_errors, Result},
};

// =============================================================================
// Constants
// =============================================================================

/// How many texels a sampler may read along the axis a surface's texels
/// stretch away on.
///
/// A wall seen along its length covers far more texels across its depth than
/// across its height. Without this, the lookup reads one level of detail for
/// both, and the wall slides into a smear. Eight is the widest ratio every
/// backend honours.
const SAMPLER_ANISOTROPY: u16 = 8;

// =============================================================================
// Handle
// =============================================================================

pill_core::define_slot_key!(RendererTextureHandle);

// =============================================================================
// RendererTexture
// =============================================================================

/// A texture together with the view and sampler that make it usable.
///
/// One type covers every texture the renderer holds: uploaded assets,
/// offscreen colour targets, and depth.
pub struct RendererTexture {
    /// The texture the view and the sampler belong to.
    pub texture: wgpu::Texture,
    /// The view a pass binds the texture through.
    pub texture_view: wgpu::TextureView,
    /// How a shader reads a texel: the filter and address modes in use.
    pub sampler: wgpu::Sampler,
    /// The shape the view was created with: a 2D image, or a cube.
    ///
    /// A texture slot declares the same shape. Binding a texture to a slot
    /// that wants the other shape is refused with the owner and the slot
    /// named, instead of failing later in wgpu's own validation message.
    pub view_dimension: wgpu::TextureViewDimension,
}

impl RendererTexture {
    /// Pixel format of the renderer's depth buffer.
    ///
    /// Pipeline state that renders into the buffer has to declare the same
    /// format the attachment was created with, so the value sits beside the
    /// constructor that creates it.
    pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

    /// Creates a texture, view, and sampler from decoded texels.
    ///
    /// `texel_bytes` holds the texels the way the texture asset stores them
    /// for `texture_type`. `texture_name` labels the texture and appears in
    /// every error that mentions it.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::RendererError::Other`] naming the asset when
    /// `texel_bytes` does not match the declared size and type, or when the
    /// driver refuses the texture, the upload, or the sampler.
    pub fn new_texture(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture_name: Option<&str>,
        texel_bytes: &[u8],
        width: u32,
        height: u32,
        texture_type: TextureType,
    ) -> Result<Self> {
        // Step 1: Check that the bytes match the declared size and type.
        // `write_texture` fails validation when they do not, with a report
        // about the copy itself; this check names the asset and gives the
        // expected byte count instead.
        let layer_count = texture_type.layer_count();
        let bytes_per_texel = texture_type.bytes_per_texel() as u32;
        let expected_bytes =
            width as usize * height as usize * bytes_per_texel as usize * layer_count as usize;
        if texel_bytes.len() != expected_bytes {
            return Err(crate::error::RendererError::Other {
                detail: format!(
                    "texture `{}` declares {width}x{height} {texture_type:?} but carries {} bytes (expected {expected_bytes})",
                    texture_name.unwrap_or("<unnamed>"),
                    texel_bytes.len()
                ),
            });
        }

        // Step 2: Describe the texture. A cubemap is six layers of one square
        // face.
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: layer_count,
        };

        let format = match texture_type {
            TextureType::Color => wgpu::TextureFormat::Rgba8UnormSrgb,
            TextureType::Normal => wgpu::TextureFormat::Rgba8Unorm,
            // An environment's range runs well past 1.0, and a half float is
            // the widest format every backend can filter.
            TextureType::Equirect | TextureType::Cubemap => wgpu::TextureFormat::Rgba16Float,
        };

        // Step 2b: Build the mip chain below level 0. Only the plain RGBA8
        // images take part: a panorama is one of the great circles a pixel
        // covers far less of than a tiled surface does, and a cube is filtered
        // by the hardware along its own seams.
        let mip_levels = match texture_type {
            TextureType::Color | TextureType::Normal => {
                build_mip_levels(texel_bytes, width, height, texture_type)
            }
            TextureType::Equirect | TextureType::Cubemap => Vec::new(),
        };
        let mip_level_count = 1 + mip_levels.len() as u32;

        // Step 3: Create the texture and upload its texels. Both calls run
        // inside an error scope, so a refusal comes back as an error naming
        // this texture instead of a log line from the device's error handler.
        let texture = try_run_gpu_work_capturing_errors(device, || {
            device.create_texture(&wgpu::TextureDescriptor {
                label: texture_name,
                size,
                mip_level_count,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        })
        .map_err(|detail| texture_failure(texture_name, "creation", detail))?;

        try_run_gpu_work_capturing_errors(device, || {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                texel_bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_texel * width),
                    rows_per_image: Some(height),
                },
                size,
            )
        })
        .map_err(|detail| texture_failure(texture_name, "upload", detail))?;

        for (level_index, level) in mip_levels.iter().enumerate() {
            let level_size = wgpu::Extent3d {
                width: level.width,
                height: level.height,
                depth_or_array_layers: layer_count,
            };
            try_run_gpu_work_capturing_errors(device, || {
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: level_index as u32 + 1,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &level.texels,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(bytes_per_texel * level.width),
                        rows_per_image: Some(level.height),
                    },
                    level_size,
                )
            })
            .map_err(|detail| texture_failure(texture_name, "upload", detail))?;
        }

        // Step 4: Create the view. A cubemap's six layers are one cube to a
        // shader.
        let view_dimension = match texture_type {
            TextureType::Cubemap => wgpu::TextureViewDimension::Cube,
            _ => wgpu::TextureViewDimension::D2,
        };
        let texture_view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(view_dimension),
            ..Default::default()
        });

        // Step 5: Create the sampler. Magnification and minification both
        // filter linearly, so a texel is blended in either direction, and the
        // mip levels are blended too, so a surface's distance fades from one
        // level to the next instead of switching across a visible band. The
        // anisotropy takes a free sample along a surface whose texels stretch
        // away from the camera, which is every wall in a shot like this one.
        // Images tile in both directions. A panorama repeats around its seam
        // and stops at its poles. A cube's faces stop at their own edges,
        // where the hardware crosses to the next face.
        let (address_u, address_v) = match texture_type {
            TextureType::Equirect => (wgpu::AddressMode::Repeat, wgpu::AddressMode::ClampToEdge),
            TextureType::Cubemap => (
                wgpu::AddressMode::ClampToEdge,
                wgpu::AddressMode::ClampToEdge,
            ),
            _ => (wgpu::AddressMode::Repeat, wgpu::AddressMode::Repeat),
        };
        let sampler = try_run_gpu_work_capturing_errors(device, || {
            device.create_sampler(&wgpu::SamplerDescriptor {
                address_mode_u: address_u,
                address_mode_v: address_v,
                address_mode_w: address_v,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                anisotropy_clamp: SAMPLER_ANISOTROPY,
                // The level-of-detail clamp starts at the first level and sits
                // past the last, so it never limits a lookup.
                lod_min_clamp: 0.0,
                lod_max_clamp: 100.0,
                ..Default::default()
            })
        })
        .map_err(|detail| texture_failure(texture_name, "sampler", detail))?;

        Ok(Self {
            texture,
            texture_view,
            sampler,
            view_dimension,
        })
    }

    /// An offscreen colour target: written by one pass, read by the next.
    ///
    /// The caller picks the format because the chain has to carry the range
    /// the scene produced until its tonemapping step. A format that cannot
    /// hold that range clips the picture on the way through.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::RendererError::Other`] naming the target when
    /// the driver refuses the texture or its sampler.
    pub fn new_render_target(
        device: &wgpu::Device,
        target_label: &str,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
    ) -> Result<Self> {
        // Step 1: Describe the target. It is one layer, in the caller's
        // format.
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };

        // Step 2: Create the texture.
        let texture = try_run_gpu_work_capturing_errors(device, || {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(target_label),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        })
        .map_err(|detail| crate::error::RendererError::Other {
            detail: format!("offscreen target `{target_label}` texture: {detail}"),
        })?;

        // Step 3: Create the view the passes bind.
        let texture_view = texture.create_view(&wgpu::TextureViewDescriptor::default());

        // Step 4: Create the sampler. A post pass samples the frame it is
        // handed at whatever uv its own shader asks for, and wrapping there
        // would fold the opposite edge of the picture back into it.
        let sampler = try_run_gpu_work_capturing_errors(device, || {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some(target_label),
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                address_mode_w: wgpu::AddressMode::ClampToEdge,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Nearest,
                ..Default::default()
            })
        })
        .map_err(|detail| crate::error::RendererError::Other {
            detail: format!("offscreen target `{target_label}` sampler: {detail}"),
        })?;

        Ok(Self {
            texture,
            texture_view,
            sampler,
            view_dimension: wgpu::TextureViewDimension::D2,
        })
    }

    /// Creates the surface-sized depth buffer, with a sampler for reading it.
    ///
    /// Taking the surface configuration rather than a size keeps the buffer
    /// and the swapchain in step. The renderer rebuilds the depth texture on
    /// every resize by passing the new configuration through here.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::RendererError::Other`] naming the buffer when
    /// the driver refuses the texture or its sampler.
    pub fn new_depth_texture(
        device: &wgpu::Device,
        surface_configuration: &wgpu::SurfaceConfiguration,
        depth_texture_label: &str,
    ) -> Result<Self> {
        // Step 1: Match the surface's size, so the buffer follows the
        // swapchain through every resize.
        let size = wgpu::Extent3d {
            width: surface_configuration.width,
            height: surface_configuration.height,
            depth_or_array_layers: 1,
        };

        // Step 2: Create the texture at the depth format.
        let texture = try_run_gpu_work_capturing_errors(device, || {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(depth_texture_label),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: Self::DEPTH_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        })
        .map_err(|detail| crate::error::RendererError::Other {
            detail: format!("depth texture `{depth_texture_label}`: {detail}"),
        })?;

        // Step 3: Create the view a pass binds.
        let texture_view = texture.create_view(&wgpu::TextureViewDescriptor::default());

        // Step 4: Create a sampler that reads depth values. It is a read
        // sampler, not a comparison one: the depth slot's layout declares a
        // non-filtering sampler, so a comparison sampler could not bind. A
        // lookup reads the depth of the texel under the uv instead of blending
        // across a depth edge.
        let sampler = try_run_gpu_work_capturing_errors(device, || {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("depth_read_sampler"),
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                address_mode_w: wgpu::AddressMode::ClampToEdge,
                mag_filter: wgpu::FilterMode::Nearest,
                min_filter: wgpu::FilterMode::Nearest,
                mipmap_filter: wgpu::MipmapFilterMode::Nearest,
                lod_min_clamp: 0.0,
                lod_max_clamp: 100.0,
                ..Default::default()
            })
        })
        .map_err(|detail| crate::error::RendererError::Other {
            detail: format!("depth texture `{depth_texture_label}` sampler: {detail}"),
        })?;

        Ok(Self {
            texture,
            texture_view,
            sampler,
            view_dimension: wgpu::TextureViewDimension::D2,
        })
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Turns a captured wgpu failure into an error naming the texture and the
/// stage of its creation that failed.
fn texture_failure(
    texture_name: Option<&str>,
    creation_stage: &str,
    detail: String,
) -> crate::error::RendererError {
    crate::error::RendererError::Other {
        detail: format!(
            "texture `{}` failed at {creation_stage}: {detail}",
            texture_name.unwrap_or("<unnamed>")
        ),
    }
}

/// One mip level below level 0: its size and its texels, tightly packed.
struct MipLevel {
    /// How many texels wide the level is.
    width: u32,
    /// How many texels tall the level is.
    height: u32,
    /// The level's texels, `width * height * 4` bytes.
    texels: Vec<u8>,
}

/// Builds the mip levels below level 0, halving each level until one side is a
/// single texel.
///
/// Every level is a box filter of the one above it, which is the filter a
/// texture needs to stop a distant surface reading single texels. A colour
/// texture is filtered in linear light and written back as sRGB, because the
/// average of stored sRGB values is darker than the light it stands for; a
/// normal map is filtered as it is stored, because the shader normalises what
/// it samples.
///
/// Returns an empty list for a texture type this does not build levels for,
/// and for an image one texel across.
fn build_mip_levels(
    texel_bytes: &[u8],
    width: u32,
    height: u32,
    texture_type: TextureType,
) -> Vec<MipLevel> {
    let mut levels = Vec::new();
    let mut source = MipLevel {
        width,
        height,
        texels: texel_bytes.to_vec(),
    };
    while source.width > 1 || source.height > 1 {
        let next_width = (source.width / 2).max(1);
        let next_height = (source.height / 2).max(1);
        let mut texels = Vec::with_capacity(next_width as usize * next_height as usize * 4);
        for row in 0..next_height {
            for column in 0..next_width {
                let mut means = [0.0_f32; 4];
                for (offset_row, offset_column) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                    let source_column = (column * 2 + offset_column).min(source.width - 1);
                    let source_row = (row * 2 + offset_row).min(source.height - 1);
                    let texel_start = ((source_row * source.width + source_column) * 4) as usize;
                    for channel in 0..4 {
                        let stored = source.texels[texel_start + channel] as f32 / 255.0;
                        // The alpha channel is not colour, so it is averaged
                        // as stored in both kinds of texture.
                        means[channel] += match texture_type {
                            TextureType::Color if channel < 3 => srgb_to_linear(stored),
                            _ => stored,
                        };
                    }
                }
                for (channel, mean) in means.iter_mut().enumerate() {
                    *mean /= 4.0;
                    let value = match texture_type {
                        TextureType::Color if channel < 3 => linear_to_srgb(*mean),
                        _ => *mean,
                    };
                    texels.push((value.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
                }
            }
        }
        source = MipLevel {
            width: next_width,
            height: next_height,
            texels,
        };
        levels.push(MipLevel {
            width: source.width,
            height: source.height,
            texels: source.texels.clone(),
        });
    }
    levels
}

/// Decodes one stored sRGB channel to linear light.
fn srgb_to_linear(encoded: f32) -> f32 {
    if encoded <= 0.04045 {
        encoded / 12.92
    } else {
        ((encoded + 0.055) / 1.055).powf(2.4)
    }
}

/// Encodes one linear-light channel as sRGB.
fn linear_to_srgb(linear: f32) -> f32 {
    if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    }
}

#[cfg(test)]
mod tests {
    use super::{build_mip_levels, linear_to_srgb, srgb_to_linear};
    use crate::assets::TextureType;

    #[test]
    fn a_square_texture_halves_down_to_one_texel() {
        let texels = vec![128_u8; 4 * 4 * 4];
        let levels = build_mip_levels(&texels, 4, 4, TextureType::Color);
        let sizes: Vec<(u32, u32)> = levels
            .iter()
            .map(|level| (level.width, level.height))
            .collect();
        assert_eq!(sizes, vec![(2, 2), (1, 1)]);
        assert!(levels
            .iter()
            .all(|level| level.texels.len() == level.width as usize * level.height as usize * 4));
    }

    #[test]
    fn an_odd_side_keeps_its_last_column_until_it_reaches_one() {
        let texels = vec![200_u8; 3 * 2 * 4];
        let levels = build_mip_levels(&texels, 3, 2, TextureType::Normal);
        let sizes: Vec<(u32, u32)> = levels
            .iter()
            .map(|level| (level.width, level.height))
            .collect();
        assert_eq!(sizes, vec![(1, 1)]);
    }

    #[test]
    fn a_colour_level_averages_in_linear_light() {
        // One black texel and three white ones, stored as sRGB.
        let mut texels = Vec::new();
        texels.extend_from_slice(&[0, 0, 0, 255]);
        for _ in 0..3 {
            texels.extend_from_slice(&[255, 255, 255, 255]);
        }
        let levels = build_mip_levels(&texels, 2, 2, TextureType::Color);
        let level = &levels[0];
        // Three quarters of the light survives, so the level sits at 225 in
        // sRGB - not the 191 an average of the stored values would give.
        assert_eq!(level.texels[0], 225);
        assert_eq!(level.texels[3], 255);
    }

    #[test]
    fn a_single_texel_texture_has_no_levels_below_it() {
        let texels = vec![10_u8, 20, 30, 255];
        assert!(build_mip_levels(&texels, 1, 1, TextureType::Color).is_empty());
    }

    #[test]
    fn the_srgb_transfer_round_trips() {
        for encoded_step in 0..=20 {
            let encoded = encoded_step as f32 / 20.0;
            let round_trip = linear_to_srgb(srgb_to_linear(encoded));
            assert!((round_trip - encoded).abs() < 1e-5, "step {encoded_step}");
        }
    }
}
