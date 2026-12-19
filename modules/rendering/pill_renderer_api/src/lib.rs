//! The renderer contract: what a frontend passes to a renderer and what a
//! renderer reports back, with no graphics library behind it.
//!
//! # Responsibilities
//!
//! - Define the backend contract a frontend drives ([`PillRenderer`]) and the
//!   values it reports ([`FrameOutcome`], [`RenderCapabilities`],
//!   [`RenderMetrics`]).
//! - Define the failures a renderer raises ([`RendererError`]).
//! - Define the frame a renderer draws ([`RenderFrame`]) and the settings a
//!   pass carries: pass kinds and targets, cull modes, material parameters.
//! - Define the camera component the frame embeds and the viewport rectangle
//!   a frontend points a renderer at, and register the components through
//!   [`register_contract_components`].
//! - Carry a window's handles ([`RawWindowData`]), surface identities and
//!   camera bindings ([`SurfaceId`], [`SurfaceCameras`]), and the editor's
//!   grid switch and spacing ([`editor::SceneGrid`]) as plain data.
//! - Carry debug drawing between the world and any renderer ([`DebugDraw`]).
//! - Define where a processor renderer's frames go when no window shows them
//!   ([`DisplayOutput`], held by the [`DisplayOutputSlot`] resource).
//! - Carry the editor's own inputs between an editor and any renderer, inside
//!   [`editor`]: its views and grid, the selection it outlines, picking,
//!   snapshots and previews.
//!
//! # Design
//!
//! This crate never depends on wgpu or winit and holds nothing specific to one
//! renderer. A renderer is a data crate (its assets, components and pipeline
//! choice) plus a GPU module that holds the pipelines and shaders; both build
//! on this contract. The host links this crate in every posture, so changing
//! it means restarting the host. No type here names a GPU handle: a renderer's
//! own crate owns those.

/// The trait a frontend drives ([`PillRenderer`]), the values it reports and
/// the frame it gets back, plus a headless stub.
pub mod api;

/// The contract's camera component, its viewport rectangle, and
/// [`register_contract_components`].
pub mod components;

/// Debug drawing: lines, shapes, labels and the gizmo handles a system asks a
/// renderer to draw.
pub mod debug_draw;

/// Where a processor renderer's frames go when no window shows them.
pub mod display_output;

/// The editor's own inputs: its views and grid, the selection it outlines,
/// picking, snapshots and asset previews.
pub mod editor;

/// Renderer failures, the [`error::Result`] alias and the
/// [`error::ErrorContext`] trait.
pub mod error;

/// The frame a renderer draws: its instances, resolved passes, the camera of
/// each surface and the clock.
pub mod frame;

/// Component gizmos: what a component declares about how its own gizmo is
/// drawn, the registry an editor reads, and the pass that runs them.
pub mod gizmos;

/// The GPU as a pass sees it, free of any graphics library.
pub mod gpu;

/// The universal G-buffer vocabulary: channel names and the active channel set.
pub mod gbuffer;

/// Whether the game asks for the frame's indirect light to come from the
/// declared ambient lights, from traced rays, or from both.
pub mod indirect_lighting;

/// The lights a frame is drawn with, in the layout every lit shader reads.
pub mod lights;

/// What a graphics programmer writes: passes and World queries.
pub mod pass;

/// Passes composed into a frame, and the one the World draws with.
pub mod pipeline;

/// The roles a rendering provider can fill, what a provider declares, the
/// gates it passes through and the report it leaves behind.
pub mod providers;

/// A window's platform handles as plain data, so a renderer can create a
/// surface on a window another crate owns.
pub mod raw_window;

/// The knobs the ray-traced lighting passes read.
pub mod ray_tracing_settings;

/// The schema-1 render graph document contract a renderer returns.
pub mod render_graph;

/// Whether the game asks for the frame's reflections to be traced with
/// hardware ray tracing.
pub mod reflections;

/// Whether the game asks for the frame's shadows to be traced with hardware
/// ray tracing.
pub mod shadows;

/// The surfaces one renderer draws into, how each presents, and the camera
/// each draws through.
pub mod surface;

// Current crate
pub use api::{
    AttachFuture, DisplayFrame, FrameOutcome, HeadlessRenderer, PillRenderer, PixelByteOrder,
    RenderCapabilities, RenderMetrics, RENDER_SECTION_LIMIT,
};
pub use components::*;
pub use debug_draw::{
    DebugColor, DebugDepth, DebugDraw, DebugFrame, DebugLabel, DebugLifetime, DebugLine,
    DebugStyle, GizmoLine, GizmoPoint, GizmoPointShape, GizmoTriangle, HiddenLook, LabelAlign,
    LabelAnchor,
};
pub use display_output::{DisplayOutput, DisplayOutputSlot, FrameHandover, StripHandover};
pub use error::RendererError;
pub use frame::{
    AppendPass, AssetKey, CullMode, FogView, MaterialParameter, PassKind, PassSettings,
    PassSurfaces, PassTarget, RenderFrame, RenderInstance, RenderingChainSource, ResolvedPass,
    SkyView, DEFAULT_BACKGROUND, DEPTH_INPUT,
};
pub use gbuffer::{
    by_short_name, is_reserved_target_name, GBuffer, GBufferChannel, GBUFFER_DEPTH,
    GBUFFER_INSTANCE, GBUFFER_MOTION, GBUFFER_NORMALS, GBUFFER_PREFIX, ROLE_PREFIX,
};
pub use gizmos::{
    GizmoContext, GizmoDeclaration, GizmoDraw, GizmoDrawEntry, GizmoDrawing, GizmoEntry,
    GizmoFrame, GizmoOverrideDeclaration, GizmoOverrideEntry, GizmoOverrideMode, GizmoRegistry,
    GizmoSelection, GizmoVisibility, GizmoWhen,
};
pub use indirect_lighting::IndirectLighting;
pub use lights::{DirectionalLightBlock, LightBlock, DIRECTIONAL_LIGHT_CAPACITY};
pub use pass::{
    FrameContext, InitContext, Pass, PassIo, QueryHandle, Target, UploadContext, View, WorldQuery,
};
pub use pipeline::{clear_pipeline, set_pipeline, Pipeline};
pub use providers::{
    ProviderBackend, ProviderDecision, ProviderDeclaration, ProviderGate, ProviderGranularity,
    ProviderReport, ProviderReportRow, ProviderToggles, Role, RoleStandIn,
};
pub use raw_window::{RawWindowData, RawWindowKind};
pub use ray_tracing_settings::RayTracingSettings;
pub use reflections::RayTracedReflections;
pub use render_graph::{RenderGraphChange, RENDER_GRAPH_SCHEMA_VERSION};
pub use shadows::RayTracedShadows;
pub use surface::{
    resolve_camera_binding, CameraBinding, PresentPreference, SurfaceCameras, SurfaceId,
    SurfaceOptions, SurfaceView,
};

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_engine::Resource;

    /// Pins the shared name of each resource asserted below.
    ///
    /// A shared name is an identity, not a path. The host and a renderer
    /// module find the same resource by it across the artifact boundary, so a
    /// "corrected" name would register a second resource and leave the first
    /// one stale. A resource can also list the names it was stored under
    /// before, so a snapshot saved under an older name still finds its value.
    #[test]
    fn contract_resources_pin_their_shared_names() {
        assert_eq!(
            RenderFrame::shared_name(),
            Some("pill_rendering::RenderFrame")
        );
        assert_eq!(
            SurfaceCameras::shared_name(),
            Some("pill_renderer_api::SurfaceCameras")
        );
        assert_eq!(
            editor::SelectionOutlines::shared_name(),
            Some("pill_renderer_api::SelectionOutlines")
        );
        assert_eq!(
            editor::PickRequests::shared_name(),
            Some("pill_renderer_api::PickRequests")
        );
        assert_eq!(
            editor::PickResults::shared_name(),
            Some("pill_renderer_api::PickResults")
        );
        assert_eq!(
            editor::PreviewRequests::shared_name(),
            Some("pill_renderer_api::PreviewRequests")
        );
        assert_eq!(
            editor::PreviewResults::shared_name(),
            Some("pill_renderer_api::PreviewResults")
        );
        assert_eq!(
            editor::PreviewGeneration::shared_name(),
            Some("pill_renderer_api::PreviewGeneration")
        );
        assert_eq!(
            editor::SnapshotRequests::shared_name(),
            Some("pill_renderer_api::SnapshotRequests")
        );
        assert_eq!(
            editor::SnapshotResults::shared_name(),
            Some("pill_renderer_api::SnapshotResults")
        );
        assert_eq!(
            editor::DefaultShader::shared_name(),
            Some("pill_renderer_api::DefaultShader")
        );
        assert_eq!(
            DebugDraw::shared_name(),
            Some("pill_renderer_api::DebugDraw")
        );
        assert_eq!(
            GizmoRegistry::shared_name(),
            Some("pill_renderer_api::GizmoRegistry")
        );
        assert_eq!(
            GizmoSelection::shared_name(),
            Some("pill_renderer_api::GizmoSelection")
        );
        assert_eq!(
            DisplayOutputSlot::shared_name(),
            Some("pill_renderer_api::DisplayOutputSlot")
        );
    }
}
