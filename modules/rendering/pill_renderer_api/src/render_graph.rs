//! The render graph document contract a renderer returns.
//!
//! # Responsibilities
//!
//! - Define the schema-1 JSON document any renderer that builds a render graph
//!   returns from its graph methods and reports in `render_graph` capture
//!   records.
//! - Document the full-capture fields and the structure-only values so readers
//!   can render a document without knowing a renderer crate.
//!
//! # JSON schema
//!
//! The document is one JSON object with:
//!
//! - `schema_version` - [`RENDER_GRAPH_SCHEMA_VERSION`] (`1`).
//! - `timings` - `{"frame_sequence": <u64|null>}`, the frame sequence the
//!   asynchronous GPU timings in the document belong to, or `null`.
//! - `surfaces` - one object per drawn surface, sorted by `surface_id`.
//!
//! Each surface object always has every key below. When no full capture was
//! requested for the surface, the capture fields are `null` or `[]`:
//!
//! - `surface_id` - the numeric surface id.
//! - `budget_bytes_per_pixel`, `bytes_per_pixel`, `within_budget` - the
//!   surface graph's per-pixel memory accounting.
//! - `captured` - whether a full capture was taken for this surface.
//! - `frame_context` - `null` without a capture; with one, the frame sequence,
//!   surface kind (`editor` or `game`), width and height, camera position,
//!   near/far planes and projection, role toggles, provider-gate and
//!   ray-tracing answers with reasons, G-buffer debug view, and resolution
//!   cache/rebuild state with the changed graph-input fields.
//! - `nodes` - every declared node with `name`, `kind`, `order`,
//!   `once_per_frame`, `reads`, `writes`, and `state` (`ran` with
//!   `execution_order`, or `dropped` with a `reason`).
//! - `resources` - every graph resource with `name`, `kind`, `format`, size,
//!   `bytes`, `bytes_per_pixel`, `external`, `previous_frame`, `producer`,
//!   `writers`, `readers`, first and last use, and `alias`; a capture fills
//!   `allocation`, `this_frame` and optional `history`, otherwise they are
//!   `null`.
//! - `edges` - the dependency edges between kept nodes, by resource:
//!   `from`, `to`, `resource` and `kind`.
//! - `once_per_frame` - the names of nodes that ran once for the frame.
//! - `passes` - one object per executed node, in execution order, carrying
//!   `node`, `kind`, `execution_order`, optional `chain_pass`, `shader`
//!   stages, `pipeline` state, `attachments`, `bindings`, `work` and `cost`;
//!   without a capture this is `[]`, and dropped nodes never appear here.
//!
//! Resources are written by name and passes by execution order so two reports
//! diff cleanly. A renderer with no render graph, such as a processor
//! renderer, returns no document and emits no `render_graph` records.

/// The schema version of the render graph JSON document.
pub const RENDER_GRAPH_SCHEMA_VERSION: u64 = 1;

/// One surface's render graph document recorded for a capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderGraphChange {
    /// The capture frame the document belongs to, when the record names a
    /// frame different from the one it is attached to. `None` attaches it to
    /// the current capture frame.
    pub frame: Option<u64>,
    /// The renderer surface id.
    pub surface: u32,
    /// The schema-1 JSON graph document.
    pub graph_json: String,
}
