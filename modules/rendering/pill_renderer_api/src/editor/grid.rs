//! The scene grid: the endless ground plane the view-bound surfaces draw.
//!
//! # Responsibilities
//!
//! - Carry a frontend's grid settings ([`SceneGrid`]: whether the grid is on
//!   and the distance between its lines) beside the surface camera bindings.
//! - Work out the spacing one frame's grid uses ([`frame_grid`]).
//!
//! # Design
//!
//! The grid belongs to the editor, not to the world. It is drawn only on the
//! surfaces bound to a view camera ([`CameraBinding::View`](crate::CameraBinding::View)),
//! which are the editor's own viewports. A view camera is plain data, never an
//! entity, so a surface that draws through a camera entity never shows the
//! grid. An editor turns the grid on with one setting. A game leaves that
//! setting alone, so its window stays unchanged.
//!
//! The renderer draws the grid as one fullscreen triangle. For each pixel, the
//! fragment shader follows the view ray out until it meets the ground plane,
//! so the grid never ends and nothing needs rebuilding when the view moves.
//! Only the spacing travels in the frame; the fade and the colours are in the
//! shader.
//!
//! The frame carries that spacing value, and it carries the surfaces the grid
//! goes on as its editor views. Everything else the editor draws over the
//! scene uses the same list, so the grid and the rest always agree about which
//! surfaces belong to the editor.

// Current crate
use crate::SurfaceCameras;

// Current module
use super::views::view_bound_surfaces;

// =============================================================================
// Constants
// =============================================================================

/// The cell size the grid falls back to when a frontend sets a value the
/// shader cannot use. The shader divides world positions by the cell size, so
/// the value has to be positive and finite.
const DEFAULT_CELL_SIZE: f32 = 1.0;

// =============================================================================
// SceneGrid
// =============================================================================

/// Whether the scene grid is on, and how far apart its lines are.
///
/// A frontend sets it through [`SurfaceCameras`], next to the surface camera
/// bindings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneGrid {
    /// Whether the surfaces bound to a view camera draw the grid.
    pub enabled: bool,
    /// The distance between the grid's minor lines, in world units.
    pub cell_size: f32,
}

impl Default for SceneGrid {
    fn default() -> Self {
        // The grid starts off, and only an editor turns it on. A game and
        // every other consumer of the renderer keep this default, so their
        // windows stay as they are.
        Self {
            enabled: false,
            cell_size: DEFAULT_CELL_SIZE,
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the spacing between the grid's lines, in world units, or `None`
/// when the frame draws no grid.
///
/// The grid is drawn on the surfaces bound to a view camera, which are the
/// surfaces [`editor_view_surfaces`](super::views::editor_view_surfaces)
/// returns. This function works out only the spacing. It returns `None` when
/// the grid is off, or when no surface is bound to a view camera. A cell size
/// that is not positive and finite becomes `DEFAULT_CELL_SIZE`.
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

    /// Builds a binding to a view camera, the way an editor binds one of its
    /// own viewports.
    fn view_camera_binding() -> CameraBinding {
        CameraBinding::View {
            camera: crate::CameraComponent::default(),
            transform: TransformComponent::default(),
        }
    }

    /// The grid is off by default, and a grid that is off has no spacing.
    #[test]
    fn a_disabled_grid_gives_no_spacing() {
        assert!(!SceneGrid::default().enabled);
        let mut surface_cameras = SurfaceCameras::default();
        surface_cameras.set(SurfaceId(1), Some(view_camera_binding()));
        assert_eq!(frame_grid(&surface_cameras), None);
    }

    /// With the grid on, the editor views hold only the surfaces bound to a
    /// view camera. A surface bound to an entity is not on the list.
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

    /// A frontend that binds the primary surface to a view camera gets the
    /// grid on it.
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

    /// With no view binding there is no grid. A cell size the shader cannot
    /// use becomes the default.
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
