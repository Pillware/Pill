//! Tests for the render graph declaration, resolution and JSON summary.
//!
//! # Responsibilities
//!
//! - Cover dependency ordering, declared order for same-target writers,
//!   unread-node drops, cycle refusal, resource accounting and the JSON
//!   summary fields.

use super::*;

fn texture_resource(name: &str, bytes_per_pixel: u64) -> RenderGraphResource {
    RenderGraphResource::per_pixel(
        name,
        RenderGraphResourceKind::Texture,
        "r8unorm",
        16,
        16,
        bytes_per_pixel,
        false,
    )
}

fn external_surface(name: &str) -> RenderGraphResource {
    RenderGraphResource::external_per_pixel(
        name,
        RenderGraphResourceKind::Texture,
        "bgra8unorm",
        16,
        16,
        4,
    )
}

#[test]
fn same_target_writers_keep_declared_order() {
    let mut graph = RenderGraph::new(64);
    graph
        .add_resource(external_surface("surface"))
        .add_resource(texture_resource("depth", 4))
        .add_node(
            RenderGraphNode::new("chain.first", RenderGraphNodeKind::RenderingChain, 10)
                .write("surface")
                .read("depth"),
        )
        .add_node(
            RenderGraphNode::new("chain.second", RenderGraphNodeKind::RenderingChain, 20)
                .write("surface")
                .read("surface"),
        )
        .add_node(
            RenderGraphNode::new("overlay", RenderGraphNodeKind::Overlay, 30)
                .write("surface")
                .read("surface"),
        );

    let resolution = graph.resolve(&["overlay"]).expect("graph resolves");
    assert_eq!(
        resolution.execution_order(),
        vec!["chain.first", "chain.second", "overlay"]
    );
    assert!(resolution.edges.contains(&RenderGraphEdge {
        from_node_name: "chain.first".to_string(),
        to_node_name: "chain.second".to_string(),
        resource_name: "surface".to_string(),
        kind: RenderGraphEdgeKind::WriteOrder,
    }));
    assert!(resolution.edges.contains(&RenderGraphEdge {
        from_node_name: "chain.second".to_string(),
        to_node_name: "overlay".to_string(),
        resource_name: "surface".to_string(),
        kind: RenderGraphEdgeKind::Read,
    }));
}

#[test]
fn a_reader_declared_before_its_producer_runs_after_it() {
    let mut graph = RenderGraph::new(64);
    graph
        .add_resource(external_surface("surface"))
        .add_resource(texture_resource("offscreen.lit", 8))
        .add_node(
            RenderGraphNode::new("consume", RenderGraphNodeKind::RenderingChain, 10)
                .write("surface")
                .read("offscreen.lit"),
        )
        .add_node(
            RenderGraphNode::new("produce", RenderGraphNodeKind::Appended, 20)
                .write("offscreen.lit"),
        )
        .add_node(
            RenderGraphNode::new("overlay", RenderGraphNodeKind::Overlay, 30)
                .write("surface")
                .read("surface"),
        );

    let resolution = graph.resolve(&["overlay"]).expect("graph resolves");
    assert_eq!(
        resolution.execution_order(),
        vec!["produce", "consume", "overlay"]
    );
    assert!(resolution.edges.contains(&RenderGraphEdge {
        from_node_name: "produce".to_string(),
        to_node_name: "consume".to_string(),
        resource_name: "offscreen.lit".to_string(),
        kind: RenderGraphEdgeKind::Read,
    }));
}

#[test]
fn an_unread_output_is_dropped_with_its_reason() {
    let mut graph = RenderGraph::new(64);
    graph
        .add_resource(external_surface("surface"))
        .add_resource(texture_resource("offscreen.unread", 8))
        .add_node(
            RenderGraphNode::new("chain", RenderGraphNodeKind::RenderingChain, 10).write("surface"),
        )
        .add_node(
            RenderGraphNode::new("appended.unread", RenderGraphNodeKind::Appended, 20)
                .write("offscreen.unread"),
        )
        .add_node(
            RenderGraphNode::new("overlay", RenderGraphNodeKind::Overlay, 30)
                .write("surface")
                .read("surface"),
        );

    let resolution = graph.resolve(&["overlay"]).expect("graph resolves");
    assert_eq!(resolution.execution_order(), vec!["chain", "overlay"]);
    assert!(!resolution.ran("appended.unread"));
    let dropped: Vec<_> = resolution.dropped().collect();
    assert_eq!(dropped.len(), 1);
    assert_eq!(dropped[0].name, "appended.unread");
    assert_eq!(
        dropped[0].node_state,
        RenderGraphNodeState::Dropped {
            reason: "output unread".to_string()
        }
    );
}

#[test]
fn a_dependency_cycle_is_refused_naming_the_nodes() {
    let mut graph = RenderGraph::new(64);
    graph
        .add_resource(texture_resource("resource.x", 8))
        .add_resource(texture_resource("resource.y", 8))
        .add_node(
            RenderGraphNode::new("a", RenderGraphNodeKind::Provider, 10)
                .read("resource.x")
                .write("resource.y"),
        )
        .add_node(
            RenderGraphNode::new("b", RenderGraphNodeKind::Provider, 20)
                .read("resource.y")
                .write("resource.x"),
        );

    let error = graph.resolve(&["a"]).expect_err("cycle must be refused");
    assert_eq!(
        error,
        RenderGraphError::Cycle {
            nodes: vec!["a".to_string(), "b".to_string()]
        }
    );
}

#[test]
fn resolution_records_resource_uses_liveness_and_budget() {
    let mut graph = RenderGraph::new(64);
    graph
        .add_resource(external_surface("surface"))
        .add_resource(texture_resource("depth", 4))
        .add_resource(RenderGraphResource::per_pixel(
            "traced.previous",
            RenderGraphResourceKind::Buffer,
            "packed uint2",
            16,
            16,
            8,
            true,
        ))
        .add_resource(texture_resource("offscreen.dropped", 8))
        .add_resource(RenderGraphResource::frame_wide(
            "frame.instances",
            RenderGraphResourceKind::Buffer,
            "instance list",
            4096,
        ))
        .add_node(
            RenderGraphNode::new("frame.instances", RenderGraphNodeKind::Frame, 5)
                .once_per_frame()
                .write("frame.instances"),
        )
        .add_node(
            RenderGraphNode::new("provider", RenderGraphNodeKind::Provider, 10)
                .read("frame.instances")
                .write("traced.previous"),
        )
        .add_node(
            RenderGraphNode::new("chain", RenderGraphNodeKind::RenderingChain, 20)
                .read("traced.previous")
                .read("depth")
                .write("surface"),
        )
        .add_node(
            RenderGraphNode::new("overlay", RenderGraphNodeKind::Overlay, 30)
                .read("surface")
                .read("depth")
                .write("surface"),
        );

    let resolution = graph
        .resolve(&["overlay", "frame.instances"])
        .expect("graph resolves");
    assert_eq!(
        resolution.execution_order(),
        vec!["frame.instances", "provider", "chain", "overlay"]
    );
    assert_eq!(
        resolution.bytes_per_pixel, 12,
        "depth 4 + traced 8; external and dropped excluded"
    );
    assert!(resolution.bytes_per_pixel <= resolution.budget_bytes_per_pixel);
    assert_eq!(resolution.budget_bytes_per_pixel, 64);

    let traced = resolution
        .resources
        .iter()
        .find(|resource| resource.resource.name == "traced.previous")
        .expect("traced resource is reported");
    assert_eq!(traced.producer.as_deref(), Some("provider"));
    assert_eq!(traced.readers, vec!["chain".to_string()]);
    assert!(traced.resource.keeps_previous_frame);
    assert_eq!(traced.first_use_index, Some(1));
    assert_eq!(traced.last_use_index, Some(2));

    let dropped = resolution
        .resources
        .iter()
        .find(|resource| resource.resource.name == "offscreen.dropped")
        .expect("dropped resource is still reported");
    assert!(dropped.producer.is_none());
    assert!(dropped.readers.is_empty());
}

#[test]
fn the_json_summary_carries_the_per_surface_fields() {
    let mut graph = RenderGraph::new(64);
    graph
        .add_resource(external_surface("surface"))
        .add_resource(texture_resource("depth", 4))
        .add_resource(texture_resource("offscreen.unread", 8))
        .add_node(
            RenderGraphNode::new("frame.gate", RenderGraphNodeKind::Frame, 5)
                .once_per_frame()
                .write("depth"),
        )
        .add_node(
            RenderGraphNode::new("appended.unread", RenderGraphNodeKind::Appended, 10)
                .write("offscreen.unread"),
        )
        .add_node(
            RenderGraphNode::new("overlay", RenderGraphNodeKind::Overlay, 20)
                .read("surface")
                .read("depth")
                .write("surface"),
        );

    let resolution = graph
        .resolve(&["overlay", "frame.gate"])
        .expect("graph resolves");
    let json = resolution.to_json(3);
    assert!(json.starts_with(
        "{\"schema_version\":1,\"timings\":{\"frame_sequence\":null},\"surfaces\":[{"
    ));
    assert!(json.contains("\"surface_id\":3"));
    assert!(json.contains("\"captured\":false"));
    assert!(json.contains("\"frame_context\":null"));
    assert!(json.contains("\"passes\":[]"));
    assert!(json.contains("\"budget_bytes_per_pixel\":64"));
    assert!(json.contains("\"bytes_per_pixel\":4"));
    assert!(json.contains("\"within_budget\":true"));
    assert!(json.contains("\"name\":\"overlay\""));
    assert!(json.contains("\"kind\":\"overlay\""));
    assert!(json.contains("\"reads\":[\"surface\",\"depth\"]"));
    assert!(json.contains("\"writes\":[\"surface\"]"));
    assert!(json.contains("\"state\":\"dropped\""));
    assert!(json.contains("\"reason\":\"output unread\""));
    assert!(json.contains("\"once_per_frame\":[\"frame.gate\"]"));
    assert!(json.contains("\"name\":\"surface\""));
    assert!(json.contains("\"external\":true"));
    assert!(json.contains("\"producer\":\"overlay\""));
    assert!(json.contains("\"first_use\":1"));
    assert!(json.contains("\"from\":\"frame.gate\""));
    assert!(json.contains("\"to\":\"overlay\""));
    assert!(json.contains("\"resource\":\"depth\""));
    assert!(json.contains("\"kind\":\"read\""));
    assert!(json.contains("\"allocation\":null"));
    assert!(json.contains("\"this_frame\":null"));
    assert!(json.contains("\"history\":null"));

    let mut report = RenderGraphReport::new();
    report.insert_surface(3, resolution.clone());
    report.insert_surface(1, resolution);
    assert_eq!(report.surface_ids(), vec![1, 3]);
    let report_json = report.to_json();
    assert!(report_json.starts_with("{\"schema_version\":1,\"timings\":{\"frame_sequence\":null},\"surfaces\":[{\"surface_id\":1,"));
    assert!(report_json.contains("{\"surface_id\":3,"));
}

#[test]
fn a_capture_serializes_context_passes_resources_and_drops() {
    let mut graph = RenderGraph::new(64);
    graph
        .add_resource(external_surface("surface"))
        .add_resource(texture_resource("gbuffer.normals", 8))
        .add_resource(texture_resource("offscreen.unread", 8))
        .add_node(
            RenderGraphNode::new("chain.0.opaque", RenderGraphNodeKind::RenderingChain, 10)
                .write("surface")
                .write("gbuffer.normals"),
        )
        .add_node(
            RenderGraphNode::new("appended.unread", RenderGraphNodeKind::Appended, 20)
                .write("offscreen.unread"),
        )
        .add_node(
            RenderGraphNode::new("overlay", RenderGraphNodeKind::Overlay, 30)
                .read("surface")
                .write("surface"),
        );
    let resolution = graph.resolve(&["overlay"]).expect("graph resolves");
    let mut capture = SurfaceCapture::new(FrameContext {
        frame_sequence: 42,
        surface_id: 0,
        surface_kind: "editor".to_string(),
        width: 16,
        height: 16,
        camera_position: [1.0, 2.0, 3.0],
        camera_near: 0.1,
        camera_far: 1000.0,
        camera_projection: "perspective".to_string(),
        role_shadow: true,
        role_reflection: false,
        role_indirect: true,
        provider_gate_runs: true,
        provider_gate_answer: "on".to_string(),
        provider_gate_reason: None,
        ray_tracing_on: true,
        ray_tracing_reason: None,
        gbuffer_debug_view: Some("normals".to_string()),
        resolution_cache_hit: false,
        resolution_rebuilt: true,
        resolution_changed_fields: vec!["gbuffer_debug_view".to_string()],
        timings_frame_sequence: Some(41),
    });
    capture.passes.push(CapturedPass {
        node: "chain.0.opaque".to_string(),
        kind: "rendering_chain".to_string(),
        execution_order: 0,
        chain_pass: Some(ChainPassCapture {
            index: 0,
            label: "opaque".to_string(),
            pass_kind: "geometry".to_string(),
        }),
        shader: ShaderCapture {
            asset_path: "shaders/opaque".to_string(),
            stages: vec![
                ShaderStageCapture {
                    stage: "vertex".to_string(),
                    file: "shaders/opaque.vertex.wgsl".to_string(),
                    entry_point: "vs_main".to_string(),
                },
                ShaderStageCapture {
                    stage: "fragment".to_string(),
                    file: "shaders/opaque.fragment.wgsl".to_string(),
                    entry_point: "fs_main".to_string(),
                },
            ],
        },
        pipeline: PipelineCapture {
            blend: false,
            depth_write: true,
            depth_compare: "less_equal".to_string(),
            cull_mode: "back".to_string(),
            topology: "triangle_list".to_string(),
            color_formats: vec!["Rgba16Float".to_string()],
            depth_format: Some("Depth32Float".to_string()),
            sample_count: 1,
        },
        attachments: vec![AttachmentCapture {
            target: "surface".to_string(),
            load_op: "clear".to_string(),
            store_op: "store".to_string(),
            clear_value: Some([0.15, 0.15, 0.15, 1.0]),
        }],
        bindings: vec![BindingCapture {
            group: 3,
            binding: 0,
            kind: "sampled_texture".to_string(),
            visibility: "fragment".to_string(),
            size: Some(128),
            binds: "gbuffer.normals".to_string(),
            graph_resource: Some("gbuffer.normals".to_string()),
            descriptor_layout: None,
        }],
        work: WorkCapture {
            draws: Some(1),
            instances: Some(3),
            materials: Some(1),
            draw_ranges: vec![DrawRangeCapture {
                start: 0,
                end: 3,
                uses_own_pipeline: true,
            }],
            dispatch: None,
            trace_size: None,
            rays_per_pixel: None,
        },
        cost: CostCapture {
            cpu_record_ms: 0.25,
            gpu_ms: Some(1.5),
            pipeline_statistics: Some(PipelineStatisticsCapture {
                vertex_invocations: 3,
                clipper_invocations: 1,
                clipper_primitives_out: 1,
                fragment_invocations: 256,
            }),
            gpu_frame_sequence: Some(42),
        },
    });
    capture.resources.push(CapturedResource {
        name: "gbuffer.normals".to_string(),
        label: "gbuffer.normals".to_string(),
        usage: "RENDER_ATTACHMENT|TEXTURE_BINDING".to_string(),
        bytes: 2048,
        mip_levels: 1,
        layers: 1,
        this_frame: "created".to_string(),
        history: Some(ResourceHistoryCapture {
            valid: false,
            last_reset_reason: Some("start".to_string()),
        }),
    });
    let mut report = RenderGraphReport::new();
    report.insert_surface(0, resolution);
    report.insert_capture(0, capture);
    report.set_timings_frame_sequence(Some(42));
    let json = report.to_json();
    assert!(json.starts_with("{\"schema_version\":1,\"timings\":{\"frame_sequence\":42}"));
    assert!(json.contains("\"captured\":true"));
    assert!(json.contains("\"frame_sequence\":42"));
    assert!(json.contains("\"surface_kind\":\"editor\""));
    assert!(
        json.contains("\"role_toggles\":{\"shadow\":true,\"reflection\":false,\"indirect\":true}")
    );
    assert!(json.contains("\"changed_fields\":[\"gbuffer_debug_view\"]"));
    assert!(json.contains("\"passes\":[{\"node\":\"chain.0.opaque\""));
    assert!(json.contains("\"asset_path\":\"shaders/opaque\""));
    assert!(json.contains("\"entry_point\":\"vs_main\""));
    assert!(json.contains("\"depth_compare\":\"less_equal\""));
    assert!(json.contains("\"clear_value\":[0.15,0.15,0.15,1]"));
    assert!(json.contains("\"graph_resource\":\"gbuffer.normals\""));
    assert!(json.contains("\"draw_ranges\":[{\"start\":0,\"end\":3,\"uses_own_pipeline\":true}]"));
    assert!(json.contains("\"cpu_record_ms\":0.25"));
    assert!(json.contains("\"fragment_invocations\":256"));
    assert!(json.contains("\"allocation\":{\"label\":\"gbuffer.normals\""));
    assert!(json.contains("\"this_frame\":\"created\""));
    assert!(json.contains("\"last_reset_reason\":\"start\""));
    assert!(
        json.contains("\"allocation\":null"),
        "an uncaptured resource keeps the key"
    );
    let pass_section = &json[json.find("\"passes\":[").expect("pass list")..];
    assert!(!pass_section.contains("appended.unread"));
    let resources_section = &json[json.find("\"resources\":[").expect("resource list")
        ..json.find("\"edges\":[").expect("edge list")];
    let gbuffer_at = resources_section
        .find("\"name\":\"gbuffer.normals\"")
        .expect("gbuffer resource");
    let surface_at = resources_section
        .find("\"name\":\"surface\"")
        .expect("surface resource");
    assert!(gbuffer_at < surface_at, "resources serialize by name");
}

#[test]
fn validation_names_duplicates_unknown_resources_and_unknown_roots() {
    let mut graph = RenderGraph::new(16);
    graph
        .add_resource(texture_resource("resource.dup", 4))
        .add_resource(texture_resource("resource.dup", 4));
    assert_eq!(
        graph
            .resolve(&[])
            .expect_err("duplicate resource is refused"),
        RenderGraphError::DuplicateResource("resource.dup".to_string())
    );

    let mut unknown = RenderGraph::new(16);
    unknown
        .add_node(RenderGraphNode::new("node", RenderGraphNodeKind::Provider, 0).read("missing"));
    assert_eq!(
        unknown
            .resolve(&[])
            .expect_err("unknown resource is refused"),
        RenderGraphError::UnknownResource {
            node: "node".to_string(),
            resource: "missing".to_string(),
        }
    );

    let empty = RenderGraph::new(16);
    assert_eq!(
        empty
            .resolve(&["missing"])
            .expect_err("unknown root is refused"),
        RenderGraphError::UnknownRoot("missing".to_string())
    );
}
