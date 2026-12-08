//! The editor side of the renderer contract: what an editor sends a renderer,
//! and what a renderer sends back.
//!
//! # Responsibilities
//!
//! - Name the editor's own viewports ([`views::editor_view_surfaces`]) and the
//!   grid they draw ([`grid::SceneGrid`], [`grid::frame_grid`]).
//! - Carry a selection to outline ([`selection_outlines::SelectionOutlines`]).
//! - Ask what is under a pixel and carry the answer back
//!   ([`picking::PickRequests`], [`picking::PickResults`]).
//! - Ask for an asset preview drawn off-screen and carry its pixels back
//!   ([`preview::PreviewRequests`], [`preview::PreviewResults`]).
//! - Ask for one off-screen snapshot of the scene and carry its answer back
//!   ([`snapshot::SnapshotRequests`], [`snapshot::SnapshotResults`]).
//! - Carry the scene icons a renderer draws for the editor's entities, and the
//!   sheet they sample ([`icons::EditorIcons`], [`icons::IconQuad`]).
//! - Say which shader a newly created file should name
//!   ([`defaults::DefaultShader`]).
//!
//! # Design
//!
//! Everything here is reached through `pill_renderer_api::editor::`, and
//! nothing here is re-exported at the crate root. A frontend that is not an
//! editor never needs any of it, so the contract says on its surface which
//! types only an editor uses. The values still travel as world resources
//! between a frontend and a renderer, which is why they live in the contract
//! at all.
//!
//! The editor's inputs reach a renderer inside one frame
//! ([`crate::RenderFrame`]), as plain fields such as `editor_views`,
//! `grid_cell_size`, `snapshot_requests`, `outlines` and `icon_quads`. So
//! `PillRenderer::render` takes one frame and nothing else from the editor.

// =============================================================================
// Modules
// =============================================================================

/// The shader a newly created material or pass should name, as the renderer
/// that owns the chain reports it.
pub mod defaults;

/// Whether the editor's own surfaces draw the scene grid, how far apart its
/// lines are, and the spacing one frame uses.
pub mod grid;

/// Picking: the requests a frontend sends and the answers a renderer delivers.
pub mod picking;

/// Asset previews: off-screen renders the editor asks a renderer for.
pub mod preview;

/// Snapshots: one off-screen render of the scene, answered with its colours or
/// with the instance id under each pixel.
pub mod snapshot;

/// The scene icons an editor asks a renderer to draw, and the sheet they are
/// sampled from.
pub mod icons;

/// The entities an editor outlines.
pub mod selection_outlines;

/// The surfaces an editor draws its own views through.
pub mod views;

// =============================================================================
// Re-exports
// =============================================================================

pub use defaults::{ensure_editor_resources, DefaultShader};
pub use grid::{frame_grid, SceneGrid};
pub use picking::{PickHit, PickRequest, PickRequests, PickResult, PickResults};
pub use preview::{
    ensure_preview_resources, PreviewAsset, PreviewGeneration, PreviewImage, PreviewRequest,
    PreviewRequests, PreviewResults,
};
pub use selection_outlines::SelectionOutlines;
pub use snapshot::{
    ensure_snapshot_resources, SnapshotAnswer, SnapshotCamera, SnapshotContent, SnapshotOutput,
    SnapshotRequest, SnapshotRequests, SnapshotResult, SnapshotResults,
};
pub use views::editor_view_surfaces;
