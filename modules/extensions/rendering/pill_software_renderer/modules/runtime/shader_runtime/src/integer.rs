//! WGSL's integer arithmetic, which wraps instead of trapping.
//!
//! # Responsibilities
//!
//! - Provide the wrapping add, subtract, multiply and negate a shader's integer
//!   maths compiles to ([`wrapping_add`], [`wrapping_sub`], [`wrapping_mul`],
//!   [`wrapping_neg`]).
//!
//! # Design
//!
//! WGSL defines integer overflow as wrapping, so generated code must not trap
//! where a debug build of Rust would. These functions say so in their names, so
//! a reader does not have to know the difference between `+` and a wrap. Each
//! operation has a signed form and an unsigned one ([`wrapping_add_u32`],
//! [`wrapping_sub_u32`], [`wrapping_mul_u32`]), and both are the same machine
//! operation on the bits. The type says how to read the result.

// =============================================================================
// Signed
// =============================================================================

/// `left + right`, wrapping past the end of the type.
pub const fn wrapping_add(left: i32, right: i32) -> i32 {
    left.wrapping_add(right)
}

/// `left - right`, wrapping past the end of the type.
pub const fn wrapping_sub(left: i32, right: i32) -> i32 {
    left.wrapping_sub(right)
}

/// `left * right`, wrapping past the end of the type.
pub const fn wrapping_mul(left: i32, right: i32) -> i32 {
    left.wrapping_mul(right)
}

/// `-value`, wrapping `MIN` onto itself.
pub const fn wrapping_neg(value: i32) -> i32 {
    value.wrapping_neg()
}

// =============================================================================
// Unsigned
// =============================================================================

/// `left + right` on unsigned values, wrapping past the top.
pub const fn wrapping_add_u32(left: u32, right: u32) -> u32 {
    left.wrapping_add(right)
}

/// `left - right` on unsigned values, wrapping below zero.
pub const fn wrapping_sub_u32(left: u32, right: u32) -> u32 {
    left.wrapping_sub(right)
}

/// `left * right` on unsigned values, wrapping past the top.
pub const fn wrapping_mul_u32(left: u32, right: u32) -> u32 {
    left.wrapping_mul(right)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Overflow wraps instead of trapping, which is what WGSL defines and what
    /// a release Rust build does.
    #[test]
    fn integer_overflow_wraps() {
        assert_eq!(wrapping_add(i32::MAX, 1), i32::MIN);
        assert_eq!(wrapping_sub(i32::MIN, 1), i32::MAX);
        assert_eq!(wrapping_neg(i32::MIN), i32::MIN);
        assert_eq!(wrapping_mul(i32::MAX, 2), -2);
        assert_eq!(wrapping_add_u32(u32::MAX, 1), 0);
        assert_eq!(wrapping_sub_u32(0, 1), u32::MAX);
        assert_eq!(wrapping_mul_u32(u32::MAX, 2), u32::MAX - 1);
    }
}
