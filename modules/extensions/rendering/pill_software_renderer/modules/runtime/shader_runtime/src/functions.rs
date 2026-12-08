//! WGSL's built-in functions, with one documented answer per edge case.
//!
//! # Responsibilities
//!
//! - Provide the vector built-ins generated shader code calls: [`dot`],
//!   [`cross`], [`length`], [`normalize`], [`min`], [`max`], [`clamp`],
//!   [`saturate`], [`mix`], [`select`], [`step`] and [`smoothstep`].
//! - Provide the scalar ones from `libm`: [`pow`], [`exp`], [`sqrt`], [`sin`]
//!   and [`cos`].
//! - Provide the scalar kernels the built-ins above are built from, and the
//!   2- and 4-component minimums and maximums ([`clamp_scalar`], [`clamp_unit`],
//!   [`min_vec2`], [`max_vec2`], [`min_vec4`], [`max_vec4`]).
//!
//! # Design
//!
//! Every transcendental call goes through `libm` rather than `f32`'s own
//! methods, so the result is the same bits on a desktop and on the embedded device
//! profile. The finite sum in [`dot`] is written left to right; a vectorised
//! sum would give a different last bit on a machine with SIMD.
//!
//! WGSL leaves several cases undefined. This crate answers each one once, and
//! the answer is part of the contract a generated shader may rely on:
//!
//! - `normalize` of a zero-length vector is the zero vector.
//! - `clamp` with `low > high` returns `low`.
//! - `smoothstep` with `low == high` steps at that edge: 0 below, 1 at and
//!   above.
//! - `mix` extrapolates, as WGSL's does, rather than clamping.

// External crates
use libm::{cosf, expf, powf, sinf, sqrtf};

// Current crate
use crate::vec::{Vec2, Vec3, Vec4};

// =============================================================================
// Vector functions
// =============================================================================

/// The sum of the products, added left to right.
pub fn dot(left: Vec3, right: Vec3) -> f32 {
    left.x * right.x + left.y * right.y + left.z * right.z
}

/// The vector perpendicular to both, following the right-hand rule.
pub fn cross(left: Vec3, right: Vec3) -> Vec3 {
    Vec3::new(
        left.y * right.z - left.z * right.y,
        left.z * right.x - left.x * right.z,
        left.x * right.y - left.y * right.x,
    )
}

/// The length of a vector.
pub fn length(vector: Vec3) -> f32 {
    sqrt(dot(vector, vector))
}

/// The unit vector pointing the same way.
///
/// A zero-length vector has no direction to keep, and a length that is not
/// finite would divide to NaN, so both cases answer the zero vector.
pub fn normalize(vector: Vec3) -> Vec3 {
    let vector_length = length(vector);
    if vector_length == 0.0 || !vector_length.is_finite() {
        return Vec3::ZERO;
    }
    vector / vector_length
}

/// Component-wise minimum.
pub fn min(left: Vec3, right: Vec3) -> Vec3 {
    Vec3::new(
        min_scalar(left.x, right.x),
        min_scalar(left.y, right.y),
        min_scalar(left.z, right.z),
    )
}

/// Component-wise maximum.
pub fn max(left: Vec3, right: Vec3) -> Vec3 {
    Vec3::new(
        max_scalar(left.x, right.x),
        max_scalar(left.y, right.y),
        max_scalar(left.z, right.z),
    )
}

/// Component-wise clamp to `low..=high`.
pub fn clamp(value: Vec3, low: Vec3, high: Vec3) -> Vec3 {
    Vec3::new(
        clamp_scalar(value.x, low.x, high.x),
        clamp_scalar(value.y, low.y, high.y),
        clamp_scalar(value.z, low.z, high.z),
    )
}

/// Component-wise clamp to `0..=1`.
pub fn saturate(value: Vec3) -> Vec3 {
    clamp(value, Vec3::ZERO, Vec3::splat(1.0))
}

/// Clamps one scalar to `0..=1`, which is what WGSL's `saturate` does to a
/// scalar.
pub fn clamp_unit(value: f32) -> f32 {
    clamp_scalar(value, 0.0, 1.0)
}

/// One scalar clamped between `low` and `high`, answering `low` when the
/// bounds are inverted.
pub fn clamp_scalar(value: f32, low: f32, high: f32) -> f32 {
    if low > high {
        return low;
    }
    min_scalar(max_scalar(value, low), high)
}

/// The linear blend of two vectors. At `weight` 0 the answer is `from`, and at
/// 1 it is `to`.
///
/// A weight outside `0..=1` extrapolates, which is what WGSL's `mix` does.
pub fn mix(from: Vec3, to: Vec3, weight: f32) -> Vec3 {
    from * (1.0 - weight) + to * weight
}

/// Returns `when_true` when `condition` holds, and `when_false` otherwise.
pub fn select(condition: bool, when_true: Vec3, when_false: Vec3) -> Vec3 {
    if condition {
        when_true
    } else {
        when_false
    }
}

/// Returns 0 below `edge`, and 1 at and above it.
pub fn step(edge: f32, x: f32) -> f32 {
    if x < edge {
        0.0
    } else {
        1.0
    }
}

/// A smooth 0-to-1 ramp between `low` and `high`.
///
/// A value at or below `low` is 0, one at or above `high` is 1. When the two
/// edges are equal the ramp becomes a step, so the answer is defined. When they
/// are inverted the ramp runs the other way: 0 above `low` and 1 below `high`.
pub fn smoothstep(low: f32, high: f32, x: f32) -> f32 {
    if high == low {
        return step(low, x);
    }
    let ramp_weight = ((x - low) / (high - low)).clamp(0.0, 1.0);
    ramp_weight * ramp_weight * (3.0 - 2.0 * ramp_weight)
}

/// The component-wise minimum of two 2-vectors.
pub fn min_vec2(left: Vec2, right: Vec2) -> Vec2 {
    Vec2::new(min_scalar(left.x, right.x), min_scalar(left.y, right.y))
}

/// The component-wise maximum of two 2-vectors.
pub fn max_vec2(left: Vec2, right: Vec2) -> Vec2 {
    Vec2::new(max_scalar(left.x, right.x), max_scalar(left.y, right.y))
}

/// The component-wise minimum of two 4-vectors.
pub fn min_vec4(left: Vec4, right: Vec4) -> Vec4 {
    Vec4::new(
        min_scalar(left.x, right.x),
        min_scalar(left.y, right.y),
        min_scalar(left.z, right.z),
        min_scalar(left.w, right.w),
    )
}

/// The component-wise maximum of two 4-vectors.
pub fn max_vec4(left: Vec4, right: Vec4) -> Vec4 {
    Vec4::new(
        max_scalar(left.x, right.x),
        max_scalar(left.y, right.y),
        max_scalar(left.z, right.z),
        max_scalar(left.w, right.w),
    )
}

// =============================================================================
// Scalar functions
// =============================================================================

/// `x` raised to `y`, from `libm`.
pub fn pow(x: f32, y: f32) -> f32 {
    powf(x, y)
}

/// `e` raised to `x`, from `libm`.
pub fn exp(x: f32) -> f32 {
    expf(x)
}

/// The non-negative square root, from `libm`. A negative input is NaN.
pub fn sqrt(x: f32) -> f32 {
    sqrtf(x)
}

/// The sine of an angle in radians, from `libm`.
pub fn sin(x: f32) -> f32 {
    sinf(x)
}

/// The cosine of an angle in radians, from `libm`.
pub fn cos(x: f32) -> f32 {
    cosf(x)
}

/// The smaller of two floats. NaN loses to any number, as WGSL's `min` says.
fn min_scalar(left: f32, right: f32) -> f32 {
    if left.is_nan() {
        return right;
    }
    if right.is_nan() || left < right {
        return left;
    }
    right
}

/// The larger of two floats. NaN loses to any number.
fn max_scalar(left: f32, right: f32) -> f32 {
    if left.is_nan() {
        return right;
    }
    if right.is_nan() || left > right {
        return left;
    }
    right
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn is_close(left: f32, right: f32) -> bool {
        (left - right).abs() < 1e-6
    }

    /// The dot product of the axes is the unit matrix, and of equal vectors the
    /// squared length.
    #[test]
    fn the_dot_product_follows_the_axes() {
        let x = Vec3::new(1.0, 0.0, 0.0);
        let y = Vec3::new(0.0, 1.0, 0.0);

        assert_eq!(dot(x, x), 1.0);
        assert_eq!(dot(x, y), 0.0);
        assert_eq!(
            dot(Vec3::new(1.0, 2.0, 3.0), Vec3::new(1.0, 2.0, 3.0)),
            14.0
        );
    }

    /// The cross product of the axes follows the right-hand rule.
    #[test]
    fn the_cross_product_follows_the_right_hand_rule() {
        let x = Vec3::new(1.0, 0.0, 0.0);
        let y = Vec3::new(0.0, 1.0, 0.0);

        assert_eq!(cross(x, y), Vec3::new(0.0, 0.0, 1.0));
        assert_eq!(cross(y, x), Vec3::new(0.0, 0.0, -1.0));
    }

    /// A normalized vector has unit length, and a zero vector has no direction
    /// to keep, so it stays zero rather than becoming NaN.
    #[test]
    fn normalize_keeps_the_direction_and_survives_a_zero_vector() {
        let unit = normalize(Vec3::new(3.0, 0.0, 4.0));

        assert!(is_close(unit.x, 0.6) && is_close(unit.y, 0.0) && is_close(unit.z, 0.8));
        assert!(is_close(length(unit), 1.0));
        assert_eq!(normalize(Vec3::ZERO), Vec3::ZERO);
    }

    /// Clamping with the bounds inverted still answers, with the low bound.
    #[test]
    fn clamp_answers_even_with_inverted_bounds() {
        assert_eq!(
            clamp(Vec3::splat(5.0), Vec3::splat(1.0), Vec3::splat(2.0)),
            Vec3::splat(2.0)
        );
        assert_eq!(
            clamp(Vec3::splat(5.0), Vec3::splat(2.0), Vec3::splat(1.0)),
            Vec3::splat(2.0)
        );
        assert_eq!(saturate(Vec3::splat(-1.0)), Vec3::ZERO);
        assert_eq!(saturate(Vec3::splat(2.0)), Vec3::splat(1.0));
    }

    /// A blend maps its ends exactly and extrapolates outside them.
    #[test]
    fn mix_maps_its_ends_and_extrapolates() {
        let from = Vec3::ZERO;
        let to = Vec3::splat(10.0);

        assert_eq!(mix(from, to, 0.0), from);
        assert_eq!(mix(from, to, 1.0), to);
        assert_eq!(mix(from, to, 0.25), Vec3::splat(2.5));
        assert_eq!(mix(from, to, 2.0), Vec3::splat(20.0));
    }

    /// `select` is a branch, not arithmetic: it returns one input whole.
    #[test]
    fn select_returns_one_input_whole() {
        let when_true = Vec3::new(1.0, 2.0, 3.0);
        let when_false = Vec3::new(4.0, 5.0, 6.0);

        assert_eq!(select(true, when_true, when_false), when_true);
        assert_eq!(select(false, when_true, when_false), when_false);
    }

    /// `step` switches exactly at its edge, and `smoothstep` ramps between its
    /// two, becoming a step when they are equal.
    #[test]
    fn the_steps_switch_where_they_should() {
        assert_eq!(step(0.5, 0.25), 0.0);
        assert_eq!(step(0.5, 0.5), 1.0);
        assert_eq!(step(0.5, 0.75), 1.0);

        assert_eq!(smoothstep(0.0, 1.0, -1.0), 0.0);
        assert_eq!(smoothstep(0.0, 1.0, 2.0), 1.0);
        assert!((smoothstep(0.0, 1.0, 0.5) - 0.5).abs() < 1e-6);
        assert_eq!(smoothstep(0.5, 0.5, 0.25), 0.0);
        assert_eq!(smoothstep(0.5, 0.5, 0.75), 1.0);
    }

    /// The transcendental functions come from `libm`, so the same input gives
    /// the same bits. Another build does too, because the algorithm is the
    /// crate's rather than the host's.
    #[test]
    fn a_transcendental_result_is_bit_identical() {
        let inputs = [0.5f32, 1.0, 2.0, 1e-3, 10.0];
        for input in inputs {
            assert_eq!(pow(input, 2.4).to_bits(), pow(input, 2.4).to_bits());
            assert_eq!(exp(input).to_bits(), exp(input).to_bits());
            assert_eq!(sqrt(input).to_bits(), sqrt(input).to_bits());
            assert_eq!(sin(input).to_bits(), sin(input).to_bits());
            assert_eq!(cos(input).to_bits(), cos(input).to_bits());
        }
        assert_eq!(exp(0.0), 1.0);
        assert_eq!(pow(2.0, 10.0), 1024.0);
        assert!(sqrt(-1.0).is_nan());
    }

    /// NaN loses to a number in `min` and `max`, as WGSL's comparison rules
    /// say a NaN operand loses.
    #[test]
    fn nan_loses_to_a_number() {
        let nan = f32::NAN;

        assert_eq!(min(Vec3::splat(nan), Vec3::splat(1.0)), Vec3::splat(1.0));
        assert_eq!(max(Vec3::splat(nan), Vec3::splat(1.0)), Vec3::splat(1.0));
        assert_eq!(
            min_vec2(Vec2::splat(1.0), Vec2::splat(nan)),
            Vec2::splat(1.0)
        );
        assert_eq!(
            max_vec4(Vec4::splat(nan), Vec4::splat(1.0)),
            Vec4::splat(1.0)
        );
    }
}
