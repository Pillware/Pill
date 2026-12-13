//! Draws everything that goes on top of the scene, after the project's render
//! chain has drawn it.
//!
//! The overlay draws the debug lines on every surface. On the surfaces the
//! frame marks as editor views it also draws the editor's chrome: selection
//! outlines, gizmo handles and the scene grid. Last, it lays the debug labels
//! out for the UI painter to draw.
//!
//! # Responsibilities
//!
//! - Build the overlay's pipelines once, beside the chain's ([`Overlay::new`]).
//! - Record a surface's overlay after its chain: the outline mask and edge,
//!   the scene grid, the depth-tested, dimmed and on-top debug lines, the
//!   gizmos and the scene icons ([`Overlay::record`]).
//! - Lay the debug labels out as a `pill_ui_frame` list over the bitmap font
//!   ([`label_list`], [`font::texture_set`]). The UI painter draws that list,
//!   because a label is a screen-space textured quad like any UI element.
//!
//! # Design
//!
//! None of this goes through the chain. A project's chain decides how its
//! scene looks, but an outline or a debug line has to look the same whatever
//! the chain is. The overlay draws after the chain into the same surface view
//! and reads the depth buffer the chain's geometry passes left, so geometry in
//! front of a depth-tested line hides it. The mask pass draws the frame's
//! instances straight from the instance buffer the chain already uploaded, so
//! a queue position is also an instance index there.
//!
//! Lines and gizmo triangles are anti-aliased without multisampling. Their
//! corners are projected on the processor, each shape is widened in screen
//! space by its feather, and the shape's fragment shader fades that band back
//! down to the edge the shape really has. The outline fades the outermost
//! pixel of the band it traces around the mask. Multisampling would cost every
//! surface of every frontend; this costs only the overlay's own primitives.

// Standard library
use std::collections::HashSet;

// External crates
use pill_core::math::Vector2f;
use pill_core::telemetry::telemetry_target;
use pill_engine::Entity;
use pill_renderer_api::editor::icons::{IconQuad, IconShape};
use pill_renderer_api::{DebugDepth, DebugFrame, GizmoPointShape, HiddenLook, LabelAlign};
use pill_rendering::color_space::linear_to_srgb;
use pill_rendering_core::projection::{
    clip_polygon_to_near, expand_polygon, label_origin, line_quad, point_quad,
};
use pill_ui_frame::{Color, DrawList, Rect, UiTexture};

// Current crate
use crate::{
    assets::MeshVertex,
    components::RenderViewport,
    error::{try_run_gpu_work_capturing_errors, RendererError, Result},
    frame::RenderFrame,
    render_queue::QueuedDraw,
    resources::{RendererCamera, RendererMeshHandle, RendererResourceStorage, Vertex},
    stream_buffer::StreamBuffer,
    Instance,
};

/// The bitmap font the debug labels are drawn in, and its painter texture.
pub(crate) mod font;

// =============================================================================
// Constants
// =============================================================================

/// Width of a selection outline, in pixels.
const OUTLINE_WIDTH: f32 = 2.0;
/// Format of the outline mask.
const OUTLINE_MASK_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;
/// The colour of the shadow under a label, so it reads over any background.
const LABEL_SHADOW_COLOR: [f32; 4] = [0.0, 0.0, 0.0, 0.85];
/// The half width of a drawn overlay line, in pixels.
const LINE_HALF_WIDTH: f32 = 1.0;
/// How many pixels past the line's half width the anti-aliasing fade reaches.
const LINE_FEATHER: f32 = 0.5;
/// Which side of its line each of a quad's six corners sits on, in order.
const LINE_QUAD_SIDES: [f32; 6] = [1.0, -1.0, 1.0, 1.0, -1.0, -1.0];
/// How far a gizmo triangle's corners are pushed out, in pixels, so its
/// anti-aliasing has a band to fade in.
const TRIANGLE_FEATHER: f32 = 1.0;
/// The corner order of a point quad, as `point_quad` returns its six corners:
/// top-left, top-right, bottom-right, top-left, bottom-right, bottom-left.
const ICON_QUAD_CORNER_INDICES: [usize; 6] = [0, 1, 2, 0, 2, 3];
/// How far past the icon's own size its quad reaches, in pixels, so the sheet's
/// edge texels are not clipped by the sampling.
const ICON_FEATHER: f32 = 0.5;

// =============================================================================
// Vertex and Uniform Types
// =============================================================================

/// One corner of a line's quad after projection.
///
/// It carries the clip-space position, the colour, and how far in pixels the
/// corner sits from the line's centre (negative on the other side). The
/// fragment shader turns that distance into coverage.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct LineVertex {
    clip_position: [f32; 4],
    color: [f32; 4],
    across_pixels: f32,
    /// Whether the fragment shader drops every other pixel of this line, which
    /// is how a dimmed drawing reads as being behind the geometry.
    checker: f32,
}

/// One corner of a gizmo triangle after projection, pushed out by the feather.
///
/// It carries the corner's colour and a weight for each corner of the triangle
/// (barycentric coordinates), which the fragment shader uses to measure how far
/// the pixel is from the triangle's real edges.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct TriangleVertex {
    clip_position: [f32; 4],
    color: [f32; 4],
    barycentric: [f32; 3],
}

/// One corner of a gizmo point's screen-aligned quad after projection.
///
/// It carries the corner's colour, the corner's offset from the point's centre
/// in pixels, the point's half size in pixels, and the silhouette it draws as.
/// The fragment shader tests each pixel sample against that shape.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct PointVertex {
    clip_position: [f32; 4],
    color: [f32; 4],
    offset_pixels: [f32; 2],
    half_size_pixels: f32,
    shape_code: u32,
}

/// The outline uniform: colour, and the width in `width_and_padding[0]`.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct OutlineParameters {
    color: [f32; 4],
    width_and_padding: [f32; 4],
}

/// The grid uniform: the cell size in `cell_size[0]`, and the drawing region in
/// `viewport`, in pixels. The fragment shader turns each pixel back into a
/// clip-space ray through that region.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct GridParameters {
    cell_size: [f32; 4],
    viewport: [f32; 4],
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

/// A vertex on its way to the screen, as `pill_rendering_core` names it: its
/// clip-space position and the corner of the shape it belongs to, carried
/// through clipping.
type ClipVertex = pill_rendering_core::projection::ClipVertex;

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
// Overlay Frame
// =============================================================================

/// One surface's frame, as the overlay needs it.
pub(crate) struct OverlayFrame<'a> {
    /// The surface being drawn.
    pub surface: u32,
    /// The view the chain drew into.
    pub color_view: &'a wgpu::TextureView,
    /// The depth the chain's geometry left.
    pub depth_view: &'a wgpu::TextureView,
    /// The region the scene was drawn into.
    pub viewport: RenderViewport,
    /// The camera the surface was drawn through.
    pub camera: &'a RendererCamera,
    /// The render frame this surface draws its overlay from.
    pub frame: &'a RenderFrame,
    /// The frame's queue: queue position is instance index.
    pub render_queue: &'a [QueuedDraw],
    /// The instance buffer the chain drew from.
    pub instance_buffer: &'a wgpu::Buffer,
    /// The storage the queue's meshes are fetched from.
    pub storage: &'a RendererResourceStorage,
    /// The scene icons this surface shows, in the editor's own order.
    pub icons: &'a [IconQuad],
}

// =============================================================================
// Overlay
// =============================================================================

/// The overlay's pipelines and the buffers they read.
///
/// One overlay serves every surface; what it draws into is made per surface
/// ([`OverlayTargets`]), because the mask is sized to the surface it belongs
/// to.
pub(crate) struct Overlay {
    depth_tested_lines_pipeline: wgpu::RenderPipeline,
    dimmed_lines_pipeline: wgpu::RenderPipeline,
    on_top_lines_pipeline: wgpu::RenderPipeline,
    on_top_triangles_pipeline: wgpu::RenderPipeline,
    on_top_points_pipeline: wgpu::RenderPipeline,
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
    /// The icon counts this renderer last reported, so the log carries a change
    /// rather than every frame of every surface.
    last_logged_icon_counts: Option<(u32, u32, i32)>,
    tested_lines_buffer: StreamBuffer,
    dimmed_lines_buffer: StreamBuffer,
    on_top_lines_buffer: StreamBuffer,
    triangles_buffer: StreamBuffer,
    points_buffer: StreamBuffer,
    icon_tested_buffer: StreamBuffer,
    icon_dimmed_buffer: StreamBuffer,
}

/// A vertex attribute list for consecutive fields.
macro_rules! attributes {
    ($($location:expr => $format:ident),* $(,)?) => {
        &wgpu::vertex_attr_array![$($location => $format),*]
    };
}

impl Overlay {
    /// Creates every overlay pipeline.
    ///
    /// `color_format` is the format of the surface the overlay draws into, and
    /// `depth_format` is the format of the depth buffer the scene's geometry
    /// writes. Every pipeline that reads the camera binds
    /// `camera_bind_group_layout` at group 0.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::Other`] when wgpu reports an error while the
    /// pipelines are created.
    pub fn new(
        device: &wgpu::Device,
        color_format: wgpu::TextureFormat,
        depth_format: wgpu::TextureFormat,
        camera_bind_group_layout: &wgpu::BindGroupLayout,
    ) -> Result<Self> {
        try_run_gpu_work_capturing_errors(device, || {
            Self::create(device, color_format, depth_format, camera_bind_group_layout)
        })
        .map_err(|error_detail| RendererError::Other {
            detail: format!("overlay pipelines: {error_detail}"),
        })
    }

    fn create(
        device: &wgpu::Device,
        color_format: wgpu::TextureFormat,
        depth_format: wgpu::TextureFormat,
        camera_bind_group_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        // Step 1: Create the four shader modules.
        let world_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("overlay_world"),
            source: wgpu::ShaderSource::Wgsl(include_str!("world.wgsl").into()),
        });
        let icon_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("overlay_icons"),
            source: wgpu::ShaderSource::Wgsl(include_str!("icons.wgsl").into()),
        });
        let outline_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("overlay_outline"),
            source: wgpu::ShaderSource::Wgsl(include_str!("outline.wgsl").into()),
        });
        let grid_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("overlay_grid"),
            source: wgpu::ShaderSource::Wgsl(include_str!("grid.wgsl").into()),
        });

        // Step 2: Create the bind group layouts and the uniform buffers and
        // groups behind them.
        // The outline edge pass reads the mask texel by texel.
        let outline_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("overlay_outline"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });
        let outline_parameters_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("overlay_outline"),
            size: std::mem::size_of::<OutlineParameters>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // The grid's own uniform: the cell size and the drawing region, so
        // one fullscreen triangle can turn any pixel into a world ray.
        let grid_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("overlay_grid"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });
        let grid_parameters_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("overlay_grid"),
            size: std::mem::size_of::<GridParameters>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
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
        let outline_pipeline_layout =
            pipeline_layout("overlay_outline", &[&outline_bind_group_layout]);
        let grid_pipeline_layout = pipeline_layout(
            "overlay_grid",
            &[camera_bind_group_layout, &grid_bind_group_layout],
        );
        // The icons sample the editor's sheet beside the camera's terms.
        let icon_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("overlay_icons"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
        let icon_pipeline_layout = pipeline_layout(
            "overlay_icons",
            &[camera_bind_group_layout, &icon_bind_group_layout],
        );
        let icon_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("overlay_icons"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let line_vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<LineVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: attributes![0 => Float32x4, 1 => Float32x4, 2 => Float32, 3 => Float32],
        };
        let triangle_vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<TriangleVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: attributes![0 => Float32x4, 1 => Float32x4, 2 => Float32x3],
        };
        let point_vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<PointVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: attributes![
                0 => Float32x4, 1 => Float32x4, 2 => Float32x2, 3 => Float32, 4 => Uint32
            ],
        };
        let icon_vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<IconVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: attributes![0 => Float32x4, 1 => Float32x2, 2 => Float32x4, 3 => Float32x4],
        };
        // A mesh position, from the mesh's own vertex buffer, and the
        // instance's model rows from the chain's instance buffer.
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
        // behind the chain's geometry and lets it show everywhere else.
        let grid_depth_state =
            create_depth_state(depth_format, wgpu::CompareFunction::LessEqual, false);
        let grid_color_target = blended_color_target.clone();

        // Step 4: Create one pipeline per draw the overlay records, then the
        // buffers it streams the vertices through.
        let create_pipeline = |description: PipelineDescription| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(description.label),
                layout: Some(description.pipeline_layout),
                vertex: wgpu::VertexState {
                    module: description.shader_module,
                    entry_point: Some(description.vertex_entry_point),
                    buffers: &description
                        .vertex_buffer_layouts
                        .iter()
                        .map(|vertex_buffer_layout| Some((*vertex_buffer_layout).clone()))
                        .collect::<Vec<_>>(),
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: description.shader_module,
                    entry_point: Some(description.fragment_entry_point),
                    targets: std::slice::from_ref(&description.color_target),
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: description.topology,
                    ..Default::default()
                },
                depth_stencil: description.depth_stencil,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let world_pipeline_description =
            |label,
             vertex_entry_point,
             fragment_entry_point,
             vertex_buffer_layouts,
             topology,
             color_target,
             depth_stencil| PipelineDescription {
                label,
                pipeline_layout: &camera_pipeline_layout,
                shader_module: &world_module,
                vertex_entry_point,
                fragment_entry_point,
                vertex_buffer_layouts,
                topology,
                color_target,
                depth_stencil,
            };
        let line_vertex_layouts = std::slice::from_ref(&line_vertex_layout);
        let triangle_vertex_layouts = std::slice::from_ref(&triangle_vertex_layout);
        let point_vertex_layouts = std::slice::from_ref(&point_vertex_layout);
        let icon_vertex_layouts = std::slice::from_ref(&icon_vertex_layout);
        let icon_tested_pipeline = create_pipeline(PipelineDescription {
            label: "overlay_icons_tested",
            pipeline_layout: &icon_pipeline_layout,
            shader_module: &icon_module,
            vertex_entry_point: "icon_vertex",
            fragment_entry_point: "icon_fragment",
            vertex_buffer_layouts: icon_vertex_layouts,
            topology: wgpu::PrimitiveTopology::TriangleList,
            color_target: blended_color_target.clone(),
            depth_stencil: Some(tested_depth_state.clone()),
        });
        let icon_dimmed_pipeline = create_pipeline(PipelineDescription {
            label: "overlay_icons_dimmed",
            pipeline_layout: &icon_pipeline_layout,
            shader_module: &icon_module,
            vertex_entry_point: "icon_vertex",
            fragment_entry_point: "dimmed_icon_fragment",
            vertex_buffer_layouts: icon_vertex_layouts,
            topology: wgpu::PrimitiveTopology::TriangleList,
            color_target: blended_color_target.clone(),
            depth_stencil: Some(dimmed_depth_state.clone()),
        });
        Self {
            icon_tested_pipeline,
            icon_dimmed_pipeline,
            icon_bind_group_layout,
            icon_sampler,
            icon_sheet: None,
            last_logged_icon_counts: None,
            icon_tested_buffer: StreamBuffer::new(
                "overlay_icons_tested",
                wgpu::BufferUsages::VERTEX,
            ),
            icon_dimmed_buffer: StreamBuffer::new(
                "overlay_icons_dimmed",
                wgpu::BufferUsages::VERTEX,
            ),
            depth_tested_lines_pipeline: create_pipeline(world_pipeline_description(
                "overlay_lines_tested",
                "line_vertex",
                "line_fragment",
                line_vertex_layouts,
                wgpu::PrimitiveTopology::TriangleList,
                blended_color_target.clone(),
                Some(tested_depth_state),
            )),
            on_top_lines_pipeline: create_pipeline(world_pipeline_description(
                "overlay_lines_on_top",
                "line_vertex",
                "line_fragment",
                line_vertex_layouts,
                wgpu::PrimitiveTopology::TriangleList,
                blended_color_target.clone(),
                Some(on_top_depth_state.clone()),
            )),
            dimmed_lines_pipeline: create_pipeline(world_pipeline_description(
                "overlay_lines_dimmed",
                "line_vertex",
                "dimmed_line_fragment",
                line_vertex_layouts,
                wgpu::PrimitiveTopology::TriangleList,
                blended_color_target.clone(),
                Some(dimmed_depth_state),
            )),
            on_top_triangles_pipeline: create_pipeline(world_pipeline_description(
                "overlay_triangles_on_top",
                "triangle_vertex",
                "triangle_fragment",
                triangle_vertex_layouts,
                wgpu::PrimitiveTopology::TriangleList,
                blended_color_target.clone(),
                Some(on_top_depth_state.clone()),
            )),
            on_top_points_pipeline: create_pipeline(world_pipeline_description(
                "overlay_points_on_top",
                "point_vertex",
                "point_fragment",
                point_vertex_layouts,
                wgpu::PrimitiveTopology::TriangleList,
                blended_color_target.clone(),
                Some(on_top_depth_state.clone()),
            )),
            outline_edge_pipeline: create_pipeline(PipelineDescription {
                label: "overlay_outline_edge",
                pipeline_layout: &outline_pipeline_layout,
                shader_module: &outline_module,
                vertex_entry_point: "fullscreen_vertex",
                fragment_entry_point: "outline_fragment",
                vertex_buffer_layouts: &[],
                topology: wgpu::PrimitiveTopology::TriangleList,
                color_target: blended_color_target,
                depth_stencil: Some(on_top_depth_state),
            }),
            grid_pipeline: create_pipeline(PipelineDescription {
                label: "overlay_grid",
                pipeline_layout: &grid_pipeline_layout,
                shader_module: &grid_module,
                vertex_entry_point: "grid_vertex",
                fragment_entry_point: "grid_fragment",
                vertex_buffer_layouts: &[],
                topology: wgpu::PrimitiveTopology::TriangleList,
                color_target: grid_color_target,
                depth_stencil: Some(grid_depth_state),
            }),
            outline_mask_pipeline: create_pipeline(world_pipeline_description(
                "overlay_outline_mask",
                "mesh_mask_vertex",
                "mask_fragment",
                &mesh_vertex_layouts[..],
                wgpu::PrimitiveTopology::TriangleList,
                mask_color_target,
                None,
            )),
            grid_parameters_buffer,
            grid_bind_group,
            outline_bind_group_layout,
            outline_parameters_buffer,
            tested_lines_buffer: StreamBuffer::new(
                "overlay_lines_tested",
                wgpu::BufferUsages::VERTEX,
            ),
            dimmed_lines_buffer: StreamBuffer::new(
                "overlay_lines_dimmed",
                wgpu::BufferUsages::VERTEX,
            ),
            on_top_lines_buffer: StreamBuffer::new(
                "overlay_lines_on_top",
                wgpu::BufferUsages::VERTEX,
            ),
            triangles_buffer: StreamBuffer::new("overlay_triangles", wgpu::BufferUsages::VERTEX),
            points_buffer: StreamBuffer::new("overlay_points", wgpu::BufferUsages::VERTEX),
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
        let mask_texture = create_target_texture(
            device,
            "overlay_outline_mask",
            width,
            height,
            OUTLINE_MASK_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let mask_view = mask_texture.create_view(&wgpu::TextureViewDescriptor::default());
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
    pub fn set_icon_sheet(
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
        let sheet_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("overlay_icon_sheet"),
            size: wgpu::Extent3d {
                width: icon_sheet.width.max(1),
                height: icon_sheet.height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &sheet_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &icon_sheet.pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(icon_sheet.width * 4),
                rows_per_image: Some(icon_sheet.height),
            },
            wgpu::Extent3d {
                width: icon_sheet.width.max(1),
                height: icon_sheet.height.max(1),
                depth_or_array_layers: 1,
            },
        );
        let sheet_view = sheet_texture.create_view(&wgpu::TextureViewDescriptor::default());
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

    /// Records one surface's overlay after its chain has drawn: the outlines,
    /// the scene grid, the debug lines, the gizmos and the scene icons, all into
    /// that surface.
    pub fn record(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        overlay_targets: &mut OverlayTargets,
        overlay_frame: OverlayFrame,
    ) {
        // Step 1: Work out what this surface draws.
        let render_frame = overlay_frame.frame;
        // The editor's chrome (outlines and gizmo handles) belongs only on the
        // surfaces the frame marks as editor views; the game's own
        // window draws the game and nothing else. The project's own debug lines
        // are not chrome, so they draw on every surface.
        let is_editor_view = render_frame
            .editor_views
            .contains(&pill_renderer_api::SurfaceId(overlay_frame.surface));
        let outlined_queue_positions = if is_editor_view {
            outlined_queue_positions(render_frame, overlay_frame.render_queue)
        } else {
            Vec::new()
        };
        // The scene grid, when the frame asked for one on this surface. The
        // editor draws it on the viewports bound to a view; a game's surface
        // never draws one.
        let grid_cell_size = if is_editor_view {
            render_frame.grid_cell_size
        } else {
            None
        };
        if render_frame.debug.is_empty()
            && outlined_queue_positions.is_empty()
            && grid_cell_size.is_none()
            && overlay_frame.icons.is_empty()
        {
            return;
        }

        // Step 2: Prepare the pass inputs. That means the outline mask, the
        // outline and grid uniforms, and the vertex buffers.
        if !outlined_queue_positions.is_empty() {
            self.record_outline_mask(
                encoder,
                overlay_targets,
                &overlay_frame,
                &outlined_queue_positions,
            );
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

        // Everything drawn into the surface, uploaded before the pass opens.
        let view_projection = &overlay_frame.camera.parameters_data.view_projection_matrix;
        let viewport_size = (
            overlay_frame.viewport.width.max(1) as f32,
            overlay_frame.viewport.height.max(1) as f32,
        );
        let (tested_vertices, dimmed_vertices, on_top_vertices) = line_vertices(
            &render_frame.debug,
            view_projection,
            viewport_size,
            is_editor_view,
        );
        let triangles = triangle_vertices(
            &render_frame.debug,
            view_projection,
            viewport_size,
            is_editor_view,
        );
        let points = point_vertices(
            &render_frame.debug,
            view_projection,
            viewport_size,
            is_editor_view,
        );
        let tested_vertex_count = tested_vertices.len() as u32;
        let dimmed_vertex_count = dimmed_vertices.len() as u32;
        let on_top_vertex_count = on_top_vertices.len() as u32;
        let triangle_vertex_count = triangles.len() as u32;
        let point_vertex_count = points.len() as u32;
        let tested_buffer = self
            .tested_lines_buffer
            .write(device, queue, bytemuck::cast_slice(&tested_vertices))
            .cloned();
        let dimmed_buffer = self
            .dimmed_lines_buffer
            .write(device, queue, bytemuck::cast_slice(&dimmed_vertices))
            .cloned();
        let on_top_buffer = self
            .on_top_lines_buffer
            .write(device, queue, bytemuck::cast_slice(&on_top_vertices))
            .cloned();
        let triangles_buffer = self
            .triangles_buffer
            .write(device, queue, bytemuck::cast_slice(&triangles))
            .cloned();
        let points_buffer = self
            .points_buffer
            .write(device, queue, bytemuck::cast_slice(&points))
            .cloned();
        // The scene icons, split into the depth-tested list and the covered one
        // the same way a dimmed line is.
        let (icon_tested_vertices, icon_dimmed_vertices) =
            icon_vertices(overlay_frame.icons, view_projection, viewport_size);
        let icon_tested_vertex_count = icon_tested_vertices.len() as u32;
        let icon_dimmed_vertex_count = icon_dimmed_vertices.len() as u32;
        let icon_tested_buffer = self
            .icon_tested_buffer
            .write(device, queue, bytemuck::cast_slice(&icon_tested_vertices))
            .cloned();
        let icon_dimmed_buffer = self
            .icon_dimmed_buffer
            .write(device, queue, bytemuck::cast_slice(&icon_dimmed_vertices))
            .cloned();

        let draws_into_surface = !outlined_queue_positions.is_empty()
            || tested_buffer.is_some()
            || dimmed_buffer.is_some()
            || on_top_buffer.is_some()
            || triangles_buffer.is_some()
            || points_buffer.is_some()
            || icon_tested_buffer.is_some()
            || icon_dimmed_buffer.is_some()
            || grid_cell_size.is_some();
        // The icon counts for this surface, logged once whenever they change.
        // Both lists hold every quad, because the depth buffer decides per
        // pixel which pass a fragment belongs to, so a count is all a log can
        // say about them.
        let icon_quad_counts = (
            icon_tested_vertex_count / 6,
            icon_dimmed_vertex_count / 6,
            overlay_frame.surface as i32,
        );
        if icon_quad_counts.0 > 0 && self.last_logged_icon_counts != Some(icon_quad_counts) {
            self.last_logged_icon_counts = Some(icon_quad_counts);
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
                cell_size: [cell_size, 0.0, 0.0, 0.0],
                viewport: [
                    overlay_frame.viewport.x as f32,
                    overlay_frame.viewport.y as f32,
                    overlay_frame.viewport.width.max(1) as f32,
                    overlay_frame.viewport.height.max(1) as f32,
                ],
            };
            queue.write_buffer(
                &self.grid_parameters_buffer,
                0,
                bytemuck::bytes_of(&grid_parameters),
            );
        }
        // Step 3: Draw the overlay into the surface.
        if draws_into_surface {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("overlay"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: overlay_frame.color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: overlay_frame.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            set_viewport(&mut pass, overlay_frame.viewport);
            // The grid first: it is the scene's floor, and every other overlay
            // primitive is drawn over it.
            if grid_cell_size.is_some() {
                pass.set_pipeline(&self.grid_pipeline);
                pass.set_bind_group(0, &overlay_frame.camera.bind_group, &[]);
                pass.set_bind_group(1, &self.grid_bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
            // Outlines first, so a debug line drawn over a selected entity
            // stays visible.
            if !outlined_queue_positions.is_empty() {
                pass.set_pipeline(&self.outline_edge_pipeline);
                pass.set_bind_group(0, &overlay_targets.outline_bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
            pass.set_bind_group(0, &overlay_frame.camera.bind_group, &[]);
            let world_draws = [
                (
                    &self.depth_tested_lines_pipeline,
                    &tested_buffer,
                    tested_vertex_count,
                ),
                (
                    &self.dimmed_lines_pipeline,
                    &dimmed_buffer,
                    dimmed_vertex_count,
                ),
                (
                    &self.on_top_lines_pipeline,
                    &on_top_buffer,
                    on_top_vertex_count,
                ),
                (
                    &self.on_top_triangles_pipeline,
                    &triangles_buffer,
                    triangle_vertex_count,
                ),
                (
                    &self.on_top_points_pipeline,
                    &points_buffer,
                    point_vertex_count,
                ),
            ];
            for (pipeline, buffer, count) in world_draws {
                if let Some(buffer) = buffer {
                    pass.set_pipeline(pipeline);
                    pass.set_vertex_buffer(0, buffer.slice(..));
                    pass.draw(0..count, 0..1);
                }
            }
            // The scene icons last, so an icon is never hidden by a line the
            // editor drew at the same place. Both lists sample the sheet the
            // editor published; a surface whose icons arrived before any sheet
            // did draws none.
            if let Some((_, icon_sheet_bind_group)) = &self.icon_sheet {
                pass.set_bind_group(1, icon_sheet_bind_group, &[]);
                for (pipeline, buffer, count) in [
                    (
                        &self.icon_tested_pipeline,
                        &icon_tested_buffer,
                        icon_tested_vertex_count,
                    ),
                    (
                        &self.icon_dimmed_pipeline,
                        &icon_dimmed_buffer,
                        icon_dimmed_vertex_count,
                    ),
                ] {
                    if let Some(buffer) = buffer {
                        pass.set_pipeline(pipeline);
                        pass.set_vertex_buffer(0, buffer.slice(..));
                        pass.draw(0..count, 0..1);
                    }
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
        outlined_queue_positions: &[u32],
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
        draw_queue_positions(
            &mut pass,
            overlay_frame,
            outlined_queue_positions.iter().copied(),
        );
    }
}

// =============================================================================
// Pipeline Description
// =============================================================================

/// The settings one overlay pipeline differs in.
struct PipelineDescription<'a> {
    label: &'a str,
    pipeline_layout: &'a wgpu::PipelineLayout,
    shader_module: &'a wgpu::ShaderModule,
    vertex_entry_point: &'a str,
    fragment_entry_point: &'a str,
    vertex_buffer_layouts: &'a [wgpu::VertexBufferLayout<'a>],
    topology: wgpu::PrimitiveTopology,
    color_target: Option<wgpu::ColorTargetState>,
    depth_stencil: Option<wgpu::DepthStencilState>,
}

// =============================================================================
// Free Functions
// =============================================================================

/// A depth state that reads `format` with `compare`, writing when
/// `writes_depth`.
fn create_depth_state(
    format: wgpu::TextureFormat,
    compare: wgpu::CompareFunction,
    writes_depth: bool,
) -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        format,
        depth_write_enabled: Some(writes_depth),
        depth_compare: Some(compare),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    }
}

/// A single-sample 2D texture sized `width` by `height`.
fn create_target_texture(
    device: &wgpu::Device,
    label: &str,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

/// Clip a pass to the region the scene was drawn into.
fn set_viewport(pass: &mut wgpu::RenderPass, viewport: RenderViewport) {
    pass.set_viewport(
        viewport.x as f32,
        viewport.y as f32,
        viewport.width as f32,
        viewport.height as f32,
        0.0,
        1.0,
    );
    pass.set_scissor_rect(viewport.x, viewport.y, viewport.width, viewport.height);
}

/// The queue positions of the instances whose entity is outlined.
fn outlined_queue_positions(render_frame: &RenderFrame, render_queue: &[QueuedDraw]) -> Vec<u32> {
    if render_frame.outlines.entities.is_empty() {
        return Vec::new();
    }
    let outlined_entities: HashSet<Entity> =
        render_frame.outlines.entities.iter().copied().collect();
    render_queue
        .iter()
        .enumerate()
        .filter(|(_, queue_item)| {
            render_frame
                .instances
                .get(queue_item.frame_instance_index as usize)
                .is_some_and(|instance| outlined_entities.contains(&instance.entity))
        })
        .map(|(queue_position, _)| queue_position as u32)
        .collect()
}

/// Draw each queue position's mesh as the instance at that position; runs of
/// consecutive positions sharing a mesh become one draw.
fn draw_queue_positions(
    pass: &mut wgpu::RenderPass,
    overlay_frame: &OverlayFrame,
    queue_positions: impl Iterator<Item = u32>,
) {
    let mut bound_mesh: Option<(RendererMeshHandle, u32)> = None;
    let mut queue_position_run: Option<std::ops::Range<u32>> = None;
    for queue_position in queue_positions {
        let Some(queue_item) = overlay_frame.render_queue.get(queue_position as usize) else {
            continue;
        };
        let mesh_handle = queue_item.mesh;
        let run_continues = bound_mesh.is_some_and(|(bound, _)| bound == mesh_handle)
            && queue_position_run
                .as_ref()
                .is_some_and(|run| run.end == queue_position);
        if run_continues {
            if let Some(run) = &mut queue_position_run {
                run.end += 1;
            }
            continue;
        }
        if let (Some((_, index_count)), Some(run)) = (bound_mesh, queue_position_run.take()) {
            pass.draw_indexed(0..index_count, 0, run);
        }
        if bound_mesh.is_none_or(|(bound, _)| bound != mesh_handle) {
            let Some(mesh) = overlay_frame.storage.meshes.get(mesh_handle) else {
                bound_mesh = None;
                continue;
            };
            pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
            pass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            bound_mesh = Some((mesh_handle, mesh.index_count));
        }
        queue_position_run = Some(queue_position..queue_position + 1);
    }
    if let (Some((_, index_count)), Some(run)) = (bound_mesh, queue_position_run) {
        pass.draw_indexed(0..index_count, 0, run);
    }
}

/// Turns one surface's icon quads into vertices, in two lists: the depth-tested
/// one and the covered one.
///
/// The covered list is the same drawing with the tint muted by
/// [`HiddenLook`]'s brightness. It is drawn by the pass that keeps only the
/// pixels the scene is in front of, the same treatment a [`DebugDepth::Dimmed`]
/// line gets, from the same numbers.
fn icon_vertices(
    icons: &[IconQuad],
    view_projection: &pill_core::math::Matrix4f,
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

/// Turns the frame's debug lines and gizmo lines into screen-space quads. The
/// result is three lists: the ones the scene's depth hides, the ones that show
/// through the scene in a muted look, and the ones drawn on top.
///
/// Each quad is the segment widened by the line's half width plus its feather
/// on each side. Every corner carries its distance from the line's centre, so
/// the fragment shader can fade the edge. The widening happens in screen space
/// after projection, so a line keeps the same width at any depth. When
/// `is_editor_view` is false, the project's own debug lines still draw but the
/// editor's own line drawings - its drag guides and its gizmo handles - do not.
fn line_vertices(
    debug_frame: &DebugFrame,
    view_projection: &pill_core::math::Matrix4f,
    viewport_size: (f32, f32),
    is_editor_view: bool,
) -> (Vec<LineVertex>, Vec<LineVertex>, Vec<LineVertex>) {
    let quad_half_width_pixels = LINE_HALF_WIDTH + LINE_FEATHER;
    let push_line = |vertices: &mut Vec<LineVertex>,
                     start: [f32; 3],
                     end: [f32; 3],
                     color: [f32; 4],
                     checker: f32| {
        let Some(quad) = line_quad(
            start,
            end,
            view_projection,
            viewport_size,
            quad_half_width_pixels,
        ) else {
            return;
        };
        for (clip_position, side) in quad.into_iter().zip(LINE_QUAD_SIDES) {
            vertices.push(LineVertex {
                clip_position,
                color,
                across_pixels: side * quad_half_width_pixels,
                checker,
            });
        }
    };
    let dim = |color: [f32; 4], brightness: f32| {
        [
            color[0] * brightness,
            color[1] * brightness,
            color[2] * brightness,
            color[3],
        ]
    };
    let mut tested_vertices = Vec::new();
    let mut dimmed_vertices = Vec::new();
    let mut on_top_vertices = Vec::new();
    for line in debug_frame.visible_lines(is_editor_view) {
        match line.depth {
            DebugDepth::OnTop => {
                push_line(&mut on_top_vertices, line.start, line.end, line.color, 0.0);
            }
            DebugDepth::Hidden => {
                push_line(&mut tested_vertices, line.start, line.end, line.color, 0.0);
            }
            DebugDepth::Dimmed { hidden } => {
                // The part in front of the geometry keeps the line's colour.
                // The part the geometry covers is drawn as well, muted, from
                // the same vertices, under the pipeline that keeps only the
                // pixels the scene is in front of.
                push_line(&mut tested_vertices, line.start, line.end, line.color, 0.0);
                let checker = if hidden.checker { 1.0 } else { 0.0 };
                push_line(
                    &mut dimmed_vertices,
                    line.start,
                    line.end,
                    dim(line.color, hidden.brightness.clamp(0.0, 1.0)),
                    checker,
                );
            }
        }
    }
    for gizmo_line in &debug_frame.gizmo_lines {
        if is_editor_view {
            push_line(
                &mut on_top_vertices,
                gizmo_line.start,
                gizmo_line.end,
                gizmo_line.color,
                0.0,
            );
        }
    }
    (tested_vertices, dimmed_vertices, on_top_vertices)
}

/// The frame's gizmo triangles as screen-space triangles whose corners are
/// pushed `TRIANGLE_FEATHER` pixels out, and which the fragment shader feathers
/// back down to the silhouette the triangles really have. Returns an empty list
/// when `is_editor_view` is false; see [`line_vertices`].
fn triangle_vertices(
    debug_frame: &DebugFrame,
    view_projection: &pill_core::math::Matrix4f,
    viewport_size: (f32, f32),
    is_editor_view: bool,
) -> Vec<TriangleVertex> {
    if !is_editor_view {
        return Vec::new();
    }
    let mut vertices = Vec::new();
    for triangle in &debug_frame.gizmo_triangles {
        let barycentric_corners = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let projected_polygon: Vec<ClipVertex> = triangle
            .corners
            .iter()
            .zip(barycentric_corners)
            .map(|(corner, barycentric)| {
                let clip_position = (*view_projection
                    * glam::Vec4::new(corner[0], corner[1], corner[2], 1.0))
                .to_array();
                (clip_position, barycentric)
            })
            .collect();
        let polygon = clip_polygon_to_near(&projected_polygon);
        if polygon.len() < 3 {
            continue;
        }
        let expanded_polygon = expand_polygon(&polygon, viewport_size, TRIANGLE_FEATHER);
        for index in 1..expanded_polygon.len() - 1 {
            for (clip_position, barycentric) in [
                expanded_polygon[0],
                expanded_polygon[index],
                expanded_polygon[index + 1],
            ] {
                vertices.push(TriangleVertex {
                    clip_position,
                    color: triangle.color,
                    barycentric,
                });
            }
        }
    }
    vertices
}

/// The frame's gizmo points as screen-aligned quads of the requested pixel
/// size, each corner carrying its offset from the point's centre so the
/// fragment shader can test the silhouette per sample. Returns an empty list
/// when `is_editor_view` is false; see [`line_vertices`].
fn point_vertices(
    debug_frame: &DebugFrame,
    view_projection: &pill_core::math::Matrix4f,
    viewport_size: (f32, f32),
    is_editor_view: bool,
) -> Vec<PointVertex> {
    if !is_editor_view {
        return Vec::new();
    }
    let mut vertices = Vec::new();
    for point in &debug_frame.gizmo_points {
        let Some(quad) = point_quad(
            point.position,
            point.size_pixels,
            view_projection,
            viewport_size,
            0.0,
        ) else {
            continue;
        };
        let half_size_pixels = point.size_pixels.max(1.0) * 0.5;
        // The quad's corners in order, as offsets from the centre: two
        // triangles sharing the diagonal.
        let corner_offsets = [
            [-half_size_pixels, -half_size_pixels],
            [half_size_pixels, -half_size_pixels],
            [half_size_pixels, half_size_pixels],
            [-half_size_pixels, -half_size_pixels],
            [half_size_pixels, half_size_pixels],
            [-half_size_pixels, half_size_pixels],
        ];
        let shape_code = match point.shape {
            GizmoPointShape::Circle => 0,
            GizmoPointShape::Square => 1,
            GizmoPointShape::Diamond => 2,
        };
        for (clip_position, offset_pixels) in quad.into_iter().zip(corner_offsets) {
            vertices.push(PointVertex {
                clip_position,
                color: point.color,
                offset_pixels,
                half_size_pixels,
                shape_code,
            });
        }
    }
    vertices
}

/// The debug labels of one frame as a `pill_ui_frame` list over the bitmap
/// font.
///
/// A label is a screen-space textured quad like any UI, so the UI painter draws
/// it. The camera's view-projection places each label's anchor, and the list
/// carries the atlas texture the painter samples.
pub(crate) fn label_list(
    debug_frame: &DebugFrame,
    view_projection: &pill_core::math::Matrix4f,
    viewport: RenderViewport,
    is_editor_view: bool,
) -> DrawList {
    let mut draw_list = DrawList::new();
    let (atlas_width, atlas_height) = font::atlas_size();
    let (atlas_width, atlas_height) = (atlas_width as f32, atlas_height as f32);
    let to_painter_color = |color: [f32; 4]| {
        Color::rgba(
            linear_to_srgb(color[0]),
            linear_to_srgb(color[1]),
            linear_to_srgb(color[2]),
            color[3],
        )
    };
    for label in debug_frame.visible_labels(is_editor_view) {
        let Some((x, y)) = label_origin(label.anchor, view_projection, viewport) else {
            continue;
        };
        let scale = label.scale.max(0.1);
        let width = font::text_width(&label.text, scale);
        let height = font::line_height(scale);
        let aligned_x = match label.align {
            LabelAlign::Left => x,
            LabelAlign::Center => x - width * 0.5,
            LabelAlign::Right => x - width,
        };
        if let Some(background) = label.background {
            draw_list.push_quad(
                font::FONT_TEXTURE,
                Rect::from_min_size(Vector2f::new(aligned_x, y), Vector2f::new(width, height)),
                Vector2f::new(0.0, 0.0),
                Vector2f::new(0.0, 0.0),
                to_painter_color(background),
            );
        }
        for (offset, color) in [
            (font::GLYPH_SCALE * scale, LABEL_SHADOW_COLOR),
            (0.0, label.color),
        ] {
            let painter_color = to_painter_color(color);
            for quad in font::layout_text(&label.text, aligned_x + offset, y + offset, scale) {
                let rect = Rect::from_min_size(
                    Vector2f::new(quad.origin[0], quad.origin[1]),
                    Vector2f::new(quad.size[0], quad.size[1]),
                );
                let uv_min = Vector2f::new(
                    quad.atlas_origin[0] as f32 / atlas_width,
                    quad.atlas_origin[1] as f32 / atlas_height,
                );
                let uv_max = Vector2f::new(
                    (quad.atlas_origin[0] + font::GLYPH_WIDTH) as f32 / atlas_width,
                    (quad.atlas_origin[1] + font::GLYPH_HEIGHT) as f32 / atlas_height,
                );
                draw_list.push_quad(font::FONT_TEXTURE, rect, uv_min, uv_max, painter_color);
            }
        }
    }
    draw_list
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::UiRenderer;
    use pill_rendering_core::projection::to_pixels;

    /// Gizmo lines draw on top whatever their depth asks for. Every line
    /// becomes a six-vertex quad.
    #[test]
    fn lines_split_by_their_depth() {
        let mut draw = pill_renderer_api::DebugDraw::new(true);
        let style = pill_renderer_api::DebugStyle::default();
        draw.line([-1.0, 0.0, -5.0], [1.0, 0.0, -5.0], style);
        draw.line(
            [-1.0, 0.0, -5.0],
            [1.0, 0.0, -5.0],
            pill_renderer_api::DebugStyle {
                depth: pill_renderer_api::DebugDepth::OnTop,
                ..style
            },
        );
        draw.gizmo_line([-1.0, 0.0, -5.0], [1.0, 0.0, -5.0], [1.0, 4.0, 1.0, 1.0], 5);
        let frame = draw.collect_frame(0.016);
        let projection = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0);
        let (tested, dimmed, on_top) = line_vertices(&frame, &projection, (100.0, 100.0), true);
        assert_eq!(tested.len(), 6, "the hidden line is depth-tested");
        assert!(dimmed.is_empty(), "nothing asked to show through geometry");
        assert_eq!(on_top.len(), 12, "the on-top line and the gizmo line");
    }

    /// A line that shows through geometry becomes two vertex lists: the part in
    /// front and the muted part behind it. The check flag that marks the second
    /// list is written into each of its vertices.
    #[test]
    fn a_dimmed_line_draws_its_hidden_part_in_the_muted_look() {
        let mut draw = pill_renderer_api::DebugDraw::new(true);
        draw.line(
            [-1.0, 0.0, -5.0],
            [1.0, 0.0, -5.0],
            pill_renderer_api::DebugStyle {
                depth: pill_renderer_api::DebugDepth::Dimmed {
                    hidden: Default::default(),
                },
                ..pill_renderer_api::DebugStyle::default()
            },
        );
        let frame = draw.collect_frame(0.016);
        let projection = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0);
        let (tested, dimmed, on_top) = line_vertices(&frame, &projection, (100.0, 100.0), true);
        assert_eq!(tested.len(), 6, "the visible part keeps the line's colour");
        assert_eq!(dimmed.len(), 6, "the covered part is drawn too");
        assert!(on_top.is_empty());
        assert_eq!(dimmed[0].checker, 1.0, "the covered part is checkered");
        assert!(
            dimmed[0].color[0] < tested[0].color[0],
            "the covered part is muted"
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
        assert_eq!(
            tested[0].uv,
            [0.25, 0.5],
            "the first corner samples the cell's left edge at its top"
        );
        assert_eq!(
            tested[2].uv,
            [0.5, 0.75],
            "the far corner samples the cell's right edge at its bottom"
        );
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

    /// A surface that is not an editor view draws the project's own debug
    /// lines and no editor chrome. The editor's chrome lines (the drag guides
    /// it draws as plain debug lines but marks as its own), its gizmo lines and
    /// its gizmo triangles are all left out.
    #[test]
    fn a_game_surface_draws_its_debug_lines_without_the_editor_chrome() {
        let mut draw = pill_renderer_api::DebugDraw::new(true);
        draw.line(
            [-1.0, 0.0, -5.0],
            [1.0, 0.0, -5.0],
            pill_renderer_api::DebugStyle::default(),
        );
        draw.line(
            [-1.0, 1.0, -5.0],
            [1.0, 1.0, -5.0],
            pill_renderer_api::DebugStyle {
                editor_only: true,
                depth: pill_renderer_api::DebugDepth::OnTop,
                ..pill_renderer_api::DebugStyle::default()
            },
        );
        draw.gizmo_line([-1.0, 0.0, -5.0], [1.0, 0.0, -5.0], [1.0, 4.0, 1.0, 1.0], 5);
        draw.gizmo_triangle(
            [[-1.0, -1.0, -5.0], [1.0, -1.0, -5.0], [0.0, 1.0, -5.0]],
            [1.0, 1.0, 1.0, 1.0],
            7,
        );
        let frame = draw.collect_frame(0.016);
        let projection = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0);
        let (tested, dimmed, on_top) = line_vertices(&frame, &projection, (100.0, 100.0), false);
        assert_eq!(
            tested.len() + dimmed.len() + on_top.len(),
            6,
            "the project's own line stays, and the editor's guide does not"
        );
        assert!(triangle_vertices(&frame, &projection, (100.0, 100.0), false).is_empty());
        // The same frame on an editor view draws the chrome as well.
        let (editor_tested, editor_dimmed, editor_on_top) =
            line_vertices(&frame, &projection, (100.0, 100.0), true);
        assert_eq!(
            editor_tested.len() + editor_dimmed.len() + editor_on_top.len(),
            18,
            "the guide joins the gizmo line on an editor view"
        );
        assert_eq!(editor_on_top.len(), 12, "the guide is drawn on top");
        assert_eq!(
            triangle_vertices(&frame, &projection, (100.0, 100.0), true).len(),
            3
        );
    }

    /// A line entirely behind the camera draws nothing; one that crosses the
    /// near side draws the part that is in view.
    #[test]
    fn lines_behind_the_camera_are_clipped_away() {
        let projection = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0);
        let mut draw = pill_renderer_api::DebugDraw::new(true);
        let style = pill_renderer_api::DebugStyle::default();
        draw.line([-1.0, 0.0, 1.0], [1.0, 0.0, 2.0], style);
        let behind = draw.collect_frame(0.016);
        let (tested, dimmed, on_top) = line_vertices(&behind, &projection, (100.0, 100.0), true);
        assert!(tested.is_empty() && dimmed.is_empty() && on_top.is_empty());

        draw.line([-0.2, 2.0, 5.0], [1.0, -1.0, -5.0], style);
        let in_view = draw.collect_frame(0.016);
        let (tested, dimmed, on_top) = line_vertices(&in_view, &projection, (100.0, 100.0), true);
        assert_eq!(tested.len() + dimmed.len() + on_top.len(), 6);
    }

    /// A gizmo triangle's corners move out past their projection, so the
    /// feather has a band to fade in. They keep their barycentric corners, so
    /// the coverage still measures the true edge.
    #[test]
    fn gizmo_triangles_expand_for_antialiasing() {
        let projection = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0);
        let mut draw = pill_renderer_api::DebugDraw::new(true);
        let corners = [[-1.0, -1.0, -5.0], [1.0, -1.0, -5.0], [0.0, 1.0, -5.0]];
        draw.gizmo_triangle(corners, [1.0, 1.0, 1.0, 1.0], 7);
        let frame = draw.collect_frame(0.016);
        let vertices = triangle_vertices(&frame, &projection, (100.0, 100.0), true);
        assert_eq!(vertices.len(), 3);
        let mut barycentrics: Vec<[f32; 3]> =
            vertices.iter().map(|vertex| vertex.barycentric).collect();
        barycentrics.sort_by(|left, right| left.partial_cmp(right).unwrap());
        assert_eq!(
            barycentrics,
            vec![[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]]
        );
        let clip = (projection * glam::Vec4::new(corners[0][0], corners[0][1], corners[0][2], 1.0))
            .to_array();
        let (raw_x, raw_y) = to_pixels(clip, (100.0, 100.0));
        let (moved_x, moved_y) = to_pixels(vertices[0].clip_position, (100.0, 100.0));
        assert!(
            moved_x < raw_x && moved_y < raw_y,
            "{moved_x} {moved_y} vs {raw_x} {raw_y}"
        );

        let mut behind_draw = pill_renderer_api::DebugDraw::new(true);
        behind_draw.gizmo_triangle(
            [[-1.0, -1.0, 5.0], [1.0, -1.0, 5.0], [0.0, 1.0, 5.0]],
            [1.0, 1.0, 1.0, 1.0],
            7,
        );
        let behind = behind_draw.collect_frame(0.016);
        assert!(triangle_vertices(&behind, &projection, (100.0, 100.0), true).is_empty());
    }

    /// A point keeps its pixel size in every view: the drawn quad covers the
    /// same number of pixels at two viewport sizes, and a game view draws
    /// none of it.
    #[test]
    fn points_keep_their_pixel_size_in_every_view() {
        let projection = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0);
        let mut draw = pill_renderer_api::DebugDraw::new(true);
        draw.gizmo_point([0.0, 0.0, -5.0], 12.0, GizmoPointShape::Square, [1.0; 4], 3);
        let frame = draw.collect_frame(0.016);
        for viewport_size in [(200.0, 100.0), (800.0, 600.0)] {
            let vertices = point_vertices(&frame, &projection, viewport_size, true);
            assert_eq!(vertices.len(), 6);
            let pixels: Vec<(f32, f32)> = vertices
                .iter()
                .map(|vertex| to_pixels(vertex.clip_position, viewport_size))
                .collect();
            let min_x = pixels.iter().map(|at| at.0).fold(f32::INFINITY, f32::min);
            let max_x = pixels
                .iter()
                .map(|at| at.0)
                .fold(f32::NEG_INFINITY, f32::max);
            assert!(
                (max_x - min_x - 12.0).abs() < 1e-3,
                "{viewport_size:?}: {} pixels wide",
                max_x - min_x
            );
        }
        assert!(point_vertices(&frame, &projection, (200.0, 100.0), false).is_empty());
    }

    /// A device and queue without a surface, forcing the platform's fallback
    /// adapter (WARP on Windows) so the test runs without a GPU. Returns `None`
    /// when the machine offers no adapter, or no device for it.
    async fn windowless_device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            flags: wgpu::InstanceFlags::from_build_config(),
            backend_options: wgpu::BackendOptions::default(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::default(),
                compatible_surface: None,
                force_fallback_adapter: true,
                apply_limit_buckets: false,
            })
            .await
            .ok()?;
        adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("overlay label test device"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default(),
                memory_hints: wgpu::MemoryHints::default(),
                trace: wgpu::Trace::default(),
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
                default_queue: wgpu::QueueDescriptor::default(),
            })
            .await
            .ok()
    }

    /// Draw `draw_list` with `painter` into a transparent sRGB target of
    /// `target_size` and read its pixels back as tightly packed RGBA8 rows.
    fn render_pixels(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        painter: &mut UiRenderer,
        target_size: (u32, u32),
        draw_list: &DrawList,
    ) -> Vec<u8> {
        let target_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("overlay label test target"),
            size: wgpu::Extent3d {
                width: target_size.0,
                height: target_size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let target_view = target_texture.create_view(&wgpu::TextureViewDescriptor::default());
        // A texture-to-buffer copy pads every row to the copy alignment.
        let row_bytes = target_size.0 as usize * 4;
        let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;
        let padded_row_bytes = row_bytes.div_ceil(alignment) * alignment;
        let readback_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("overlay label test readback"),
            size: (padded_row_bytes * target_size.1 as usize) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("overlay label test encoder"),
        });
        painter.render(
            device,
            queue,
            &mut encoder,
            &target_view,
            target_size,
            &[(draw_list, 1.0)],
        );
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback_buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row_bytes as u32),
                    rows_per_image: Some(target_size.1),
                },
            },
            wgpu::Extent3d {
                width: target_size.0,
                height: target_size.1,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(Some(encoder.finish()));

        let readback_slice = readback_buffer.slice(..);
        let (sender, receiver) = std::sync::mpsc::channel();
        readback_slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
        device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: None,
            })
            .expect("the readback finishes");
        receiver
            .recv()
            .expect("the map callback ran")
            .expect("the readback maps");
        let mapped_bytes = readback_slice.get_mapped_range().expect("the mapped range");
        let mut pixels = Vec::with_capacity(row_bytes * target_size.1 as usize);
        for row in 0..target_size.1 as usize {
            let start = row * padded_row_bytes;
            pixels.extend_from_slice(&mapped_bytes[start..start + row_bytes]);
        }
        pixels
    }

    /// A debug label drawn through the UI painter shows its linear debug
    /// colour, encoded into the sRGB target, only where its glyph is lit, and
    /// over its shadow one glyph pixel down and right. The test is skipped on a
    /// machine with no adapter at all.
    #[test]
    fn labels_draw_through_the_painter_in_their_linear_colour() {
        let Some((device, queue)) = pill_core::platform::futures::block_on(windowless_device())
        else {
            eprintln!("no wgpu adapter on this machine; the label render test is skipped");
            return;
        };
        let mut painter = UiRenderer::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
        painter.apply_texture_set(&device, &queue, &font::texture_set());

        // `|` lights its glyph's middle column, so the text covers x 4..6 and
        // y 0..14, and the shadow x 6..8 and y 2..16.
        let mut draw = pill_renderer_api::DebugDraw::new(true);
        let style = pill_renderer_api::DebugStyle::colored([0.5, 0.25, 1.0, 1.0]);
        draw.label_screen(0.0, 0.0, "|", style);
        let frame = draw.collect_frame(0.016);
        let label_draw_list = label_list(
            &frame,
            &pill_core::math::Matrix4f::IDENTITY,
            RenderViewport::new(0, 0, 32, 32),
            true,
        );
        let size = (32u32, 32u32);
        let pixels = render_pixels(&device, &queue, &mut painter, size, &label_draw_list);
        let pixel = |x: u32, y: u32| {
            let start = ((y * size.0 + x) * 4) as usize;
            [
                pixels[start],
                pixels[start + 1],
                pixels[start + 2],
                pixels[start + 3],
            ]
        };

        // Linear 0.5 and 0.25 encode to sRGB 188 and 137.
        let text_pixel = pixel(5, 1);
        let expected_text_pixel = [188, 137, 255, 255];
        for (channel, (got, want)) in text_pixel.iter().zip(expected_text_pixel).enumerate() {
            assert!(
                got.abs_diff(want) <= 1,
                "text channel {channel}: {text_pixel:?} vs {expected_text_pixel:?}"
            );
        }
        let shadow_pixel = pixel(7, 8);
        assert_eq!(
            &shadow_pixel[..3],
            &[0, 0, 0],
            "the shadow is black: {shadow_pixel:?}"
        );
        assert!(
            shadow_pixel[3].abs_diff(217) <= 1,
            "the shadow is 85% opaque: {shadow_pixel:?}"
        );
        assert_eq!(pixel(20, 20), [0, 0, 0, 0], "nothing outside the label");
    }
}
