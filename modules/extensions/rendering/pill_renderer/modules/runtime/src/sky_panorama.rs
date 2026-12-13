//! The scene's sky, kept where a shader can sample it by direction.
//!
//! # Responsibilities
//!
//! - Copy a panorama's texels into one buffer a shader can index.
//! - Carry the panorama's size, so a uv turns into a texel.
//!
//! # Design
//!
//! The ray tracing pass builds its descriptor set by hand out of raw Vulkan
//! handles and has no sampler and no image view to give a shader. So a panorama
//! travels as a storage buffer of its own texels: one `Rgba16Float` texel is
//! two `u32`s, which a shader decodes with `f16tof32` and blends itself,
//! following the same rule [`equirect_footprint`] states in Rust.
//!
//! The bytes are the texture's own, so nothing is re-encoded on the way to the
//! GPU. Only an equirectangular image has them: no other texture type is read
//! by direction.
//!
//! [`equirect_footprint`]: pill_rendering::assets::equirect_footprint

// External crates
use wgpu::util::DeviceExt;

// Current crate
use crate::assets::{Texture, TextureType};

// =============================================================================
// Panorama
// =============================================================================

/// One panorama's texels on the GPU, and how many there are.
pub(crate) struct Panorama {
    /// The texels, two `u32`s each, in row-major order.
    texel_buffer: wgpu::Buffer,
    /// The panorama's size in texels.
    texel_size: (u32, u32),
}

impl Panorama {
    /// Uploads `texture` as a panorama, or returns `None` when it is not one:
    /// only an equirectangular image is read by direction, and an image with no
    /// texels has nothing to read.
    pub(crate) fn new(
        device: &wgpu::Device,
        texture_name: &str,
        texture: &Texture,
    ) -> Option<Self> {
        let byte_count = upload_byte_count(texture)?;
        let texel_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(&format!("{texture_name}_panorama")),
            contents: &texture.rgba[..byte_count as usize],
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        });
        // The initial contents are the whole upload; the renderer only rebuilds
        // one of these when the image changes.
        Some(Self {
            texel_buffer,
            texel_size: (texture.width, texture.height),
        })
    }

    /// The texels, as a storage buffer.
    pub(crate) fn texel_buffer(&self) -> &wgpu::Buffer {
        &self.texel_buffer
    }

    /// The panorama's size in texels.
    pub(crate) fn texel_size(&self) -> (u32, u32) {
        (self.texel_size.0, self.texel_size.1)
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns how many bytes of an equirectangular texture's texels a panorama
/// buffer holds, or `None` when the texture is not one or does not hold them.
///
/// The whole image is held, so the count is the size the shader indexes with.
fn upload_byte_count(texture: &Texture) -> Option<u64> {
    if texture.texture_type != TextureType::Equirect {
        return None;
    }
    let texel_bytes = texture.texture_type.bytes_per_texel();
    let texel_count = (texture.width as usize)
        .checked_mul(texture.height as usize)
        .filter(|count| *count > 0)?;
    let byte_count = texel_count * texel_bytes;
    // A texture the import left short of its declared size is not uploaded: a
    // shader reading past the end of the buffer would read another asset's
    // memory, and a sky that never loaded has a stand-in colour.
    (texture.rgba.len() >= byte_count).then_some(byte_count as u64)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn panorama_texture(width: u32, height: u32) -> Texture {
        // Eight bytes per texel of an environment image, so the length says the
        // image is whole for the size it declares.
        Texture {
            name: "sky".to_owned(),
            rgba: vec![0; width as usize * height as usize * 8],
            width,
            height,
            texture_type: TextureType::Equirect,
            placement: pill_rendering::assets::TexturePlacement::Auto,
        }
    }

    /// The buffer holds every texel of the panorama, which is the count the
    /// shader indexes with.
    #[test]
    fn a_panorama_uploads_all_of_its_texels() {
        assert_eq!(
            upload_byte_count(&panorama_texture(2048, 1024)),
            Some(2048 * 1024 * 8)
        );
    }

    /// A texture that is not a panorama, or whose texels are not all there, has
    /// no buffer: a shader reads a sky that was never sampled as the stand-in
    /// colour, not as another asset's memory.
    #[test]
    fn only_a_whole_panorama_uploads() {
        let colour_map = Texture {
            texture_type: TextureType::Color,
            ..panorama_texture(4, 2)
        };
        assert_eq!(upload_byte_count(&colour_map), None);

        let truncated_texture = Texture {
            rgba: vec![0; 4 * 2 * 8 - 1],
            ..panorama_texture(4, 2)
        };
        assert_eq!(upload_byte_count(&truncated_texture), None);

        assert_eq!(upload_byte_count(&panorama_texture(0, 0)), None);
    }
}
