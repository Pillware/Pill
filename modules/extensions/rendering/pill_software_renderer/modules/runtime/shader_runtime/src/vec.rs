//! The vector types a shader computes in.
//!
//! # Responsibilities
//!
//! - Define [`Vec2`], [`Vec3`] and [`Vec4`] with `f32` components, the shapes
//!   WGSL declares.
//! - Give each one the arithmetic a shader writes: adding, subtracting,
//!   scaling, dividing, negation and component-wise multiplication.
//!
//! # Design
//!
//! The types are plain `#[repr(C)]` structs, so a column of a matrix is three
//! or four floats in a row. They hold `f32` only: a shader has no `f64`, and
//! keeping it out of the runtime is what keeps the bits the same on an
//! embedded device without one.

// Standard library
use core::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

// =============================================================================
// Vec2
// =============================================================================

/// Two floats: a texture coordinate, a screen position.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec2 {
    /// The first component.
    pub x: f32,
    /// The second component.
    pub y: f32,
}

impl Vec2 {
    /// Builds the vector `(x, y)`.
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    /// Builds a vector with both components set to `value`.
    pub const fn splat(value: f32) -> Self {
        Self::new(value, value)
    }

    /// Both components zero.
    pub const ZERO: Self = Self::splat(0.0);
}

impl Add for Vec2 {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self::new(self.x + other.x, self.y + other.y)
    }
}

impl Sub for Vec2 {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self::new(self.x - other.x, self.y - other.y)
    }
}

impl Mul<f32> for Vec2 {
    type Output = Self;

    fn mul(self, scale: f32) -> Self {
        Self::new(self.x * scale, self.y * scale)
    }
}

impl Mul for Vec2 {
    type Output = Self;

    fn mul(self, other: Self) -> Self {
        Self::new(self.x * other.x, self.y * other.y)
    }
}

impl Div<f32> for Vec2 {
    type Output = Self;

    fn div(self, divisor: f32) -> Self {
        Self::new(self.x / divisor, self.y / divisor)
    }
}

impl Neg for Vec2 {
    type Output = Self;

    fn neg(self) -> Self {
        Self::new(-self.x, -self.y)
    }
}

// =============================================================================
// Vec3
// =============================================================================

/// Three floats: a position, a direction, a colour.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3 {
    /// The first component.
    pub x: f32,
    /// The second component.
    pub y: f32,
    /// The third component.
    pub z: f32,
}

impl Vec3 {
    /// Builds the vector `(x, y, z)`.
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    /// Builds a vector with all three components set to `value`.
    pub const fn splat(value: f32) -> Self {
        Self::new(value, value, value)
    }

    /// All three components zero.
    pub const ZERO: Self = Self::splat(0.0);
}

impl Add for Vec3 {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self::new(self.x + other.x, self.y + other.y, self.z + other.z)
    }
}

impl AddAssign for Vec3 {
    fn add_assign(&mut self, other: Self) {
        *self = *self + other;
    }
}

impl Sub for Vec3 {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self::new(self.x - other.x, self.y - other.y, self.z - other.z)
    }
}

impl SubAssign for Vec3 {
    fn sub_assign(&mut self, other: Self) {
        *self = *self - other;
    }
}

impl Mul<f32> for Vec3 {
    type Output = Self;

    fn mul(self, scale: f32) -> Self {
        Self::new(self.x * scale, self.y * scale, self.z * scale)
    }
}

impl Mul for Vec3 {
    type Output = Self;

    fn mul(self, other: Self) -> Self {
        Self::new(self.x * other.x, self.y * other.y, self.z * other.z)
    }
}

impl Div<f32> for Vec3 {
    type Output = Self;

    fn div(self, divisor: f32) -> Self {
        Self::new(self.x / divisor, self.y / divisor, self.z / divisor)
    }
}

impl Neg for Vec3 {
    type Output = Self;

    fn neg(self) -> Self {
        Self::new(-self.x, -self.y, -self.z)
    }
}

// =============================================================================
// Vec4
// =============================================================================

/// Four floats: a homogeneous position, a colour with alpha.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec4 {
    /// The first component.
    pub x: f32,
    /// The second component.
    pub y: f32,
    /// The third component.
    pub z: f32,
    /// The fourth component.
    pub w: f32,
}

impl Vec4 {
    /// Builds the vector `(x, y, z, w)`.
    pub const fn new(x: f32, y: f32, z: f32, w: f32) -> Self {
        Self { x, y, z, w }
    }

    /// Builds a vector with all four components set to `value`.
    pub const fn splat(value: f32) -> Self {
        Self::new(value, value, value, value)
    }

    /// Builds `(vector.x, vector.y, vector.z, w)`, which is how a shader turns
    /// a point into a homogeneous one.
    pub const fn from_vec3(vector: Vec3, w: f32) -> Self {
        Self::new(vector.x, vector.y, vector.z, w)
    }

    /// All four components zero.
    pub const ZERO: Self = Self::splat(0.0);
}

impl Add for Vec4 {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self::new(
            self.x + other.x,
            self.y + other.y,
            self.z + other.z,
            self.w + other.w,
        )
    }
}

impl AddAssign for Vec4 {
    fn add_assign(&mut self, other: Self) {
        *self = *self + other;
    }
}

impl Sub for Vec4 {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self::new(
            self.x - other.x,
            self.y - other.y,
            self.z - other.z,
            self.w - other.w,
        )
    }
}

impl Mul<f32> for Vec4 {
    type Output = Self;

    fn mul(self, scale: f32) -> Self {
        Self::new(
            self.x * scale,
            self.y * scale,
            self.z * scale,
            self.w * scale,
        )
    }
}

impl Mul for Vec4 {
    type Output = Self;

    fn mul(self, other: Self) -> Self {
        Self::new(
            self.x * other.x,
            self.y * other.y,
            self.z * other.z,
            self.w * other.w,
        )
    }
}

impl Div<f32> for Vec4 {
    type Output = Self;

    fn div(self, divisor: f32) -> Self {
        Self::new(
            self.x / divisor,
            self.y / divisor,
            self.z / divisor,
            self.w / divisor,
        )
    }
}

impl Neg for Vec4 {
    type Output = Self;

    fn neg(self) -> Self {
        Self::new(-self.x, -self.y, -self.z, -self.w)
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The arithmetic is component-wise, which is what WGSL's operators mean.
    #[test]
    fn vector_arithmetic_is_component_wise() {
        let left = Vec3::new(1.0, 2.0, 3.0);
        let right = Vec3::new(4.0, 5.0, 6.0);

        assert_eq!(left + right, Vec3::new(5.0, 7.0, 9.0));
        assert_eq!(right - left, Vec3::new(3.0, 3.0, 3.0));
        assert_eq!(left * 2.0, Vec3::new(2.0, 4.0, 6.0));
        assert_eq!(left * right, Vec3::new(4.0, 10.0, 18.0));
        assert_eq!(-left, Vec3::new(-1.0, -2.0, -3.0));
    }

    /// A homogeneous point keeps its three components and gains `w`.
    #[test]
    fn a_vec4_can_carry_a_vec3_and_a_w() {
        assert_eq!(
            Vec4::from_vec3(Vec3::new(1.0, 2.0, 3.0), 1.0),
            Vec4::new(1.0, 2.0, 3.0, 1.0)
        );
    }
}
