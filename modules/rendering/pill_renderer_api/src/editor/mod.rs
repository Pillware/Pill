//! What exists because an editor asks for it.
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
//! - Carry the scene icons a renderer draws for the editor's entities, and the
//!   sheet they sample ([`icons::EditorIcons`], [`icons::IconQuad`]).
//! - Say what a newly created file should name, for the content a renderer owns
//!   ([`defaults::DefaultShader`]).
//!
//! # Design
//!
//! Everything here is reached through `pill_renderer_api::editor::`, and
//! nothing here is re-exported at the crate root: a frontend that is not an
//! editor never needs any of it, so the contract's own surface says which types
//! only an editor uses. The values still travel as world resources between a
//! frontend and a renderer, which is why they live in the contract at all.
//!
//! The frame keeps the editor's inputs as plain fields ([`crate::RenderFrame`]'s
//! `editor_views`, `grid_cell_size` and `snapshot_requests`), so a renderer reads
//! one frame and needs no other editor resource.

// =============================================================================
// Modules
// =============================================================================

/// What a renderer tells an editor about the content it draws.
pub mod defaults;

/// The scene grid of the view-bound surfaces: whether it is on, its line
/// spacing, and the spacing one frame uses.
pub mod grid;

/// Picking: the requests a frontend asks and the answers a renderer delivers.
pub mod picking;

/// Asset previews: off-screen renders the editor asks a renderer for.
pub mod preview;

/// Snapshots: one generic off-screen render, answered with colours or instance
/// ids.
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
