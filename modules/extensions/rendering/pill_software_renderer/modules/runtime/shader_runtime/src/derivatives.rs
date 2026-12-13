//! Derivatives across the 2x2 quad a fragment stage runs over.
//!
//! # Responsibilities
//!
//! - Name the four lanes of a quad ([`Lane`]) and hold one value per lane
//!   ([`Quad`]).
//! - Answer `dpdx` and `dpdy` the way WGSL does ([`Quad::dpdx`],
//!   [`Quad::dpdy`]): the difference across one row and down one column of the
//!   quad, for every lane, whether or not the triangle covers the lane's
//!   neighbour.
//!
//! # Design
//!
//! A GPU shades fragments in 2x2 blocks whether or not the shader asks for
//! derivatives. A neighbour difference needs at least those four pixels, so that
//! block is the smallest one it can be taken over. This module is the vocabulary
//! for that block. A generated shader that calls `dpdx` builds a [`Quad`] from
//! the four pixels' values and asks it for the difference at its own lane.
//!
//! The lanes are named in the order a GPU runs them - upper-left, upper-right,
//! lower-left, lower-right - with `y` growing down the picture, as it does
//! everywhere in this engine.
//!
//! A pixel at the edge of a triangle has no neighbour inside it. The quad still
//! carries a value for every lane: the neighbour's value, repeated. Hardware
//! calls that a helper pixel. A derivative taken there is therefore the
//! derivative of the surface the triangle belongs to, not of the pixels the
//! triangle covers. The colour the shader returns for that pixel is thrown away.

// =============================================================================
// Lane
// =============================================================================

/// Which pixel of a 2x2 quad a fragment stage is running for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lane {
    /// The top-left pixel.
    UpperLeft,
    /// The top-right pixel.
    UpperRight,
    /// The bottom-left pixel.
    LowerLeft,
    /// The bottom-right pixel.
    LowerRight,
}

/// Every lane of a quad, in the order a GPU runs them.
pub const QUAD_LANES: [Lane; 4] = [
    Lane::UpperLeft,
    Lane::UpperRight,
    Lane::LowerLeft,
    Lane::LowerRight,
];

// =============================================================================
// Quad
// =============================================================================

/// One value at each of a quad's four pixels.
///
/// A generated shader that reads derivatives builds one of these per expression
/// it differentiates, from the values the four lanes carried.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Quad<T> {
    /// The value at the top-left pixel.
    pub upper_left: T,
    /// The value at the top-right pixel.
    pub upper_right: T,
    /// The value at the bottom-left pixel.
    pub lower_left: T,
    /// The value at the bottom-right pixel.
    pub lower_right: T,
}

impl<T> Quad<T> {
    /// The value one lane carried.
    pub fn value(&self, lane: Lane) -> &T {
        match lane {
            Lane::UpperLeft => &self.upper_left,
            Lane::UpperRight => &self.upper_right,
            Lane::LowerLeft => &self.lower_left,
            Lane::LowerRight => &self.lower_right,
        }
    }

    /// The value `map` answers for each lane, which is how a shader builds the
    /// quad of an expression it derived.
    pub fn map<U>(&self, mut map: impl FnMut(&T, Lane) -> U) -> Quad<U> {
        Quad {
            upper_left: map(&self.upper_left, Lane::UpperLeft),
            upper_right: map(&self.upper_right, Lane::UpperRight),
            lower_left: map(&self.lower_left, Lane::LowerLeft),
            lower_right: map(&self.lower_right, Lane::LowerRight),
        }
    }
}

/// A value a derivative can be taken of. It can subtract another value of the
/// same type.
pub trait Difference: Copy {
    /// `self - other`.
    fn difference(self, other: Self) -> Self;
    /// The value that changes nothing, for a quad whose neighbour is itself.
    fn zero() -> Self;
}

impl Difference for f32 {
    fn difference(self, other: Self) -> Self {
        self - other
    }

    fn zero() -> Self {
        0.0
    }
}

impl Difference for crate::Vec2 {
    fn difference(self, other: Self) -> Self {
        Self::new(self.x - other.x, self.y - other.y)
    }

    fn zero() -> Self {
        Self::new(0.0, 0.0)
    }
}

impl Difference for crate::Vec3 {
    fn difference(self, other: Self) -> Self {
        Self::new(self.x - other.x, self.y - other.y, self.z - other.z)
    }

    fn zero() -> Self {
        Self::new(0.0, 0.0, 0.0)
    }
}

impl Difference for crate::Vec4 {
    fn difference(self, other: Self) -> Self {
        Self::new(
            self.x - other.x,
            self.y - other.y,
            self.z - other.z,
            self.w - other.w,
        )
    }

    fn zero() -> Self {
        Self::new(0.0, 0.0, 0.0, 0.0)
    }
}

impl<T: Difference> Quad<T> {
    /// `dpdx` at `lane`: the difference across one row of the quad.
    ///
    /// Every lane answers, so a lane with no pixel to its right takes a
    /// difference the quad already holds instead of one of its own: `UpperRight`
    /// the top row's and `LowerRight` the bottom row's. `UpperLeft` and
    /// `LowerLeft` take the top row's.
    pub fn dpdx(&self, lane: Lane) -> T {
        match lane {
            Lane::UpperLeft | Lane::LowerLeft => self.upper_right.difference(self.upper_left),
            Lane::UpperRight => self.upper_right.difference(self.upper_left),
            Lane::LowerRight => self.lower_right.difference(self.lower_left),
        }
    }

    /// `dpdy` at `lane`: the difference down one column of the quad.
    ///
    /// Every lane answers, so a lane with no pixel below it takes a difference
    /// the quad already holds instead of one of its own, the way [`Self::dpdx`]
    /// does along a row: `LowerLeft` the left column's and `LowerRight` the
    /// right column's. `UpperLeft` and `UpperRight` take the left column's.
    pub fn dpdy(&self, lane: Lane) -> T {
        match lane {
            Lane::UpperLeft | Lane::UpperRight => self.lower_left.difference(self.upper_left),
            Lane::LowerLeft => self.lower_left.difference(self.upper_left),
            Lane::LowerRight => self.lower_right.difference(self.upper_right),
        }
    }

    /// `dpdx` at `lane` when `has_right` is true, and zero otherwise.
    ///
    /// A pixel with no pixel to its right has nothing to compare itself with, so
    /// it reports no change rather than a difference taken from the rest of the
    /// quad.
    pub fn dpdx_or_zero(&self, lane: Lane, has_right: bool) -> T {
        if has_right {
            self.dpdx(lane)
        } else {
            T::zero()
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A quad whose value rises by one per column and by ten per row.
    fn stepped() -> Quad<f32> {
        Quad {
            upper_left: 0.0,
            upper_right: 1.0,
            lower_left: 10.0,
            lower_right: 11.0,
        }
    }

    /// `dpdx` is the change from one column to the next, and `dpdy` from one row
    /// to the next, at every lane.
    #[test]
    fn a_derivative_is_the_change_to_the_neighbour() {
        let quad = stepped();
        for lane in QUAD_LANES {
            assert_eq!(quad.dpdx(lane), 1.0, "{lane:?}");
        }
        assert_eq!(quad.dpdy(Lane::UpperLeft), 10.0);
        assert_eq!(quad.dpdy(Lane::UpperRight), 10.0);
        assert_eq!(quad.dpdy(Lane::LowerLeft), 10.0);
        assert_eq!(quad.dpdy(Lane::LowerRight), 10.0);
    }

    /// A lane with no neighbour to its right carries no derivative rather than a
    /// wrong one, which is the case a pixel on a triangle's edge reaches.
    #[test]
    fn a_lane_without_a_neighbour_has_no_derivative() {
        let quad = stepped();
        assert_eq!(quad.dpdx_or_zero(Lane::UpperLeft, false), 0.0);
        assert_eq!(quad.dpdx_or_zero(Lane::UpperLeft, true), 1.0);
    }

    /// The vector forms subtract channel by channel, so a shader differentiates
    /// a position or a colour the same way it does one number.
    #[test]
    fn a_vector_derivative_is_taken_per_channel() {
        let quad: Quad<crate::Vec3> = Quad {
            upper_left: crate::Vec3::new(0.0, 1.0, 2.0),
            upper_right: crate::Vec3::new(3.0, 1.0, 2.0),
            lower_left: crate::Vec3::new(0.0, 1.0, 2.0),
            lower_right: crate::Vec3::new(3.0, 1.0, 2.0),
        };
        assert_eq!(quad.dpdx(Lane::UpperLeft), crate::Vec3::new(3.0, 0.0, 0.0));
        assert_eq!(quad.dpdy(Lane::UpperLeft), crate::Vec3::new(0.0, 0.0, 0.0));
    }

    /// A quad of one expression is built from a quad of another by mapping each
    /// lane, which is how a shader differentiates something it computed.
    #[test]
    fn a_quad_maps_lane_by_lane() {
        let doubled = stepped().map(|lane_value, _lane| lane_value * 2.0);
        assert_eq!(doubled.upper_right, 2.0);
        assert_eq!(doubled.lower_left, 20.0);
    }
}
