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
//! Everything here is reached through `pill_renderer_api::editor::`, and none
//! of it is re-exported at the crate root. A frontend that is not an editor
//! never needs any of it, so the module layout alone shows which types only an
//! editor uses.
//!
//! Most of these values are world resources, so an editor and a renderer can
//! share them without either one linking the other. That is why they live in
//! the contract at all.
//!
//! The editor's inputs reach a renderer inside one frame
//! ([`crate::RenderFrame`]), as plain fields such as `editor_views`,
//! `grid_cell_size`, `grid_colour`, `snapshot_requests`, `outlines` and
//! `icon_quads`.
//! `PillRenderer::render` therefore receives the editor's input only through
//! that frame.

// =============================================================================
// Modules
// =============================================================================

/// The shader a newly created material or pass should name. The renderer that
/// owns the rendering chain reports which one it is.
pub mod defaults;

/// The scene grid the editor's own surfaces draw: whether the grid is on, how
/// far apart its lines sit, their colour, and the spacing and colour one frame
/// ends up using.
pub mod grid;

/// The scene icons an editor asks a renderer to draw, and the sheet they are
/// sampled from.
pub mod icons;

/// Picking: the requests a frontend sends and the answers a renderer delivers.
pub mod picking;

/// Asset previews: off-screen renders the editor asks a renderer for.
pub mod preview;

/// Snapshots: one off-screen render of the scene, answered with its colours or
/// with the instance id under each pixel.
pub mod snapshot;

/// The entities an editor outlines.
pub mod selection_outlines;

/// The surfaces an editor draws its own views through.
pub mod views;

/// The editor's G-buffer channel debug view.
pub mod gbuffer;

// =============================================================================
// Re-exports
// =============================================================================

pub use defaults::{ensure_editor_resources, DefaultShader};
pub use gbuffer::GBufferDebugView;
pub use grid::{
    frame_grid, FrameGrid, SceneGrid, DEFAULT_GRID_COLOUR, DEFAULT_GRID_LINE_WIDTH,
    GRID_LINE_WIDTH_RANGE,
};
pub use picking::{PickHit, PickRequest, PickRequests, PickResult, PickResults};
pub use preview::{
    ensure_preview_resources, PreviewAsset, PreviewGeneration, PreviewImage, PreviewRequest,
    PreviewRequests, PreviewResults,
};
pub use selection_outlines::{SelectionOutlines, SELECTION_COLOR};
pub use snapshot::{
    ensure_snapshot_resources, SnapshotAnswer, SnapshotCamera, SnapshotContent, SnapshotOutput,
    SnapshotRequest, SnapshotRequests, SnapshotResult, SnapshotResults,
};
pub use views::editor_view_surfaces;
