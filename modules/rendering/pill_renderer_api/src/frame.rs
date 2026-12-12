//! The frame the renderer draws: plain data a project's world hands the
//! renderer once per update.
//!
//! # Responsibilities
//!
//! - Define [`RenderFrame`], the per-update renderer input, and the values it
//!   holds: [`RenderInstance`] for each drawable, [`ResolvedPass`] for each
//!   pass of the chain, [`AppendPass`] for a pass an owner added and
//!   [`ChainSource`] for what the chain was resolved from. An asset the frame
//!   names is an [`AssetKey`].
//! - Define the vocabulary a resolved pass is written in: [`PassSettings`],
//!   [`PassKind`], [`PassTarget`], [`PassSurfaces`], [`CullMode`] and
//!   [`MaterialParameter`].
//! - Reserve the input name a pass uses to read the surface's depth buffer
//!   ([`DEPTH_INPUT`]).
//!
//! # Design
//!
//! Only the types live here. The system that fills them from the world belongs
//! to the renderer module.
//!
//! The frame crosses the artifact boundary, so it carries plain data only:
//! asset keys instead of handles, and a copy of the camera instead of a
//! borrow. The assets behind those keys are read from the world's
//! `AssetManager` when the frame is drawn, so the frame never copies the asset
//! store.
//!
//! This module is the renderer contract. `PillRenderer::render` takes a
//! [`RenderFrame`], so everything the frame names has to be available to every
//! renderer and to the host, whichever renderer's data crate a project uses.
//! That is why this module uses nothing from a renderer's own data crate: the
//! pass and parameter types it needs are defined here, and the asset types that
//! use them import them from here. The camera is contract for the same reason.
//! The transform comes from the engine.

// Standard library
use std::collections::BTreeMap;

// External crates
use pill_engine::common_components::TransformComponent;
use pill_engine::resource;

// =============================================================================
// Constants
// =============================================================================

/// The reserved name a pass uses in its inputs to read the surface's depth
/// buffer, rather than an offscreen target an earlier pass wrote.
pub const DEPTH_INPUT: &str = "depth";

// =============================================================================
// PassKind
// =============================================================================

/// What a pass draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum PassKind {
    /// Draws the scene's meshes, one instanced batch for each shader, material
    /// and mesh.
    #[default]
    Geometry,
    /// Draws one fullscreen triangle, which is the shape a post-processing pass
    /// takes.
    Fullscreen,
    /// Draws one fullscreen triangle at the far plane, depth-tested against
    /// what the geometry passes left, so it shows only where no mesh was drawn.
    /// Its shader, usually the one its material names, turns each pixel into a
    /// view direction and samples a sky along it.
    Skybox,
}

// =============================================================================
// PassTarget
// =============================================================================

/// Where a pass reads from and writes to.
#[derive(Clone, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum PassTarget {
    /// The swapchain image. No pass can sample it, so a pass that writes here
    /// belongs last in the chain. The renderer logs a warning when a chain has
    /// more than one pass writing the surface, or one that is not last.
    #[default]
    Surface,
    /// An offscreen colour target, named so that later passes can sample it.
    ///
    /// The renderer owns these targets. A pass that reads a name no earlier
    /// pass declares is refused: building it fails with an error that names the
    /// pass and the target, the renderer logs the error, and the pass is
    /// skipped instead of drawing with a missing input.
    Offscreen(String),
}

// =============================================================================
// CullMode
// =============================================================================

/// Which faces a pass drops.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum CullMode {
    /// Back faces, which is the default for solid geometry.
    #[default]
    Back,
    /// Front faces, for looking at the inside of a shape.
    Front,
    /// No faces are dropped. A fullscreen triangle has no back face, and a
    /// two-sided mesh has to stay visible from either side.
    None,
}

// =============================================================================
// PassSettings
// =============================================================================

/// How one pass draws: what it renders, where it writes, and how the draw is
/// set up.
///
/// One block describes a pass in all three places that write one down: the
/// `RenderPass` asset a game builds, the document its `.render_pass` file
/// holds, and the [`ResolvedPass`] the frame carries. Adding a setting is
/// therefore one field here plus one line in [`Self::default`], not a separate
/// field with its own default in each of those types.
///
/// The block is serializable and flattened into the pass document, so a
/// `.render_pass` file carries these fields at its top level, next to the
/// shader and parameter maps.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct PassSettings {
    /// What the pass draws.
    pub kind: PassKind,
    /// Where the pass reads and writes.
    pub target: PassTarget,
    /// Further targets the pass writes in the same draw, in the order the
    /// shader's `SV_TARGET1`, `SV_TARGET2` and so on name them.
    ///
    /// This is how a geometry pass leaves a normal buffer behind for a later
    /// pass to read: one draw writes several pictures.
    pub extra_targets: Vec<PassTarget>,
    /// How much smaller than the surface this pass's targets are: their size
    /// is the surface size divided by this value. `1` (the default) keeps them
    /// at full size, and `2` makes them half the surface on each axis, which is
    /// a quarter of the pixels.
    ///
    /// A target belongs to the chain rather than to one pass, so the first pass
    /// that names it decides its size. Drawing at half size is how the
    /// expensive, blurry steps - ambient occlusion, depth of field, a bloom
    /// level - cost fewer pixels.
    ///
    /// Only a fullscreen pass can be scaled. A pass's attachments must all have
    /// one size, and a geometry or skybox pass pairs its colour target with the
    /// surface's depth buffer, so the renderer refuses a scaled pass of either
    /// kind instead of drawing it at the wrong size.
    pub target_scale: u32,
    /// Whether the pass blends its output over what the target already holds,
    /// instead of replacing it.
    pub blend: bool,
    /// Whether the pass writes depth. A translucent pass reads depth without
    /// writing it, so it does not hide what is drawn after it.
    pub depth_write: bool,
    /// Which faces the pass drops.
    pub cull: CullMode,
    /// Sort position: a lower value runs first. Passes with the same value keep
    /// the order the pipeline lists them in.
    pub order: u8,
}

impl Default for PassSettings {
    /// The default is a geometry pass that writes the surface at full size,
    /// culls back faces, writes depth, does not blend, and runs first.
    fn default() -> Self {
        Self {
            kind: PassKind::Geometry,
            target: PassTarget::Surface,
            extra_targets: Vec::new(),
            target_scale: 1,
            blend: false,
            depth_write: true,
            cull: CullMode::Back,
            order: 0,
        }
    }
}

// =============================================================================
// MaterialParameter
// =============================================================================

/// One named value a shader reads.
///
/// Parameters are keyed by the slot name the shader declares. The packer walks
/// the shader's own slots rather than this map, so a name the shader never
/// declares is ignored instead of shifting the values after it. Each value
/// fills one 16-byte uniform slot, padding included.
///
/// The type is serializable because a material file stores each parameter as a
/// tagged value, as written: `Scalar: 1.0`, `Bool: true` or
/// `Color: [1.0, 0.5, 0.0]`.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum MaterialParameter {
    /// One `f32`, in the first four bytes of the slot.
    Scalar(f32),
    /// A boolean, packed as a `u32` of 0 or 1.
    Bool(bool),
    /// An RGB colour: three `f32`s, with the rest of the slot as padding.
    Color([f32; 3]),
}

// =============================================================================
// AssetKey
// =============================================================================

/// The key of one asset, as a frame and a renderer name it.
///
/// A key packs the asset's generation in its high 32 bits and its index in the
/// low 32 bits. A slot reused for a new asset gets a new generation, so a key
/// taken before that reuse never equals a key from the live store. A renderer
/// keys its GPU objects by this value, which is how it notices that an object
/// was built for an asset that is gone.
///
/// The asset provider builds a key from a handle. The contract only carries it,
/// which is why the type lives here beside the frame rather than with the
/// store.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AssetKey(pub u64);

// =============================================================================
// SkyView
// =============================================================================

/// The scene's sky, as the frame names it.
///
/// The panorama is the equirectangular texture a skybox pass draws behind the
/// scene, and the appearance travels with it because a renderer that samples the
/// sky by direction - the reflection of a polished surface, for instance - has
/// to draw the same sky the pass draws, not the image as it was stored.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkyView {
    /// The equirectangular panorama.
    pub texture: AssetKey,
    /// Multiplies the panorama's radiance. 1 is the image as it was stored.
    pub exposure: f32,
    /// Linear RGB colour multiplied into the panorama: a tint.
    pub tint: [f32; 3],
    /// Degrees the panorama is turned about the world's up axis.
    pub rotation_degrees: f32,
    /// The sky's average radiance, scaled by the exposure and the tint and
    /// divided by pi: the value the frame folds into the ambient term, so a
    /// shader that lights each pixel from the panorama can take it back out
    /// instead of counting the sky twice.
    pub irradiance: [f32; 3],
}

// =============================================================================
// FogView
// =============================================================================

/// The fog a frame draws, with its colour already resolved.
///
/// The scene stores *where* its colour comes from - a colour of its own, or the
/// sky's horizon. By the time a frame carries it the answer is one colour, so a
/// renderer draws fog without looking at the sky.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FogView {
    /// Colour the lit shaders blend toward with distance.
    pub color: [f32; 3],
    /// Fog thickness: how quickly the colour builds up with distance. 0 draws
    /// no fog, which leaves every lit surface as it was.
    pub density: f32,
}

// =============================================================================
// Background
// =============================================================================

/// The colour a frame starts from when its scene names no sky.
///
/// Linear red, green, blue and alpha, in the units the frame's floating-point
/// targets hold, and the same value every renderer clears to. A scene's sky
/// draws over it, so this is the fallback behind a scene, never a colour that
/// competes with a sky.
pub const DEFAULT_BACKGROUND: [f32; 4] = [0.15, 0.15, 0.15, 1.0];

// =============================================================================
// RenderInstance
// =============================================================================

/// One drawable the frame collected, with where it stands and what it draws
/// with.
///
/// The frame writer adds an instance only for a mesh renderer whose mesh and
/// material both still resolve. The renderer turns each instance into GPU work,
/// and instances that share a shader, a material and a mesh become one
/// instanced draw.
#[derive(Clone, Debug)]
pub struct RenderInstance {
    /// The entity this instance belongs to, which is what outlining and picking
    /// address.
    pub entity: pill_engine::Entity,
    /// World transform the instance is drawn at.
    pub transform: TransformComponent,
    /// Key of the mesh to draw.
    pub mesh: AssetKey,
    /// Key of the material to draw it with.
    pub material: AssetKey,
    /// The rendering order of the instance's material, copied here so the
    /// renderer can sort draws without reading the material asset again for
    /// each one.
    pub rendering_order: u8,
}

// =============================================================================
// ResolvedPass
// =============================================================================

/// One pass of the chain the renderer runs, with every handle resolved to a
/// key.
///
/// Its maps are `BTreeMap`s, never `HashMap`s. An empty `HashMap` does not
/// allocate: it points at a static inside the binary that created it. This
/// value lives in the world and outlives that binary, because a project or
/// module that built it can be reloaded and its retired image is eventually
/// unmapped. Reading such a map after that faults, and a `BTreeMap` holds no
/// such pointer.
///
/// Equality is the renderer's rebuild test: it rebuilds a chain when a pass is
/// no longer equal to the pass its GPU objects were built from. A field added
/// here is therefore compared too, without anything else learning about it.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedPass {
    /// Label used in logs, profiling and error messages.
    pub name: String,
    /// Key of the shader the pass draws with.
    ///
    /// `None` leaves a geometry pass drawing each instance through the shader
    /// its own material names. A fullscreen or skybox pass with no shader is
    /// not drawn.
    pub shader: Option<AssetKey>,
    /// What the pass draws, where it writes, and how the draw is set up.
    pub settings: PassSettings,
    /// Uniform parameters, packed exactly as a material packs its own.
    pub parameters: BTreeMap<String, MaterialParameter>,
    /// Targets the pass samples, by the texture slot they bind to: an offscreen
    /// target an earlier pass wrote, or [`DEPTH_INPUT`] for the surface's depth
    /// buffer.
    pub inputs: BTreeMap<String, String>,
    /// Textures from loaded assets that the pass samples, by the texture slot
    /// they bind to. Each is an asset key, the same kind of key `shader` is.
    pub textures: BTreeMap<String, AssetKey>,
}

impl ResolvedPass {
    /// A geometry pass that draws every instance over the swapchain.
    ///
    /// A project that sets no pipeline runs this pass, and a project's own
    /// single-pass pipeline has the same shape.
    pub fn builtin() -> Self {
        Self {
            name: "builtin.default".to_owned(),
            shader: None,
            settings: PassSettings::default(),
            parameters: BTreeMap::new(),
            inputs: BTreeMap::new(),
            textures: BTreeMap::new(),
        }
    }
}

// =============================================================================
// ChainSource
// =============================================================================

/// What the frame's resolved pass chain was read from. When any of these values
/// changes, the chain is resolved again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainSource {
    /// The asset manager's revision when the chain was resolved.
    pub revision: u64,
    /// Key of the pipeline asset the chain came from, when one is selected.
    pub pipeline: Option<AssetKey>,
    /// The pipelines the frame's append passes were resolved from, in the order
    /// they run.
    ///
    /// An owner that sets, clears or reorders an append pipeline moves this
    /// list, which is what makes the frame resolve the whole chain again.
    pub append_pipelines: Vec<AssetKey>,
}

// =============================================================================
// PassSurfaces / AppendPass
// =============================================================================

/// Which surfaces a set of passes runs on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PassSurfaces {
    /// Every surface the frame draws, a game's window included - the default.
    #[default]
    Every,
    /// Only the surfaces the frame marks as editor views, so an editor's own
    /// pass never reaches a game's window.
    EditorViews,
}

/// One owner's pass, appended after a surface's chain.
#[derive(Clone, Debug, PartialEq)]
pub struct AppendPass {
    /// The pass to run, resolved the way a chain pass is.
    pub pass: ResolvedPass,
    /// The surfaces it runs on.
    pub surfaces: PassSurfaces,
}

// =============================================================================
// RenderFrame
// =============================================================================

/// One frame's renderer input: the instances, the pass chain, the surface
/// cameras and the clock, extracted from the world and handed to the renderer.
///
/// Everything in it is an owned plain value, so a frame outlives the artifact
/// that filled it.
///
/// The shared name is a fixed identity rather than a path: the host and the
/// renderer module find the same resource by this string across the artifact
/// boundary. The name `pill_master_renderer::RenderFrame` is declared as a
/// former one as well, so a resource snapshot saved under it still restores
/// this type.
#[resource(
    shared = "pill_rendering::RenderFrame",
    former = "pill_master_renderer::RenderFrame"
)]
#[derive(Clone, Debug)]
pub struct RenderFrame {
    /// Every drawable collected from the world this update, in traversal order.
    pub instances: Vec<RenderInstance>,
    /// The chain to run this frame, resolved from the pipeline the game
    /// selected. An empty chain asks for a cleared frame and nothing else,
    /// which is what a pipeline with every pass disabled means.
    pub passes: Vec<ResolvedPass>,
    /// The passes owners appended after the chain, in the order they run.
    ///
    /// Each one says which surfaces it runs on, so an editor's own pass can stay
    /// off a game's window. They run after [`Self::passes`] and before the
    /// renderer's own overlay, so an appended pass draws over the picture the
    /// chain produced.
    pub append_passes: Vec<AppendPass>,
    /// What the current `passes` were resolved from.
    ///
    /// Resolving clones every pass's strings and maps, so it only happens again
    /// when this value moves. `chain_generation` is the renderer's cheap test
    /// that the chain it built its pipelines from is still this chain.
    pub chain_source: Option<ChainSource>,
    /// Increased by one each time `passes` is resolved again.
    pub chain_generation: u64,
    /// Seconds since the frame loop started.
    ///
    /// It travels in the engine's parameters, so a shader can animate without
    /// the game passing a value through a pass parameter. A pass parameter is
    /// read once, when the chain is built, not once per frame.
    pub seconds: f32,
    /// This frame's own duration: the amount `seconds` grows by.
    pub delta_seconds: f32,
    /// The camera each surface draws through this frame, by surface id.
    ///
    /// A surface missing here is not drawn, the primary one included: the
    /// primary's camera is the one [`crate::SurfaceCameras`] binds to it, or
    /// else the world camera the frame chose. The renderer's frame writer fills
    /// this once per frame.
    pub surface_views: BTreeMap<crate::SurfaceId, crate::SurfaceView>,
    /// What systems debug-drew for this frame: lines, labels and gizmo handles.
    /// It is empty while debug drawing is off.
    pub debug: crate::debug_draw::DebugFrame,
    /// The entities to outline this frame, and the outline colour.
    ///
    /// This is the [`crate::editor::SelectionOutlines`] resource's value, carried whole
    /// instead of copied field by field, so an editor writes one resource and
    /// the renderer reads one value. An empty `entities` list means no outline.
    pub outlines: crate::editor::SelectionOutlines,
    /// What the game wants of each rendering provider this update, by role name.
    ///
    /// A provider a game says nothing about runs: the set only carries the
    /// answers a project actually gave, which is what keeps a frame from a
    /// world that never inserted a switch drawing exactly what it drew before.
    /// The values come from [`crate::RayTracedShadows`] and
    /// [`crate::RayTracedReflections`].
    pub provider_toggles: crate::providers::ProviderToggles,
    /// The distance between the scene grid's minor lines, in world units, when
    /// a frontend turned the grid on. `None` draws no grid.
    ///
    /// The grid is drawn only on the surfaces in [`Self::editor_views`], the
    /// same view-bound surfaces that carry the editor's other drawing, so the
    /// frame needs one surface list rather than two.
    pub grid_cell_size: Option<f32>,
    /// The surfaces this frame marks as editor views, in ascending order.
    ///
    /// A surface bound to a view camera is an editor's own viewport. It draws
    /// the grid when the grid is on, and it carries the editor's own drawing:
    /// the transform gizmo, the selection outlines, and every debug item marked
    /// `editor_only`. A surface drawn through a world camera is a game's window
    /// and gets none of it. An empty list means no editor is looking.
    pub editor_views: Vec<crate::SurfaceId>,
    /// The snapshots asked for since the last frame. The renderer answers
    /// every request through [`crate::PillRenderer::take_snapshot_results`].
    pub snapshot_requests: Vec<crate::editor::SnapshotRequest>,
    /// The icon sheet an editor published, when it published one: the image
    /// every scene icon samples.
    pub icon_sheet: Option<pill_ui_frame::UiTexture>,
    /// The scene icons an editor published, per surface. The renderer draws
    /// each one depth-tested, so geometry in front of it hides it.
    pub icon_quads:
        std::collections::BTreeMap<crate::SurfaceId, Vec<crate::editor::icons::IconQuad>>,
    /// The number of this frame, counting from one. It is packed into the
    /// engine parameters beside the clocks.
    pub sequence: u64,
    /// The lights every lit surface is shaded with, filled from the world's
    /// light components once per frame. A frame with no light in it shades
    /// every surface black.
    pub lights: crate::lights::LightBlock,
    /// The panorama the scene's sky draws, when the scene stands in one: the
    /// equirectangular texture the skybox pass samples.
    ///
    /// A renderer keeps that image where its own shaders can sample it by
    /// direction, which is how a reflected ray that leaves the scene sees the
    /// sky instead of a flat colour. `None` means the scene stands in no sky and
    /// the frame draws what it drew before skies existed.
    pub sky: Option<SkyView>,
    /// The fog the scene draws, with its colour already resolved. A density of
    /// zero draws none and leaves every lit surface as it was.
    pub fog: FogView,
    /// The colour the frame starts from, which is what a scene with no sky
    /// shows behind its geometry. A scene's sky draws over it.
    pub background: [f32; 4],
    /// The UI to draw over the frame. It holds the draw lists that a game's or
    /// a tool's UI pass built this update, one per surface, and the textures
    /// those lists sample. An empty value means no UI.
    pub ui: pill_ui_frame::UiFrame,
}

impl Default for RenderFrame {
    fn default() -> Self {
        Self {
            instances: Vec::new(),
            passes: Vec::new(),
            append_passes: Vec::new(),
            chain_source: None,
            chain_generation: 0,
            seconds: 0.0,
            delta_seconds: 0.0,
            surface_views: BTreeMap::new(),
            debug: crate::debug_draw::DebugFrame::default(),
            outlines: crate::editor::SelectionOutlines::default(),
            provider_toggles: crate::providers::ProviderToggles::new(),
            grid_cell_size: None,
            editor_views: Vec::new(),
            snapshot_requests: Vec::new(),
            icon_sheet: None,
            icon_quads: BTreeMap::new(),
            sequence: 0,
            lights: crate::lights::LightBlock::new(),
            sky: None,
            fog: FogView::default(),
            background: DEFAULT_BACKGROUND,
            ui: pill_ui_frame::UiFrame::default(),
        }
    }
}
