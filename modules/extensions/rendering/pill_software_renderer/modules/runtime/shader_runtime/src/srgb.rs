//! The sRGB transfer curve, for a shader that samples or writes colour.
//!
//! # Responsibilities
//!
//! - Decode one sRGB channel to linear light ([`srgb_to_linear`]) and encode it
//!   back ([`linear_to_srgb`]).
//! - Build decode and encode tables over a fixed number of steps
//!   ([`srgb_to_linear_table`], [`linear_to_srgb_table`]), for code that
//!   converts every pixel and cannot afford a `pow` per channel.
//!
//! # Design
//!
//! This is the same curve, with the same numbers, as the one in the rendering
//! data crate and the one in the UI renderer's shader. The tables are built from
//! the two functions rather than written out. `pow` comes from `libm`, so a
//! decoded channel is the same bits on every platform.

// External crates
use libm::powf;

// =============================================================================
// Curve
// =============================================================================

/// Converts one sRGB-encoded channel in `[0, 1]` to linear light.
pub fn srgb_to_linear(srgb_channel: f32) -> f32 {
    if srgb_channel <= 0.04045 {
        srgb_channel / 12.92
    } else {
        powf((srgb_channel + 0.055) / 1.055, 2.4)
    }
}

/// Converts one linear-light channel in `[0, 1]` to its sRGB encoding.
pub fn linear_to_srgb(linear_channel: f32) -> f32 {
    if linear_channel <= 0.0031308 {
        linear_channel * 12.92
    } else {
        1.055 * powf(linear_channel, 1.0 / 2.4) - 0.055
    }
}

/// Decodes every sRGB code of a `STEPS`-wide channel to linear light.
///
/// Entry `code` is [`srgb_to_linear`] of `code / (STEPS - 1)`.
pub fn srgb_to_linear_table<const STEPS: usize>() -> [f32; STEPS] {
    let steps = (STEPS.max(2) - 1) as f32;
    core::array::from_fn(|code| srgb_to_linear(code as f32 / steps))
}

/// Encodes every linear step of an `STEPS`-wide channel as sRGB.
///
/// Entry `step` is [`linear_to_srgb`] of `step / (STEPS - 1)`.
pub fn linear_to_srgb_table<const STEPS: usize>() -> [f32; STEPS] {
    let steps = (STEPS.max(2) - 1) as f32;
    core::array::from_fn(|step| linear_to_srgb(step as f32 / steps))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The curve keeps black and white, and a midtone decodes darker.
    #[test]
    fn the_curve_keeps_the_ends_and_darkens_a_midtone() {
        assert_eq!(srgb_to_linear(0.0), 0.0);
        assert_eq!(linear_to_srgb(0.0), 0.0);
        assert!((srgb_to_linear(1.0) - 1.0).abs() < 1e-6);
        assert!((linear_to_srgb(1.0) - 1.0).abs() < 1e-6);
        assert!((srgb_to_linear(0.5) - 0.2140).abs() < 1e-3);
    }

    /// The tables hold the same curve, sampled over their steps.
    #[test]
    fn the_tables_follow_the_curve() {
        let decode: [f32; 32] = srgb_to_linear_table();
        let encode: [f32; 64] = linear_to_srgb_table();

        assert_eq!(decode[0], 0.0);
        assert!((decode[31] - 1.0).abs() < 1e-6);
        assert!((decode[16] - srgb_to_linear(16.0 / 31.0)).abs() < 1e-6);
        assert_eq!(encode[0], 0.0);
        assert!((encode[63] - 1.0).abs() < 1e-6);
    }

    /// A decoded midtone carries less light than the code it came from, which
    /// is the direction the curve runs.
    #[test]
    fn a_decoded_midtone_differs_from_the_value_it_came_from() {
        let midtone: [f32; 32] = srgb_to_linear_table();
        assert!(midtone[16] < 0.5);
    }
}
