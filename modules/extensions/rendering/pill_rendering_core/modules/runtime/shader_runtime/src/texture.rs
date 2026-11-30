//! Nearest sampling of a 2D texture, over the processor renderer's texels.
//!
//! # Responsibilities
//!
//! - Hold a texture's dimensions and its packed RGB565 texels ([`Texture2d`]).
//! - Read the texel a coordinate points at ([`Texture2d::sample_nearest`]) as
//!   a linear-light [`Vec4`] with opaque alpha.
//!
//! # Design
//!
//! The texels are the ones the processor renderer already keeps: 16-bit RGB565,
//! sRGB-encoded, row-major from the top-left. A shader samples linear light, so
//! the read decodes each channel through [`srgb::srgb_to_linear`]. A caller
//! that samples a texture once per pixel builds the decode tables once and
//! indexes them, which is what [`srgb::srgb_to_linear_table`] is for.
//!
//! The coordinate follows the renderer's convention: `(0, 0)` is the top-left
//! texel, `(1, 1)` the bottom-right one, and a coordinate outside the texture
//! reads the nearest edge texel, as a clamped sampler does.

// Current crate
use crate::functions::clamp_unit;
use crate::srgb::srgb_to_linear;
use crate::vec::Vec4;

// =============================================================================
// Texture2d
// =============================================================================

/// A texture's packed texels, borrowed for one draw.
///
/// The texels are RGB565 either way; what changes is how a read treats them. A
/// colour map is sRGB-encoded and is decoded to linear light, which is what a
/// shader multiplies. A map that carries numbers - a normal map is the one the
/// engine ships - is read as it was written, because a normal is not a colour
/// and decoding it would bend every normal towards the light.
#[derive(Clone, Copy, Debug)]
pub struct Texture2d<'a> {
    /// Texels across.
    width: u32,
    /// Texel rows.
    height: u32,
    /// The packed RGB565 texels, row-major from the top-left.
    texels: &'a [u16],
    /// Whether the texels are sRGB-encoded colour, which a read decodes.
    colour: bool,
}

impl<'a> Texture2d<'a> {
    /// A colour texture over `texels`, which must be `width * height` long.
    ///
    /// A texel count that disagrees with the dimensions is not refused here:
    /// the sampler reads only the texels the dimensions name, so a truncated
    /// buffer reads black past its end instead of out of bounds.
    pub const fn new(width: u32, height: u32, texels: &'a [u16]) -> Self {
        Self {
            width,
            height,
            texels,
            colour: true,
        }
    }

    /// A texture over `texels` holding numbers rather than colour, so a read
    /// returns them unchanged.
    pub const fn data(width: u32, height: u32, texels: &'a [u16]) -> Self {
        Self {
            width,
            height,
            texels,
            colour: false,
        }
    }

    /// Texels across.
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Texel rows.
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// The texel under `uv`, as linear light with opaque alpha, or as the
    /// numbers it holds for a data texture.
    ///
    /// A texture with no texels samples as black, and one with no area as
    /// black too: a sampler with nothing to read returns the absence of light
    /// rather than an arbitrary texel.
    pub fn sample_nearest(&self, uv: crate::vec::Vec2) -> Vec4 {
        if self.width == 0 || self.height == 0 {
            return Vec4::new(0.0, 0.0, 0.0, 1.0);
        }
        let x = (clamp_unit(uv.x) * self.width as f32) as usize;
        let y = (clamp_unit(uv.y) * self.height as f32) as usize;
        let x = x.min(self.width as usize - 1);
        let y = y.min(self.height as usize - 1);
        let Some(&texel) = self.texels.get(y * self.width as usize + x) else {
            return Vec4::new(0.0, 0.0, 0.0, 1.0);
        };
        let channel = |value: f32| {
            if self.colour {
                srgb_to_linear(value)
            } else {
                value
            }
        };
        let red = channel(((texel >> 11) & 0x1F) as f32 / 31.0);
        let green = channel(((texel >> 5) & 0x3F) as f32 / 63.0);
        let blue = channel((texel & 0x1F) as f32 / 31.0);
        Vec4::new(red, green, blue, 1.0)
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vec::Vec2;

    /// A 2x2 texture whose four texels are the primary colours.
    fn checkerboard() -> [u16; 4] {
        [0xF800, 0x07E0, 0x001F, 0xFFFF]
    }

    /// Each corner reads the texel stored there, in linear light.
    #[test]
    fn sampling_reads_the_texel_under_the_coordinate() {
        let texels = checkerboard();
        let texture = Texture2d::new(2, 2, &texels);

        let top_left = texture.sample_nearest(Vec2::new(0.0, 0.0));
        assert_eq!(top_left, Vec4::new(1.0, 0.0, 0.0, 1.0));
        assert_eq!(
            texture.sample_nearest(Vec2::new(0.9, 0.0)),
            Vec4::new(0.0, 1.0, 0.0, 1.0)
        );
        assert_eq!(
            texture.sample_nearest(Vec2::new(0.0, 0.9)),
            Vec4::new(0.0, 0.0, 1.0, 1.0)
        );
        assert_eq!(
            texture.sample_nearest(Vec2::new(0.9, 0.9)),
            Vec4::new(1.0, 1.0, 1.0, 1.0)
        );
    }

    /// A coordinate outside the texture reads the edge texel, and a texture
    /// with no texels reads black.
    #[test]
    fn sampling_clamps_and_survives_an_empty_texture() {
        let texels = checkerboard();
        let texture = Texture2d::new(2, 2, &texels);
        assert_eq!(
            texture.sample_nearest(Vec2::new(-3.0, -3.0)),
            Vec4::new(1.0, 0.0, 0.0, 1.0)
        );
        assert_eq!(
            Texture2d::new(0, 0, &[]).sample_nearest(Vec2::ZERO),
            Vec4::new(0.0, 0.0, 0.0, 1.0)
        );
    }

    /// A data texture returns its numbers as they were stored, where a colour
    /// texture decodes the same texel as sRGB. That is what keeps a normal map a
    /// direction rather than a colour.
    #[test]
    fn a_data_texture_is_not_decoded_as_colour() {
        // Half red, half green and full blue: the texel that means "straight out
        // of the surface" once a shader turns it into a direction.
        let texels = [0x7BFF_u16];
        let uv = Vec2::new(0.5, 0.5);
        let colour = Texture2d::new(1, 1, &texels).sample_nearest(uv);
        let data = Texture2d::data(1, 1, &texels).sample_nearest(uv);

        assert!(
            (data.x - 0.4839).abs() < 1.0e-3,
            "the data texel's red is {}",
            data.x
        );
        assert_eq!(data.z, 1.0);
        assert!(
            colour.x < data.x,
            "the colour texture did not decode its texel: {} against {}",
            colour.x,
            data.x
        );
    }
}
