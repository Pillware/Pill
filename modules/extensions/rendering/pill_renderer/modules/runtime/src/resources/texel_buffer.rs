//! A texture's texels, kept where a shader can index them instead of sampling
//! them.
//!
//! # Responsibilities
//!
//! - Copy one image's whole texel grid into a storage buffer.
//! - Carry the grid's size and the type that says how a texel decodes, so a
//!   shader turns an index back into the value the image holds.
//!
//! # Design
//!
//! A shader that builds its own descriptor set out of raw handles has no
//! sampler and no image view to bind: the ray tracing pass is one. So an image
//! it reads travels as a storage buffer of its own texels, which the shader
//! reads with an index and decodes itself. The bytes are the texture's own, so
//! nothing is re-encoded on the way to the GPU.
//!
//! The type is general: any texture whose image is whole has a grid a buffer
//! can hold, whatever its texel layout. Which textures are copied is the
//! caller's choice - `RenderingResourcesManager` holds the ones the current
//! consumers ask for - so a new consumer names its texture types there rather
//! than changing this module, and it knows the layout of the texels it reads
//! because it is the one that asked for them.
//!
//! Only a whole image is copied. One left short of its declared size would have
//! a shader read past the end of the buffer, into another asset's memory.
//!
//! [`RenderingResourcesManager`]: crate::resources::manager::RenderingResourcesManager

// External crates
use wgpu::util::DeviceExt;

// Current crate
use crate::assets::Texture;

// =============================================================================
// TexelBuffer
// =============================================================================

/// One image's texels on the GPU.
#[cfg_attr(not(ray_tracing_enabled), allow(dead_code))]
pub(crate) struct TexelBuffer {
    /// The texels, in row-major order, one layer after another.
    texel_buffer: wgpu::Buffer,
    /// The image's size in texels: one layer's width and height.
    texel_size: (u32, u32),
}

impl TexelBuffer {
    /// Uploads `texture`'s texels, or returns `None` when the image is not
    /// whole.
    ///
    /// `texture_name` labels the buffer, so a validation error names the image
    /// it came from.
    pub(crate) fn new(
        device: &wgpu::Device,
        texture_name: &str,
        texture: &Texture,
    ) -> Option<Self> {
        let byte_count = whole_image_byte_count(texture)?;
        let texel_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(&format!("{texture_name}_texels")),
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
    #[cfg_attr(not(ray_tracing_enabled), allow(dead_code))]
    pub(crate) fn texel_buffer(&self) -> &wgpu::Buffer {
        &self.texel_buffer
    }

    /// The image's size in texels: one layer's width and height.
    #[cfg_attr(not(ray_tracing_enabled), allow(dead_code))]
    pub(crate) fn texel_size(&self) -> (u32, u32) {
        self.texel_size
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns how many bytes of `texture`'s texels a buffer holds, or `None` when
/// the image is not whole.
///
/// Every layer counts, so a cubemap's six faces are all there or the image is
/// refused.
fn whole_image_byte_count(texture: &Texture) -> Option<u64> {
    let texel_bytes = texture.texture_type.bytes_per_texel();
    let layer_count = texture.texture_type.layer_count() as usize;
    let texel_count = (texture.width as usize)
        .checked_mul(texture.height as usize)
        .and_then(|layer_texels| layer_texels.checked_mul(layer_count))
        .filter(|count| *count > 0)?;
    let byte_count = texel_count * texel_bytes;
    (texture.rgba.len() >= byte_count).then_some(byte_count as u64)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::TextureType;

    fn texture(texture_type: TextureType, width: u32, height: u32) -> Texture {
        let layer_count = texture_type.layer_count() as usize;
        Texture {
            name: "image".to_owned(),
            rgba: vec![
                0;
                width as usize
                    * height as usize
                    * layer_count
                    * texture_type.bytes_per_texel()
            ]
            .into(),
            width,
            height,
            texture_type,
            placement: pill_rendering::assets::TexturePlacement::Auto,
            source: None,
        }
    }

    /// Any image gives a buffer holding every texel of it, whatever the type:
    /// the count a shader indexes with is the whole grid.
    #[test]
    fn every_whole_image_gives_its_texels() {
        assert_eq!(
            whole_image_byte_count(&texture(TextureType::Equirect, 2048, 1024)),
            Some(2048 * 1024 * 8)
        );
        assert_eq!(
            whole_image_byte_count(&texture(TextureType::Color, 256, 256)),
            Some(256 * 256 * 4)
        );
        assert_eq!(
            whole_image_byte_count(&texture(TextureType::Normal, 256, 256)),
            Some(256 * 256 * 4)
        );
    }

    /// A cubemap is six faces, and all six have to be there: the buffer holds
    /// one grid after another.
    #[test]
    fn a_cubemap_counts_all_six_faces() {
        assert_eq!(
            whole_image_byte_count(&texture(TextureType::Cubemap, 64, 64)),
            Some(64 * 64 * 6 * 8)
        );

        let five_faces = Texture {
            rgba: vec![0; 64 * 64 * 5 * 8].into(),
            ..texture(TextureType::Cubemap, 64, 64)
        };
        assert_eq!(whole_image_byte_count(&five_faces), None);
    }

    /// An image that is not whole, or that has no texels at all, has no buffer:
    /// a shader reading past the end would read another asset's memory.
    #[test]
    fn only_a_whole_image_uploads() {
        let truncated_texture = Texture {
            rgba: vec![0; 4 * 2 * 8 - 1].into(),
            ..texture(TextureType::Equirect, 4, 2)
        };
        assert_eq!(whole_image_byte_count(&truncated_texture), None);

        assert_eq!(
            whole_image_byte_count(&texture(TextureType::Color, 0, 0)),
            None
        );
    }
}
