//! # Responsibilities
//! - Writes the last frame as JSON: the passes of each surface, what they read, wrote and recorded.

// Standard library
use std::fmt::Display;

// External crates
use pill_renderer_api::gpu::{BufferId, DepthUse, TextureId};
use pill_renderer_api::pass::View;
use pill_renderer_api::pipeline::HeldResource;
use pill_renderer_api::{CullMode, GBUFFER_DEPTH, RENDER_GRAPH_SCHEMA_VERSION};

// Current crate
use super::gpu_interface::{DrawState, Part, PassDetail, RecordedPass};
use super::*;
use crate::gpu::pass_objects::{SURFACE_COLOR, SURFACE_DEPTH};
use crate::light_pipeline::TracedRoles;

/// The memory per pixel a surface's targets and buffers should stay under.
const BUDGET_BYTES_PER_PIXEL: u64 = 256;

/// One surface's last frame. `context` is set when it was captured.
pub(super) struct DrawnSurface {
    pub(super) size: (u32, u32),
    pub(super) passes: Vec<RecordedPass>,
    pub(super) context: Option<String>,
}

impl DrawnSurface {
    /// Drops what only a captured frame notes.
    pub(super) fn forget_details(&mut self) {
        self.context = None;
        for pass in &mut self.passes {
            pass.detail = None;
        }
    }
}

impl Part {
    pub(super) fn kind(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Picture => "chain",
            Self::Appended => "appended",
            Self::Over => "over",
        }
    }

    /// Two pipelines may use one name, so a game's and a project's carry their part's.
    pub(crate) fn pass_name(self, name: &str) -> String {
        match self {
            Self::Light | Self::Over => name.to_owned(),
            Self::Picture | Self::Appended => format!("{}.{name}", self.kind()),
        }
    }

    fn resource_name(self, name: &str) -> String {
        match (name, self) {
            ("surface", _) => name.to_owned(),
            ("depth", _) => GBUFFER_DEPTH.to_owned(),
            (_, Self::Light | Self::Over) => name.to_owned(),
            (_, Self::Picture) => format!("offscreen.{name}"),
            (_, Self::Appended) => format!("appended.{name}"),
        }
    }
}

/// A pass that had its turn, with the names the document uses.
struct Node<'a> {
    name: String,
    reads: Vec<String>,
    writes: Vec<String>,
    recorded: &'a RecordedPass,
}

impl Node<'_> {
    fn ran(&self) -> bool {
        self.recorded.skipped.is_none()
    }
}

/// What the surface's passes used, in the order they ran.
struct FrameGraph<'a> {
    nodes: Vec<Node<'a>>,
    resources: Vec<(String, HeldResource)>,
}

impl<'a> FrameGraph<'a> {
    fn new(pipelines: &FramePipelines, surface: SurfaceId, passes: &'a [RecordedPass]) -> Self {
        let mut nodes = Vec::with_capacity(passes.len());
        let mut resources = Vec::new();
        pipelines.each_part(|part, pipeline| {
            let name_all = |names: Vec<&str>| {
                let names = names.into_iter().map(|name| part.resource_name(name));
                names.collect::<Vec<_>>()
            };
            let recorded = passes.iter().filter(|pass| pass.part == part);
            for (pass, recorded) in pipeline.passes().into_iter().zip(recorded) {
                nodes.push(Node {
                    name: part.pass_name(pass.name),
                    reads: name_all(pass.reads),
                    writes: name_all(pass.writes),
                    recorded,
                });
            }
            for resource in pipeline.resources(surface) {
                resources.push((part.resource_name(resource.name), resource.held));
            }
        });
        resources.sort_by(|(left, _), (right, _)| left.cmp(right));
        resources.dedup_by(|(left, _), (right, _)| left == right);
        resources.retain(|(name, _)| {
            let uses = |node: &Node<'_>| node.reads.contains(name) || node.writes.contains(name);
            nodes.iter().any(uses)
        });
        Self { nodes, resources }
    }

    fn ran(&self) -> impl Iterator<Item = &Node<'a>> + Clone {
        self.nodes.iter().filter(|node| node.ran())
    }

    /// Who waits for whom: a reader for the last writer before it, and a writer for the one
    /// before it.
    fn edges_json(&self) -> String {
        let ran: Vec<&Node<'_>> = self.ran().collect();
        let mut edges = Vec::new();
        for (index, node) in ran.iter().enumerate() {
            let uses = [(&node.reads, "read"), (&node.writes, "write_order")];
            for (names, kind) in uses {
                for name in names {
                    let mut earlier = ran[..index].iter().rev();
                    if let Some(writer) = earlier.find(|earlier| earlier.writes.contains(name)) {
                        edges.push(object([
                            ("from", text(&writer.name)),
                            ("to", text(&node.name)),
                            ("resource", text(name)),
                            ("kind", text(kind)),
                        ]));
                    }
                }
            }
        }
        array(edges)
    }

    fn nodes_json(&self) -> String {
        let mut execution_order = 0..;
        array(self.nodes.iter().enumerate().map(|(order, node)| {
            let skipped = node.recorded.skipped.as_deref();
            let execution_order = node.ran().then(|| execution_order.next()).flatten();
            object([
                ("name", text(&node.name)),
                ("kind", text(node.recorded.part.kind())),
                ("order", order.to_string()),
                ("reads", texts(&node.reads)),
                ("writes", texts(&node.writes)),
                ("state", text(if node.ran() { "ran" } else { "dropped" })),
                ("reason", optional(skipped.map(text))),
                ("execution_order", optional(execution_order)),
                ("once_per_frame", false.to_string()),
            ])
        }))
    }
}

impl Renderer {
    /// The document of the last frame, or `None` when nothing was drawn.
    pub(super) fn frame_json(&self) -> Option<String> {
        if self.drawn_surfaces.is_empty() {
            return None;
        }
        Some(self.write_document(self.drawn_surfaces.iter()))
    }

    /// The document of one surface's last frame, or `None` when it was not drawn.
    pub(super) fn surface_document(&self, surface: u32) -> Option<String> {
        let drawn = self.drawn_surfaces.get_key_value(&surface)?;
        Some(self.write_document(std::iter::once(drawn)))
    }

    fn write_document<'a>(
        &self,
        surfaces: impl Iterator<Item = (&'a u32, &'a DrawnSurface)>,
    ) -> String {
        let surfaces = surfaces.map(|(id, drawn)| self.surface_json(SurfaceId(*id), drawn));
        object([
            ("schema_version", RENDER_GRAPH_SCHEMA_VERSION.to_string()),
            (
                "timings",
                object([("frame_sequence", optional(self.timed_frame()))]),
            ),
            ("surfaces", array(surfaces)),
        ])
    }

    /// The frame the GPU times belong to; they arrive a few frames late.
    fn timed_frame(&self) -> Option<u64> {
        let profiler = self.state.gpu_profiler.as_ref()?;
        profiler.latest_timing_frame_sequence()
    }

    fn surface_json(&self, surface: SurfaceId, drawn: &DrawnSurface) -> String {
        let graph = FrameGraph::new(&self.pipelines, surface, &drawn.passes);
        let pixels = u64::from(drawn.size.0.max(1)) * u64::from(drawn.size.1.max(1));
        let mut byte_count = 0;
        let mut resources = Vec::with_capacity(graph.resources.len());
        for (name, held) in &graph.resources {
            let allocation = self.allocation(surface, *held);
            byte_count += allocation.bytes;
            resources.push(resource_json(&graph, name, *held, &allocation, pixels));
        }
        let passes = graph.ran().enumerate().filter_map(|(order, node)| {
            let detail = node.recorded.detail.as_ref()?;
            Some(self.pass_json(surface, &graph, node, detail, order))
        });
        let bytes_per_pixel = byte_count.div_ceil(pixels);
        let is_within_budget = bytes_per_pixel <= BUDGET_BYTES_PER_PIXEL;
        object([
            ("surface_id", surface.0.to_string()),
            ("budget_bytes_per_pixel", BUDGET_BYTES_PER_PIXEL.to_string()),
            ("bytes_per_pixel", bytes_per_pixel.to_string()),
            ("within_budget", is_within_budget.to_string()),
            ("captured", drawn.context.is_some().to_string()),
            ("frame_context", optional(drawn.context.as_ref())),
            ("nodes", graph.nodes_json()),
            ("resources", array(resources)),
            ("edges", graph.edges_json()),
            ("once_per_frame", array(Vec::<String>::new())),
            ("passes", array(passes)),
        ])
    }

    fn pass_json(
        &self,
        surface: SurfaceId,
        graph: &FrameGraph<'_>,
        node: &Node<'_>,
        detail: &PassDetail,
        order: usize,
    ) -> String {
        let recorded = node.recorded;
        // A pass that records its own commands says nothing about its shaders or bindings.
        let shader = detail.shaders.first();
        let shader_name = shader.map_or(recorded.name.as_str(), |shader| &shader.name);
        let stage =
            |stage: &str, file: &str| object([("stage", text(stage)), ("file", text(file))]);
        let stages = detail.shaders.iter().flat_map(|shader| &shader.stages);
        let mut stages: Vec<String> = stages.map(|(name, file)| stage(name, file)).collect();
        if stages.is_empty() {
            stages.push(stage("built_in", &recorded.name));
        }
        let mut bound: Vec<(&str, Option<&str>)> = Vec::new();
        if !detail.attachments.is_empty() {
            bound.extend([("engine parameters", None), ("camera parameters", None)]);
        }
        bound.extend(node.reads.iter().map(|name| (&**name, Some(&**name))));
        if bound.is_empty() {
            bound.push(("frame data", None));
        }
        let bindings = bound.into_iter().map(|(binds, resource)| {
            object([
                ("binds", text(binds)),
                ("graph_resource", optional(resource.map(text))),
            ])
        });
        let attachments = node.writes.iter().map(|name| {
            let held = graph.resources.iter().find(|(held, _)| held == name);
            let attached = detail.attachments.iter().find(|attached| {
                held.is_some_and(|(_, held)| *held == HeldResource::Texture(attached.texture))
            });
            let load = match attached {
                Some(attached) if attached.is_cleared => "clear",
                Some(_) => "load",
                None => "none",
            };
            object([
                ("target", text(name)),
                ("load_op", text(load)),
                ("store_op", text("store")),
            ])
        });
        let profiler = self.state.gpu_profiler.as_ref();
        let gpu_times = profiler.map_or(&[][..], |profiler| profiler.latest_section_timings());
        let own_times = gpu_times
            .iter()
            .filter(|(label, _)| *label == recorded.name);
        let gpu_time = own_times
            .map(|(_, time)| *time)
            .reduce(|sum, time| sum + time);
        let pipeline = detail.state.map(|state| {
            let formats = detail.attachments.iter().filter_map(|attached| {
                let held = HeldResource::Texture(attached.texture);
                self.allocation(surface, held).format
            });
            pipeline_json(state, formats.collect())
        });
        object([
            ("node", text(&node.name)),
            ("kind", text(recorded.part.kind())),
            ("execution_order", order.to_string()),
            (
                "shader",
                object([("asset_path", text(shader_name)), ("stages", array(stages))]),
            ),
            ("pipeline", optional(pipeline)),
            ("attachments", array(attachments)),
            ("bindings", array(bindings)),
            (
                "work",
                object([
                    ("draws", recorded.draws.to_string()),
                    ("instances", recorded.instances.to_string()),
                    ("dispatches", detail.dispatches.to_string()),
                ]),
            ),
            (
                "cost",
                object([
                    (
                        "cpu_record_ms",
                        format!("{:.4}", detail.record_time.as_secs_f64() * 1000.0),
                    ),
                    ("gpu_ms", optional(gpu_time.map(number))),
                    ("gpu_frame_sequence", optional(self.timed_frame())),
                ]),
            ),
        ])
    }

    /// What the GPU holds for a target or buffer. The window's own picture is only known by its
    /// size and format.
    fn allocation(&self, surface: SurfaceId, held: HeldResource) -> Allocation {
        let target = self.surface_targets.get(&surface.0);
        let texture = |id: TextureId| match id {
            SURFACE_DEPTH => target.map(|target| &target.depth_texture.texture),
            id => self.objects.texture(id).map(|held| &held.texture),
        };
        let buffer = |id: BufferId| {
            let storage = &self.state.renderer_resource_storage;
            self.objects.buffer(storage, id).ok()
        };
        match held {
            HeldResource::Texture(SURFACE_COLOR) => target
                .map(|target| {
                    let (size, format) = (target.surface.size(), target.surface.render_format());
                    Allocation::of_texture(size, format, wgpu::TextureUsages::RENDER_ATTACHMENT)
                })
                .unwrap_or_default(),
            HeldResource::Texture(id) => texture(id)
                .map(|texture| {
                    let size = (texture.width(), texture.height());
                    Allocation::of_texture(size, texture.format(), texture.usage())
                })
                .unwrap_or_default(),
            HeldResource::Buffer { current, last, .. } => {
                let held = if current == last { 1 } else { 2 };
                buffer(current)
                    .map(|buffer| Allocation {
                        size: target.map_or((1, 1), |target| target.surface.size()),
                        format: None,
                        bytes: buffer.size() * held,
                        usage: format!("{:?}", buffer.usage()),
                    })
                    .unwrap_or_default()
            }
        }
    }

    /// What the frame was drawn with, for the document of a captured frame.
    pub(super) fn frame_context(&self, frame: &RenderFrame, view: &View) -> String {
        const PROVIDER: &str = crate::providers::ray_tracing::PROVIDER_NAME;
        let host = &self.state.provider_host;
        let runs = host.provider_runs(PROVIDER);
        let decision = host.startup_decision(PROVIDER);
        let gate_reason = decision.and_then(|decision| decision.reason());
        let roles = TracedRoles::wanted(host, frame);
        let off_reason = if roles.any() {
            None
        } else if runs {
            Some("no traced light was asked for")
        } else {
            gate_reason.or(Some("the ray tracing provider did not run"))
        };
        let is_editor_view = frame.editor_views.contains(&view.surface);
        let debug_view = frame.gbuffer_debug_view.filter(|_| is_editor_view);
        let camera = &view.camera;
        let is_flat = camera.orthographic;
        object([
            ("frame_sequence", frame.sequence.to_string()),
            ("surface_id", view.surface.0.to_string()),
            (
                "surface_kind",
                text(if is_editor_view { "editor" } else { "game" }),
            ),
            ("size", array([view.size.0, view.size.1])),
            (
                "camera",
                object([
                    ("position", array(view.transform.translation.map(number))),
                    ("near", number(camera.near)),
                    ("far", number(camera.far)),
                    (
                        "projection",
                        text(if is_flat {
                            "orthographic"
                        } else {
                            "perspective"
                        }),
                    ),
                ]),
            ),
            (
                "role_toggles",
                object([
                    ("shadow", roles.shadow.to_string()),
                    ("reflection", roles.reflection.to_string()),
                    ("indirect", roles.indirect.to_string()),
                ]),
            ),
            (
                "provider_gate",
                object([
                    ("runs", runs.to_string()),
                    ("answer", text(if runs { "on" } else { "off" })),
                    ("reason", optional(gate_reason.map(text))),
                ]),
            ),
            (
                "ray_tracing",
                object([
                    ("on", roles.any().to_string()),
                    ("reason", optional(off_reason.map(text))),
                ]),
            ),
            (
                "gbuffer_debug_view",
                optional(debug_view.map(|view| text(view.name()))),
            ),
        ])
    }

    /// Counts a captured frame, and writes the last one asked for to the file the environment
    /// named.
    pub(super) fn finish_capture(&mut self) {
        let remaining = &mut self.state.render_graph_capture_frames_remaining;
        *remaining = remaining.saturating_sub(1);
        if *remaining > 0 {
            return;
        }
        let path = self.state.render_graph_capture_output_path.as_deref();
        let (Some(path), Some(json)) = (path, self.frame_json()) else {
            return;
        };
        match std::fs::write(path, json.as_bytes()) {
            Ok(()) => info!(
                target: telemetry_target::RENDERING,
                path,
                bytes = json.len(),
                "render graph capture written"
            ),
            Err(error) => pill_core::warn!(
                target: telemetry_target::RENDERING,
                path,
                error = %error,
                "render graph capture unwritten"
            ),
        }
    }
}

struct Allocation {
    size: (u32, u32),
    format: Option<wgpu::TextureFormat>,
    bytes: u64,
    usage: String,
}

impl Default for Allocation {
    fn default() -> Self {
        Self {
            size: (1, 1),
            format: None,
            bytes: 0,
            usage: String::new(),
        }
    }
}

impl Allocation {
    fn of_texture(
        size: (u32, u32),
        format: wgpu::TextureFormat,
        usage: wgpu::TextureUsages,
    ) -> Self {
        let bytes_per_texel = format.block_copy_size(None).unwrap_or(4);
        Self {
            size,
            format: Some(format),
            bytes: u64::from(size.0) * u64::from(size.1) * u64::from(bytes_per_texel),
            usage: format!("{usage:?}"),
        }
    }
}

/// The fixed-function state a pass drew with. Depth applies only with a depth attachment.
fn pipeline_json(state: DrawState, formats: Vec<wgpu::TextureFormat>) -> String {
    let (depth, colors): (Vec<_>, Vec<_>) = formats
        .into_iter()
        .partition(|format| format.is_depth_stencil_format());
    let depth_format = depth.first().copied();
    let tests_depth = depth_format.is_some() && state.depth != DepthUse::Ignore;
    let cull = match state.cull {
        CullMode::Back => "back",
        CullMode::Front => "front",
        CullMode::None => "none",
    };
    let format_text = |format: wgpu::TextureFormat| text(&format_name(format));
    object([
        ("blend", state.blend.to_string()),
        (
            "depth_write",
            (tests_depth && state.depth == DepthUse::TestAndWrite).to_string(),
        ),
        (
            "depth_compare",
            text(if tests_depth { "less_equal" } else { "always" }),
        ),
        ("cull_mode", text(cull)),
        ("topology", text("triangle_list")),
        ("color_formats", array(colors.into_iter().map(format_text))),
        ("depth_format", optional(depth_format.map(format_text))),
        ("sample_count", "1".to_owned()),
    ])
}

fn format_name(format: wgpu::TextureFormat) -> String {
    format!("{format:?}").to_lowercase()
}

fn resource_json(
    graph: &FrameGraph<'_>,
    name: &str,
    held: HeldResource,
    allocation: &Allocation,
    pixels: u64,
) -> String {
    let is_among = |names: &[String]| names.iter().any(|used| used == name);
    let users = |is_user: &dyn Fn(&Node<'_>) -> bool| {
        let users = graph.ran().filter(|node| is_user(node));
        users.map(|node| node.name.clone()).collect::<Vec<_>>()
    };
    let writers = users(&|node| is_among(&node.writes));
    let readers = users(&|node| is_among(&node.reads));
    let uses = |node: &Node<'_>| is_among(&node.reads) || is_among(&node.writes);
    let mut used_at = graph.ran().enumerate().filter(|(_, node)| uses(node));
    let first_use = used_at.next().map(|(order, _)| order);
    let last_use = used_at.last().map(|(order, _)| order).or(first_use);
    let is_external = matches!(held, HeldResource::Texture(SURFACE_COLOR | SURFACE_DEPTH));
    let is_written = !writers.is_empty();
    let keeps_last = matches!(held, HeldResource::Buffer { current, last, .. } if current != last);
    let kind = match held {
        HeldResource::Texture(_) => "texture",
        HeldResource::Buffer { .. } => "buffer",
    };
    let format = allocation
        .format
        .map_or_else(|| "storage".to_owned(), format_name);
    object([
        ("name", text(name)),
        ("kind", text(kind)),
        ("format", text(&format)),
        ("width", allocation.size.0.to_string()),
        ("height", allocation.size.1.to_string()),
        ("bytes", allocation.bytes.to_string()),
        (
            "bytes_per_pixel",
            allocation.bytes.div_ceil(pixels).to_string(),
        ),
        ("producer", optional(writers.first().map(|name| text(name)))),
        ("writers", texts(&writers)),
        ("readers", texts(&readers)),
        ("first_use", optional(first_use)),
        ("last_use", optional(last_use)),
        ("previous_frame", keeps_last.to_string()),
        (
            "allocation",
            object([
                ("label", text(name)),
                ("usage", text(&allocation.usage)),
                ("bytes", allocation.bytes.to_string()),
                ("mip_levels", "1".to_owned()),
                ("layers", "1".to_owned()),
            ]),
        ),
        (
            "this_frame",
            text(match (is_external, is_written) {
                (true, _) => "external",
                (false, true) => "written",
                (false, false) => "kept",
            }),
        ),
        (
            "history",
            optional(keeps_last.then(|| object([("bytes", (allocation.bytes / 2).to_string())]))),
        ),
    ])
}

/// `{"key":value,…}` of values that are JSON already.
fn object<const N: usize>(fields: [(&str, String); N]) -> String {
    let fields = fields.map(|(key, value)| format!("\"{key}\":{value}"));
    format!("{{{}}}", fields.join(","))
}

fn array(items: impl IntoIterator<Item = impl Display>) -> String {
    let items: Vec<String> = items.into_iter().map(|item| item.to_string()).collect();
    format!("[{}]", items.join(","))
}

fn texts(names: &[String]) -> String {
    array(names.iter().map(|name| text(name)))
}

fn optional(value: Option<impl Display>) -> String {
    value.map_or_else(|| "null".to_owned(), |value| value.to_string())
}

/// JSON has no infinity, which an unbounded far plane is.
fn number(value: f32) -> String {
    optional(value.is_finite().then_some(value))
}

fn text(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        match character {
            '"' | '\\' => out.extend(['\\', character]),
            character if character.is_control() => {
                out.push_str(&format!("\\u{:04x}", character as u32));
            }
            character => out.push(character),
        }
    }
    out.push('"');
    out
}
