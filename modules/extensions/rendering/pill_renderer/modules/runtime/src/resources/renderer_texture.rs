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
    gpu::sampler::clamp_sampler,
    gpu::texture::create_texture_with_view,
    gpu::texture_uploader::TextureUploader,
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
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_texture(
        device: &wgpu::Device,
        uploader: &TextureUploader,
        encoder: &mut wgpu::CommandEncoder,
        texture_name: Option<&str>,
        texel_bytes: &[u8],
        width: u32,
        height: u32,
        texture_type: TextureType,
        staging: Option<&wgpu::Buffer>,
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

        // Step 2b: Only RGBA8 images get mips: panoramas are rarely minified and cubes filter
        // across their own seams. Levels are drawn on the GPU, so the texture is a render target.
        let mip_level_count = mip_level_count(width, height, texture_type);
        let mut usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        if mip_level_count > 1 {
            usage |= wgpu::TextureUsages::RENDER_ATTACHMENT;
        }

        // Step 3: Create the texture inside an error scope, so a refusal names this texture
        // instead of hitting the device's error handler; a refused copy shows at the submit.
        let texture = try_run_gpu_work_capturing_errors(device, || {
            device.create_texture(&wgpu::TextureDescriptor {
                label: texture_name,
                size,
                mip_level_count,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        })
        .map_err(|detail| texture_failure(texture_name, "creation", detail))?;

        // The copy and mip draws reach the GPU when `encoder` is submitted, which has to happen
        // before any submit that samples the texture.
        uploader.upload(
            device,
            encoder,
            &texture,
            texel_bytes,
            (width, height),
            layer_count,
            bytes_per_texel,
            staging,
        );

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
    /// The caller picks the format because the rendering chain has to carry the range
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
        // Step 1: Create the target and the view the passes bind. It is one
        // layer, in the caller's format.
        let (texture, texture_view) = try_run_gpu_work_capturing_errors(device, || {
            create_texture_with_view(
                device,
                target_label,
                (width, height),
                format,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            )
        })
        .map_err(|detail| crate::error::RendererError::Other {
            detail: format!("offscreen target `{target_label}` texture: {detail}"),
        })?;

        // Step 2: Create the sampler. A post pass samples the frame it is
        // handed at whatever uv its own shader asks for, and wrapping there
        // would fold the opposite edge of the picture back into it.
        let sampler = try_run_gpu_work_capturing_errors(device, || {
            clamp_sampler(device, target_label, wgpu::FilterMode::Linear)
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

    /// Creates one G-buffer channel texture: a render target that the debug
    /// view reads with a nearest sampler, whatever its numeric format.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::RendererError::Other`] naming the channel when
    /// the driver refuses the texture or its sampler.
    pub fn new_gbuffer_channel(
        device: &wgpu::Device,
        channel_label: &str,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
    ) -> Result<Self> {
        let (texture, texture_view) = try_run_gpu_work_capturing_errors(device, || {
            create_texture_with_view(
                device,
                channel_label,
                (width.max(1), height.max(1)),
                format,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            )
        })
        .map_err(|detail| crate::error::RendererError::Other {
            detail: format!("G-buffer channel `{channel_label}` texture: {detail}"),
        })?;
        let sampler = try_run_gpu_work_capturing_errors(device, || {
            clamp_sampler(device, "gbuffer_channel_sampler", wgpu::FilterMode::Nearest)
        })
        .map_err(|detail| crate::error::RendererError::Other {
            detail: format!("G-buffer channel `{channel_label}` sampler: {detail}"),
        })?;
        Ok(Self {
            texture,
            texture_view,
            sampler,
            view_dimension: wgpu::TextureViewDimension::D2,
        })
    }

    /// Creates the depth buffer for a surface of `size` texels, with a sampler
    /// for reading it.
    ///
    /// The renderer rebuilds the depth texture on every resize by passing the
    /// new surface size through here.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::RendererError::Other`] naming the buffer when
    /// the driver refuses the texture or its sampler.
    pub fn new_depth_texture(
        device: &wgpu::Device,
        size: (u32, u32),
        depth_texture_label: &str,
    ) -> Result<Self> {
        // Step 1: Create the texture at the depth format and the view a pass
        // binds.
        let (texture, texture_view) = try_run_gpu_work_capturing_errors(device, || {
            create_texture_with_view(
                device,
                depth_texture_label,
                size,
                Self::DEPTH_FORMAT,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            )
        })
        .map_err(|detail| crate::error::RendererError::Other {
            detail: format!("depth texture `{depth_texture_label}`: {detail}"),
        })?;

        // Step 2: Create a sampler that reads depth values. It is a read
        // sampler, not a comparison one: the depth slot's layout declares a
        // non-filtering sampler, so a comparison sampler could not bind. A
        // lookup reads the depth of the texel under the uv instead of blending
        // across a depth edge.
        let sampler = try_run_gpu_work_capturing_errors(device, || {
            clamp_sampler(device, "depth_read_sampler", wgpu::FilterMode::Nearest)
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

/// Mip levels for this size and type: halving down to 1x1 for RGBA8 images, one level for a
/// panorama or a cube.
fn mip_level_count(width: u32, height: u32, texture_type: TextureType) -> u32 {
    match texture_type {
        TextureType::Color | TextureType::Normal => {
            u32::BITS - width.max(height).max(1).leading_zeros()
        }
        TextureType::Equirect | TextureType::Cubemap => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::mip_level_count;
    use crate::assets::TextureType;

    #[test]
    fn mip_count_4x4_colour_is_3() {
        assert_eq!(mip_level_count(4, 4, TextureType::Color), 3);
    }

    #[test]
    fn mip_count_3x2_normal_is_2() {
        assert_eq!(mip_level_count(3, 2, TextureType::Normal), 2);
    }

    #[test]
    fn mip_count_1x1_is_1() {
        assert_eq!(mip_level_count(1, 1, TextureType::Color), 1);
    }

    #[test]
    fn mip_count_2048_colour_is_12() {
        assert_eq!(mip_level_count(2048, 1024, TextureType::Color), 12);
    }

    #[test]
    fn mip_count_equirect_is_1() {
        assert_eq!(mip_level_count(2048, 1024, TextureType::Equirect), 1);
    }
}
