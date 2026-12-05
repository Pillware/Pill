//! The surfaces an editor's own viewports draw through.
//!
//! # Responsibilities
//!
//! - List the surfaces bound to a view camera ([`editor_view_surfaces`]), which
//!   are the ones an editor's own viewports draw through.
//!
//! # Design
//!
//! A view camera is plain data - a camera and a transform a frontend keeps
//! beside the surface binding - so it is never an entity. A surface bound to a
//! world camera draws the game and is never an editor view. Everything an
//! editor draws over the scene (the grid, the gizmo handles and the selection
//! outlines) goes on the surfaces in this one list, which the frame carries as
//! its editor views, so no two of them can disagree about where they belong.

// Standard library
use std::collections::BTreeMap;

// Current crate
use crate::{CameraBinding, SurfaceCameras, SurfaceId};

// =============================================================================
// Free Functions
// =============================================================================

/// Returns every surface bound to a view camera, whether or not the grid is on.
///
/// These are the surfaces an editor's own viewports draw through. They show
/// the grid when it is on, and they carry the editor's other drawing over the
/// scene: the gizmo handles and the selection outlines. The grid setting does
/// not change the list, so turning the grid off must not remove a surface from
/// it. The frame carries the list as its `editor_views`.
pub fn editor_view_surfaces(surface_cameras: &SurfaceCameras) -> Vec<SurfaceId> {
    view_bound_surfaces(&surface_cameras.bindings)
}

/// Returns every surface bound to a view camera, in ascending id order.
pub(super) fn view_bound_surfaces(
    camera_bindings: &BTreeMap<SurfaceId, CameraBinding>,
) -> Vec<SurfaceId> {
    camera_bindings
        .iter()
        .filter(|(_, camera_binding)| matches!(camera_binding, CameraBinding::View { .. }))
        .map(|(surface_id, _)| *surface_id)
        .collect()
}
