//! The rendering logic every renderer shares, with no graphics stack behind it.
//!
//! # Responsibilities
//!
//! - Build a frame from the world ([`frame`]): the rendering chain, the camera each
//!   surface draws through, the instances to draw, and the clocks and UI the
//!   shaders and painter read.
//! - Turn a camera and a transform into the matrices a shader reads, replacing
//!   any projection input a matrix cannot use and reporting what it replaced
//!   ([`camera`]).
//! - Project debug geometry to the screen and clip it at the camera's near side
//!   ([`projection`]).
//! - Average a panorama into the light it gives a surface ([`environment`]).
//! - Build an instance's model matrix ([`instance`]) and the one key a draw
//!   queue sorts by ([`draw_order`]).
//! - Answer a screen point with a world-space ray and test it against a mesh
//!   ([`picking`]).
//! - Hold the 5 by 7 bitmap font the debug labels are drawn in ([`debug_font`]).
//!
//! # Design
//!
//! This crate is the shared half of every renderer pair. It links the
//! rendering data (`pill_rendering`) and the contract (`pill_renderer_api`),
//! and no graphics stack. A renderer compiles it into its own image and calls
//! it, so two renderers draw the same frame from the same code.
//!
//! It registers nothing - no component, no resource, no system - and holds no
//! graphics state. Everything here is a plain function of values a renderer
//! passes in and gets back, which is what lets it be linked into a module
//! image without registering anything twice.
//!
//! Editing this crate reaches a running renderer the way any of its sources
//! does: the renderer depends on it by path, so saving here rebuilds and
//! reloads that renderer.

/// Turning a camera and a transform into the matrices a shader reads.
pub mod camera;
/// The key a draw queue sorts by, and the slot identity it packs.
pub mod draw_order;

/// The pipeline the engine draws with when a game sets none.
pub mod default_pipeline;

/// The 5 by 7 bitmap font debug labels are drawn in, shared by every renderer.
pub mod debug_font;

/// The diffuse and specular light a panorama gives the surfaces under it.
pub mod environment;

/// Building a frame from the world.
pub mod frame;

/// The per-instance model matrix.
pub mod instance;

/// A world-space ray for a screen point, and a test against a mesh.
pub mod picking;

/// Projecting debug geometry to the screen, and clipping it at the near side.
pub mod projection;

/// The engine's passes, one per file.
pub mod passes;

/// The engine's ways of reading the World, one per file.
pub mod queries;

/// Where each role sits in the camera bind group, and what a shader reads when
/// no layer fills it.
pub mod roles;

/// The retained scene both renderers draw from: slots, bins and visibility.
pub mod scene;
