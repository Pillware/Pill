//! Builds a full per-surface render graph capture for a requested frame.
//!
//! # Responsibilities
//!
//! - Turn the renderer's live per-surface state, resolved graph, pass plans,
//!   shader metadata and profiler readbacks into owned [`SurfaceCapture`]
//!   records.
//! - Keep every graph-resource binding aligned with the node's declared reads
//!   and writes, and keep dropped nodes out of the pass list.
//!
//! # Design
//!
//! This module runs only while a capture request is active. An ordinary frame
//! never calls it, so its allocations and string building stay off the frame
//! path. The data it reads is the renderer's existing metadata: graph
//! declarations, `ResolvedPass` settings, renderer shader slots, `PassPlan`
//! draw ranges, surface-target allocations and the profiler's asynchronous
//! readbacks.

// Standard library
use std::collections::{BTreeMap, BTreeSet};

// External crates
use pill_renderer_api::{PassKind, SurfaceId, DEPTH_INPUT};

// Current crate
use super::*;
use crate::render_graph::{
    AttachmentCapture, BindingCapture, CapturedPass, CapturedResource, ChainPassCapture,
    CostCapture, DrawRangeCapture, FrameContext, PipelineCapture, PipelineStatisticsCapture,
    ResourceHistoryCapture, ShaderCapture, ShaderStageCapture, SurfaceCapture, WorkCapture,
};
use crate::resources::manager::GpuObjectColumn;
use crate::resources::{RendererShader, RendererShaderHandle};

/// Builds one surface's complete capture after its graph nodes executed.
pub(super) fn build_surface_capture(
    state: &SharedGpuState,
    shader_handles: &GpuObjectColumn<RendererShaderHandle>,
    target: &SurfaceTarget,
    draw: &SurfaceDraw<'_>,
    plans: &SurfacePlans<'_>,
    execution: &SurfaceGraphExecution,
    costs: &BTreeMap<String, f64>,
) -> SurfaceCapture {
    let resolution = &execution.resolution;
    let is_editor_view = draw
        .frame
        .editor_views
        .contains(&SurfaceId(draw.surface_id));
    let size = (draw.size.0.max(1), draw.size.1.max(1));
    let camera_position = state
        .renderer_resource_storage
        .cameras
        .get(draw.camera_handle)
        .map(|camera| {
            let position = camera.parameters_data.camera_position;
            [position.x, position.y, position.z]
        })
        .unwrap_or([0.0, 0.0, 0.0]);
    let provider_runs = state
        .provider_host
        .provider_runs(crate::providers::ray_tracing::PROVIDER_NAME);
    let provider_reason = state
        .provider_host
        .startup_decision(crate::providers::ray_tracing::PROVIDER_NAME)
        .and_then(|decision| decision.reason())
        .map(str::to_owned);
    let ray_tracing_on = execution.roles.any();
    let ray_tracing_reason = if ray_tracing_on {
        None
    } else if !provider_runs {
        Some(
            provider_reason
                .clone()
                .unwrap_or_else(|| "the ray tracing provider did not run".to_string()),
        )
    } else {
        Some("no traced role was requested this frame".to_string())
    };
    let gbuffer_debug_view = draw
        .frame
        .gbuffer_debug_view
        .filter(|_| is_editor_view)
        .map(|view| view.name().to_string());
    let frame_context = FrameContext {
        frame_sequence: draw.frame.sequence,
        surface_id: draw.surface_id,
        surface_kind: if is_editor_view { "editor" } else { "game" }.to_string(),
        width: size.0,
        height: size.1,
        camera_position,
        camera_near: draw.camera_component.near,
        camera_far: draw.camera_component.far,
        camera_projection: if draw.camera_component.orthographic {
            "orthographic"
        } else {
            "perspective"
        }
        .to_string(),
        role_shadow: execution.roles.shadow,
        role_reflection: execution.roles.reflection,
        role_indirect: execution.roles.indirect,
        provider_gate_runs: provider_runs,
        provider_gate_answer: if provider_runs { "on" } else { "off" }.to_string(),
        provider_gate_reason: provider_reason,
        ray_tracing_on,
        ray_tracing_reason,
        gbuffer_debug_view,
        resolution_cache_hit: execution.cache_hit,
        resolution_rebuilt: !execution.cache_hit,
        resolution_changed_fields: execution.changed_fields.clone(),
        timings_frame_sequence: state
            .gpu_profiler
            .as_ref()
            .and_then(|profiler| profiler.latest_timing_frame_sequence()),
    };
    let mut capture = SurfaceCapture::new(frame_context);

    let mut ran_nodes: Vec<&ResolvedNode> = resolution
        .nodes
        .iter()
        .filter(|node| matches!(node.node_state, RenderGraphNodeState::Ran { .. }))
        .collect();
    ran_nodes.sort_by_key(|node| match node.node_state {
        RenderGraphNodeState::Ran { execution_order } => execution_order,
        RenderGraphNodeState::Dropped { .. } => usize::MAX,
    });
    for node in ran_nodes {
        let Some(action) = execution.actions.get(&node.name).copied() else {
            continue;
        };
        let execution_order = match node.node_state {
            RenderGraphNodeState::Ran { execution_order } => execution_order,
            RenderGraphNodeState::Dropped { .. } => continue,
        };
        capture.passes.push(build_pass_capture(
            state,
            shader_handles,
            target,
            draw,
            plans,
            resolution,
            node,
            action,
            execution_order,
            costs.get(&node.name).copied().unwrap_or(0.0),
        ));
    }
    capture.resources = build_resource_captures(target, resolution);
    capture
}

#[allow(clippy::too_many_arguments)]
fn build_pass_capture(
    state: &SharedGpuState,
    shader_handles: &GpuObjectColumn<RendererShaderHandle>,
    target: &SurfaceTarget,
    draw: &SurfaceDraw<'_>,
    plans: &SurfacePlans<'_>,
    resolution: &RenderGraphResolution,
    node: &ResolvedNode,
    action: RenderGraphAction,
    execution_order: usize,
    cpu_record_ms: f64,
) -> CapturedPass {
    let size = (draw.size.0.max(1), draw.size.1.max(1));
    let plan = match action {
        RenderGraphAction::RenderingChainPass(index) => plans.rendering_chain_passes.get(index),
        RenderGraphAction::AppendedPass(index) => plans.appended_passes.get(index),
        _ => None,
    };
    let resolved = match action {
        RenderGraphAction::RenderingChainPass(index) => draw.frame.passes.get(index),
        RenderGraphAction::AppendedPass(index) => appended_resolved_pass(draw.frame, index, draw),
        _ => None,
    };
    let chain_pass = match action {
        RenderGraphAction::RenderingChainPass(index) | RenderGraphAction::AppendedPass(index) => {
            Some(ChainPassCapture {
                index,
                label: plan
                    .map(|plan| plan.label())
                    .or_else(|| resolved.map(|pass| pass.name.as_str()))
                    .unwrap_or(&node.name)
                    .to_string(),
                pass_kind: resolved
                    .map(|pass| pass_kind_name(pass.settings.kind))
                    .or_else(|| {
                        plan.map(|plan| match plan {
                            PassPlan::Geometry { .. } => "geometry",
                            PassPlan::Fullscreen { .. } => "fullscreen",
                        })
                    })
                    .unwrap_or("unknown")
                    .to_string(),
            })
        }
        _ => None,
    };
    let renderer_shader = renderer_shader_for(state, shader_handles, resolved);
    let (shader, pipeline) =
        build_shader_and_pipeline(resolution, action, plan, resolved, renderer_shader);
    let attachments = build_attachments(resolution, node, action, plan, draw, target);
    let bindings = build_bindings(resolution, node, action, resolved, renderer_shader);
    let work = build_work(action, plan, draw, size, draw.frame.ray_tracing_settings);
    let (gpu_ms, pipeline_statistics) = gpu_cost(state, plan, action);
    let gpu_frame_sequence = state
        .gpu_profiler
        .as_ref()
        .and_then(|profiler| profiler.latest_timing_frame_sequence());
    CapturedPass {
        node: node.name.clone(),
        kind: node.kind.as_str().to_string(),
        execution_order,
        chain_pass,
        shader,
        pipeline,
        attachments,
        bindings,
        work,
        cost: CostCapture {
            cpu_record_ms,
            gpu_ms,
            pipeline_statistics,
            gpu_frame_sequence,
        },
    }
}

fn appended_resolved_pass<'a>(
    frame: &'a RenderFrame,
    index: usize,
    draw: &SurfaceDraw<'_>,
) -> Option<&'a ResolvedPass> {
    let is_editor_view = frame.editor_views.contains(&SurfaceId(draw.surface_id));
    frame
        .append_passes
        .iter()
        .filter(|append| match append.surfaces {
            PassSurfaces::Every => true,
            PassSurfaces::EditorViews => is_editor_view,
        })
        .nth(index)
        .map(|append| &append.pass)
}

fn renderer_shader_for<'a>(
    state: &'a SharedGpuState,
    shader_handles: &GpuObjectColumn<RendererShaderHandle>,
    resolved: Option<&ResolvedPass>,
) -> Option<&'a RendererShader> {
    let key = resolved?.shader?;
    let handle = shader_handles.object_handle(key.0)?;
    state.renderer_resource_storage.shaders.get(handle)
}

fn pass_kind_name(kind: PassKind) -> &'static str {
    match kind {
        PassKind::Geometry => "geometry",
        PassKind::Fullscreen => "fullscreen",
        PassKind::Sky => "sky",
    }
}

fn build_shader_and_pipeline(
    resolution: &RenderGraphResolution,
    action: RenderGraphAction,
    plan: Option<&PassPlan<'_>>,
    resolved: Option<&ResolvedPass>,
    renderer_shader: Option<&RendererShader>,
) -> (ShaderCapture, PipelineCapture) {
    if let Some(plan) = plan {
        let shader_name = renderer_shader
            .map(|shader| shader.name.clone())
            .or_else(|| resolved.map(|pass| pass.name.clone()))
            .unwrap_or_else(|| "builtin.default".to_string());
        let shader = ShaderCapture {
            asset_path: shader_name.clone(),
            stages: vec![
                ShaderStageCapture {
                    stage: "vertex".to_string(),
                    file: format!("{shader_name}.vertex.wgsl"),
                    entry_point: "vs_main".to_string(),
                },
                ShaderStageCapture {
                    stage: "fragment".to_string(),
                    file: format!("{shader_name}.fragment.wgsl"),
                    entry_point: "fs_main".to_string(),
                },
            ],
        };
        let pass_kind = resolved
            .map(|pass| pass.settings.kind)
            .or(match plan {
                PassPlan::Geometry { .. } => Some(PassKind::Geometry),
                PassPlan::Fullscreen { .. } => Some(PassKind::Fullscreen),
            })
            .unwrap_or_default();
        let color_formats: Vec<String> = plan
            .outputs()
            .iter()
            .map(|output| match output {
                PassOutput::Surface => GRAPH_SURFACE.to_string(),
                PassOutput::Offscreen(name) => format!("offscreen.{name}"),
            })
            .map(|resource_name| {
                resource_format(resolution, &resource_name).unwrap_or_else(|| "unknown".to_string())
            })
            .collect();
        let depth_format = match pass_kind {
            PassKind::Geometry | PassKind::Sky => Some(
                resource_format(resolution, GRAPH_DEPTH)
                    .unwrap_or_else(|| "depth32float".to_string()),
            ),
            PassKind::Fullscreen => None,
        };
        let pipeline = PipelineCapture {
            blend: resolved.is_some_and(|pass| pass.settings.blend),
            depth_write: match pass_kind {
                PassKind::Geometry => resolved.is_some_and(|pass| pass.settings.depth_write),
                PassKind::Sky | PassKind::Fullscreen => false,
            },
            depth_compare: match pass_kind {
                PassKind::Geometry | PassKind::Sky => "less_equal".to_string(),
                PassKind::Fullscreen => "always".to_string(),
            },
            cull_mode: match resolved.map(|pass| pass.settings.cull) {
                Some(pill_renderer_api::CullMode::Front) => "front",
                Some(pill_renderer_api::CullMode::Back) => "back",
                Some(pill_renderer_api::CullMode::None) => "none",
                None => "back",
            }
            .to_string(),
            topology: "triangle_list".to_string(),
            color_formats,
            depth_format,
            sample_count: 1,
        };
        return (shader, pipeline);
    }

    let (asset_path, stages, blend, depth_write, depth_format, color_formats) = match action {
        RenderGraphAction::GBufferPrepass => (
            "internal:gbuffer_prepass",
            vec![
                ShaderStageCapture {
                    stage: "vertex".to_string(),
                    file: "res/shaders/common_shaders/default_vertex.wgsl".to_string(),
                    entry_point: "vs_main".to_string(),
                },
                ShaderStageCapture {
                    stage: "fragment".to_string(),
                    file: "res/shaders/gbuffer/engine_fragment.wgsl".to_string(),
                    entry_point: "fs_main".to_string(),
                },
            ],
            false,
            true,
            Some(
                resource_format(resolution, GRAPH_DEPTH)
                    .unwrap_or_else(|| "depth32float".to_string()),
            ),
            vec![resource_format(resolution, GRAPH_GBUFFER_NORMALS)
                .unwrap_or_else(|| "rgba16float".to_string())],
        ),
        RenderGraphAction::GBufferPack => (
            "internal:gbuffer_pack",
            vec![ShaderStageCapture {
                stage: "compute".to_string(),
                file: "res/shaders/gbuffer/pack_compute.wgsl".to_string(),
                entry_point: "main".to_string(),
            }],
            false,
            false,
            None,
            Vec::new(),
        ),
        RenderGraphAction::GBufferDebugView => (
            "internal:gbuffer_debug",
            vec![ShaderStageCapture {
                stage: "fragment".to_string(),
                file: "res/shaders/gbuffer/debug_float_fragment.wgsl".to_string(),
                entry_point: "fs_main".to_string(),
            }],
            false,
            false,
            None,
            vec!["surface".to_string()],
        ),
        RenderGraphAction::TemporalAccumulation => (
            "internal:temporal_accumulate",
            vec![ShaderStageCapture {
                stage: "compute".to_string(),
                file: "res/shaders/raytracing/temporal_compute.wgsl".to_string(),
                entry_point: "main".to_string(),
            }],
            false,
            false,
            None,
            Vec::new(),
        ),
        RenderGraphAction::SpatialFilter => (
            "internal:spatial_filter",
            vec![ShaderStageCapture {
                stage: "compute".to_string(),
                file: "res/shaders/raytracing/temporal_compute.wgsl".to_string(),
                entry_point: "main".to_string(),
            }],
            false,
            false,
            None,
            Vec::new(),
        ),
        RenderGraphAction::ProviderShadows => (
            "internal:ray_tracing_shadows",
            traced_stages(
                "shadow_raygen.spv",
                "scene_miss.spv",
                "scene_closesthit.spv",
            ),
            false,
            false,
            None,
            Vec::new(),
        ),
        RenderGraphAction::ProviderReflections => (
            "internal:ray_tracing_reflections",
            traced_stages(
                "reflection_raygen.spv",
                "scene_miss.spv",
                "scene_closesthit.spv",
            ),
            false,
            false,
            None,
            Vec::new(),
        ),
        RenderGraphAction::ProviderIndirect => (
            "internal:ray_tracing_indirect",
            traced_stages(
                "indirect_raygen.spv",
                "scene_miss.spv",
                "scene_closesthit.spv",
            ),
            false,
            false,
            None,
            Vec::new(),
        ),
        RenderGraphAction::OverlayAndUi => (
            "internal:overlay_and_ui",
            vec![
                ShaderStageCapture {
                    stage: "vertex".to_string(),
                    file: "res/shaders/overlay/debug_primitives.wgsl".to_string(),
                    entry_point: "vs_main".to_string(),
                },
                ShaderStageCapture {
                    stage: "fragment".to_string(),
                    file: "res/shaders/ui/ui.wgsl".to_string(),
                    entry_point: "fs_main".to_string(),
                },
            ],
            true,
            false,
            Some(
                resource_format(resolution, GRAPH_DEPTH)
                    .unwrap_or_else(|| "depth32float".to_string()),
            ),
            vec!["surface".to_string()],
        ),
        RenderGraphAction::FrameWide => (
            "internal:frame",
            vec![ShaderStageCapture {
                stage: "compute".to_string(),
                file: "internal:frame".to_string(),
                entry_point: "main".to_string(),
            }],
            false,
            false,
            None,
            Vec::new(),
        ),
        RenderGraphAction::RenderingChainPass(_) | RenderGraphAction::AppendedPass(_) => (
            "internal:pass",
            vec![ShaderStageCapture {
                stage: "fragment".to_string(),
                file: "internal:pass".to_string(),
                entry_point: "fs_main".to_string(),
            }],
            false,
            false,
            None,
            Vec::new(),
        ),
    };
    let pipeline = PipelineCapture {
        blend,
        depth_write,
        depth_compare: if depth_format.is_some() {
            "less_equal"
        } else {
            "always"
        }
        .to_string(),
        cull_mode: "back".to_string(),
        topology: "triangle_list".to_string(),
        color_formats,
        depth_format,
        sample_count: 1,
    };
    (
        ShaderCapture {
            asset_path: asset_path.to_string(),
            stages,
        },
        pipeline,
    )
}

fn traced_stages(raygen: &str, miss: &str, closest_hit: &str) -> Vec<ShaderStageCapture> {
    vec![
        ShaderStageCapture {
            stage: "raygen".to_string(),
            file: format!("res/shaders/raytracing/{raygen}"),
            entry_point: "main".to_string(),
        },
        ShaderStageCapture {
            stage: "miss".to_string(),
            file: format!("res/shaders/raytracing/{miss}"),
            entry_point: "main".to_string(),
        },
        ShaderStageCapture {
            stage: "closest_hit".to_string(),
            file: format!("res/shaders/raytracing/{closest_hit}"),
            entry_point: "main".to_string(),
        },
    ]
}

fn build_attachments(
    resolution: &RenderGraphResolution,
    node: &ResolvedNode,
    action: RenderGraphAction,
    plan: Option<&PassPlan<'_>>,
    draw: &SurfaceDraw<'_>,
    target: &SurfaceTarget,
) -> Vec<AttachmentCapture> {
    let mut attachments = Vec::new();
    if let Some(plan) = plan {
        let clear = plan.clears();
        for output in plan.outputs() {
            let (target_label, target_resource) = match output {
                PassOutput::Surface => ("surface".to_string(), GRAPH_SURFACE.to_string()),
                PassOutput::Offscreen(name) => ((*name).to_string(), format!("offscreen.{name}")),
            };
            if resolution
                .resources
                .iter()
                .all(|resource| resource.resource.name != target_resource)
            {
                attachments.push(AttachmentCapture {
                    target: target_label,
                    load_op: if clear { "clear" } else { "load" }.to_string(),
                    store_op: "store".to_string(),
                    clear_value: clear.then_some(draw.frame.background),
                });
                continue;
            }
            attachments.push(AttachmentCapture {
                target: target_label,
                load_op: if clear { "clear" } else { "load" }.to_string(),
                store_op: "store".to_string(),
                clear_value: clear.then_some(draw.frame.background),
            });
        }
        let pass_kind = plan_outputs_kind(plan);
        if matches!(pass_kind, PassKind::Geometry | PassKind::Sky) && !attachments.is_empty() {
            attachments.push(AttachmentCapture {
                target: "gbuffer.depth".to_string(),
                load_op: if clear && !target.gbuffer_prepass_ran {
                    "clear"
                } else {
                    "load"
                }
                .to_string(),
                store_op: "store".to_string(),
                clear_value: None,
            });
        }
        return attachments;
    }
    for write in &node.write_resource_names {
        let is_buffer = resolution
            .resources
            .iter()
            .find(|resource| resource.resource.name == *write)
            .is_some_and(|resource| resource.resource.kind == RenderGraphResourceKind::Buffer);
        attachments.push(AttachmentCapture {
            target: write.clone(),
            load_op: if is_buffer { "none" } else { "load" }.to_string(),
            store_op: "store".to_string(),
            clear_value: None,
        });
    }
    if attachments.is_empty() {
        attachments.push(AttachmentCapture {
            target: node.name.clone(),
            load_op: "none".to_string(),
            store_op: "store".to_string(),
            clear_value: None,
        });
    }
    let _ = action;
    attachments
}

fn plan_outputs_kind(plan: &PassPlan<'_>) -> PassKind {
    match plan {
        PassPlan::Geometry { .. } => PassKind::Geometry,
        PassPlan::Fullscreen { .. } => PassKind::Fullscreen,
    }
}

fn build_bindings(
    resolution: &RenderGraphResolution,
    node: &ResolvedNode,
    action: RenderGraphAction,
    resolved: Option<&ResolvedPass>,
    renderer_shader: Option<&RendererShader>,
) -> Vec<BindingCapture> {
    let mut bindings = Vec::new();
    let is_render_pass = matches!(
        action,
        RenderGraphAction::RenderingChainPass(_) | RenderGraphAction::AppendedPass(_)
    );
    let is_traced = matches!(
        action,
        RenderGraphAction::ProviderShadows
            | RenderGraphAction::ProviderReflections
            | RenderGraphAction::ProviderIndirect
    );
    let visibility = if is_render_pass {
        "vertex_fragment"
    } else if is_traced {
        "raygen|closest_hit"
    } else if matches!(
        action,
        RenderGraphAction::OverlayAndUi | RenderGraphAction::GBufferDebugView
    ) {
        "vertex_fragment"
    } else {
        "compute"
    };
    if is_render_pass {
        bindings.push(binding(
            0,
            0,
            "uniform",
            visibility,
            None,
            "engine parameters",
        ));
        bindings.push(binding(
            1,
            0,
            "uniform",
            visibility,
            None,
            "camera parameters",
        ));
        if resolved.is_some_and(|pass| !pass.parameters.is_empty()) {
            bindings.push(binding(
                2,
                0,
                "uniform",
                visibility,
                resolved.map(|pass| pass.parameters.len() as u64 * 16),
                "pass parameters",
            ));
        }
        if let (Some(renderer_shader), Some(resolved)) = (renderer_shader, resolved) {
            for (slot_name, input) in &resolved.inputs {
                let graph_resource = graph_resource_name_for_input(input);
                let (binding_index, sampler_binding) = renderer_shader
                    .texture_slots
                    .get(slot_name)
                    .map(|slot| (slot.texture_binding, Some(slot.sampler_binding)))
                    .unwrap_or((0, None));
                let is_declared = node.read_resource_names.contains(&graph_resource)
                    || node.write_resource_names.contains(&graph_resource)
                    || graph_resource == GRAPH_SURFACE;
                bindings.push(BindingCapture {
                    group: 3,
                    binding: binding_index,
                    kind: "sampled_texture".to_string(),
                    visibility: "fragment".to_string(),
                    size: resource_bytes(resolution, &graph_resource),
                    binds: if is_declared {
                        graph_resource.clone()
                    } else {
                        format!("texture:{input}")
                    },
                    graph_resource: is_declared.then_some(graph_resource),
                    descriptor_layout: None,
                });
                if let Some(sampler_binding) = sampler_binding {
                    bindings.push(binding(
                        3,
                        sampler_binding,
                        "sampler",
                        "fragment",
                        None,
                        "pass sampler",
                    ));
                }
            }
            for texture in resolved.textures.values() {
                bindings.push(binding(
                    3,
                    0,
                    "sampled_texture",
                    "fragment",
                    None,
                    format!("texture asset {}", texture.0),
                ));
            }
        }
    } else if is_traced {
        for (binding_index, kind, binds) in [
            (
                0u32,
                "acceleration_structure",
                "engine acceleration structures",
            ),
            (7, "uniform", "engine frame block"),
            (9, "uniform", "engine view block"),
        ] {
            bindings.push(BindingCapture {
                group: 0,
                binding: binding_index,
                kind: kind.to_string(),
                visibility: visibility.to_string(),
                size: None,
                binds: binds.to_string(),
                graph_resource: None,
                descriptor_layout: Some(
                    "vk::DescriptorSetLayout (raw Vulkan traced pass)".to_string(),
                ),
            });
        }
    }

    let mut graph_resources: BTreeSet<String> = BTreeSet::new();
    for resource in node
        .read_resource_names
        .iter()
        .chain(node.write_resource_names.iter())
    {
        if bindings
            .iter()
            .any(|binding| binding.graph_resource.as_deref() == Some(resource.as_str()))
        {
            continue;
        }
        if !graph_resources.insert(resource.clone()) {
            continue;
        }
        let is_buffer = resolution
            .resources
            .iter()
            .find(|entry| entry.resource.name == *resource)
            .is_some_and(|entry| entry.resource.kind == RenderGraphResourceKind::Buffer);
        let kind = if is_buffer {
            "storage"
        } else {
            "sampled_texture"
        };
        let (group, binding_index) = if is_render_pass {
            (3, 8 + bindings.len() as u32)
        } else if is_traced {
            (0, 1 + bindings.len() as u32)
        } else {
            (0, bindings.len() as u32)
        };
        bindings.push(BindingCapture {
            group,
            binding: binding_index,
            kind: kind.to_string(),
            visibility: visibility.to_string(),
            size: resource_bytes(resolution, resource),
            binds: resource.clone(),
            graph_resource: Some(resource.clone()),
            descriptor_layout: is_traced
                .then(|| "vk::DescriptorSetLayout (raw Vulkan traced pass)".to_string()),
        });
    }
    if bindings.is_empty() {
        bindings.push(binding(
            0,
            0,
            "uniform",
            visibility,
            None,
            "engine parameters",
        ));
    }
    bindings
}

fn binding(
    group: u32,
    binding: u32,
    kind: &str,
    visibility: &str,
    size: Option<u64>,
    binds: impl Into<String>,
) -> BindingCapture {
    BindingCapture {
        group,
        binding,
        kind: kind.to_string(),
        visibility: visibility.to_string(),
        size,
        binds: binds.into(),
        graph_resource: None,
        descriptor_layout: None,
    }
}

fn graph_resource_name_for_input(input: &str) -> String {
    if input == DEPTH_INPUT {
        GRAPH_DEPTH.to_string()
    } else if input.starts_with(pill_renderer_api::GBUFFER_PREFIX) {
        input.to_string()
    } else {
        format!("offscreen.{input}")
    }
}

fn resource_format(resolution: &RenderGraphResolution, name: &str) -> Option<String> {
    resolution
        .resources
        .iter()
        .find(|resource| resource.resource.name == name)
        .map(|resource| resource.resource.format.clone())
}

fn resource_bytes(resolution: &RenderGraphResolution, name: &str) -> Option<u64> {
    resolution
        .resources
        .iter()
        .find(|resource| resource.resource.name == name)
        .map(|resource| resource.resource.bytes)
}

fn build_work(
    action: RenderGraphAction,
    plan: Option<&PassPlan<'_>>,
    draw: &SurfaceDraw<'_>,
    size: (u32, u32),
    settings: pill_renderer_api::RayTracingSettings,
) -> WorkCapture {
    if let Some(plan) = plan {
        let draws = plan.draw_count() as u64;
        let (ranges, instances, materials) = match plan {
            PassPlan::Geometry { ranges, .. } => {
                let captured_ranges: Vec<DrawRangeCapture> = ranges
                    .iter()
                    .map(|range| DrawRangeCapture {
                        start: range.queue_range.start,
                        end: range.queue_range.end,
                        uses_own_pipeline: range.uses_own_pipeline,
                    })
                    .collect();
                let mut instance_count = 0u64;
                let mut material_keys = BTreeSet::new();
                for range in ranges {
                    let start = range.queue_range.start as usize;
                    let end = (range.queue_range.end as usize).min(draw.render_queue.len());
                    if start < end {
                        instance_count += (end - start) as u64;
                        for item in &draw.render_queue[start..end] {
                            material_keys.insert(format!("{:?}", item.material));
                        }
                    }
                }
                (
                    captured_ranges,
                    Some(instance_count),
                    Some(material_keys.len() as u64),
                )
            }
            PassPlan::Fullscreen { .. } => (Vec::new(), Some(1), Some(1)),
        };
        return WorkCapture {
            draws: Some(draws),
            instances,
            materials,
            draw_ranges: ranges,
            dispatch: None,
            trace_size: None,
            rays_per_pixel: None,
        };
    }
    match action {
        RenderGraphAction::GBufferPrepass => {
            let total = draw.render_queue.len() as u64;
            let ranges = if total == 0 {
                Vec::new()
            } else {
                vec![DrawRangeCapture {
                    start: 0,
                    end: draw.render_queue.len() as u32,
                    uses_own_pipeline: true,
                }]
            };
            WorkCapture {
                draws: Some(ranges.len() as u64),
                instances: Some(total),
                materials: None,
                draw_ranges: ranges,
                dispatch: None,
                trace_size: None,
                rays_per_pixel: None,
            }
        }
        RenderGraphAction::GBufferPack
        | RenderGraphAction::TemporalAccumulation
        | RenderGraphAction::SpatialFilter => WorkCapture {
            draws: None,
            instances: None,
            materials: None,
            draw_ranges: Vec::new(),
            dispatch: Some([size.0.div_ceil(8).max(1), size.1.div_ceil(8).max(1), 1]),
            trace_size: None,
            rays_per_pixel: None,
        },
        RenderGraphAction::ProviderShadows => WorkCapture {
            draws: None,
            instances: None,
            materials: None,
            draw_ranges: Vec::new(),
            dispatch: None,
            trace_size: Some([size.0, size.1]),
            rays_per_pixel: Some(settings.shadow_rays_per_light),
        },
        RenderGraphAction::ProviderReflections => WorkCapture {
            draws: None,
            instances: None,
            materials: None,
            draw_ranges: Vec::new(),
            dispatch: None,
            trace_size: Some([size.0, size.1]),
            rays_per_pixel: Some(settings.reflection_rays_per_pixel),
        },
        RenderGraphAction::ProviderIndirect => WorkCapture {
            draws: None,
            instances: None,
            materials: None,
            draw_ranges: Vec::new(),
            dispatch: None,
            trace_size: Some([size.0, size.1]),
            rays_per_pixel: Some(settings.indirect_rays_per_pixel),
        },
        RenderGraphAction::GBufferDebugView | RenderGraphAction::OverlayAndUi => WorkCapture {
            draws: Some(1),
            instances: Some(1),
            materials: None,
            draw_ranges: Vec::new(),
            dispatch: None,
            trace_size: None,
            rays_per_pixel: None,
        },
        RenderGraphAction::FrameWide
        | RenderGraphAction::RenderingChainPass(_)
        | RenderGraphAction::AppendedPass(_) => WorkCapture::default(),
    }
}

fn gpu_cost(
    state: &SharedGpuState,
    plan: Option<&PassPlan<'_>>,
    action: RenderGraphAction,
) -> (Option<f32>, Option<PipelineStatisticsCapture>) {
    let Some(profiler) = state.gpu_profiler.as_ref() else {
        return (None, None);
    };
    let label = plan.map(|plan| plan.label()).unwrap_or("");
    let gpu_ms = profiler
        .latest_section_timings()
        .iter()
        .find(|(name, _)| name == label)
        .map(|(_, milliseconds)| *milliseconds);
    let statistics = if matches!(action, RenderGraphAction::RenderingChainPass(_)) {
        profiler
            .latest_statistics()
            .first()
            .map(|statistics| PipelineStatisticsCapture {
                vertex_invocations: statistics.vertex_invocations,
                clipper_invocations: statistics.clipper_invocations,
                clipper_primitives_out: statistics.clipper_primitives_out,
                fragment_invocations: statistics.fragment_invocations,
            })
    } else {
        None
    };
    (gpu_ms, statistics)
}

fn build_resource_captures(
    target: &SurfaceTarget,
    resolution: &RenderGraphResolution,
) -> Vec<CapturedResource> {
    let mut resources: Vec<CapturedResource> = resolution
        .resources
        .iter()
        .map(|resource| {
            let declaration = &resource.resource;
            let name = declaration.name.clone();
            let is_external = declaration.external;
            let is_history = declaration.keeps_previous_frame
                || matches!(
                    name.as_str(),
                    "traced.gbuffer.previous"
                        | "traced.history_lengths"
                        | "traced.shadow_history"
                        | "traced.reflection_history"
                        | "traced.indirect_history"
                );
            let (label, usage, this_frame) = match name.as_str() {
                GRAPH_SURFACE => (
                    "swapchain image".to_string(),
                    "RENDER_ATTACHMENT".to_string(),
                    "external".to_string(),
                ),
                GRAPH_DEPTH => (
                    "depth_texture".to_string(),
                    "RENDER_ATTACHMENT|TEXTURE_BINDING".to_string(),
                    "reused".to_string(),
                ),
                GRAPH_GBUFFER_NORMALS => (
                    "gbuffer.normals".to_string(),
                    "RENDER_ATTACHMENT|TEXTURE_BINDING".to_string(),
                    if target.gbuffer_channels_created_this_frame {
                        "created"
                    } else {
                        "reused"
                    }
                    .to_string(),
                ),
                GRAPH_GBUFFER_MOTION => (
                    "gbuffer.motion".to_string(),
                    "RENDER_ATTACHMENT|TEXTURE_BINDING".to_string(),
                    if target.gbuffer_channels_created_this_frame {
                        "created"
                    } else {
                        "reused"
                    }
                    .to_string(),
                ),
                GRAPH_GBUFFER_INSTANCE => (
                    "gbuffer.instance".to_string(),
                    "RENDER_ATTACHMENT|TEXTURE_BINDING".to_string(),
                    if target.gbuffer_channels_created_this_frame {
                        "created"
                    } else {
                        "reused"
                    }
                    .to_string(),
                ),
                GRAPH_GBUFFER_GEOMETRY => (
                    "gbuffer_geometry".to_string(),
                    "STORAGE_BUFFER|COPY_SRC|COPY_DST".to_string(),
                    "reused".to_string(),
                ),
                GRAPH_GBUFFER_SURFACE => (
                    "gbuffer_surface".to_string(),
                    "STORAGE_BUFFER|COPY_SRC|COPY_DST".to_string(),
                    "reused".to_string(),
                ),
                GRAPH_GBUFFER_PREVIOUS => (
                    "gbuffer_previous".to_string(),
                    "STORAGE_BUFFER|COPY_SRC|COPY_DST".to_string(),
                    "reused".to_string(),
                ),
                GRAPH_SHADOW_MASK => (
                    "shadow_mask".to_string(),
                    "STORAGE_BUFFER|COPY_SRC|COPY_DST".to_string(),
                    "reused".to_string(),
                ),
                GRAPH_REFLECTION_COLOUR => (
                    "reflection_colour".to_string(),
                    "STORAGE_BUFFER|COPY_SRC|COPY_DST".to_string(),
                    "reused".to_string(),
                ),
                GRAPH_INDIRECT_DIFFUSE => (
                    "indirect_diffuse".to_string(),
                    "STORAGE_BUFFER|COPY_SRC|COPY_DST".to_string(),
                    "reused".to_string(),
                ),
                GRAPH_TEMPORAL_PARAMS => (
                    "temporal_params".to_string(),
                    "UNIFORM|COPY_DST".to_string(),
                    "reused".to_string(),
                ),
                _ if name.starts_with("offscreen.") => (
                    name.clone(),
                    "RENDER_ATTACHMENT|TEXTURE_BINDING".to_string(),
                    "reused".to_string(),
                ),
                _ if is_external => (
                    format!("{name} role binding"),
                    "STORAGE_BUFFER".to_string(),
                    "external".to_string(),
                ),
                _ => (
                    name.clone(),
                    if declaration.kind == RenderGraphResourceKind::Texture {
                        "TEXTURE_BINDING".to_string()
                    } else {
                        "STORAGE_BUFFER".to_string()
                    },
                    if is_external {
                        "external".to_string()
                    } else {
                        "reused".to_string()
                    },
                ),
            };
            let history = is_history.then(|| ResourceHistoryCapture {
                valid: target.temporal_size.is_some()
                    && !target.history_start_pending
                    && !target.history_resize_pending,
                last_reset_reason: target.last_history_reset_reason.clone(),
            });
            CapturedResource {
                name,
                label,
                usage,
                bytes: declaration.bytes,
                mip_levels: 1,
                layers: 1,
                this_frame,
                history,
            }
        })
        .collect();
    resources.sort_by(|left, right| left.name.cmp(&right.name));
    resources
}
