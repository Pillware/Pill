//! The matrix types a shader computes in, in WGSL's column-major order.
//!
//! # Responsibilities
//!
//! - Define [`Mat3`] and [`Mat4`] as arrays of columns, which is how WGSL
//!   stores a matrix and how a uniform buffer hands one over.
//! - Multiply a matrix by a vector and by another matrix
//!   ([`Mat3::mul_vec`], [`Mat3::mul_mat`] and the `Mat4` pair).
//!
//! # Design
//!
//! WGSL's `mul(m, v)` is the linear combination of the matrix's columns,
//! weighted by the vector's components: `m[0] * v.x + m[1] * v.y + ...`. The
//! order matters for the result and for the bits, because the terms are added
//! left to right, so each product below adds the columns in order instead of
//! pairing them.
//!
//! A transpose is not stored: a shader that wants `mul(v, m)` gets the same sum
//! over rows, which is why that function sits next to the column one. When a
//! shader asks for `transpose` or `inverse` outright, it gets a function for it.
//! The built-in vertex stage builds its normal matrix that way: it inverts the
//! model matrix's 3x3 part and transposes the result.

// Current crate
use crate::vec::{Vec3, Vec4};

// =============================================================================
// Mat3
// =============================================================================

/// Three columns of three floats.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mat3 {
    /// The columns, in order.
    pub columns: [Vec3; 3],
}

impl Mat3 {
    /// A matrix from its three columns.
    pub const fn from_columns(columns: [Vec3; 3]) -> Self {
        Self { columns }
    }

    /// The identity, which leaves a vector unchanged.
    pub const fn identity() -> Self {
        Self::from_columns([
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, 0.0, 1.0),
        ])
    }

    /// `m * v`, as WGSL's `mul(m, v)`: the columns weighted by the vector and
    /// added left to right.
    pub fn mul_vec(&self, vector: Vec3) -> Vec3 {
        self.columns[0] * vector.x + self.columns[1] * vector.y + self.columns[2] * vector.z
    }

    /// `v * m`, the order a shader uses to transform a vertex by a matrix:
    /// component `j` of the result is column `j` of `m` dotted with the vector,
    /// which is `transpose(m) * v`. A shader that wrote `mul(v, m)` gets this.
    pub fn mul_row_vec(&self, vector: Vec3) -> Vec3 {
        let [first, second, third] = self.columns;
        Vec3::new(
            first.x * vector.x + first.y * vector.y + first.z * vector.z,
            second.x * vector.x + second.y * vector.y + second.z * vector.z,
            third.x * vector.x + third.y * vector.y + third.z * vector.z,
        )
    }

    /// `m * n`, column by column: column `j` of the result is `m * n[j]`.
    pub fn mul_mat(&self, other: &Self) -> Self {
        Self::from_columns([
            self.mul_vec(other.columns[0]),
            self.mul_vec(other.columns[1]),
            self.mul_vec(other.columns[2]),
        ])
    }

    /// The same matrix with rows and columns swapped: `transpose(m)`.
    pub fn transpose(&self) -> Self {
        let [first, second, third] = self.columns;
        Self::from_columns([
            Vec3::new(first.x, second.x, third.x),
            Vec3::new(first.y, second.y, third.y),
            Vec3::new(first.z, second.z, third.z),
        ])
    }

    /// The matrix that undoes this one, or the identity when it has none.
    ///
    /// The built-in vertex stage inverts the model matrix's rotation to carry
    /// normals into world space, and falls back the same way: a matrix whose
    /// determinant is too close to zero has no inverse, so a shader that asks for
    /// one gets the identity instead of a matrix of infinities.
    pub fn inverse(&self) -> Self {
        let [first, second, third] = self.columns;
        // The nine elements by row, then by column, for the determinant and cofactors below.
        let (a, b, c) = (first.x, second.x, third.x);
        let (d, e, f) = (first.y, second.y, third.y);
        let (g, h, i) = (first.z, second.z, third.z);
        let determinant = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
        if determinant.abs() < 1.0e-6 {
            return Self::identity();
        }
        let scale = 1.0 / determinant;
        Self::from_columns([
            Vec3::new(
                (e * i - f * h) * scale,
                (f * g - d * i) * scale,
                (d * h - e * g) * scale,
            ),
            Vec3::new(
                (c * h - b * i) * scale,
                (a * i - c * g) * scale,
                (b * g - a * h) * scale,
            ),
            Vec3::new(
                (b * f - c * e) * scale,
                (c * d - a * f) * scale,
                (a * e - b * d) * scale,
            ),
        ])
    }
}

// =============================================================================
// Mat4
// =============================================================================

/// Four columns of four floats.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mat4 {
    /// The columns, in order.
    pub columns: [Vec4; 4],
}

impl Mat4 {
    /// A matrix from its four columns.
    pub const fn from_columns(columns: [Vec4; 4]) -> Self {
        Self { columns }
    }

    /// The identity, which leaves a vector unchanged.
    pub const fn identity() -> Self {
        Self::from_columns([
            Vec4::new(1.0, 0.0, 0.0, 0.0),
            Vec4::new(0.0, 1.0, 0.0, 0.0),
            Vec4::new(0.0, 0.0, 1.0, 0.0),
            Vec4::new(0.0, 0.0, 0.0, 1.0),
        ])
    }

    /// `m * v`, as WGSL's `mul(m, v)`.
    pub fn mul_vec(&self, vector: Vec4) -> Vec4 {
        self.columns[0] * vector.x
            + self.columns[1] * vector.y
            + self.columns[2] * vector.z
            + self.columns[3] * vector.w
    }

    /// `v * m`, which is `transpose(m) * v`: each column dotted with the
    /// vector.
    pub fn mul_row_vec(&self, vector: Vec4) -> Vec4 {
        let [first, second, third, fourth] = self.columns;
        Vec4::new(
            first.x * vector.x + first.y * vector.y + first.z * vector.z + first.w * vector.w,
            second.x * vector.x + second.y * vector.y + second.z * vector.z + second.w * vector.w,
            third.x * vector.x + third.y * vector.y + third.z * vector.z + third.w * vector.w,
            fourth.x * vector.x + fourth.y * vector.y + fourth.z * vector.z + fourth.w * vector.w,
        )
    }

    /// `m * n`, column by column.
    pub fn mul_mat(&self, other: &Self) -> Self {
        Self::from_columns([
            self.mul_vec(other.columns[0]),
            self.mul_vec(other.columns[1]),
            self.mul_vec(other.columns[2]),
            self.mul_vec(other.columns[3]),
        ])
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A matrix times a vector is the columns weighted by the vector, which is
    /// the column-major rule WGSL states.
    #[test]
    fn a_matrix_times_a_vector_weights_the_columns() {
        let matrix = Mat3::from_columns([
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::new(4.0, 5.0, 6.0),
            Vec3::new(7.0, 8.0, 9.0),
        ]);

        assert_eq!(
            matrix.mul_vec(Vec3::new(1.0, 0.0, 0.0)),
            Vec3::new(1.0, 2.0, 3.0)
        );
        assert_eq!(
            matrix.mul_vec(Vec3::new(1.0, 1.0, 1.0)),
            Vec3::new(12.0, 15.0, 18.0)
        );
    }

    /// The row-vector form is the transpose's column form: component `j` of the
    /// result is column `j` dotted with the vector, so a basis vector picks one
    /// entry out of every column.
    #[test]
    fn a_vector_times_a_matrix_dots_the_columns() {
        let matrix = Mat3::from_columns([
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::new(4.0, 5.0, 6.0),
            Vec3::new(7.0, 8.0, 9.0),
        ]);

        assert_eq!(
            matrix.mul_row_vec(Vec3::new(1.0, 1.0, 1.0)),
            Vec3::new(1.0 + 2.0 + 3.0, 4.0 + 5.0 + 6.0, 7.0 + 8.0 + 9.0)
        );
        // A basis vector takes the same row out of every column, which is that
        // row of the matrix: `(1, 0, 0) * m` is the matrix's first row.
        assert_eq!(
            matrix.mul_row_vec(Vec3::new(1.0, 0.0, 0.0)),
            Vec3::new(1.0, 4.0, 7.0)
        );
    }

    /// The identity leaves a vector alone, and multiplying by it changes
    /// nothing.
    #[test]
    fn the_identity_is_the_unit_of_both_products() {
        let matrix = Mat4::from_columns([
            Vec4::new(1.0, 2.0, 3.0, 4.0),
            Vec4::new(5.0, 6.0, 7.0, 8.0),
            Vec4::new(9.0, 10.0, 11.0, 12.0),
            Vec4::new(13.0, 14.0, 15.0, 16.0),
        ]);
        let vector = Vec4::new(0.5, -1.0, 2.0, 1.0);

        assert_eq!(Mat4::identity().mul_vec(vector), vector);
        assert_eq!(matrix.mul_mat(&Mat4::identity()), matrix);
        assert_eq!(Mat4::identity().mul_mat(&matrix), matrix);
    }

    /// Transposing swaps the rows for the columns, so a product with a row
    /// vector becomes one with a column vector, and doing it twice gives the
    /// matrix back.
    #[test]
    fn transpose_swaps_rows_and_columns() {
        let matrix = Mat3::from_columns([
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::new(4.0, 5.0, 6.0),
            Vec3::new(7.0, 8.0, 9.0),
        ]);
        let transposed = matrix.transpose();

        assert_eq!(transposed.columns[0], Vec3::new(1.0, 4.0, 7.0));
        assert_eq!(transposed.columns[1], Vec3::new(2.0, 5.0, 8.0));
        assert_eq!(transposed.transpose(), matrix);
        let vector = Vec3::new(0.5, -1.0, 2.0);
        assert_eq!(transposed.mul_vec(vector), matrix.mul_row_vec(vector));
    }

    /// A rotation and a scale are undone by their inverse, which is why the
    /// vertex stage inverts matrices at all. A matrix with no inverse gives the
    /// identity.
    #[test]
    fn the_inverse_undoes_the_matrix() {
        let rotation = Mat3::from_columns([
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(-1.0, 0.0, 0.0),
            Vec3::new(0.0, 0.0, 2.0),
        ]);
        let vector = Vec3::new(0.5, -1.0, 2.0);
        let round_trip = rotation.inverse().mul_vec(rotation.mul_vec(vector));
        let error = round_trip - vector;
        assert!(
            error.x.abs() < 1.0e-6 && error.y.abs() < 1.0e-6 && error.z.abs() < 1.0e-6,
            "the round trip changed the vector: {round_trip:?}"
        );

        let flattened = Mat3::from_columns([
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::new(2.0, 4.0, 6.0),
            Vec3::new(0.0, 0.0, 1.0),
        ]);
        assert_eq!(flattened.inverse(), Mat3::identity());
    }
}
