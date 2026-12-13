//! Converts colour channels between sRGB and linear light.
//!
//! sRGB is the encoding images and UI colours are usually stored in. Linear
//! light keeps each channel proportional to the brightness it represents,
//! which is the form lighting calculations need.
//!
//! # Responsibilities
//!
//! - [`srgb_to_linear`]: decode an sRGB-encoded channel to linear light, the
//!   way texture import in this crate reads an 8-bit image.
//! - [`linear_to_srgb`]: encode a linear channel as sRGB. The GPU module uses
//!   it to prepare a debug label's colour for the UI painter, which expects
//!   sRGB vertex colours.
//! - [`srgb_to_linear_table`] and [`linear_to_srgb_table`]: the same curves
//!   as lookup tables over a fixed number of steps
//!   ([`SRGB_FIVE_BIT_STEP_COUNT`], [`SRGB_SIX_BIT_STEP_COUNT`],
//!   [`SRGB_ENCODE_STEP_COUNT`]),
//!   for a renderer that converts every pixel and cannot afford a `powf` per
//!   channel.
//!
//! # Design
//!
//! Both directions are plain arithmetic with no GPU involved, so they live in
//! this data crate, and the texture import here and the GPU module call the
//! same copy. The UI painter's shader has its own WGSL version of the curve,
//! and the shader runtime crate keeps another copy on `libm`, so generated
//! shader code gets the same bits on every platform.
//!
//! The tables are built from the two functions rather than written out, so a
//! table cannot drift from the curve. They are generic over their step count
//! because their callers index channels of different widths: a packed RGB565
//! texel has 5-bit red and blue codes and 6-bit green ones, while an encoded
//! result is picked from finer steps so the curve keeps its shape near black.

/// Converts one sRGB-encoded channel in `[0, 1]` to linear light.
pub fn srgb_to_linear(srgb_channel: f32) -> f32 {
    if srgb_channel <= 0.04045 {
        srgb_channel / 12.92
    } else {
        ((srgb_channel + 0.055) / 1.055).powf(2.4)
    }
}

/// Converts one linear-light channel in `[0, 1]` to its sRGB encoding.
///
/// It reverses [`srgb_to_linear`], up to floating-point rounding.
pub fn linear_to_srgb(linear_channel: f32) -> f32 {
    if linear_channel <= 0.0031308 {
        linear_channel * 12.92
    } else {
        1.055 * linear_channel.powf(1.0 / 2.4) - 0.055
    }
}

// =============================================================================
// Constant Tables
// =============================================================================

/// How many steps a table holds for a 5-bit channel code, the red and blue
/// half of an RGB565 pixel.
pub const SRGB_FIVE_BIT_STEP_COUNT: usize = 32;

/// How many steps a table holds for a 6-bit channel code, the green half of an
/// RGB565 pixel.
pub const SRGB_SIX_BIT_STEP_COUNT: usize = 64;

/// How many steps the encoding table holds.
///
/// The table is indexed by a linear value rounded to a step, so this number
/// is also the resolution of the encoded colour. 256 steps are finer than an
/// RGB565 channel everywhere except the darkest band, where one step is
/// coarser than a 5-bit code.
pub const SRGB_ENCODE_STEP_COUNT: usize = 256;

/// Decodes every sRGB code of an `STEPS`-wide channel to linear light.
///
/// Entry `code` is [`srgb_to_linear`] of `code / (STEPS - 1)`, which is the
/// value an RGB565 channel's code stands for.
pub fn srgb_to_linear_table<const STEPS: usize>() -> [f32; STEPS] {
    let last_step = (STEPS - 1).max(1) as f32;
    std::array::from_fn(|code| srgb_to_linear(code as f32 / last_step))
}

/// Encodes every linear step of an `STEPS`-wide channel as sRGB.
///
/// Entry `step` is [`linear_to_srgb`] of `step / (STEPS - 1)`.
pub fn linear_to_srgb_table<const STEPS: usize>() -> [f32; STEPS] {
    let last_step = (STEPS - 1).max(1) as f32;
    std::array::from_fn(|step| linear_to_srgb(step as f32 / last_step))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_curve_keeps_black_and_white() {
        assert_eq!(srgb_to_linear(0.0), 0.0);
        assert_eq!(linear_to_srgb(0.0), 0.0);
        assert!((srgb_to_linear(1.0) - 1.0).abs() < 1e-6);
        assert!((linear_to_srgb(1.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_midtone_decodes_darker_and_round_trips() {
        let linear_channel = srgb_to_linear(0.5);
        assert!(
            (linear_channel - 0.2140).abs() < 1e-3,
            "0.5 in sRGB is about 0.214 linear"
        );
        for step in 0..=20 {
            let srgb_channel = step as f32 / 20.0;
            assert!(
                (linear_to_srgb(srgb_to_linear(srgb_channel)) - srgb_channel).abs() < 1e-5,
                "{srgb_channel} survives the round trip"
            );
        }
    }

    /// The decode tables keep the curve's endpoints and its shape: black stays
    /// black, the top code stays white, and a middle code holds the value the
    /// function gives it.
    #[test]
    fn the_decode_tables_follow_the_curve() {
        let five_bit_decode_table: [f32; SRGB_FIVE_BIT_STEP_COUNT] = srgb_to_linear_table();
        let six_bit_decode_table: [f32; SRGB_SIX_BIT_STEP_COUNT] = srgb_to_linear_table();

        assert_eq!(five_bit_decode_table[0], 0.0);
        assert_eq!(six_bit_decode_table[0], 0.0);
        assert!((five_bit_decode_table[SRGB_FIVE_BIT_STEP_COUNT - 1] - 1.0).abs() < 1e-6);
        assert!((six_bit_decode_table[SRGB_SIX_BIT_STEP_COUNT - 1] - 1.0).abs() < 1e-6);
        assert!((five_bit_decode_table[16] - srgb_to_linear(16.0 / 31.0)).abs() < 1e-6);
        assert!((six_bit_decode_table[32] - srgb_to_linear(32.0 / 63.0)).abs() < 1e-6);
    }

    /// The encode table is the curve over equal linear steps, so an entry and
    /// the function it came from agree.
    #[test]
    fn the_encode_table_follows_the_curve() {
        let encode_table: [f32; SRGB_ENCODE_STEP_COUNT] = linear_to_srgb_table();

        assert_eq!(encode_table[0], 0.0);
        assert!((encode_table[SRGB_ENCODE_STEP_COUNT - 1] - 1.0).abs() < 1e-6);
        let middle_index = SRGB_ENCODE_STEP_COUNT / 2;
        let expected = linear_to_srgb(middle_index as f32 / (SRGB_ENCODE_STEP_COUNT - 1) as f32);
        assert!((encode_table[middle_index] - expected).abs() < 1e-6);
    }
}
