//! Axis-aligned boxes: a mesh's own box, and the world box of one slot.
//!
//! # Responsibilities
//!
//! - Fold a mesh's vertex positions into its box ([`Aabb::of_points`]).
//! - Move a box into the world by one model matrix ([`Aabb::transformed`]).

// External crates
use glam::{Vec3, Vec4};

// =============================================================================
// Aabb
// =============================================================================

/// An axis-aligned box. [`Aabb::EMPTY`] holds no point and is never visible.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    /// The smallest x, y and z inside the box.
    pub min: [f32; 3],
    /// The largest x, y and z inside the box.
    pub max: [f32; 3],
}

impl Aabb {
    /// The box around no point at all.
    pub const EMPTY: Self = Self {
        min: [f32::INFINITY; 3],
        max: [f32::NEG_INFINITY; 3],
    };

    /// Returns the smallest box holding every point.
    pub fn of_points(points: impl IntoIterator<Item = [f32; 3]>) -> Self {
        points.into_iter().fold(Self::EMPTY, |bounds, point| Self {
            min: std::array::from_fn(|axis| bounds.min[axis].min(point[axis])),
            max: std::array::from_fn(|axis| bounds.max[axis].max(point[axis])),
        })
    }

    /// The middle of the box, which is NaN for an empty one.
    pub fn center(&self) -> Vec3 {
        (Vec3::from(self.min) + Vec3::from(self.max)) * 0.5
    }

    /// The largest distance any point of the box has from a plane, along the plane's normal. It is
    /// NaN for an empty box.
    #[inline]
    pub fn farthest_along(&self, plane: Vec4) -> f32 {
        let (min, max) = (Vec3::from(self.min), Vec3::from(self.max));
        let (center, extent) = (self.center(), (max - min) * 0.5);
        let normal = plane.truncate();
        normal.dot(center) + normal.abs().dot(extent) + plane.w
    }

    /// Whether the box holds no point.
    pub fn is_empty(&self) -> bool {
        (0..3).any(|axis| self.min[axis] > self.max[axis])
    }

    /// Returns the world box around this box placed by `rows`, the model
    /// matrix [`crate::instance::model_rows`] builds.
    pub fn transformed(&self, rows: &[[f32; 4]; 3]) -> Self {
        if self.is_empty() {
            return *self;
        }
        let center: [f32; 3] = std::array::from_fn(|axis| (self.min[axis] + self.max[axis]) * 0.5);
        let extent: [f32; 3] = std::array::from_fn(|axis| (self.max[axis] - self.min[axis]) * 0.5);
        let world_center: [f32; 3] = std::array::from_fn(|row| {
            (0..3)
                .map(|column| rows[row][column] * center[column])
                .sum::<f32>()
                + rows[row][3]
        });
        let world_extent: [f32; 3] = std::array::from_fn(|row| {
            (0..3)
                .map(|column| rows[row][column].abs() * extent[column])
                .sum()
        });
        Self {
            min: std::array::from_fn(|axis| world_center[axis] - world_extent[axis]),
            max: std::array::from_fn(|axis| world_center[axis] + world_extent[axis]),
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn of_points_no_points_is_empty() {
        assert!(Aabb::of_points([]).is_empty());
    }

    #[test]
    fn transformed_quarter_turn_and_move_encloses_moved_corners() {
        let unit = Aabb::of_points([[0.0, 0.0, 0.0], [2.0, 1.0, 1.0]]);
        // A quarter turn about Z maps +X to +Y, then the box moves by (10, 0, 0).
        let rows = [
            [0.0, -1.0, 0.0, 10.0],
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ];

        let moved = unit.transformed(&rows);

        assert_eq!(moved.min, [9.0, 0.0, 0.0]);
        assert_eq!(moved.max, [10.0, 2.0, 1.0]);
    }
}
