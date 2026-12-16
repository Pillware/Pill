//! The GPU side of one pass in the rendering chain.
//!
//! # Responsibilities
//!
//! - Hold what recording one pass needs: its pipeline, the bind groups for the
//!   parameter values and textures the pass carries itself, and two flags that
//!   say whether its shader reads the engine's or the camera's parameters.
//! - Build the pipeline for whichever shape the pass takes.
//! - Hand the pass's values and textures to the shared bind-group builder, so a
//!   pass and a material fill a shader's slots in the same way.
//!
//! # Design
//!
//! A pass is built when the rendering chain changes, not every frame: a game that swaps
//! its pipeline rebuilds it, while a scene that moves does not. One type covers
//! the three shapes a pass takes, told apart by [`PassKind`]:
//!
//! - A geometry pass draws meshes through its own shader. It uses the mesh and
//!   instance vertex layouts, the pass's cull mode, and a depth attachment it
//!   tests, writing to it unless the pass asked not to.
//! - A fullscreen pass draws three vertices with no vertex buffers, no depth
//!   test and no instance data, and reads what an earlier pass wrote. Every
//!   post-processing step the default pipeline declares has this shape, and
//!   this is the shape whose passes carry their own parameters and read
//!   earlier passes' pictures.
//! - A sky draws the same triangle. Its shader puts it at the far plane, and
//!   it is tested against the depth the geometry passes wrote (less-or-equal,
//!   without writing), so it draws only where no mesh did.
//!
//! A geometry pass reaches the frame through the mesh path like any other
//! drawable: the rendering chain resolves it into a [`ResolvedPass`] and the renderer
//! records it with this pipeline. A geometry pass that names no shader has no
//! type here: it draws through each material's own pipeline.

// Standard library
use std::collections::{HashMap, HashSet};

// External crates
use pill_core::telemetry::telemetry_target;
use pill_core::warn;
use pill_renderer_api::DEPTH_INPUT;

// Current crate
use crate::{
    assets::Shader,
    error::{try_run_gpu_work_capturing_errors, ErrorContext, RendererError, Result},
    frame::{CullMode, PassKind, ResolvedPass},
    resources::{
        check_slot_shape,
        shader_bindings::{shader_bind_groups, ShaderBindGroups},
        RendererMesh, RendererResourceStorage, RendererShader, RendererTexture,
        RendererTextureHandle, Vertex,
    },
    Instance,
};

// =============================================================================
// RendererPass
// =============================================================================

/// One pass of the rendering chain, in the shape its [`PassKind`] asks for: a geometry
/// pass drawing instances through its own shader, a fullscreen pass, or the
/// sky.
pub struct RendererPass {
    /// Name of the pass this pipeline was built for.
    pub name: String,
    /// Pipeline a draw of this pass binds.
    pub pipeline: wgpu::RenderPipeline,
    /// Whether the pass's shader reads the engine's parameters.
    pub reads_engine_parameters: bool,
    /// Whether the pass's shader reads the camera's parameters.
    pub reads_camera_parameters: bool,
    /// The pass's own parameter values, for a shader that declares parameter
    /// slots. `None` when the shader declares none.
    pub parameters_bind_group: Option<wgpu::BindGroup>,
    /// The textures the pass samples, for a shader that declares texture
    /// slots. `None` when the shader declares none.
    pub textures_bind_group: Option<wgpu::BindGroup>,
}

impl RendererPass {
    /// Builds the pipeline, the bind groups and the flags a pass draws with.
    ///
    /// `shader` is the cooked source: the WGSL generated from the shader's HLSL,
    /// which the pipeline's modules are created from. `renderer_shader` is the
    /// GPU shader built from that source, and the bind groups are created
    /// against its group layouts. `target_formats` holds one format per output
    /// the pass writes, in the order the shader declares them.
    /// `offscreen_targets` holds the texture created for each offscreen target
    /// name in the rendering chain, and `depth_texture` is the renderer's own depth
    /// buffer. `declared_target_names` names the targets the passes before this one
    /// declared, which are the only ones this pass may read.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::Other`] when wgpu refuses the pipeline, or when
    /// a texture slot cannot be resolved; a pass input that no earlier pass
    /// writes is one case of that. It also returns it when a shader declares
    /// slots and has no layout for them.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        rendering_resource_storage: &RendererResourceStorage,
        engine_bind_group_layout: &wgpu::BindGroupLayout,
        camera_bind_group_layout: &wgpu::BindGroupLayout,
        resolved_pass: &ResolvedPass,
        shader: &Shader,
        renderer_shader: &RendererShader,
        target_formats: &[wgpu::TextureFormat],
        depth_format: wgpu::TextureFormat,
        offscreen_targets: &HashMap<String, RendererTexture>,
        depth_texture: &RendererTexture,
        textures: &[(String, RendererTextureHandle)],
        declared_target_names: &HashSet<String>,
    ) -> Result<Self> {
        // Step 1: Create the shader modules and the pipeline layout.
        let vertex_shader_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pass_vertex_shader"),
            source: wgpu::ShaderSource::Wgsl(shader.vertex_wgsl.as_str().into()),
        });
        let fragment_shader_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pass_fragment_shader"),
            source: wgpu::ShaderSource::Wgsl(shader.fragment_wgsl.as_str().into()),
        });

        // A pass may declare no parameters or no textures, and still has to
        // fill its slot in the pipeline layout. Every shader in the engine puts
        // its parameters at group 2 and its texture inputs at group 3, so a
        // missing group is padded with an empty layout here. That way a shader
        // never has to declare slots it does not use.
        let empty_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("pass_empty_bind_group_layout"),
                entries: &[],
            });
        let parameters_bind_group_layout = renderer_shader
            .parameters_bind_group_layout
            .as_ref()
            .unwrap_or(&empty_bind_group_layout);
        let textures_bind_group_layout = renderer_shader
            .textures_bind_group_layout
            .as_ref()
            .unwrap_or(&empty_bind_group_layout);

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(&format!("{}_pipeline_layout", resolved_pass.name)),
            bind_group_layouts: &[
                Some(engine_bind_group_layout),
                Some(camera_bind_group_layout),
                Some(parameters_bind_group_layout),
                Some(textures_bind_group_layout),
            ],
            immediate_size: 0,
        });

        // Step 2: Set up the state that follows the pass's kind: its vertex
        // layouts, its culling and its depth attachment.
        //
        // A pipeline is built for the format of the target the pass writes, not
        // for the surface. A lit frame is drawn into a half-float target, and a
        // pass that writes the surface writes the swapchain's format, so one
        // pipeline cannot serve both. The vertex layout follows the kind too:
        // the mesh and instance layouts for geometry, and no buffers at all for
        // a fullscreen triangle, which takes its corners from `SV_VertexID`.
        let vertex_layouts: Vec<wgpu::VertexBufferLayout> = match resolved_pass.settings.kind {
            PassKind::Geometry => vec![
                RendererMesh::vertex_buffer_layout(),
                Instance::vertex_buffer_layout(),
            ],
            PassKind::Fullscreen | PassKind::Sky => Vec::new(),
        };
        let (cull_mode, depth_stencil) = match resolved_pass.settings.kind {
            PassKind::Geometry => (
                match resolved_pass.settings.cull {
                    CullMode::Back => Some(wgpu::Face::Back),
                    CullMode::Front => Some(wgpu::Face::Front),
                    CullMode::None => None,
                },
                Some(wgpu::DepthStencilState {
                    format: depth_format,
                    // A translucent pass reads depth without writing it, so the
                    // draws that come after it are not hidden by it.
                    depth_write_enabled: Some(resolved_pass.settings.depth_write),
                    // After the G-buffer prepass wrote this surface's depth, a
                    // covered forward draw passes at equal depth; before it, the
                    // buffer is cleared, so the same test only lets new pixels in.
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
            ),
            // No depth test: a fullscreen pass overwrites every pixel it
            // covers, and the depth an earlier pass left describes other
            // geometry, so testing against it would reject the wrong pixels.
            PassKind::Fullscreen => (None, None),
            // Tested but never written: the triangle sits at the far plane
            // (depth 1.0), so less-or-equal lets it through exactly where the
            // depth buffer still holds its cleared 1.0 - the pixels no mesh
            // drew.
            PassKind::Sky => (
                None,
                Some(wgpu::DepthStencilState {
                    format: depth_format,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
            ),
        };

        // Step 3: Create one colour target per output the pass writes, then
        // build its pipeline.
        //
        // Each target takes the format the rendering chain resolved for it, blended if
        // the pass asked for blending.
        let color_targets: Vec<Option<wgpu::ColorTargetState>> = target_formats
            .iter()
            .map(|format| {
                Some(wgpu::ColorTargetState {
                    format: *format,
                    blend: Some(if resolved_pass.settings.blend {
                        wgpu::BlendState::ALPHA_BLENDING
                    } else {
                        wgpu::BlendState::REPLACE
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })
            })
            .collect();

        // The pipeline build is captured instead of left to wgpu's
        // uncaptured-error handler. When the driver refuses a pipeline - a
        // shader whose entry points do not match the pass's kind, for example -
        // the error becomes this pass's reason for not being drawn.
        let pipeline = try_run_gpu_work_capturing_errors(device, || {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(&format!("{}_pipeline", resolved_pass.name)),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &vertex_shader_module,
                    entry_point: Some("vs_main"),
                    buffers: &vertex_layouts.into_iter().map(Some).collect::<Vec<_>>(),
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &fragment_shader_module,
                    entry_point: Some("fs_main"),
                    targets: &color_targets,
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    strip_index_format: None,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    conservative: false,
                    unclipped_depth: false,
                },
                depth_stencil,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        })
        .map_err(|detail| RendererError::Other { detail })?;

        // Step 4: Build the pass's own bind groups.
        //
        // They come from the same function a material's groups do. All a pass
        // adds is where an input slot reads from.
        //
        // An input is a picture an earlier pass wrote, so a name no pass
        // produces means the rendering chain cannot draw. Failing here names the pass and
        // the missing target, instead of binding the default texture and
        // quietly showing a flat frame.
        let ShaderBindGroups {
            parameters: parameters_bind_group,
            textures: textures_bind_group,
            ..
        } = shader_bind_groups(
            device,
            queue,
            rendering_resource_storage,
            &format!("pass {}", resolved_pass.name),
            renderer_shader,
            &resolved_pass.parameters,
            textures,
            |slot_name, slot| {
                let Some(target_name) = resolved_pass.inputs.get(slot_name) else {
                    return Ok(None);
                };
                // Depth is not an offscreen colour target, but a pass names it
                // the same way: as something an earlier pass left behind. It is
                // read through the depth buffer's own sampler, which is a plain
                // read sampler, not a comparison one.
                if target_name == DEPTH_INPUT {
                    return Ok(Some((&depth_texture.texture_view, &depth_texture.sampler)));
                }
                // The target map holds every offscreen target the rendering chain
                // declares, so it cannot tell an earlier pass's output from
                // this pass's own or a later pass's. `declared_target_names` holds
                // only what the passes before this one wrote, and a target
                // outside it has not been drawn into yet.
                if !declared_target_names.contains(target_name.as_str()) {
                    return Err(RendererError::Other {
                        detail: format!(
                            "pass {} reads `{target_name}`, which no earlier pass writes",
                            resolved_pass.name
                        ),
                    });
                }
                let texture = offscreen_targets.get(target_name).context(format!(
                    "pass {} reads `{target_name}`, which no earlier pass writes",
                    resolved_pass.name
                ))?;
                check_slot_shape(
                    &format!("pass {}", resolved_pass.name),
                    slot_name,
                    slot.kind,
                    texture,
                )?;
                Ok(Some((&texture.texture_view, &texture.sampler)))
            },
        )?;

        // A name the shader has no slot for is a typo, or a name left behind in
        // the pass document after its shader changed. Saying so is the
        // difference between a pass that is missing a texture and one whose
        // author believes it bound it.
        for slot_name in resolved_pass.inputs.keys() {
            if !renderer_shader.texture_slots.contains_key(slot_name) {
                warn!(
                    target: telemetry_target::RENDERING,
                    pass = resolved_pass.name.as_str(),
                    slot = %slot_name,
                    "pass names an input its shader has no slot for"
                );
            }
        }
        for (slot_name, _texture_handle) in textures {
            if !renderer_shader.texture_slots.contains_key(slot_name) {
                warn!(
                    target: telemetry_target::RENDERING,
                    pass = resolved_pass.name.as_str(),
                    slot = %slot_name,
                    "pass binds a texture its shader has no slot for"
                );
            }
        }

        Ok(Self {
            name: resolved_pass.name.clone(),
            pipeline,
            reads_engine_parameters: renderer_shader.reads_engine_parameters,
            reads_camera_parameters: renderer_shader.reads_camera_parameters,
            parameters_bind_group,
            textures_bind_group,
        })
    }
}
