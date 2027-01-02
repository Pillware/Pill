//! The single-sample 2D textures the renderer creates for render targets and
//! uploaded images.
//!
//! # Responsibilities
//!
//! - Create a single-sample 2D texture ([`create_texture_2d`]) and the same
//!   with its default view ([`create_texture_with_view`]).
//! - Write a whole image into one mip level of a 2D texture
//!   ([`write_texture_mip_level`]).
//! - Create a texture and upload a packed `Rgba8UnormSrgb` image into it in
//!   one step ([`upload_rgba8_texture`]).
//!
//! # Design
//!
//! Render targets, snapshot targets, the UI's held textures and the editor's
//! icon sheet all differ only in their size, format and usage; the descriptor
//! they share lives here once. A texture with a mip chain of its own or inside
//! an error scope still calls these - a failure stays captured by the
//! caller's scope.

// =============================================================================
// Texture
// =============================================================================

use wgpu::{
    Device, Extent3d, Origin3d, Queue, TexelCopyBufferLayout, TexelCopyTextureInfo, Texture,
    TextureAspect, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages, TextureView,
    TextureViewDescriptor,
};

/// Creates a single-sample 2D texture of `size` texels with `mip_level_count` levels.
pub(crate) fn create_texture_2d(
    device: &Device,
    label: &str,
    (width, height): (u32, u32),
    mip_level_count: u32,
    format: TextureFormat,
    usage: TextureUsages,
) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

/// Creates a single-sample, single-mip 2D texture of `size` texels and its
/// default view.
pub(crate) fn create_texture_with_view(
    device: &Device,
    label: &str,
    size: (u32, u32),
    format: TextureFormat,
    usage: TextureUsages,
) -> (Texture, TextureView) {
    let texture = create_texture_2d(device, label, size, 1, format, usage);
    let view = texture.create_view(&TextureViewDescriptor::default());
    (texture, view)
}

/// A view of one mip level of `texture`.
pub(crate) fn level_view(texture: &Texture, level: u32) -> TextureView {
    texture.create_view(&TextureViewDescriptor {
        label: Some("one level"),
        base_mip_level: level,
        mip_level_count: Some(1),
        ..Default::default()
    })
}

/// Writes `texels` into `mip_level` of a 2D texture `layer_count` layers deep,
/// with tightly packed rows of `bytes_per_texel` bytes each.
pub(crate) fn write_texture_mip_level(
    queue: &Queue,
    texture: &Texture,
    mip_level: u32,
    (width, height): (u32, u32),
    layer_count: u32,
    bytes_per_texel: u32,
    texels: &[u8],
) {
    queue.write_texture(
        TexelCopyTextureInfo {
            texture,
            mip_level,
            origin: Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        texels,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(bytes_per_texel * width),
            rows_per_image: Some(height),
        },
        Extent3d {
            width,
            height,
            depth_or_array_layers: layer_count,
        },
    );
}

/// Creates an `Rgba8UnormSrgb` texture of `size` texels, uploads `pixels`
/// (four bytes per texel, rows packed) into it, and returns both the texture
/// and its view.
pub(crate) fn upload_rgba8_texture(
    device: &Device,
    queue: &Queue,
    label: &str,
    size: (u32, u32),
    pixels: &[u8],
) -> (Texture, TextureView) {
    let (texture, view) = create_texture_with_view(
        device,
        label,
        size,
        TextureFormat::Rgba8UnormSrgb,
        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
    );
    write_texture_mip_level(queue, &texture, 0, size, 1, 4, pixels);
    (texture, view)
}
