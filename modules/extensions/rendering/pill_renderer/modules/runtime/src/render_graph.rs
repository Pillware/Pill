//! The render graph model the renderer declares and resolves each frame.
//!
//! # Responsibilities
//!
//! - Declare graph resources (per-pixel textures and buffers, plus frame-wide
//!   buffers) with their format, size, bytes and previous-frame flag.
//! - Declare graph nodes (frame, provider, temporal, spatial, rendering-chain,
//!   appended and overlay passes) with the resources they read and write.
//! - Resolve the graph from its roots: keep the nodes whose output is needed,
//!   drop unread nodes with a reason, order the kept nodes while preserving
//!   the declared order between writers of the same resource, and refuse a
//!   cycle instead of producing an ambiguous order.
//! - Produce the JSON report (`schema_version: 1`) the scripted
//!   `dump render_graph` command and `PillRenderer::render_graph_json` return.
//!
//! # JSON schema
//!
//! The top-level object has `schema_version`, `surfaces` and `timings` (the
//! frame sequence the asynchronous GPU timings in the document belong to, or
//! `null`). Each surface has `surface_id`, budget fields, `captured`,
//! `frame_context`, `nodes`, `resources`, `edges`, `once_per_frame` and
//! `passes`. Every key is always present; when a frame was not captured the
//! capture fields hold `null` or `[]`:
//!
//! - `captured` - whether a capture was requested for this frame;
//! - `frame_context` - frame sequence, editor/game kind, size, camera
//!   position/near/far/projection, role toggles, provider-gate and ray-tracing
//!   answers with reasons, G-buffer debug view, and resolution cache/rebuild
//!   state with the changed `SurfaceGraphInputKey` fields, or `null`;
//! - `nodes` - every declared node with its reads, writes, declared order and
//!   state: `ran` with its execution order, or `dropped` with a reason;
//! - `resources` - every graph resource (name, kind, format, size and bytes,
//!   previous-frame flag, producer, writers, readers and first/last use), plus
//!   its `allocation`, `this_frame` lifetime and optional `history` - `null`
//!   when the frame was not captured;
//! - `edges` - the dependency edges between kept nodes, by resource;
//! - `once_per_frame` - the nodes that ran once for the frame;
//! - `passes` - one object per executed node, in execution order, carrying
//!   `node`, `kind`, optional chain-pass identity, `shader` stages, `pipeline`
//!   state, `attachments`, `bindings`, `work` and `cost`, or `[]`. Dropped
//!   nodes stay in `nodes` only and never appear here.
//!
//! Resources are serialized by name and passes by execution order so two
//! reports diff cleanly. All fields are owned values.
//!
//! # Design
//!
//! The graph is pure data and has no GPU code. A resource is written by zero or
//! more nodes and read by zero or more nodes; a read is fed by the nearest
//! writer declared before it. Liveness walks backward from the roots through
//! those reads, so a node whose output nobody reads is dropped. Ordering adds a
//! declared-order edge between every pair of consecutive writers of one
//! resource, which is what keeps chain passes on the same target in the order
//! the game listed them.

// Standard library
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

// =============================================================================
// Resource declarations
// =============================================================================

/// What kind of GPU object a graph resource names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderGraphResourceKind {
    /// A GPU texture (a surface image, a depth buffer or an offscreen target).
    Texture,
    /// A GPU buffer (a storage buffer or an instance buffer).
    Buffer,
}

impl RenderGraphResourceKind {
    /// The name the JSON summary uses for this kind.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Texture => "texture",
            Self::Buffer => "buffer",
        }
    }
}

/// One resource the graph knows about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderGraphResource {
    /// The unique name nodes read and write.
    pub name: String,
    /// Whether the resource is a texture or a buffer.
    pub kind: RenderGraphResourceKind,
    /// The format description (for example `rgba16float` or `packed uint2`).
    pub format: String,
    /// Width in pixels, or 0 for a frame-wide resource.
    pub width: u32,
    /// Height in pixels, or 0 for a frame-wide resource.
    pub height: u32,
    /// Total byte size of the resource.
    pub bytes: u64,
    /// Bytes each pixel costs, used for the per-pixel budget.
    pub bytes_per_pixel: u64,
    /// Whether the resource is owned outside the graph (a swapchain image),
    /// so the per-pixel budget does not count it.
    pub external: bool,
    /// Whether the resource keeps the previous frame's contents.
    pub keeps_previous_frame: bool,
    /// An optional alias group name; always `None` until aliasing lands.
    pub alias: Option<String>,
}

impl RenderGraphResource {
    /// A resource sized in pixels whose bytes are `width * height * bytes_per_pixel`.
    pub fn per_pixel(
        name: impl Into<String>,
        kind: RenderGraphResourceKind,
        format: impl Into<String>,
        width: u32,
        height: u32,
        bytes_per_pixel: u64,
        keeps_previous_frame: bool,
    ) -> Self {
        let bytes = u64::from(width) * u64::from(height) * bytes_per_pixel;
        Self {
            name: name.into(),
            kind,
            format: format.into(),
            width,
            height,
            bytes,
            bytes_per_pixel,
            external: false,
            keeps_previous_frame,
            alias: None,
        }
    }

    /// A per-pixel resource the graph reads but does not own, such as the
    /// acquired surface image. It is reported but excluded from the budget.
    pub fn external_per_pixel(
        name: impl Into<String>,
        kind: RenderGraphResourceKind,
        format: impl Into<String>,
        width: u32,
        height: u32,
        bytes_per_pixel: u64,
    ) -> Self {
        let bytes = u64::from(width) * u64::from(height) * bytes_per_pixel;
        Self {
            name: name.into(),
            kind,
            format: format.into(),
            width,
            height,
            bytes,
            bytes_per_pixel,
            external: true,
            keeps_previous_frame: false,
            alias: None,
        }
    }

    /// A frame-wide resource, sized in bytes rather than pixels.
    pub fn frame_wide(
        name: impl Into<String>,
        kind: RenderGraphResourceKind,
        format: impl Into<String>,
        bytes: u64,
    ) -> Self {
        Self {
            name: name.into(),
            kind,
            format: format.into(),
            width: 0,
            height: 0,
            bytes,
            bytes_per_pixel: 0,
            external: false,
            keeps_previous_frame: false,
            alias: None,
        }
    }
}

// =============================================================================
// Node declarations
// =============================================================================

/// What sort of pass a graph node is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderGraphNodeKind {
    /// A frame-wide step that runs once per frame, such as the acceleration
    /// structure refresh or the provider update gate.
    Frame,
    /// A provider dispatch (traced primary, shadows, reflections, indirect).
    Provider,
    /// The raster G-buffer prepass that fills the universal channels.
    GBuffer,
    /// A debug view that draws one G-buffer channel on an editor view.
    DebugView,
    /// Temporal accumulation into the ping-pong histories.
    Temporal,
    /// Edge-aware spatial filtering of a traced signal.
    Spatial,
    /// One pass of the game's rendering chain.
    RenderingChain,
    /// One pass an owner appended after the rendering chain.
    Appended,
    /// The overlay and UI pass that presents the surface picture.
    Overlay,
}

impl RenderGraphNodeKind {
    /// The name the JSON summary uses for this kind.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Frame => "frame",
            Self::Provider => "provider",
            Self::GBuffer => "gbuffer",
            Self::DebugView => "debug_view",
            Self::Temporal => "temporal",
            Self::Spatial => "spatial",
            Self::RenderingChain => "rendering_chain",
            Self::Appended => "appended",
            Self::Overlay => "overlay",
        }
    }
}

/// One node (pass) declared to the graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderGraphNode {
    /// The unique node name the JSON summary and logs use.
    pub name: String,
    /// What sort of pass this node is.
    pub kind: RenderGraphNodeKind,
    /// The node's declared order; ties keep insertion order.
    pub declared_order: usize,
    /// Whether the node runs once per frame rather than once per surface.
    pub runs_once_per_frame: bool,
    /// Resources the node reads.
    pub read_resource_names: Vec<String>,
    /// Resources the node writes.
    pub write_resource_names: Vec<String>,
}

impl RenderGraphNode {
    /// Starts a node declaration in the given order.
    pub fn new(name: impl Into<String>, kind: RenderGraphNodeKind, declared_order: usize) -> Self {
        Self {
            name: name.into(),
            kind,
            declared_order,
            runs_once_per_frame: false,
            read_resource_names: Vec::new(),
            write_resource_names: Vec::new(),
        }
    }

    /// Marks the node as running once per frame.
    pub fn once_per_frame(mut self) -> Self {
        self.runs_once_per_frame = true;
        self
    }

    /// Adds a resource the node reads.
    pub fn read(mut self, resource_name: impl Into<String>) -> Self {
        self.read_resource_names.push(resource_name.into());
        self
    }

    /// Adds a resource the node writes.
    pub fn write(mut self, resource_name: impl Into<String>) -> Self {
        self.write_resource_names.push(resource_name.into());
        self
    }
}

/// One reason the graph refused to resolve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderGraphError {
    /// Two resources use the same name.
    DuplicateResource(String),
    /// Two nodes use the same name.
    DuplicateNode(String),
    /// A node names a resource that was never declared.
    UnknownResource {
        /// The node naming the unknown resource.
        node: String,
        /// The undeclared resource name.
        resource: String,
    },
    /// A name passed as a root does not name a node.
    UnknownRoot(String),
    /// No execution order exists without breaking a dependency.
    Cycle {
        /// The nodes that could not be ordered, in declared order.
        nodes: Vec<String>,
    },
}

impl std::fmt::Display for RenderGraphError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DuplicateResource(name) => write!(formatter, "duplicate resource `{name}`"),
            Self::DuplicateNode(name) => write!(formatter, "duplicate node `{name}`"),
            Self::UnknownResource { node, resource } => {
                write!(
                    formatter,
                    "node `{node}` names undeclared resource `{resource}`"
                )
            }
            Self::UnknownRoot(name) => write!(formatter, "unknown graph root `{name}`"),
            Self::Cycle { nodes } => {
                write!(formatter, "render graph cycle among: {}", nodes.join(", "))
            }
        }
    }
}

impl std::error::Error for RenderGraphError {}

// =============================================================================
// Resolved graph
// =============================================================================

/// Whether a node ran or was dropped, and why when it was dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderGraphNodeState {
    /// The node is needed and ran at the given execution position.
    Ran {
        /// Zero-based position in the execution order.
        execution_order: usize,
    },
    /// The node's output is not needed this frame.
    Dropped {
        /// Why the node was left out.
        reason: String,
    },
}

impl RenderGraphNodeState {
    /// Whether the node ran.
    pub fn ran(&self) -> bool {
        matches!(self, Self::Ran { .. })
    }
}

/// A node after resolution: its declaration plus whether and when it ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedNode {
    /// The node's unique name.
    pub name: String,
    /// What sort of pass it is.
    pub kind: RenderGraphNodeKind,
    /// Its declared order.
    pub declared_order: usize,
    /// Whether it runs once per frame.
    pub runs_once_per_frame: bool,
    /// Resources it reads.
    pub read_resource_names: Vec<String>,
    /// Resources it writes.
    pub write_resource_names: Vec<String>,
    /// Whether it ran and its execution position, or that it was dropped.
    pub node_state: RenderGraphNodeState,
}

/// A resource after resolution: its declaration plus who produced and read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedResource {
    /// The resource declaration.
    pub resource: RenderGraphResource,
    /// The last selected writer, which holds the resource's final value.
    pub producer: Option<String>,
    /// Every selected writer in execution order.
    pub writers: Vec<String>,
    /// Every selected reader in execution order.
    pub readers: Vec<String>,
    /// First execution position that touches the resource.
    pub first_use_index: Option<usize>,
    /// Last execution position that touches the resource.
    pub last_use_index: Option<usize>,
}

/// One dependency edge between two selected nodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderGraphEdge {
    /// The node that must run first.
    pub from_node_name: String,
    /// The node that runs after `from_node_name`.
    pub to_node_name: String,
    /// The resource whose use created the edge.
    pub resource_name: String,
    /// Whether the edge is a read dependency or a declared-order write edge.
    pub kind: RenderGraphEdgeKind,
}

/// Why a dependency edge exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderGraphEdgeKind {
    /// `to` reads the value `from` writes.
    Read,
    /// `from` and `to` write the same resource, so `from` keeps its declared
    /// order before `to`.
    WriteOrder,
}

impl RenderGraphEdgeKind {
    /// The name the JSON summary uses for this edge kind.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::WriteOrder => "write_order",
        }
    }
}

/// A resolved graph: every node and resource, its edges, and the execution
/// order of the nodes that ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderGraphResolution {
    /// The per-pixel budget the graph checks itself against.
    pub budget_bytes_per_pixel: u64,
    /// The sum of the live per-pixel resources' bytes per pixel.
    pub bytes_per_pixel: u64,
    /// Every node, in declared order, with its resolved state.
    pub nodes: Vec<ResolvedNode>,
    /// Every resource, in declaration order, with its resolved uses.
    pub resources: Vec<ResolvedResource>,
    /// Every dependency edge between selected nodes.
    pub edges: Vec<RenderGraphEdge>,
}

impl RenderGraphResolution {
    /// The selected nodes in execution order.
    pub fn execution_order(&self) -> Vec<&str> {
        let mut ran_nodes: Vec<&ResolvedNode> = self
            .nodes
            .iter()
            .filter(|node| matches!(node.node_state, RenderGraphNodeState::Ran { .. }))
            .collect();
        ran_nodes.sort_by_key(|node| match node.node_state {
            RenderGraphNodeState::Ran { execution_order } => execution_order,
            RenderGraphNodeState::Dropped { .. } => usize::MAX,
        });
        ran_nodes
            .into_iter()
            .map(|node| node.name.as_str())
            .collect()
    }

    /// Whether a node ran.
    pub fn ran(&self, name: &str) -> bool {
        self.nodes
            .iter()
            .any(|node| node.name == name && node.node_state.ran())
    }

    /// The dropped nodes, in declared order.
    pub fn dropped(&self) -> impl Iterator<Item = &ResolvedNode> {
        self.nodes.iter().filter(|node| !node.node_state.ran())
    }

    /// Serializes this one surface's resolution as a complete JSON document.
    pub fn to_json(&self, surface_id: u32) -> String {
        let mut graph_report = RenderGraphReport::new();
        graph_report.insert_surface(surface_id, self.clone());
        graph_report.to_json()
    }

    /// Writes the surface object's fields (without the surrounding braces).
    fn write_json_fields(
        &self,
        surface_id: u32,
        capture: Option<&SurfaceCapture>,
        out: &mut String,
    ) {
        let _ = write!(out, "\"surface_id\":{surface_id},");
        let _ = write!(
            out,
            "\"budget_bytes_per_pixel\":{},\"bytes_per_pixel\":{},\"within_budget\":{},",
            self.budget_bytes_per_pixel,
            self.bytes_per_pixel,
            self.bytes_per_pixel <= self.budget_bytes_per_pixel
        );
        out.push_str("\"captured\":");
        out.push_str(if capture.is_some() { "true," } else { "false," });
        out.push_str("\"frame_context\":");
        match capture {
            Some(capture) => capture.frame_context.write_json(out),
            None => out.push_str("null"),
        }
        out.push_str(",\"nodes\":[");
        for (index, node) in self.nodes.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            write_node_json(node, out);
        }
        out.push_str("],\"resources\":[");
        let mut resources: Vec<&ResolvedResource> = self.resources.iter().collect();
        resources.sort_by(|left, right| left.resource.name.cmp(&right.resource.name));
        for (index, resource) in resources.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            let captured = capture.and_then(|capture| {
                capture
                    .resources
                    .iter()
                    .find(|captured_resource| captured_resource.name == resource.resource.name)
            });
            write_resource_json(resource, captured, out);
        }
        out.push_str("],\"edges\":[");
        for (index, edge) in self.edges.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            out.push_str("{\"from\":");
            push_json_string(out, &edge.from_node_name);
            out.push_str(",\"to\":");
            push_json_string(out, &edge.to_node_name);
            out.push_str(",\"resource\":");
            push_json_string(out, &edge.resource_name);
            out.push_str(",\"kind\":");
            push_json_string(out, edge.kind.as_str());
            out.push('}');
        }
        out.push_str("],\"once_per_frame\":");
        let once_per_frame: Vec<String> = self
            .nodes
            .iter()
            .filter(|node| node.runs_once_per_frame && node.node_state.ran())
            .map(|node| node.name.clone())
            .collect();
        push_string_array(out, &once_per_frame);
        out.push_str(",\"passes\":[");
        if let Some(capture) = capture {
            let mut passes: Vec<&CapturedPass> = capture.passes.iter().collect();
            passes.sort_by_key(|pass| pass.execution_order);
            for (index, pass) in passes.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                pass.write_json(out);
            }
        }
        out.push(']');
    }
}

/// Builds the JSON report for one or more surfaces in a frame.
///
/// When a capture was requested for the frame, the matching [`SurfaceCapture`]
/// entries fill the document's capture fields; otherwise those fields are
/// `null` or `[]`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RenderGraphReport {
    surfaces: Vec<(u32, RenderGraphResolution)>,
    captures: BTreeMap<u32, SurfaceCapture>,
    timings_frame_sequence: Option<u64>,
}

impl RenderGraphReport {
    /// An empty report.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds or replaces one surface's resolution.
    pub fn insert_surface(&mut self, surface_id: u32, resolution: RenderGraphResolution) {
        if let Some(existing) = self.surfaces.iter_mut().find(|(id, _)| *id == surface_id) {
            existing.1 = resolution;
        } else {
            self.surfaces.push((surface_id, resolution));
        }
    }

    /// Adds or replaces one surface's capture data.
    pub fn insert_capture(&mut self, surface_id: u32, capture: SurfaceCapture) {
        self.captures.insert(surface_id, capture);
    }

    /// Clears any capture payload while keeping the base per-surface summary.
    pub fn clear_captures(&mut self) {
        self.captures.clear();
        self.timings_frame_sequence = None;
    }

    /// Whether any surface in this report carries captured data.
    pub fn has_capture(&self) -> bool {
        !self.captures.is_empty()
    }

    /// Records the frame sequence the report's asynchronous GPU timings belong
    /// to.
    pub fn set_timings_frame_sequence(&mut self, frame_sequence: Option<u64>) {
        self.timings_frame_sequence = frame_sequence;
    }

    /// The frame sequence the report's GPU timings belong to.
    pub fn timings_frame_sequence(&self) -> Option<u64> {
        self.timings_frame_sequence
    }

    /// Removes a surface's report, for a surface that no longer draws.
    pub fn remove_surface(&mut self, surface_id: u32) {
        self.surfaces.retain(|(id, _)| *id != surface_id);
        self.captures.remove(&surface_id);
    }

    /// The surfaces in the report, sorted by surface id.
    pub fn surface_ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self.surfaces.iter().map(|(id, _)| *id).collect();
        ids.sort_unstable();
        ids
    }

    /// How many surfaces the report covers.
    pub fn surface_count(&self) -> usize {
        self.surfaces.len()
    }

    /// Serializes the whole report as one JSON document (`schema_version: 1`).
    pub fn to_json(&self) -> String {
        let mut surfaces: Vec<&(u32, RenderGraphResolution)> = self.surfaces.iter().collect();
        surfaces.sort_by_key(|(id, _)| *id);
        let mut out = String::new();
        out.push_str("{\"schema_version\":1,\"timings\":{\"frame_sequence\":");
        match self.timings_frame_sequence {
            Some(sequence) => {
                let _ = write!(out, "{sequence}");
            }
            None => out.push_str("null"),
        }
        out.push_str("},\"surfaces\":[");
        for (index, (surface_id, resolution)) in surfaces.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            out.push('{');
            resolution.write_json_fields(*surface_id, self.captures.get(surface_id), &mut out);
            out.push('}');
        }
        out.push_str("]}");
        out
    }
}

// =============================================================================
// Capture model
// =============================================================================

/// One surface's complete capture for a requested frame.
#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceCapture {
    /// Frame and camera state the surface drew with.
    pub frame_context: FrameContext,
    /// Executed passes in execution order. Dropped nodes never appear here.
    pub passes: Vec<CapturedPass>,
    /// Real allocation and lifetime data for the graph resources.
    pub resources: Vec<CapturedResource>,
}

impl SurfaceCapture {
    /// An empty capture for a surface, with only the frame context filled in.
    pub fn new(frame_context: FrameContext) -> Self {
        Self {
            frame_context,
            passes: Vec::new(),
            resources: Vec::new(),
        }
    }
}

/// The frame context of one captured surface.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrameContext {
    /// Frame sequence from the render frame.
    pub frame_sequence: u64,
    /// Surface id.
    pub surface_id: u32,
    /// `editor` or `game`.
    pub surface_kind: String,
    /// Surface width in pixels.
    pub width: u32,
    /// Surface height in pixels.
    pub height: u32,
    /// Camera world position.
    pub camera_position: [f32; 3],
    /// Camera near plane.
    pub camera_near: f32,
    /// Camera far plane.
    pub camera_far: f32,
    /// `perspective` or `orthographic`.
    pub camera_projection: String,
    /// Whether ray-traced shadows were wanted.
    pub role_shadow: bool,
    /// Whether ray-traced reflections were wanted.
    pub role_reflection: bool,
    /// Whether ray-traced indirect light was wanted.
    pub role_indirect: bool,
    /// Whether the ray tracing provider ran.
    pub provider_gate_runs: bool,
    /// Short provider gate answer (`on` or `off`).
    pub provider_gate_answer: String,
    /// Why the provider gate or ray tracing did not run.
    pub provider_gate_reason: Option<String>,
    /// Whether any ray-traced role ran this frame.
    pub ray_tracing_on: bool,
    /// Why ray tracing was off, when it was.
    pub ray_tracing_reason: Option<String>,
    /// G-buffer debug view name, when selected.
    pub gbuffer_debug_view: Option<String>,
    /// Whether the graph resolution came from the cache.
    pub resolution_cache_hit: bool,
    /// Whether the graph was rebuilt this frame.
    pub resolution_rebuilt: bool,
    /// `SurfaceGraphInputKey` fields that changed when it was rebuilt.
    pub resolution_changed_fields: Vec<String>,
    /// Frame sequence the asynchronous GPU timings belong to.
    pub timings_frame_sequence: Option<u64>,
}

impl FrameContext {
    /// Writes the frame context object.
    fn write_json(&self, out: &mut String) {
        out.push_str("{\"frame_sequence\":");
        let _ = write!(out, "{}", self.frame_sequence);
        out.push_str(",\"surface_id\":");
        let _ = write!(out, "{}", self.surface_id);
        out.push_str(",\"surface_kind\":");
        push_json_string(out, &self.surface_kind);
        out.push_str(",\"size\":");
        write_u32_pair(out, [self.width, self.height]);
        out.push_str(",\"camera\":{\"position\":");
        write_f32_array(out, &self.camera_position);
        out.push_str(",\"near\":");
        write_f32(out, self.camera_near);
        out.push_str(",\"far\":");
        write_f32(out, self.camera_far);
        out.push_str(",\"projection\":");
        push_json_string(out, &self.camera_projection);
        out.push_str("},\"role_toggles\":{\"shadow\":");
        out.push_str(bool_text(self.role_shadow));
        out.push_str(",\"reflection\":");
        out.push_str(bool_text(self.role_reflection));
        out.push_str(",\"indirect\":");
        out.push_str(bool_text(self.role_indirect));
        out.push_str("},\"provider_gate\":{\"runs\":");
        out.push_str(bool_text(self.provider_gate_runs));
        out.push_str(",\"answer\":");
        push_json_string(out, &self.provider_gate_answer);
        out.push_str(",\"reason\":");
        write_optional_string(out, self.provider_gate_reason.as_deref());
        out.push_str("},\"ray_tracing\":{\"on\":");
        out.push_str(bool_text(self.ray_tracing_on));
        out.push_str(",\"reason\":");
        write_optional_string(out, self.ray_tracing_reason.as_deref());
        out.push_str("},\"gbuffer_debug_view\":");
        write_optional_string(out, self.gbuffer_debug_view.as_deref());
        out.push_str(",\"resolution\":{\"cache_hit\":");
        out.push_str(bool_text(self.resolution_cache_hit));
        out.push_str(",\"rebuilt\":");
        out.push_str(bool_text(self.resolution_rebuilt));
        out.push_str(",\"changed_fields\":");
        push_string_array(out, &self.resolution_changed_fields);
        out.push_str("}}");
    }
}

/// One pass the renderer executed, in execution order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CapturedPass {
    /// Graph node name.
    pub node: String,
    /// Graph node kind.
    pub kind: String,
    /// Zero-based execution position.
    pub execution_order: usize,
    /// Rendering-chain or appended pass identity, when the node is one.
    pub chain_pass: Option<ChainPassCapture>,
    /// Shader identity and stages.
    pub shader: ShaderCapture,
    /// Pipeline state.
    pub pipeline: PipelineCapture,
    /// Attachments or written graph targets.
    pub attachments: Vec<AttachmentCapture>,
    /// Bound groups, bindings and what they bind.
    pub bindings: Vec<BindingCapture>,
    /// Draw, dispatch or trace work.
    pub work: WorkCapture,
    /// CPU and GPU cost.
    pub cost: CostCapture,
}

impl CapturedPass {
    fn write_json(&self, out: &mut String) {
        out.push_str("{\"node\":");
        push_json_string(out, &self.node);
        out.push_str(",\"kind\":");
        push_json_string(out, &self.kind);
        out.push_str(",\"execution_order\":");
        let _ = write!(out, "{}", self.execution_order);
        out.push_str(",\"chain_pass\":");
        match &self.chain_pass {
            Some(chain_pass) => chain_pass.write_json(out),
            None => out.push_str("null"),
        }
        out.push_str(",\"shader\":");
        self.shader.write_json(out);
        out.push_str(",\"pipeline\":");
        self.pipeline.write_json(out);
        out.push_str(",\"attachments\":[");
        for (index, attachment) in self.attachments.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            attachment.write_json(out);
        }
        out.push_str("],\"bindings\":[");
        for (index, binding) in self.bindings.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            binding.write_json(out);
        }
        out.push_str("],\"work\":");
        self.work.write_json(out);
        out.push_str(",\"cost\":");
        self.cost.write_json(out);
        out.push('}');
    }
}

/// Rendering-chain or appended pass identity.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChainPassCapture {
    /// Index in the frame's rendering chain or appended pass list.
    pub index: usize,
    /// Pass label from the frame.
    pub label: String,
    /// `geometry`, `fullscreen` or `sky`.
    pub pass_kind: String,
}

impl ChainPassCapture {
    fn write_json(&self, out: &mut String) {
        out.push_str("{\"index\":");
        let _ = write!(out, "{}", self.index);
        out.push_str(",\"label\":");
        push_json_string(out, &self.label);
        out.push_str(",\"pass_kind\":");
        push_json_string(out, &self.pass_kind);
        out.push('}');
    }
}

/// Shader identity and stages of one pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShaderCapture {
    /// Shader asset path or internal shader name.
    pub asset_path: String,
    /// Stages the shader runs.
    pub stages: Vec<ShaderStageCapture>,
}

impl ShaderCapture {
    fn write_json(&self, out: &mut String) {
        out.push_str("{\"asset_path\":");
        push_json_string(out, &self.asset_path);
        out.push_str(",\"stages\":[");
        for (index, stage) in self.stages.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            stage.write_json(out);
        }
        out.push_str("]}");
    }
}

/// One shader stage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShaderStageCapture {
    /// `vertex`, `fragment`, `compute`, `raygen`, `miss` or `closest_hit`.
    pub stage: String,
    /// Stage file path or internal source name.
    pub file: String,
    /// Entry point name.
    pub entry_point: String,
}

impl ShaderStageCapture {
    fn write_json(&self, out: &mut String) {
        out.push_str("{\"stage\":");
        push_json_string(out, &self.stage);
        out.push_str(",\"file\":");
        push_json_string(out, &self.file);
        out.push_str(",\"entry_point\":");
        push_json_string(out, &self.entry_point);
        out.push('}');
    }
}

/// Pipeline state of one rendered pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PipelineCapture {
    /// Whether colour output blends.
    pub blend: bool,
    /// Whether depth is written.
    pub depth_write: bool,
    /// Depth comparison name.
    pub depth_compare: String,
    /// Cull mode name.
    pub cull_mode: String,
    /// Primitive topology name.
    pub topology: String,
    /// Colour target formats in order.
    pub color_formats: Vec<String>,
    /// Depth format, when attached.
    pub depth_format: Option<String>,
    /// Sample count.
    pub sample_count: u32,
}

impl PipelineCapture {
    fn write_json(&self, out: &mut String) {
        out.push_str("{\"blend\":");
        out.push_str(bool_text(self.blend));
        out.push_str(",\"depth_write\":");
        out.push_str(bool_text(self.depth_write));
        out.push_str(",\"depth_compare\":");
        push_json_string(out, &self.depth_compare);
        out.push_str(",\"cull_mode\":");
        push_json_string(out, &self.cull_mode);
        out.push_str(",\"topology\":");
        push_json_string(out, &self.topology);
        out.push_str(",\"color_formats\":");
        push_string_array(out, &self.color_formats);
        out.push_str(",\"depth_format\":");
        write_optional_string(out, self.depth_format.as_deref());
        out.push_str(",\"sample_count\":");
        let _ = write!(out, "{}", self.sample_count);
        out.push('}');
    }
}

/// One pass attachment, or a buffer target a compute/trace pass writes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AttachmentCapture {
    /// Target name or resource name.
    pub target: String,
    /// `clear`, `load`, `none` or `store` for buffer writes.
    pub load_op: String,
    /// `store` or `discard`.
    pub store_op: String,
    /// Clear value, when the attachment clears.
    pub clear_value: Option<[f32; 4]>,
}

impl AttachmentCapture {
    fn write_json(&self, out: &mut String) {
        out.push_str("{\"target\":");
        push_json_string(out, &self.target);
        out.push_str(",\"load_op\":");
        push_json_string(out, &self.load_op);
        out.push_str(",\"store_op\":");
        push_json_string(out, &self.store_op);
        out.push_str(",\"clear_value\":");
        match self.clear_value {
            Some(clear) => write_f32_array(out, &clear),
            None => out.push_str("null"),
        }
        out.push('}');
    }
}

/// One binding of a pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BindingCapture {
    /// Bind group index.
    pub group: u32,
    /// Binding index within the group.
    pub binding: u32,
    /// `uniform`, `storage`, `sampled_texture`, `storage_texture`, `sampler` or
    /// `acceleration_structure`.
    pub kind: String,
    /// Shader visibility such as `vertex_fragment`, `fragment`, `compute` or
    /// `raygen|closest_hit`.
    pub visibility: String,
    /// Byte size when known.
    pub size: Option<u64>,
    /// Graph resource name, or the engine object bound.
    pub binds: String,
    /// Graph resource name when `binds` names one, so checks can compare it
    /// with the node's reads and writes.
    pub graph_resource: Option<String>,
    /// Raw Vulkan descriptor layout, on traced passes.
    pub descriptor_layout: Option<String>,
}

impl BindingCapture {
    fn write_json(&self, out: &mut String) {
        out.push_str("{\"group\":");
        let _ = write!(out, "{}", self.group);
        out.push_str(",\"binding\":");
        let _ = write!(out, "{}", self.binding);
        out.push_str(",\"type\":");
        push_json_string(out, &self.kind);
        out.push_str(",\"visibility\":");
        push_json_string(out, &self.visibility);
        out.push_str(",\"size\":");
        match self.size {
            Some(size) => {
                let _ = write!(out, "{size}");
            }
            None => out.push_str("null"),
        }
        out.push_str(",\"binds\":");
        push_json_string(out, &self.binds);
        out.push_str(",\"graph_resource\":");
        write_optional_string(out, self.graph_resource.as_deref());
        out.push_str(",\"descriptor_layout\":");
        write_optional_string(out, self.descriptor_layout.as_deref());
        out.push('}');
    }
}

/// One draw range in the frame's render queue.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DrawRangeCapture {
    /// Start queue position, inclusive.
    pub start: u32,
    /// End queue position, exclusive.
    pub end: u32,
    /// Whether the pass's own pipeline draws the range.
    pub uses_own_pipeline: bool,
}

impl DrawRangeCapture {
    fn write_json(&self, out: &mut String) {
        out.push_str("{\"start\":");
        let _ = write!(out, "{}", self.start);
        out.push_str(",\"end\":");
        let _ = write!(out, "{}", self.end);
        out.push_str(",\"uses_own_pipeline\":");
        out.push_str(bool_text(self.uses_own_pipeline));
        out.push('}');
    }
}

/// Work one pass performed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkCapture {
    /// Draw count for render passes.
    pub draws: Option<u64>,
    /// Instance count covered by the draws.
    pub instances: Option<u64>,
    /// Material count used by the draws.
    pub materials: Option<u64>,
    /// Claimed draw ranges.
    pub draw_ranges: Vec<DrawRangeCapture>,
    /// Compute dispatch size `[x, y, z]`.
    pub dispatch: Option<[u32; 3]>,
    /// Traced dispatch size `[width, height]`.
    pub trace_size: Option<[u32; 2]>,
    /// Rays per pixel for a traced pass.
    pub rays_per_pixel: Option<u32>,
}

impl WorkCapture {
    fn write_json(&self, out: &mut String) {
        out.push_str("{\"draws\":");
        write_optional_u64(out, self.draws);
        out.push_str(",\"instances\":");
        write_optional_u64(out, self.instances);
        out.push_str(",\"materials\":");
        write_optional_u64(out, self.materials);
        out.push_str(",\"draw_ranges\":[");
        for (index, range) in self.draw_ranges.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            range.write_json(out);
        }
        out.push_str("],\"dispatch\":");
        match self.dispatch {
            Some(dispatch) => write_u32_triple(out, dispatch),
            None => out.push_str("null"),
        }
        out.push_str(",\"trace_size\":");
        match self.trace_size {
            Some(trace_size) => write_u32_pair(out, trace_size),
            None => out.push_str("null"),
        }
        out.push_str(",\"rays_per_pixel\":");
        match self.rays_per_pixel {
            Some(rays) => {
                let _ = write!(out, "{rays}");
            }
            None => out.push_str("null"),
        }
        out.push('}');
    }
}

/// Pipeline statistics captured from the GPU profiler.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PipelineStatisticsCapture {
    /// Vertex shader invocations.
    pub vertex_invocations: u64,
    /// Primitives that entered clipping.
    pub clipper_invocations: u64,
    /// Primitives that passed clipping.
    pub clipper_primitives_out: u64,
    /// Fragment shader invocations.
    pub fragment_invocations: u64,
}

impl PipelineStatisticsCapture {
    fn write_json(&self, out: &mut String) {
        out.push_str("{\"vertex_invocations\":");
        let _ = write!(out, "{}", self.vertex_invocations);
        out.push_str(",\"clipper_invocations\":");
        let _ = write!(out, "{}", self.clipper_invocations);
        out.push_str(",\"clipper_primitives_out\":");
        let _ = write!(out, "{}", self.clipper_primitives_out);
        out.push_str(",\"fragment_invocations\":");
        let _ = write!(out, "{}", self.fragment_invocations);
        out.push('}');
    }
}

/// Cost of one pass.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CostCapture {
    /// CPU time spent recording the pass, measured only while capturing.
    pub cpu_record_ms: f64,
    /// GPU time from asynchronous timestamp queries, when available.
    pub gpu_ms: Option<f32>,
    /// Pipeline statistics from the existing profiler, when collected.
    pub pipeline_statistics: Option<PipelineStatisticsCapture>,
    /// Frame sequence the GPU cost belongs to.
    pub gpu_frame_sequence: Option<u64>,
}

impl CostCapture {
    fn write_json(&self, out: &mut String) {
        out.push_str("{\"cpu_record_ms\":");
        write_f64(out, self.cpu_record_ms);
        out.push_str(",\"gpu_ms\":");
        match self.gpu_ms {
            Some(milliseconds) => write_f32(out, milliseconds),
            None => out.push_str("null"),
        }
        out.push_str(",\"pipeline_statistics\":");
        match &self.pipeline_statistics {
            Some(statistics) => statistics.write_json(out),
            None => out.push_str("null"),
        }
        out.push_str(",\"gpu_frame_sequence\":");
        write_optional_u64(out, self.gpu_frame_sequence);
        out.push('}');
    }
}

/// Real allocation and lifetime data for one graph resource.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapturedResource {
    /// Graph resource name.
    pub name: String,
    /// Allocation label.
    pub label: String,
    /// Usage flags summary.
    pub usage: String,
    /// Actual allocated bytes.
    pub bytes: u64,
    /// Mip level count.
    pub mip_levels: u32,
    /// Array layer count.
    pub layers: u32,
    /// `created`, `reused`, `recreated` or `external`.
    pub this_frame: String,
    /// History validity and last reset reason for history resources.
    pub history: Option<ResourceHistoryCapture>,
}

impl CapturedResource {
    fn write_json_fields(&self, out: &mut String) {
        out.push_str(",\"allocation\":{\"label\":");
        push_json_string(out, &self.label);
        out.push_str(",\"usage\":");
        push_json_string(out, &self.usage);
        out.push_str(",\"bytes\":");
        let _ = write!(out, "{}", self.bytes);
        out.push_str(",\"mip_levels\":");
        let _ = write!(out, "{}", self.mip_levels);
        out.push_str(",\"layers\":");
        let _ = write!(out, "{}", self.layers);
        out.push_str("},\"this_frame\":");
        push_json_string(out, &self.this_frame);
        out.push_str(",\"history\":");
        match &self.history {
            Some(history) => history.write_json(out),
            None => out.push_str("null"),
        }
    }
}

/// History validity and last reset reason of a history resource.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResourceHistoryCapture {
    /// Whether the history holds a valid previous value.
    pub valid: bool,
    /// Last reset reason (`start`, `resize`, `cut`, `restore`, `switch`,
    /// `relight`), or `None` before the first reset.
    pub last_reset_reason: Option<String>,
}

impl ResourceHistoryCapture {
    fn write_json(&self, out: &mut String) {
        out.push_str("{\"valid\":");
        out.push_str(bool_text(self.valid));
        out.push_str(",\"last_reset_reason\":");
        write_optional_string(out, self.last_reset_reason.as_deref());
        out.push('}');
    }
}

fn write_node_json(node: &ResolvedNode, out: &mut String) {
    out.push_str("{\"name\":");
    push_json_string(out, &node.name);
    out.push_str(",\"kind\":");
    push_json_string(out, node.kind.as_str());
    let _ = write!(out, ",\"order\":{}", node.declared_order);
    let _ = write!(
        out,
        ",\"once_per_frame\":{},\"reads\":",
        node.runs_once_per_frame
    );
    push_string_array(out, &node.read_resource_names);
    out.push_str(",\"writes\":");
    push_string_array(out, &node.write_resource_names);
    match &node.node_state {
        RenderGraphNodeState::Ran { execution_order } => {
            let _ = write!(
                out,
                ",\"state\":\"ran\",\"execution_order\":{execution_order},\"reason\":null"
            );
        }
        RenderGraphNodeState::Dropped { reason } => {
            out.push_str(",\"state\":\"dropped\",\"execution_order\":null,\"reason\":");
            push_json_string(out, reason);
        }
    }
    out.push('}');
}

fn write_resource_json(
    resolved_resource: &ResolvedResource,
    capture: Option<&CapturedResource>,
    out: &mut String,
) {
    let resource_declaration = &resolved_resource.resource;
    out.push_str("{\"name\":");
    push_json_string(out, &resource_declaration.name);
    out.push_str(",\"kind\":");
    push_json_string(out, resource_declaration.kind.as_str());
    out.push_str(",\"format\":");
    push_json_string(out, &resource_declaration.format);
    let _ = write!(
        out,
        ",\"width\":{},\"height\":{},\"bytes\":{},\"bytes_per_pixel\":{}",
        resource_declaration.width,
        resource_declaration.height,
        resource_declaration.bytes,
        resource_declaration.bytes_per_pixel
    );
    let _ = write!(
        out,
        ",\"external\":{},\"previous_frame\":{}",
        resource_declaration.external, resource_declaration.keeps_previous_frame
    );
    out.push_str(",\"producer\":");
    match &resolved_resource.producer {
        Some(producer) => push_json_string(out, producer),
        None => out.push_str("null"),
    }
    out.push_str(",\"writers\":");
    push_string_array(out, &resolved_resource.writers);
    out.push_str(",\"readers\":");
    push_string_array(out, &resolved_resource.readers);
    match resolved_resource.first_use_index {
        Some(first_use_index) => {
            let _ = write!(out, ",\"first_use\":{first_use_index}");
        }
        None => out.push_str(",\"first_use\":null"),
    }
    match resolved_resource.last_use_index {
        Some(last_use_index) => {
            let _ = write!(out, ",\"last_use\":{last_use_index}");
        }
        None => out.push_str(",\"last_use\":null"),
    }
    out.push_str(",\"alias\":");
    match &resource_declaration.alias {
        Some(alias) => push_json_string(out, alias),
        None => out.push_str("null"),
    }
    match capture {
        Some(capture) => capture.write_json_fields(out),
        None => out.push_str(",\"allocation\":null,\"this_frame\":null,\"history\":null"),
    }
    out.push('}');
}

fn bool_text(is_true: bool) -> &'static str {
    if is_true {
        "true"
    } else {
        "false"
    }
}

fn write_optional_string(out: &mut String, text: Option<&str>) {
    match text {
        Some(text) => push_json_string(out, text),
        None => out.push_str("null"),
    }
}

fn write_optional_u64(out: &mut String, integer: Option<u64>) {
    match integer {
        Some(integer) => {
            let _ = write!(out, "{integer}");
        }
        None => out.push_str("null"),
    }
}

fn write_u32_pair(out: &mut String, pair: [u32; 2]) {
    let _ = write!(out, "[{},{}]", pair[0], pair[1]);
}

fn write_u32_triple(out: &mut String, triple: [u32; 3]) {
    let _ = write!(out, "[{},{},{}]", triple[0], triple[1], triple[2]);
}

fn write_f32(out: &mut String, number: f32) {
    if number.is_finite() {
        let _ = write!(out, "{number}");
    } else {
        out.push_str("null");
    }
}

fn write_f32_array(out: &mut String, numbers: &[f32]) {
    out.push('[');
    for (index, number) in numbers.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        write_f32(out, *number);
    }
    out.push(']');
}

fn write_f64(out: &mut String, number: f64) {
    if number.is_finite() {
        let _ = write!(out, "{number}");
    } else {
        out.push_str("null");
    }
}

fn push_string_array(out: &mut String, strings: &[String]) {
    out.push('[');
    for (index, text) in strings.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        push_json_string(out, text);
    }
    out.push(']');
}

fn push_json_string(out: &mut String, text: &str) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if (character as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", character as u32);
            }
            character => out.push(character),
        }
    }
    out.push('"');
}

// =============================================================================
// Graph declaration and resolution
// =============================================================================

/// The graph a frame declares before it is resolved for a surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderGraph {
    resources: Vec<RenderGraphResource>,
    nodes: Vec<RenderGraphNode>,
    budget_bytes_per_pixel: u64,
}

impl RenderGraph {
    /// An empty graph checked against the given per-pixel budget.
    pub fn new(budget_bytes_per_pixel: u64) -> Self {
        Self {
            resources: Vec::new(),
            nodes: Vec::new(),
            budget_bytes_per_pixel,
        }
    }

    /// Adds a resource declaration.
    pub fn add_resource(&mut self, resource: RenderGraphResource) -> &mut Self {
        self.resources.push(resource);
        self
    }

    /// Adds a node declaration.
    pub fn add_node(&mut self, node: RenderGraphNode) -> &mut Self {
        self.nodes.push(node);
        self
    }

    /// The declared resources.
    pub fn resources(&self) -> &[RenderGraphResource] {
        &self.resources
    }

    /// The declared nodes.
    pub fn nodes(&self) -> &[RenderGraphNode] {
        &self.nodes
    }

    /// Resolves the graph from the named root nodes.
    ///
    /// # Errors
    ///
    /// Returns [`RenderGraphError`] when a name is duplicated, a node names an
    /// undeclared resource, a root does not exist, or the selected nodes form a
    /// dependency cycle.
    pub fn resolve(&self, roots: &[&str]) -> Result<RenderGraphResolution, RenderGraphError> {
        self.validate()?;

        // Nodes are ordered by declared order, with insertion order breaking
        // ties, so every later step sees the declaration order the caller wrote.
        let mut declared_indices: Vec<usize> = (0..self.nodes.len()).collect();
        declared_indices.sort_by_key(|&index| (self.nodes[index].declared_order, index));
        let declared_rank: BTreeMap<usize, usize> = declared_indices
            .iter()
            .enumerate()
            .map(|(rank, &index)| (index, rank))
            .collect();
        let node_index_by_name: BTreeMap<&str, usize> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| (node.name.as_str(), index))
            .collect();

        for root in roots {
            if !node_index_by_name.contains_key(*root) {
                return Err(RenderGraphError::UnknownRoot((*root).to_string()));
            }
        }

        // Writers of each resource, in declared order.
        let mut writers_by_resource: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for &index in &declared_indices {
            for write in &self.nodes[index].write_resource_names {
                let writers = writers_by_resource.entry(write.as_str()).or_default();
                if !writers.contains(&index) {
                    writers.push(index);
                }
            }
        }

        // Liveness: walk backward from the roots. A read is fed by the nearest
        // writer declared before the reader.
        let mut selected_nodes: BTreeSet<usize> = BTreeSet::new();
        let mut worklist: Vec<usize> = Vec::new();
        for root_name in roots {
            if let Some(&index) = node_index_by_name.get(*root_name) {
                if selected_nodes.insert(index) {
                    worklist.push(index);
                }
            }
        }
        while let Some(index) = worklist.pop() {
            let reader_rank = declared_rank[&index];
            for read in &self.nodes[index].read_resource_names {
                let Some(resource_writers) = writers_by_resource.get(read.as_str()) else {
                    continue;
                };
                let producer = resource_writers
                    .iter()
                    .rev()
                    .copied()
                    .find(|&writer| declared_rank[&writer] < reader_rank)
                    .or_else(|| resource_writers.first().copied());
                if let Some(producer) = producer {
                    if selected_nodes.insert(producer) {
                        worklist.push(producer);
                    }
                }
            }
        }

        // Dependency edges between selected nodes: reads and declared-order
        // write edges, deduplicated while preserving first insertion.
        let mut edges: Vec<RenderGraphEdge> = Vec::new();
        let mut add_edge =
            |from_index: usize, to_index: usize, resource: &str, kind: RenderGraphEdgeKind| {
                if from_index == to_index {
                    return;
                }
                let edge = RenderGraphEdge {
                    from_node_name: self.nodes[from_index].name.clone(),
                    to_node_name: self.nodes[to_index].name.clone(),
                    resource_name: resource.to_string(),
                    kind,
                };
                if !edges.contains(&edge) {
                    edges.push(edge);
                }
            };
        for &index in &declared_indices {
            if !selected_nodes.contains(&index) {
                continue;
            }
            let reader_rank = declared_rank[&index];
            for read in &self.nodes[index].read_resource_names {
                let Some(resource_writers) = writers_by_resource.get(read.as_str()) else {
                    continue;
                };
                let selected_producer = resource_writers
                    .iter()
                    .rev()
                    .copied()
                    .find(|&writer| declared_rank[&writer] < reader_rank)
                    .or_else(|| resource_writers.first().copied())
                    .filter(|&writer| selected_nodes.contains(&writer));
                if let Some(selected_producer) = selected_producer {
                    add_edge(selected_producer, index, read, RenderGraphEdgeKind::Read);
                }
            }
        }
        for (resource, writers) in &writers_by_resource {
            let selected_writers: Vec<usize> = writers
                .iter()
                .copied()
                .filter(|index| selected_nodes.contains(index))
                .collect();
            for pair in selected_writers.windows(2) {
                add_edge(pair[0], pair[1], resource, RenderGraphEdgeKind::WriteOrder);
            }
        }

        // Deterministic topological order: among ready selected nodes, the one
        // with the lowest declared order (then insertion order) runs next.
        let mut indegree: BTreeMap<usize, usize> = selected_nodes
            .iter()
            .map(|&index| (index, 0usize))
            .collect();
        let mut adjacency: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        let edge_pairs: Vec<(usize, usize)> = edges
            .iter()
            .filter_map(|edge| {
                let from_index = node_index_by_name
                    .get(edge.from_node_name.as_str())
                    .copied()?;
                let to_index = node_index_by_name
                    .get(edge.to_node_name.as_str())
                    .copied()?;
                Some((from_index, to_index))
            })
            .collect();
        let mut seen_pairs: BTreeSet<(usize, usize)> = BTreeSet::new();
        for &(from_index, to_index) in &edge_pairs {
            if !selected_nodes.contains(&from_index)
                || !selected_nodes.contains(&to_index)
                || from_index == to_index
            {
                continue;
            }
            if !seen_pairs.insert((from_index, to_index)) {
                continue;
            }
            adjacency.entry(from_index).or_default().push(to_index);
            *indegree.entry(to_index).or_insert(0) += 1;
        }
        let mut remaining: Vec<usize> = selected_nodes.iter().copied().collect();
        let mut ordered_nodes: Vec<usize> = Vec::with_capacity(remaining.len());
        while !remaining.is_empty() {
            let ready_index = remaining
                .iter()
                .copied()
                .filter(|index| indegree.get(index).copied().unwrap_or(0) == 0)
                .min_by_key(|&index| (self.nodes[index].declared_order, index));
            let Some(next_node_index) = ready_index else {
                let mut cycle_nodes: Vec<(usize, String)> = remaining
                    .iter()
                    .map(|&index| (declared_rank[&index], self.nodes[index].name.clone()))
                    .collect();
                cycle_nodes.sort_by_key(|(rank, _)| *rank);
                return Err(RenderGraphError::Cycle {
                    nodes: cycle_nodes.into_iter().map(|(_, name)| name).collect(),
                });
            };
            remaining.retain(|&index| index != next_node_index);
            if let Some(neighbours) = adjacency.get(&next_node_index) {
                for &neighbour in neighbours {
                    if let Some(value) = indegree.get_mut(&neighbour) {
                        *value = value.saturating_sub(1);
                    }
                }
            }
            ordered_nodes.push(next_node_index);
        }
        let execution_order_by_index: BTreeMap<usize, usize> = ordered_nodes
            .iter()
            .enumerate()
            .map(|(order, &index)| (index, order))
            .collect();

        // Resolve each resource's producer, writers, readers and first/last use.
        let execution_rank = |index: usize| execution_order_by_index.get(&index).copied();
        let resources: Vec<ResolvedResource> = self
            .resources
            .iter()
            .map(|resource| {
                let mut ordered_writers: Vec<(usize, usize)> = self
                    .nodes
                    .iter()
                    .enumerate()
                    .filter(|(index, node)| {
                        selected_nodes.contains(index)
                            && node.write_resource_names.contains(&resource.name)
                    })
                    .filter_map(|(index, _)| execution_rank(index).map(|order| (order, index)))
                    .collect();
                ordered_writers.sort_by_key(|(order, _)| *order);
                let mut ordered_readers: Vec<(usize, usize)> = self
                    .nodes
                    .iter()
                    .enumerate()
                    .filter(|(index, node)| {
                        selected_nodes.contains(index)
                            && node.read_resource_names.contains(&resource.name)
                    })
                    .filter_map(|(index, _)| execution_rank(index).map(|order| (order, index)))
                    .collect();
                ordered_readers.sort_by_key(|(order, _)| *order);
                let writers: Vec<String> = ordered_writers
                    .iter()
                    .map(|(_, index)| self.nodes[*index].name.clone())
                    .collect();
                let readers: Vec<String> = ordered_readers
                    .iter()
                    .map(|(_, index)| self.nodes[*index].name.clone())
                    .collect();
                let producer = ordered_writers
                    .last()
                    .map(|(_, index)| self.nodes[*index].name.clone());
                let mut use_orders: Vec<usize> = ordered_writers
                    .iter()
                    .chain(ordered_readers.iter())
                    .map(|(order, _)| *order)
                    .collect();
                use_orders.sort_unstable();
                ResolvedResource {
                    resource: resource.clone(),
                    producer,
                    writers,
                    readers,
                    first_use_index: use_orders.first().copied(),
                    last_use_index: use_orders.last().copied(),
                }
            })
            .collect();

        let bytes_per_pixel = resources
            .iter()
            .filter(|resolved| {
                !resolved.resource.external
                    && (resolved.producer.is_some() || !resolved.readers.is_empty())
            })
            .map(|resolved| resolved.resource.bytes_per_pixel)
            .sum();

        let mut nodes: Vec<ResolvedNode> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| {
                let node_state = match execution_order_by_index.get(&index) {
                    Some(&execution_order) => RenderGraphNodeState::Ran { execution_order },
                    None => RenderGraphNodeState::Dropped {
                        reason: drop_reason(node, &resources),
                    },
                };
                ResolvedNode {
                    name: node.name.clone(),
                    kind: node.kind,
                    declared_order: node.declared_order,
                    runs_once_per_frame: node.runs_once_per_frame,
                    read_resource_names: node.read_resource_names.clone(),
                    write_resource_names: node.write_resource_names.clone(),
                    node_state,
                }
            })
            .collect();
        nodes.sort_by_key(|node| node.declared_order);

        Ok(RenderGraphResolution {
            budget_bytes_per_pixel: self.budget_bytes_per_pixel,
            bytes_per_pixel,
            nodes,
            resources,
            edges,
        })
    }

    fn validate(&self) -> Result<(), RenderGraphError> {
        let mut resource_names: BTreeSet<&str> = BTreeSet::new();
        for resource in &self.resources {
            if !resource_names.insert(resource.name.as_str()) {
                return Err(RenderGraphError::DuplicateResource(resource.name.clone()));
            }
        }
        let mut node_names: BTreeSet<&str> = BTreeSet::new();
        for node in &self.nodes {
            if !node_names.insert(node.name.as_str()) {
                return Err(RenderGraphError::DuplicateNode(node.name.clone()));
            }
            for resource_name in node
                .read_resource_names
                .iter()
                .chain(node.write_resource_names.iter())
            {
                if !resource_names.contains(resource_name.as_str()) {
                    return Err(RenderGraphError::UnknownResource {
                        node: node.name.clone(),
                        resource: resource_name.clone(),
                    });
                }
            }
        }
        Ok(())
    }
}

fn drop_reason(node: &RenderGraphNode, resources: &[ResolvedResource]) -> String {
    let output_is_read = node.write_resource_names.iter().any(|write| {
        resources
            .iter()
            .find(|resource| &resource.resource.name == write)
            .is_some_and(|resource| !resource.readers.is_empty())
    });
    if output_is_read || node.write_resource_names.is_empty() {
        "not needed by a root".to_string()
    } else {
        "output unread".to_string()
    }
}

#[cfg(test)]
mod render_graph_tests;
