//! # Responsibilities
//! - Names the texel formats of the pass interface in wgpu.

// External crates
use pill_renderer_api::gpu::TextureFormat;

macro_rules! define_format_pairs {
    ($($format:ident),* $(,)?) => {
        /// The wgpu format behind one a pass names.
        pub(crate) fn to_wgpu_format(format: TextureFormat) -> wgpu::TextureFormat {
            match format {
                $(TextureFormat::$format => wgpu::TextureFormat::$format,)*
            }
        }

        /// `None` for a format no pass can name.
        pub(crate) fn from_wgpu_format(format: wgpu::TextureFormat) -> Option<TextureFormat> {
            match format {
                $(wgpu::TextureFormat::$format => Some(TextureFormat::$format),)*
                _ => None,
            }
        }
    };
}

define_format_pairs!(
    R8Unorm,
    R16Float,
    R32Float,
    R32Uint,
    Rg16Float,
    Rg32Float,
    Rgba8Unorm,
    Rgba8UnormSrgb,
    Bgra8Unorm,
    Bgra8UnormSrgb,
    Rgb10a2Unorm,
    Rg11b10Ufloat,
    Rgba16Float,
    Rgba32Float,
    Depth16Unorm,
    Depth32Float,
);
