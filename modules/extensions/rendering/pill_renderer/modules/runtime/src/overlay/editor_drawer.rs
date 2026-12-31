//! The overlay's editor drawer: the selection outline's mask and edge, the
//! scene grid and the scene icons, drawn on the surfaces the frame marks as
//! editor views.
//!
//! # Responsibilities
//!
//! - Build the outline, grid and icon pipelines, their bind groups and buffers
//!   ([`EditorDrawer::new`]).
//! - Prepare one surface's editor chrome: record the outline mask pass, write
//!   the outline and grid uniforms, upload the icon vertex buffers and log the
//!   icon counts ([`EditorDrawer::prepare`]).
//! - Draw the chrome in the overlay's one pass, under and over the debug
//!   drawer: the grid and outline edge before it ([`EditorDrawer::draw_under`]),
//!   the scene icons after it ([`EditorDrawer::draw_over`]).
//! - Own the per-surface outline targets ([`OverlayTargets`]) and the icon
//!   sheet upload ([`EditorDrawer::set_icon_sheet`]).
//!
//! # Design
//!
//! The grid and the outline's edge pass sit at bind group 1, beside the
//! camera's terms at group 0; the icons sample the editor's sheet at group 1
//! too. The outline mask is a surface-sized texture the edge pass reads texel
//! by texel, so its targets are made per surface and follow a resize.

// Standard library
use std::collections::BTreeMap;
use std::ops::Range;

// External crates
use pill_core::math::Matrix4f;
use pill_core::telemetry::telemetry_target;
use pill_renderer_api::editor::icons::{IconQuad, IconShape};
use pill_renderer_api::HiddenLook;
use pill_rendering_core::scene::SceneData;
use pill_ui_frame::UiTexture;

// Current crate
use super::{
    attributes, create_depth_state, create_pipeline, set_viewport, OverlayFrame,
    PipelineDescription,
};
use crate::assets::MeshVertex;
use crate::components::RenderViewport;
use crate::drawers::mesh_drawer::draw_mesh_runs;
use crate::frame::RenderFrame;
use crate::gpu::layout_entries::{float_texture_entry, sampler_entry, uniform_buffer_entry};
use crate::gpu::sampler::clamp_sampler;
use crate::gpu::stream_buffer::StreamBuffer;
use crate::gpu::texture::{create_texture_with_view, upload_rgba8_texture};
use crate::gpu::uniform_buffer::create_uniform_buffer;
use crate::resources::Vertex;
use crate::wgsl::camera_shader_source;
use crate::Instance;

// =============================================================================
// Constants
// =============================================================================

/// Width of a selection outline, in pixels.
const OUTLINE_WIDTH: f32 = 2.0;
/// Format of the outline mask.
const OUTLINE_MASK_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;
/// Which entry of a texture coordinate list each corner of a point quad takes.
///
/// The list runs top-left, top-right, bottom-right, bottom-left. `point_quad`
/// returns its corners from the bottom up, because clip space's y points up:
/// bottom-left, bottom-right, top-right, bottom-left, top-right, top-left.
const ICON_QUAD_CORNER_INDICES: [usize; 6] = [3, 2, 1, 3, 1, 0];
/// How far past the icon's own size its quad reaches, in pixels, so the sheet's
/// edge texels are not clipped by the sampling.
const ICON_FEATHER: f32 = 0.5;

// =============================================================================
// Vertex and Uniform Types
// =============================================================================

/// The outline uniform: colour, and the width in `width_and_padding[0]`.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct OutlineParameters {
    color: [f32; 4],
    width_and_padding: [f32; 4],
}

/// The grid uniform: the finest level's floor in `cell_size[0]` and the line
/// width in pixels in `cell_size[1]`, the drawing region in `viewport`, in
/// pixels, and the line colour in `colour`. The
/// fragment shader turns each pixel back into a clip-space ray through that
/// region and picks its cell level from the ray's screen density.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct GridParameters {
    cell_size: [f32; 4],
    viewport: [f32; 4],
    colour: [f32; 4],
}

/// One corner of a scene icon's quad after projection: the spot on the icon
/// sheet it samples and the style it is drawn in.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct IconVertex {
    clip_position: [f32; 4],
    uv: [f32; 2],
    tint: [f32; 4],
    /// The style: `x` the brightness, `y` the shape (`0` a sheet cell, `1` the
    /// plain dot).
    style_parameters: [f32; 4],
}

// =============================================================================
// Overlay Targets
// =============================================================================

/// The targets one surface's overlay draws into.
///
/// Owned by the surface they are sized to, beside its depth buffer and
/// offscreen targets, and rebuilt with them on a resize. An outline mask is a
/// surface-sized GPU object like any other; a cache keyed by size would make
/// two surfaces share one and evict each other's.
pub(crate) struct OverlayTargets {
    /// The silhouettes of the outlined meshes, drawn here and read by the edge
    /// pass.
    mask_view: wgpu::TextureView,
    outline_bind_group: wgpu::BindGroup,
}

// =============================================================================
// Prepared Editor Draw
// =============================================================================

/// One surface's editor-draw inputs, as [`EditorDrawer::prepare`] takes them.
pub(crate) struct EditorDrawInputs<'a, 'b> {
    /// The overlay targets the outline mask is drawn into.
    pub overlay_targets: &'a OverlayTargets,
    /// The surface's frame as the overlay sees it.
    pub overlay_frame: &'a OverlayFrame<'b>,
    pub outlined_slots: &'a [u32],
    /// The scene grid's finest level floor, when the surface draws one.
    pub grid_cell_size: Option<f32>,
    /// The scene grid's line colour, in linear channels; its alpha scales the
    /// line opacity.
    pub grid_colour: [f32; 4],
    /// The scene grid's line width, in pixels.
    pub grid_line_width: f32,
}

/// What one surface's editor chrome needs when the overlay's pass opens.
pub(crate) struct PreparedEditorDraw {
    draws_grid: bool,
    draws_outline: bool,
    icon_tested: Option<(wgpu::Buffer, u32)>,
    icon_dimmed: Option<(wgpu::Buffer, u32)>,
}

impl PreparedEditorDraw {
    /// Whether this surface drew no editor chrome at all.
    pub(crate) fn is_empty(&self) -> bool {
        !self.draws_grid
            && !self.draws_outline
            && self.icon_tested.is_none()
            && self.icon_dimmed.is_none()
    }
}

// =============================================================================
// Editor Drawer
// =============================================================================

/// The editor chrome's pipelines, bind groups and buffers.
pub(crate) struct EditorDrawer {
    icon_tested_pipeline: wgpu::RenderPipeline,
    icon_dimmed_pipeline: wgpu::RenderPipeline,
    outline_edge_pipeline: wgpu::RenderPipeline,
    outline_mask_pipeline: wgpu::RenderPipeline,
    grid_pipeline: wgpu::RenderPipeline,
    grid_parameters_buffer: wgpu::Buffer,
    grid_bind_group: wgpu::BindGroup,
    outline_bind_group_layout: wgpu::BindGroupLayout,
    outline_parameters_buffer: wgpu::Buffer,
    icon_bind_group_layout: wgpu::BindGroupLayout,
    icon_sampler: wgpu::Sampler,
    /// The icon sheet this renderer has uploaded: the revision it holds and the
    /// bind group that reads it. A renderer built after an editor published the
    /// sheet uploads it on its first frame; one that already holds the revision
    /// uploads nothing.
    icon_sheet: Option<(u64, wgpu::BindGroup)>,
    /// The icon counts each surface last reported, so a surface's log carries a
    /// change of its own counts rather than every frame of every surface.
    last_logged_icon_counts: BTreeMap<i32, (u32, u32)>,
    icon_tested_buffer: StreamBuffer,
    icon_dimmed_buffer: StreamBuffer,
}

impl EditorDrawer {
    /// Creates the outline, grid and icon pipelines, their bind groups and
    /// buffers.
    ///
    /// `color_format` is the format of the surface the overlay draws into, and
    /// `depth_format` is the format of the depth buffer the scene's geometry
    /// writes. Every pipeline that reads the camera binds
    /// `camera_bind_group_layout` at group 0.
    pub(crate) fn new(
        device: &wgpu::Device,
        color_format: wgpu::TextureFormat,
        depth_format: wgpu::TextureFormat,
        camera_bind_group_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        // Step 1: Create the shader modules the editor drawer's pipelines use.
        let icon_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("overlay_editor_icons"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../res/shaders/overlay/editor_icons.wgsl").into(),
            ),
        });
        let outline_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("overlay_editor_outlines"),
            source: wgpu::ShaderSource::Wgsl(
                camera_shader_source(include_str!(
                    "../../res/shaders/overlay/editor_outlines.wgsl"
                ))
                .into(),
            ),
        });
        let grid_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("overlay_editor_grid"),
            source: wgpu::ShaderSource::Wgsl(
                camera_shader_source(include_str!("../../res/shaders/overlay/editor_grid.wgsl"))
                    .into(),
            ),
        });

        // Step 2: Create the bind group layouts and the uniform buffers and
        // groups behind them.
        // The outline edge pass reads the mask texel by texel.
        let outline_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("overlay_outline"),
                entries: &[
                    float_texture_entry(0, wgpu::ShaderStages::FRAGMENT, false),
                    uniform_buffer_entry(1, wgpu::ShaderStages::FRAGMENT),
                ],
            });
        let outline_parameters_buffer = create_uniform_buffer(
            device,
            "overlay_outline",
            std::mem::size_of::<OutlineParameters>() as u64,
        );

        // The grid's own uniform: the cell size and the drawing region, so
        // one fullscreen triangle can turn any pixel into a world ray.
        let grid_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("overlay_grid"),
                entries: &[uniform_buffer_entry(0, wgpu::ShaderStages::FRAGMENT)],
            });
        let grid_parameters_buffer = create_uniform_buffer(
            device,
            "overlay_grid",
            std::mem::size_of::<GridParameters>() as u64,
        );
        let grid_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("overlay_grid"),
            layout: &grid_bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: grid_parameters_buffer.as_entire_binding(),
            }],
        });

        // Step 3: Build the pipeline layouts, the vertex layouts and the render
        // states every pipeline shares.
        let pipeline_layout = |label: &str, groups: &[&wgpu::BindGroupLayout]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &groups.iter().map(|group| Some(*group)).collect::<Vec<_>>(),
                immediate_size: 0,
            })
        };
        let camera_pipeline_layout = pipeline_layout("overlay_camera", &[camera_bind_group_layout]);
        // The outline's edge pass reads its mask and uniform at group 1, beside
        // the camera terms the surface's other overlay draws share.
        let outline_pipeline_layout = pipeline_layout(
            "overlay_outline",
            &[camera_bind_group_layout, &outline_bind_group_layout],
        );
        let grid_pipeline_layout = pipeline_layout(
            "overlay_grid",
            &[camera_bind_group_layout, &grid_bind_group_layout],
        );
        // The icons sample the editor's sheet beside the camera's terms.
        let icon_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("overlay_icons"),
                entries: &[
                    float_texture_entry(0, wgpu::ShaderStages::FRAGMENT, true),
                    sampler_entry(1, wgpu::ShaderStages::FRAGMENT, true),
                ],
            });
        let icon_pipeline_layout = pipeline_layout(
            "overlay_icons",
            &[camera_bind_group_layout, &icon_bind_group_layout],
        );
        let icon_sampler = clamp_sampler(device, "overlay_icons", wgpu::FilterMode::Linear);

        let icon_vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<IconVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: attributes![0 => Float32x4, 1 => Float32x2, 2 => Float32x4, 3 => Float32x4],
        };
        // A mesh position, from the mesh's own vertex buffer, and the
        // instance's model rows from the rendering chain's instance buffer.
        let mesh_position_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<MeshVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: attributes![0 => Float32x3],
        };
        let mesh_vertex_layouts = [mesh_position_layout, Instance::vertex_buffer_layout()];

        let blended_color_target = Some(wgpu::ColorTargetState {
            format: color_format,
            blend: Some(wgpu::BlendState::ALPHA_BLENDING),
            write_mask: wgpu::ColorWrites::ALL,
        });
        let mask_color_target = Some(wgpu::ColorTargetState {
            format: OUTLINE_MASK_FORMAT,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        });
        let tested_depth_state =
            create_depth_state(depth_format, wgpu::CompareFunction::LessEqual, false);
        let on_top_depth_state =
            create_depth_state(depth_format, wgpu::CompareFunction::Always, false);
        // A drawing that shows through geometry is drawn only where the scene
        // is nearer than it is, which is exactly the pixels the scene covers.
        // The vertices carry a muted colour and the fragment shader drops every
        // other pixel.
        let dimmed_depth_state =
            create_depth_state(depth_format, wgpu::CompareFunction::Greater, false);
        // The grid is pinned to the far plane, so its own compare keeps it
        // behind the rendering chain's geometry and lets it show everywhere else.
        let grid_depth_state =
            create_depth_state(depth_format, wgpu::CompareFunction::LessEqual, false);
        let grid_color_target = blended_color_target.clone();

        // Step 4: Create one pipeline per editor draw the overlay records, then
        // the buffers it streams the vertices through.
        let icon_vertex_layouts = std::slice::from_ref(&icon_vertex_layout);
        let icon_tested_pipeline = create_pipeline(
            device,
            PipelineDescription {
                label: "overlay_icons_tested",
                pipeline_layout: &icon_pipeline_layout,
                shader_module: &icon_module,
                vertex_entry_point: "icon_vertex",
                fragment_entry_point: "icon_fragment",
                vertex_buffer_layouts: icon_vertex_layouts,
                topology: wgpu::PrimitiveTopology::TriangleList,
                color_target: blended_color_target.clone(),
                depth_stencil: Some(tested_depth_state.clone()),
            },
        );
        let icon_dimmed_pipeline = create_pipeline(
            device,
            PipelineDescription {
                label: "overlay_icons_dimmed",
                pipeline_layout: &icon_pipeline_layout,
                shader_module: &icon_module,
                vertex_entry_point: "icon_vertex",
                fragment_entry_point: "dimmed_icon_fragment",
                vertex_buffer_layouts: icon_vertex_layouts,
                topology: wgpu::PrimitiveTopology::TriangleList,
                color_target: blended_color_target.clone(),
                depth_stencil: Some(dimmed_depth_state.clone()),
            },
        );
        Self {
            icon_tested_pipeline,
            icon_dimmed_pipeline,
            icon_bind_group_layout,
            icon_sampler,
            icon_sheet: None,
            last_logged_icon_counts: BTreeMap::new(),
            icon_tested_buffer: StreamBuffer::new(
                "overlay_icons_tested",
                wgpu::BufferUsages::VERTEX,
            ),
            icon_dimmed_buffer: StreamBuffer::new(
                "overlay_icons_dimmed",
                wgpu::BufferUsages::VERTEX,
            ),
            outline_edge_pipeline: create_pipeline(
                device,
                PipelineDescription {
                    label: "overlay_outline_edge",
                    pipeline_layout: &outline_pipeline_layout,
                    shader_module: &outline_module,
                    vertex_entry_point: "fullscreen_vertex",
                    fragment_entry_point: "outline_fragment",
                    vertex_buffer_layouts: &[],
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    color_target: blended_color_target,
                    depth_stencil: Some(on_top_depth_state),
                },
            ),
            grid_pipeline: create_pipeline(
                device,
                PipelineDescription {
                    label: "overlay_grid",
                    pipeline_layout: &grid_pipeline_layout,
                    shader_module: &grid_module,
                    vertex_entry_point: "grid_vertex",
                    fragment_entry_point: "grid_fragment",
                    vertex_buffer_layouts: &[],
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    color_target: grid_color_target,
                    depth_stencil: Some(grid_depth_state),
                },
            ),
            outline_mask_pipeline: create_pipeline(
                device,
                PipelineDescription {
                    label: "overlay_outline_mask",
                    pipeline_layout: &camera_pipeline_layout,
                    shader_module: &outline_module,
                    vertex_entry_point: "mesh_mask_vertex",
                    fragment_entry_point: "mask_fragment",
                    vertex_buffer_layouts: &mesh_vertex_layouts[..],
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    color_target: mask_color_target,
                    depth_stencil: None,
                },
            ),
            grid_parameters_buffer,
            grid_bind_group,
            outline_bind_group_layout,
            outline_parameters_buffer,
        }
    }

    /// Creates the overlay targets for a surface `width` pixels wide and
    /// `height` pixels tall.
    ///
    /// They are made when the surface is attached or resized, so the overlay's
    /// targets follow the surface they are sized to rather than a cache keyed
    /// by size.
    pub(crate) fn new_targets(
        &self,
        device: &wgpu::Device,
        (width, height): (u32, u32),
    ) -> OverlayTargets {
        let width = width.max(1);
        let height = height.max(1);
        let (_, mask_view) = create_texture_with_view(
            device,
            "overlay_outline_mask",
            (width, height),
            OUTLINE_MASK_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let outline_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("overlay_outline"),
            layout: &self.outline_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&mask_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.outline_parameters_buffer.as_entire_binding(),
                },
            ],
        });
        OverlayTargets {
            mask_view,
            outline_bind_group,
        }
    }

    /// Uploads the editor's icon sheet when this renderer does not already hold
    /// its revision.
    ///
    /// A renderer built after an editor published the sheet holds nothing, so
    /// its first frame uploads the whole image; one that already holds the
    /// revision uploads nothing. That is the same revision contract the UI
    /// painter applies to the textures a frame carries.
    pub(crate) fn set_icon_sheet(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        icon_sheet: &UiTexture,
    ) {
        if self
            .icon_sheet
            .as_ref()
            .is_some_and(|(revision, _)| *revision == icon_sheet.revision)
        {
            return;
        }
        let (_, sheet_view) = upload_rgba8_texture(
            device,
            queue,
            "overlay_icon_sheet",
            (icon_sheet.width.max(1), icon_sheet.height.max(1)),
            &icon_sheet.pixels,
        );
        let icon_sheet_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("overlay_icon_sheet"),
            layout: &self.icon_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&sheet_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.icon_sampler),
                },
            ],
        });
        self.icon_sheet = Some((icon_sheet.revision, icon_sheet_bind_group));
    }

    /// Prepares one surface's editor chrome before the overlay's pass opens:
    /// the outline mask pass, the outline and grid uniforms, the icon vertex
    /// buffers and the icon count log.
    pub(crate) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        inputs: &EditorDrawInputs<'_, '_>,
    ) -> PreparedEditorDraw {
        let overlay_targets = inputs.overlay_targets;
        let overlay_frame = inputs.overlay_frame;
        let render_frame = overlay_frame.frame;
        let outlined_slots = inputs.outlined_slots;
        let grid_cell_size = inputs.grid_cell_size;
        let grid_colour = inputs.grid_colour;
        let grid_line_width = inputs.grid_line_width;
        let draws_outline = !outlined_slots.is_empty();
        if draws_outline {
            self.record_outline_mask(encoder, overlay_targets, overlay_frame, outlined_slots);
            let outline_parameters = OutlineParameters {
                color: render_frame.outlines.color,
                width_and_padding: [OUTLINE_WIDTH, 0.0, 0.0, 0.0],
            };
            queue.write_buffer(
                &self.outline_parameters_buffer,
                0,
                bytemuck::bytes_of(&outline_parameters),
            );
        }

        let view_projection = &overlay_frame.camera.parameters_data.view_projection_matrix;
        let viewport_size = (
            overlay_frame.viewport.width.max(1) as f32,
            overlay_frame.viewport.height.max(1) as f32,
        );
        // The scene icons, split into the depth-tested list and the covered one
        // the same way a dimmed line is.
        let (icon_tested_vertices, icon_dimmed_vertices) =
            icon_vertices(overlay_frame.icons, view_projection, viewport_size);
        let icon_tested_vertex_count = icon_tested_vertices.len() as u32;
        let icon_dimmed_vertex_count = icon_dimmed_vertices.len() as u32;
        let icon_tested = self
            .icon_tested_buffer
            .write(device, queue, bytemuck::cast_slice(&icon_tested_vertices))
            .cloned()
            .map(|buffer| (buffer, icon_tested_vertex_count));
        let icon_dimmed = self
            .icon_dimmed_buffer
            .write(device, queue, bytemuck::cast_slice(&icon_dimmed_vertices))
            .cloned()
            .map(|buffer| (buffer, icon_dimmed_vertex_count));

        // The icon counts for this surface, logged once whenever they change.
        // Both lists hold every quad, because the depth buffer decides per
        // pixel which pass a fragment belongs to, so a count is all a log can
        // say about them.
        let icon_quad_counts = (
            icon_tested_vertex_count / 6,
            icon_dimmed_vertex_count / 6,
            overlay_frame.surface as i32,
        );
        if record_icon_counts(&mut self.last_logged_icon_counts, icon_quad_counts) {
            let has_icon_sheet = self.icon_sheet.is_some();
            pill_core::info!(
                target: telemetry_target::RENDERING,
                surface = overlay_frame.surface,
                drawn = icon_quad_counts.0,
                covered = icon_quad_counts.1,
                sheet = has_icon_sheet,
                "icon quads"
            );
        }
        if let Some(cell_size) = grid_cell_size {
            let grid_parameters = GridParameters {
                cell_size: [cell_size, grid_line_width, 0.0, 0.0],
                viewport: [
                    overlay_frame.viewport.x as f32,
                    overlay_frame.viewport.y as f32,
                    overlay_frame.viewport.width.max(1) as f32,
                    overlay_frame.viewport.height.max(1) as f32,
                ],
                colour: grid_colour,
            };
            queue.write_buffer(
                &self.grid_parameters_buffer,
                0,
                bytemuck::bytes_of(&grid_parameters),
            );
        }
        PreparedEditorDraw {
            draws_grid: grid_cell_size.is_some(),
            draws_outline,
            icon_tested,
            icon_dimmed,
        }
    }

    /// Draws the chrome that goes under the debug drawer: the grid, then the
    /// outline edge, clipped to the surface's viewport.
    pub(crate) fn draw_under(
        &self,
        pass: &mut wgpu::RenderPass,
        overlay_targets: &OverlayTargets,
        camera_bind_group: &wgpu::BindGroup,
        viewport: RenderViewport,
        prepared: &PreparedEditorDraw,
    ) {
        set_viewport(pass, viewport);
        pass.set_bind_group(0, camera_bind_group, &[]);
        // The grid first: it is the scene's floor, and every other overlay
        // primitive is drawn over it.
        if prepared.draws_grid {
            pass.set_pipeline(&self.grid_pipeline);
            pass.set_bind_group(1, &self.grid_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        // Outlines first, so a debug line drawn over a selected entity
        // stays visible.
        if prepared.draws_outline {
            pass.set_pipeline(&self.outline_edge_pipeline);
            pass.set_bind_group(1, &overlay_targets.outline_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    /// Draws the chrome that goes over the debug drawer: the scene icons, so
    /// one is never hidden by a line the editor drew at the same place. Both
    /// lists sample the sheet the editor published; a surface whose icons
    /// arrived before any sheet did draws none.
    pub(crate) fn draw_over(&self, pass: &mut wgpu::RenderPass, prepared: &PreparedEditorDraw) {
        if let Some((_, icon_sheet_bind_group)) = &self.icon_sheet {
            pass.set_bind_group(1, icon_sheet_bind_group, &[]);
            for (pipeline, draw) in [
                (&self.icon_tested_pipeline, &prepared.icon_tested),
                (&self.icon_dimmed_pipeline, &prepared.icon_dimmed),
            ] {
                if let Some((buffer, vertex_count)) = draw {
                    pass.set_pipeline(pipeline);
                    pass.set_vertex_buffer(0, buffer.slice(..));
                    pass.draw(0..*vertex_count, 0..1);
                }
            }
        }
    }

    /// Draw the outlined instances' silhouettes into the mask.
    fn record_outline_mask(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        overlay_targets: &OverlayTargets,
        overlay_frame: &OverlayFrame,
        outlined_slots: &[u32],
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("overlay_outline_mask"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &overlay_targets.mask_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        set_viewport(&mut pass, overlay_frame.viewport);
        pass.set_pipeline(&self.outline_mask_pipeline);
        pass.set_bind_group(0, &overlay_frame.camera.bind_group, &[]);
        pass.set_vertex_buffer(1, overlay_frame.instance_buffer.slice(..));
        draw_mesh_runs(
            &mut pass,
            overlay_frame.storage,
            overlay_frame.render_queue.iter().flat_map(|item| {
                slots_within(outlined_slots, &item.instances)
                    .iter()
                    .map(|&slot| (item.mesh, slot..slot + 1))
            }),
        );
    }
}

/// The scene slots of the outlined entities that are drawn, sorted.
pub(super) fn outlined_slots(render_frame: &RenderFrame, scene: &SceneData) -> Vec<u32> {
    let mut slots: Vec<u32> = render_frame
        .outlines
        .entities
        .iter()
        .filter_map(|entity| scene.slot_of(*entity))
        .collect();
    slots.sort_unstable();
    slots.dedup();
    slots
}

/// The part of a sorted slot list that falls inside `instances`.
fn slots_within<'a>(sorted_slots: &'a [u32], instances: &Range<u32>) -> &'a [u32] {
    let start = sorted_slots.partition_point(|slot| *slot < instances.start);
    let end = sorted_slots.partition_point(|slot| *slot < instances.end);
    &sorted_slots[start..end]
}

/// Turns one surface's icon quads into vertices, in two lists: the depth-tested
/// one and the covered one.
///
/// The covered list is the same drawing with the tint muted by
/// [`HiddenLook`]'s brightness. It is drawn by the pass that keeps only the
/// pixels the scene is in front of, the same treatment a `DebugDepth::Dimmed`
/// line gets, from the same numbers.
fn icon_vertices(
    icons: &[IconQuad],
    view_projection: &Matrix4f,
    viewport_size: (f32, f32),
) -> (Vec<IconVertex>, Vec<IconVertex>) {
    let mut tested_vertices = Vec::new();
    let mut dimmed_vertices = Vec::new();
    if icons.is_empty() {
        return (tested_vertices, dimmed_vertices);
    }
    let hidden_look = HiddenLook::default();
    let hidden_brightness = hidden_look.brightness.clamp(0.0, 1.0);
    for quad in icons {
        let Some(corners) = pill_rendering_core::projection::point_quad(
            quad.world_position,
            quad.size_pixels,
            view_projection,
            viewport_size,
            ICON_FEATHER,
        ) else {
            continue;
        };
        let (uv, shape_code) = match quad.shape {
            IconShape::Sheet => (
                [
                    [quad.uv[0], quad.uv[1]],
                    [quad.uv[2], quad.uv[1]],
                    [quad.uv[2], quad.uv[3]],
                    [quad.uv[0], quad.uv[3]],
                ],
                0.0,
            ),
            IconShape::Dot => ([[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]], 1.0),
        };
        let push_quad = |vertices: &mut Vec<IconVertex>, tint: [f32; 4]| {
            for (index, clip_position) in corners.iter().enumerate() {
                vertices.push(IconVertex {
                    clip_position: *clip_position,
                    uv: uv[ICON_QUAD_CORNER_INDICES[index]],
                    tint,
                    style_parameters: [quad.brightness, shape_code, 0.0, 0.0],
                });
            }
        };
        push_quad(&mut tested_vertices, quad.tint);
        push_quad(
            &mut dimmed_vertices,
            [
                quad.tint[0] * hidden_brightness,
                quad.tint[1] * hidden_brightness,
                quad.tint[2] * hidden_brightness,
                quad.tint[3],
            ],
        );
    }
    (tested_vertices, dimmed_vertices)
}

/// Records the icon counts one surface drew and says whether the log line
/// should carry them.
fn record_icon_counts(
    last_logged: &mut BTreeMap<i32, (u32, u32)>,
    icon_counts: (u32, u32, i32),
) -> bool {
    let (drawn, covered, surface) = icon_counts;
    if drawn == 0 {
        return false;
    }
    let counts = (drawn, covered);
    if last_logged.get(&surface) == Some(&counts) {
        return false;
    }
    last_logged.insert(surface, counts);
    true
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outlined_slots_split_by_the_run_that_draws_them() {
        let slots = [2, 5, 6, 40];

        assert_eq!(slots_within(&slots, &(0..6)), [2, 5]);
        assert_eq!(slots_within(&slots, &(6..40)), [6]);
        assert!(slots_within(&slots, &(10..40)).is_empty());
    }

    /// Two surfaces that draw the same icon counts each log them once: neither
    /// surface's line makes the other log again every frame.
    #[test]
    fn two_surfaces_logging_the_same_icon_counts_each_log_once() {
        let mut last_logged = BTreeMap::new();
        assert!(
            record_icon_counts(&mut last_logged, (3, 0, 1)),
            "the first surface's counts are logged"
        );
        assert!(
            record_icon_counts(&mut last_logged, (3, 0, 2)),
            "the second surface's counts are logged"
        );
        assert!(
            !record_icon_counts(&mut last_logged, (3, 0, 1)),
            "the first surface's unchanged counts are not logged again"
        );
        assert!(
            !record_icon_counts(&mut last_logged, (3, 0, 2)),
            "the second surface's unchanged counts are not logged again"
        );
        assert!(
            record_icon_counts(&mut last_logged, (4, 0, 1)),
            "a changed count on one surface is logged"
        );
        assert!(
            !record_icon_counts(&mut last_logged, (3, 0, 2)),
            "the other surface keeps its own remembered counts"
        );
    }

    /// The editor's icons become two vertex sets: the depth-tested one the
    /// scene's own depth decides, and the covered one, muted and checkered the
    /// way a dimmed line is.
    #[test]
    fn scene_icons_split_into_the_tested_list_and_the_covered_one() {
        let projection = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0);
        let icons = [IconQuad {
            world_position: [0.0, 0.0, -5.0],
            size_pixels: 16.0,
            uv: [0.25, 0.5, 0.5, 0.75],
            shape: IconShape::Sheet,
            tint: [0.8, 0.4, 0.2, 1.0],
            brightness: 1.0,
        }];
        let (tested, dimmed) = icon_vertices(&icons, &projection, (100.0, 100.0));
        assert_eq!(tested.len(), 6, "one quad is two triangles");
        assert_eq!(dimmed.len(), 6, "the covered copy is queued as well");
        // Clip space's y points up and the sheet's points down, so an upright
        // icon samples the cell's top edge at its highest corners.
        for vertex in &tested {
            let [clip_x, clip_y, ..] = vertex.clip_position;
            let expected_uv = [
                if clip_x < 0.0 { 0.25 } else { 0.5 },
                if clip_y > 0.0 { 0.5 } else { 0.75 },
            ];
            assert_eq!(
                vertex.uv, expected_uv,
                "the corner at ({clip_x}, {clip_y}) samples the wrong edge of the cell"
            );
        }
        assert_eq!(
            tested[0].style_parameters[0], 1.0,
            "the brightness it carried"
        );
        assert_eq!(
            tested[0].style_parameters[1], 0.0,
            "a sheet cell, not the dot"
        );
        let brightness = HiddenLook::default().brightness.clamp(0.0, 1.0);
        assert!((dimmed[0].tint[0] - 0.8 * brightness).abs() < 1e-6);
        assert!(
            dimmed[0].tint[0] < tested[0].tint[0],
            "the covered copy is muted"
        );
        assert_eq!(
            dimmed[0].tint[3], tested[0].tint[3],
            "the mark keeps the alpha it was given"
        );
    }

    /// An entity no declaration covers draws the plain dot, which reads no
    /// cell; an icon whose point is behind the camera draws nothing at all, and
    /// a surface with no icons asks for no draw.
    #[test]
    fn a_dot_icon_and_an_icon_behind_the_camera() {
        let projection = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0);
        let dot = IconQuad {
            world_position: [0.0, 0.0, -5.0],
            size_pixels: 12.0,
            uv: [0.0; 4],
            shape: IconShape::Dot,
            tint: [1.0, 1.0, 1.0, 1.0],
            brightness: 0.8,
        };
        let (tested, dimmed) = icon_vertices(&[dot], &projection, (100.0, 100.0));
        assert_eq!(tested.len(), 6, "the dot is one quad");
        assert_eq!(
            tested[0].style_parameters[1], 1.0,
            "the shader draws the dot"
        );
        assert_eq!(
            tested[0].style_parameters[0], 0.8,
            "at the brightness it was sent"
        );
        assert_eq!(dimmed.len(), 6, "and it is depth-tested like a sheet cell");

        let behind = IconQuad {
            world_position: [0.0, 0.0, 2.0],
            ..dot
        };
        let (behind_tested, behind_dimmed) = icon_vertices(&[behind], &projection, (100.0, 100.0));
        assert!(behind_tested.is_empty() && behind_dimmed.is_empty());
        let (empty_tested, empty_dimmed) = icon_vertices(&[], &projection, (100.0, 100.0));
        assert!(empty_tested.is_empty() && empty_dimmed.is_empty());
    }
}
