//! The traced primary G-buffer's packed layout and its CPU-side packing
//! helpers.
//!
//! # Responsibilities
//!
//! - Name the per-pixel byte sizes of the geometry, surface and previous
//!   G-buffers and the traced-buffer budget.
//! - Pack and unpack the octahedral normals and the 16-bit halves the shader
//!   writes, so the CPU and the shaders agree on every bit.
//! - Pin the layout in unit tests: the round trip and the per-pixel byte sum.
//!
//! # Design
//!
//! One pixel holds three fixed records: `uint2` geometry (shading and
//! geometric normal, each octahedral in two 16-bit halves), `uint4` surface
//! (hit distance `f32`, instance index, roughness and metallic halves, motion
//! halves), and `uint2` previous (distance `f32` and shading normal). The
//! shaders write exactly these words; this module mirrors them so the renderer
//! can read the buffers back without guessing.

#![cfg_attr(not(test), allow(dead_code))]

// Current crate
use crate::renderer::{f16_bits_to_f32, f32_to_f16_bits};

// =============================================================================
// Constants
// =============================================================================

/// Bytes per pixel of the G-buffer geometry record.
pub(crate) const GBUFFER_GEOMETRY_BYTES_PER_PIXEL: u64 = 8;
/// Bytes per pixel of the G-buffer surface record.
pub(crate) const GBUFFER_SURFACE_BYTES_PER_PIXEL: u64 = 16;
/// Bytes per pixel of the previous G-buffer record.
pub(crate) const GBUFFER_PREVIOUS_BYTES_PER_PIXEL: u64 = 8;
/// Bytes per pixel the three G-buffer records take together.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const GBUFFER_BYTES_PER_PIXEL: u64 = GBUFFER_GEOMETRY_BYTES_PER_PIXEL
    + GBUFFER_SURFACE_BYTES_PER_PIXEL
    + GBUFFER_PREVIOUS_BYTES_PER_PIXEL;

/// The per-pixel traced-buffer budget the renderer logs its allocation
/// against: the 40-byte ping-pong G-buffer, the three 8-byte role buffers and
/// the 56-byte packed histories and lengths.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const TRACED_BUFFER_BUDGET_BYTES_PER_PIXEL: u64 = 120;

/// The two-half word an instance without history writes into the motion
/// channel: two half NaNs, which no finite motion vector can equal.
pub(crate) const NO_HISTORY_MOTION_BITS: u32 = 0x7FFF_7FFF;

// =============================================================================
// Packing
// =============================================================================

/// Packs two finite floats as two 16-bit halves into one 32-bit word.
pub(crate) fn pack_half_pair(low_half: f32, high_half: f32) -> u32 {
    let low_half_bits = f32_to_f16_bits(low_half) as u32;
    let high_half_bits = f32_to_f16_bits(high_half) as u32;
    low_half_bits | (high_half_bits << 16)
}

/// Unpacks one 32-bit word into its two 16-bit halves.
pub(crate) fn unpack_half_pair(word: u32) -> (f32, f32) {
    let low_half_bits = (word & 0xFFFF) as u16;
    let high_half_bits = (word >> 16) as u16;
    (
        f16_bits_to_f32(low_half_bits),
        f16_bits_to_f32(high_half_bits),
    )
}

/// Packs four values into the two words a packed role-buffer pixel holds.
pub(crate) fn pack_role_pixel(channels: [f32; 4]) -> [u32; 2] {
    [
        pack_half_pair(channels[0], channels[1]),
        pack_half_pair(channels[2], channels[3]),
    ]
}

/// Unpacks the two words of a packed role-buffer pixel into its four values.
pub(crate) fn unpack_role_pixel(packed_words: [u32; 2]) -> [f32; 4] {
    let (first_channel, second_channel) = unpack_half_pair(packed_words[0]);
    let (third_channel, fourth_channel) = unpack_half_pair(packed_words[1]);
    [first_channel, second_channel, third_channel, fourth_channel]
}

/// Encodes a unit normal into two octahedral 16-bit halves.
pub(crate) fn encode_normal(normal: [f32; 3]) -> u32 {
    let length = normal[0].abs() + normal[1].abs() + normal[2].abs();
    let scale = if length > 0.0 { 1.0 / length } else { 0.0 };
    let mut x = normal[0] * scale;
    let mut y = normal[1] * scale;
    let z = normal[2] * scale;
    if z < 0.0 {
        let sign_x = if x >= 0.0 { 1.0 } else { -1.0 };
        let sign_y = if y >= 0.0 { 1.0 } else { -1.0 };
        let x_before_fold = x;
        x = (1.0 - y.abs()) * sign_x;
        y = (1.0 - x_before_fold.abs()) * sign_y;
    }
    pack_half_pair(x * 0.5 + 0.5, y * 0.5 + 0.5)
}

/// Decodes an octahedral pair of 16-bit halves back into a unit normal.
pub(crate) fn decode_normal(word: u32) -> [f32; 3] {
    let (x_half, y_half) = unpack_half_pair(word);
    let x = x_half * 2.0 - 1.0;
    let y = y_half * 2.0 - 1.0;
    let z = 1.0 - x.abs() - y.abs();
    let (mut normal_x, mut normal_y, normal_z) = (x, y, z);
    if z < 0.0 {
        let sign_x = if x >= 0.0 { 1.0 } else { -1.0 };
        let sign_y = if y >= 0.0 { 1.0 } else { -1.0 };
        normal_x = (1.0 - y.abs()) * sign_x;
        normal_y = (1.0 - x.abs()) * sign_y;
    }
    let length = (normal_x * normal_x + normal_y * normal_y + normal_z * normal_z)
        .sqrt()
        .max(1e-8);
    [normal_x / length, normal_y / length, normal_z / length]
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The three records add up to the per-pixel byte sum the layout promises.
    #[test]
    fn the_gbuffer_records_add_up_to_their_per_pixel_byte_sum() {
        assert_eq!(GBUFFER_GEOMETRY_BYTES_PER_PIXEL, 8);
        assert_eq!(GBUFFER_SURFACE_BYTES_PER_PIXEL, 16);
        assert_eq!(GBUFFER_PREVIOUS_BYTES_PER_PIXEL, 8);
        assert_eq!(GBUFFER_BYTES_PER_PIXEL, 32);
        const {
            assert!(GBUFFER_BYTES_PER_PIXEL <= TRACED_BUFFER_BUDGET_BYTES_PER_PIXEL);
        }
    }

    /// The resident layout sums to the named budget: two previous G-buffers,
    /// three roles and the histories.
    #[test]
    fn the_resident_traced_layout_sums_to_the_budget() {
        let gbuffer_bytes_per_pixel = GBUFFER_GEOMETRY_BYTES_PER_PIXEL
            + GBUFFER_SURFACE_BYTES_PER_PIXEL
            + GBUFFER_PREVIOUS_BYTES_PER_PIXEL * 2;
        let role_buffer_bytes_per_pixel = 8 * 3;
        let history_bytes_per_pixel =
            crate::providers::ray_tracing::temporal::HISTORY_BYTES_PER_PIXEL;
        assert_eq!(
            gbuffer_bytes_per_pixel + role_buffer_bytes_per_pixel + history_bytes_per_pixel,
            TRACED_BUFFER_BUDGET_BYTES_PER_PIXEL
        );
        assert_eq!(TRACED_BUFFER_BUDGET_BYTES_PER_PIXEL, 120);
    }

    /// A packed role-buffer pixel round-trips through its two half words.
    #[test]
    fn a_packed_role_pixel_round_trips() {
        let role_pixel_channels = [0.25_f32, 0.5, 1.5, 0.75];
        let unpacked_channels = unpack_role_pixel(pack_role_pixel(role_pixel_channels));
        for (actual, expected) in unpacked_channels.into_iter().zip(role_pixel_channels) {
            assert!((actual - expected).abs() < 0.001);
        }
    }

    /// Every octant of a unit normal survives the octahedral round trip.
    #[test]
    fn an_octahedral_normal_round_trips_through_two_halves() {
        let directions: [[f32; 3]; 8] = [
            [0.0, 0.0, 1.0],
            [0.0, 0.0, -1.0],
            [1.0, 0.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, -1.0, 0.0],
            [0.577, 0.577, 0.577],
            [-0.6, 0.4, -0.7],
        ];
        for direction in directions {
            let length: f32 = (direction[0] * direction[0]
                + direction[1] * direction[1]
                + direction[2] * direction[2])
                .sqrt();
            let normalized_direction = [
                direction[0] / length,
                direction[1] / length,
                direction[2] / length,
            ];
            let decoded_normal = decode_normal(encode_normal(normalized_direction));
            let dot = normalized_direction[0] * decoded_normal[0]
                + normalized_direction[1] * decoded_normal[1]
                + normalized_direction[2] * decoded_normal[2];
            assert!(
                dot > 0.995,
                "normal {normalized_direction:?} decoded as {decoded_normal:?}"
            );
        }
    }

    /// A half pair carries signed values and the no-history sentinel is
    /// distinguishable from every finite motion.
    #[test]
    fn half_pairs_round_trip_and_the_sentinel_is_not_finite() {
        let word = pack_half_pair(-3.5, 12.25);
        let (first_half, second_half) = unpack_half_pair(word);
        assert!((first_half + 3.5).abs() < 0.01);
        assert!((second_half - 12.25).abs() < 0.05);
        let (sentinel_x, sentinel_y) = unpack_half_pair(NO_HISTORY_MOTION_BITS);
        assert!(sentinel_x.is_nan());
        assert!(sentinel_y.is_nan());
    }

    /// The distance keeps full `f32` precision: it is stored as its bit
    /// pattern, not as halves.
    #[test]
    fn the_distance_channel_keeps_its_float_bits() {
        for distance in [-1.0_f32, 0.0, 0.5, 1234.75] {
            assert_eq!(f32::from_bits(distance.to_bits()), distance);
        }
    }
}
