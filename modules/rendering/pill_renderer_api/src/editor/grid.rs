//! The scene grid: the endless ground plane the view-bound surfaces draw.
//!
//! # Responsibilities
//!
//! - Carry a frontend's grid settings ([`SceneGrid`]: whether the grid is on,
//!   the distance between its lines and the line colour) beside the surface
//!   camera bindings.
//! - Work out the spacing and colour one frame's grid uses ([`frame_grid`]).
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
//! The spacing and the line colour travel in the frame; the fade, the line
//! opacity and the axis colours are in the shader.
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

/// The line colour the grid draws with when a frontend sets none, in linear
/// red, green, blue and alpha: the colour the grid shader's minor lines had
/// before the editor chose one.
pub const DEFAULT_GRID_COLOUR: [f32; 4] = [0.42, 0.43, 0.46, 1.0];

// =============================================================================
// SceneGrid
// =============================================================================

/// Whether the scene grid is on, how far apart its lines are and what colour
/// they draw in.
///
/// A frontend sets it through [`SurfaceCameras`], next to the surface camera
/// bindings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneGrid {
    /// Whether the surfaces bound to a view camera draw the grid.
    pub enabled: bool,
    /// The distance between the grid's minor lines, in world units.
    pub cell_size: f32,
    /// The line colour in linear red, green, blue and alpha. The alpha scales
    /// the line opacity, and an alpha of zero hides the lines.
    pub colour: [f32; 4],
}

impl Default for SceneGrid {
    fn default() -> Self {
        // The grid starts off, and only an editor turns it on. A game and
        // every other consumer of the renderer keep this default, so their
        // windows stay as they are.
        Self {
            enabled: false,
            cell_size: DEFAULT_CELL_SIZE,
            colour: DEFAULT_GRID_COLOUR,
        }
    }
}

// =============================================================================
// FrameGrid
// =============================================================================

/// What one frame's scene grid draws with: the spacing of its minor lines and
/// its line colour.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameGrid {
    /// The distance between the grid's minor lines, in world units.
    pub cell_size: f32,
    /// The line colour in linear red, green, blue and alpha.
    pub colour: [f32; 4],
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the spacing and colour of the grid one frame draws, or `None` when
/// the frame draws no grid.
///
/// The grid is drawn on the surfaces bound to a view camera, which are the
/// surfaces [`editor_view_surfaces`](super::views::editor_view_surfaces)
/// returns. This function returns `None` when the grid is off, when no surface
/// is bound to a view camera, or when the grid colour's alpha is zero. A cell
/// size that is not positive and finite becomes `DEFAULT_CELL_SIZE`.
pub fn frame_grid(surface_cameras: &SurfaceCameras) -> Option<FrameGrid> {
    if !surface_cameras.grid.enabled {
        return None;
    }
    if view_bound_surfaces(&surface_cameras.bindings).is_empty() {
        return None;
    }
    let requested_colour = surface_cameras.grid.colour;
    if requested_colour[3] <= 0.0 {
        return None;
    }
    let requested_cell_size = surface_cameras.grid.cell_size;
    Some(FrameGrid {
        cell_size: if requested_cell_size > 0.0 && requested_cell_size.is_finite() {
            requested_cell_size
        } else {
            DEFAULT_CELL_SIZE
        },
        colour: requested_colour,
    })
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
    /// view camera. A surface bound to an entity is not on the list. The
    /// frame's grid carries the spacing and the colour the frontend chose.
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
            colour: [1.0, 0.0, 0.0, 1.0],
        };
        assert_eq!(
            frame_grid(&surface_cameras),
            Some(FrameGrid {
                cell_size: 0.5,
                colour: [1.0, 0.0, 0.0, 1.0],
            })
        );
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
            colour: DEFAULT_GRID_COLOUR,
        };
        assert_eq!(
            frame_grid(&surface_cameras),
            Some(FrameGrid {
                cell_size: 1.0,
                colour: DEFAULT_GRID_COLOUR,
            })
        );
        assert_eq!(
            editor_view_surfaces(&surface_cameras),
            vec![SurfaceId::PRIMARY]
        );
    }

    /// With no view binding there is no grid. A cell size the shader cannot
    /// use becomes the default, and a colour with no alpha draws no grid.
    #[test]
    fn an_empty_binding_set_draws_nothing_and_a_bad_cell_falls_back() {
        let mut surface_cameras = SurfaceCameras {
            grid: SceneGrid {
                enabled: true,
                cell_size: 1.0,
                colour: DEFAULT_GRID_COLOUR,
            },
            ..SurfaceCameras::default()
        };
        assert_eq!(frame_grid(&surface_cameras), None);
        surface_cameras.set(SurfaceId(1), Some(view_camera_binding()));
        for cell_size in [0.0, -2.0, f32::NAN] {
            surface_cameras.grid = SceneGrid {
                enabled: true,
                cell_size,
                colour: DEFAULT_GRID_COLOUR,
            };
            assert_eq!(
                frame_grid(&surface_cameras).map(|grid| grid.cell_size),
                Some(DEFAULT_CELL_SIZE)
            );
        }
        for colour in [[0.5, 0.5, 0.5, 0.0], [0.5, 0.5, 0.5, -1.0]] {
            surface_cameras.grid = SceneGrid {
                enabled: true,
                cell_size: 1.0,
                colour,
            };
            assert_eq!(frame_grid(&surface_cameras), None);
        }
    }
}
