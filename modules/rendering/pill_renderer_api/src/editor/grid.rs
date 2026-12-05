//! The scene grid: the infinite ground the view-bound surfaces draw.
//!
//! # Responsibilities
//!
//! - Carry a frontend's grid settings ([`SceneGrid`]: whether the grid is on
//!   and the distance between its lines) beside the surface camera bindings.
//! - Compute the spacing one frame's grid uses ([`frame_grid`]).
//!
//! # Design
//!
//! The grid belongs to the editor, not to the world. It is drawn only on the
//! surfaces bound to a view camera ([`CameraBinding::View`](crate::CameraBinding::View)),
//! the editor's own viewports. Such a camera is plain data, never an entity,
//! so a surface drawn through a camera entity never shows the grid. An editor
//! gets the grid by turning one setting on; a game leaves that setting alone
//! and its window stays unchanged.
//!
//! The renderer draws the grid as one fullscreen triangle. The fragment shader
//! casts a ray through each pixel and finds where it meets the ground plane.
//! So the grid never runs out of size, and nothing needs rebuilding when the
//! view moves. The frame carries only the spacing; the fade and the colours
//! live in the shader.
//!
//! The frame carries the grid as that one spacing value, and the surfaces it
//! is drawn on as the frame's editor views. Everything else the editor draws
//! over the scene uses the same list, so the grid and the rest can never
//! disagree about where they belong.

// Current crate
use crate::SurfaceCameras;

// Current module
use super::views::view_bound_surfaces;

// =============================================================================
// Constants
// =============================================================================

/// The cell size the grid uses when the frontend's value is unusable. The
/// shader divides world positions by the cell size, so it must be positive and
/// finite.
const DEFAULT_CELL_SIZE: f32 = 1.0;

// =============================================================================
// SceneGrid
// =============================================================================

/// The scene grid's on/off switch and the distance between its lines.
///
/// A frontend writes it through [`SurfaceCameras`], beside the surface camera
/// bindings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneGrid {
    /// Whether the surfaces bound to a view camera draw the grid.
    pub enabled: bool,
    /// How far apart the grid's minor lines sit, in world units.
    pub cell_size: f32,
}

impl Default for SceneGrid {
    fn default() -> Self {
        // The grid stays off until a frontend asks for it. Turning it on is
        // the editor's decision, so a game's window and every other consumer
        // of the renderer keep the default.
        Self {
            enabled: false,
            cell_size: DEFAULT_CELL_SIZE,
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the spacing between the grid's lines for one frame, in world units,
/// or `None` when the frame draws no grid.
///
/// The grid is drawn on the surfaces bound to a view camera. Those are the
/// surfaces [`editor_view_surfaces`](super::views::editor_view_surfaces)
/// returns, so this function answers only the spacing. The answer is `None`
/// when the grid is off or when no surface is bound to a view camera. A cell
/// size that is not a positive, finite number falls back to the default.
pub fn frame_grid(surface_cameras: &SurfaceCameras) -> Option<f32> {
    if !surface_cameras.grid.enabled {
        return None;
    }
    if view_bound_surfaces(&surface_cameras.bindings).is_empty() {
        return None;
    }
    let requested_cell_size = surface_cameras.grid.cell_size;
    Some(
        if requested_cell_size > 0.0 && requested_cell_size.is_finite() {
            requested_cell_size
        } else {
            DEFAULT_CELL_SIZE
        },
    )
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // External crates
    use pill_engine::common_components::TransformComponent;

    // Current crate
    use crate::{CameraBinding, SurfaceId};

    // Current module
    use crate::editor::views::editor_view_surfaces;

    /// Builds a binding to a view camera, the way an editor binds its own
    /// viewport.
    fn view_camera_binding() -> CameraBinding {
        CameraBinding::View {
            camera: crate::CameraComponent::default(),
            transform: TransformComponent::default(),
        }
    }

    /// The grid is off by default, and a grid that is off gives no spacing.
    #[test]
    fn a_disabled_grid_gives_no_spacing() {
        assert!(!SceneGrid::default().enabled);
        let mut surface_cameras = SurfaceCameras::default();
        surface_cameras.set(SurfaceId(1), Some(view_camera_binding()));
        assert_eq!(frame_grid(&surface_cameras), None);
    }

    /// With the grid on, only the surfaces bound to a view camera draw it. A
    /// surface bound to an entity never draws it.
    #[test]
    fn only_view_bound_surfaces_draw_the_grid() {
        let mut world = pill_engine::World::new();
        let camera_entity = world.reserve_entity();
        let mut surface_cameras = SurfaceCameras::default();
        surface_cameras.set(SurfaceId(1), Some(view_camera_binding()));
        surface_cameras.set(SurfaceId(2), Some(view_camera_binding()));
        surface_cameras.set(SurfaceId(3), Some(CameraBinding::Entity(camera_entity)));
        surface_cameras.grid = SceneGrid {
            enabled: true,
            cell_size: 0.5,
        };
        assert_eq!(frame_grid(&surface_cameras), Some(0.5));
        assert_eq!(
            editor_view_surfaces(&surface_cameras),
            vec![SurfaceId(1), SurfaceId(2)]
        );
    }

    /// The primary surface draws the grid when a frontend bound it to a view
    /// camera.
    #[test]
    fn a_view_bound_primary_draws_the_grid() {
        let mut surface_cameras = SurfaceCameras::default();
        surface_cameras.set(SurfaceId::PRIMARY, Some(view_camera_binding()));
        surface_cameras.grid = SceneGrid {
            enabled: true,
            cell_size: 1.0,
        };
        assert_eq!(frame_grid(&surface_cameras), Some(1.0));
        assert_eq!(
            editor_view_surfaces(&surface_cameras),
            vec![SurfaceId::PRIMARY]
        );
    }

    /// No view binding gives no grid, and a cell size the shader cannot use
    /// becomes the default.
    #[test]
    fn an_empty_binding_set_draws_nothing_and_a_bad_cell_falls_back() {
        let mut surface_cameras = SurfaceCameras {
            grid: SceneGrid {
                enabled: true,
                cell_size: 1.0,
            },
            ..SurfaceCameras::default()
        };
        assert_eq!(frame_grid(&surface_cameras), None);
        surface_cameras.set(SurfaceId(1), Some(view_camera_binding()));
        for cell_size in [0.0, -2.0, f32::NAN] {
            surface_cameras.grid = SceneGrid {
                enabled: true,
                cell_size,
            };
            assert_eq!(frame_grid(&surface_cameras), Some(DEFAULT_CELL_SIZE));
        }
    }
}
