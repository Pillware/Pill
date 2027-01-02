//! The overlay's debug drawer: the project's debug lines at their three depth
//! looks, the gizmo handle lines, triangles and points, and the debug labels.
//!
//! # Responsibilities
//!
//! - Build the debug pipelines ([`DebugDrawer::new`]).
//! - Prepare one surface's debug geometry: build and upload the line, triangle
//!   and point vertex buffers ([`DebugDrawer::prepare`]).
//! - Draw the prepared geometry inside the overlay's one pass
//!   ([`DebugDrawer::draw`]).
//! - Lay the frame's debug labels out as a `pill_ui_frame` draw list
//!   ([`label_list`]).
//!
//! # Design
//!
//! The drawer draws on every surface: the project's own debug lines are not
//! editor chrome. The editor-only items - gizmo lines, triangles and points -
//! are filtered before any vertex is built: only an editor view draws them,
//! and a gizmo line or triangle that names a surface draws on that one alone.

// External crates
use pill_core::math::{Matrix4f, Vector2f};
use pill_renderer_api::{DebugDepth, DebugFrame, GizmoPointShape, LabelAlign, SurfaceId};
use pill_rendering::color_space::linear_to_srgb;
use pill_rendering_core::projection::{
    clip_polygon_to_near, expand_polygon, label_origin, line_quad, point_quad, ClipVertex,
};
use pill_ui_frame::{Color, DrawList, Rect};

// Current crate
use super::{attributes, create_depth_state, create_pipeline, font, PipelineDescription};
use crate::components::RenderViewport;
use crate::gpu::stream_buffer::StreamBuffer;

// =============================================================================
// Constants
// =============================================================================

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

// =============================================================================
// Vertex Types
// =============================================================================

/// One corner of a line's quad after projection.
///
/// It carries the clip-space position, the colour, and how far in pixels the
/// corner sits from the line's centre (negative on the other side). The
/// fragment shader turns that distance into coverage.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct LineVertex {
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
pub(super) struct TriangleVertex {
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
pub(super) struct PointVertex {
    clip_position: [f32; 4],
    color: [f32; 4],
    offset_pixels: [f32; 2],
    half_size_pixels: f32,
    shape_code: u32,
}

// =============================================================================
// Prepared Debug Draw
// =============================================================================

/// The debug geometry one surface uploaded, with each draw's vertex count.
pub(crate) struct PreparedDebugDraw {
    depth_tested_lines: Option<(wgpu::Buffer, u32)>,
    dimmed_lines: Option<(wgpu::Buffer, u32)>,
    on_top_lines: Option<(wgpu::Buffer, u32)>,
    gizmo_triangles: Option<(wgpu::Buffer, u32)>,
    gizmo_points: Option<(wgpu::Buffer, u32)>,
}

impl PreparedDebugDraw {
    /// Whether this surface uploaded no debug geometry at all.
    pub(crate) fn is_empty(&self) -> bool {
        self.depth_tested_lines.is_none()
            && self.dimmed_lines.is_none()
            && self.on_top_lines.is_none()
            && self.gizmo_triangles.is_none()
            && self.gizmo_points.is_none()
    }
}

// =============================================================================
// Debug Drawer
// =============================================================================

/// The debug pipelines and the vertex buffers they read.
pub(crate) struct DebugDrawer {
    depth_tested_lines_pipeline: wgpu::RenderPipeline,
    dimmed_lines_pipeline: wgpu::RenderPipeline,
    on_top_lines_pipeline: wgpu::RenderPipeline,
    on_top_triangles_pipeline: wgpu::RenderPipeline,
    on_top_points_pipeline: wgpu::RenderPipeline,
    tested_lines_buffer: StreamBuffer,
    dimmed_lines_buffer: StreamBuffer,
    on_top_lines_buffer: StreamBuffer,
    triangles_buffer: StreamBuffer,
    points_buffer: StreamBuffer,
}

impl DebugDrawer {
    /// Creates the debug pipelines and their vertex buffers.
    ///
    /// `color_format` is the format of the surface the overlay draws into, and
    /// `depth_format` is the format of the depth buffer the scene's geometry
    /// writes. Every debug pipeline binds `camera_bind_group_layout` at group
    /// 0.
    pub(crate) fn new(
        device: &wgpu::Device,
        color_format: wgpu::TextureFormat,
        depth_format: wgpu::TextureFormat,
        camera_bind_group_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        // Step 1: Create the shader module and the camera's pipeline layout.
        let debug_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("overlay_debug_primitives"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../res/shaders/overlay/debug_primitives.wgsl").into(),
            ),
        });
        let camera_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("overlay_debug_camera"),
                bind_group_layouts: &[Some(camera_bind_group_layout)],
                immediate_size: 0,
            });

        // Step 2: Build the vertex layouts and the depth states every debug
        // pipeline shares.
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
        let blended_color_target = Some(wgpu::ColorTargetState {
            format: color_format,
            blend: Some(wgpu::BlendState::ALPHA_BLENDING),
            write_mask: wgpu::ColorWrites::ALL,
        });
        let tested_depth_state =
            create_depth_state(depth_format, wgpu::CompareFunction::LessEqual, false);
        let on_top_depth_state =
            create_depth_state(depth_format, wgpu::CompareFunction::Always, false);
        let dimmed_depth_state =
            create_depth_state(depth_format, wgpu::CompareFunction::Greater, false);

        // Step 3: Create one pipeline per debug draw the overlay records, then
        // the buffers it streams the vertices through.
        let pipeline_description =
            |label,
             vertex_entry_point,
             fragment_entry_point,
             vertex_buffer_layouts,
             color_target,
             depth_stencil| PipelineDescription {
                label,
                pipeline_layout: &camera_pipeline_layout,
                shader_module: &debug_module,
                vertex_entry_point,
                fragment_entry_point,
                vertex_buffer_layouts,
                topology: wgpu::PrimitiveTopology::TriangleList,
                color_target,
                depth_stencil,
            };
        let line_vertex_layouts = std::slice::from_ref(&line_vertex_layout);
        let triangle_vertex_layouts = std::slice::from_ref(&triangle_vertex_layout);
        let point_vertex_layouts = std::slice::from_ref(&point_vertex_layout);
        Self {
            depth_tested_lines_pipeline: create_pipeline(
                device,
                pipeline_description(
                    "overlay_lines_tested",
                    "line_vertex",
                    "line_fragment",
                    line_vertex_layouts,
                    blended_color_target.clone(),
                    Some(tested_depth_state),
                ),
            ),
            on_top_lines_pipeline: create_pipeline(
                device,
                pipeline_description(
                    "overlay_lines_on_top",
                    "line_vertex",
                    "line_fragment",
                    line_vertex_layouts,
                    blended_color_target.clone(),
                    Some(on_top_depth_state.clone()),
                ),
            ),
            dimmed_lines_pipeline: create_pipeline(
                device,
                pipeline_description(
                    "overlay_lines_dimmed",
                    "line_vertex",
                    "dimmed_line_fragment",
                    line_vertex_layouts,
                    blended_color_target.clone(),
                    Some(dimmed_depth_state),
                ),
            ),
            on_top_triangles_pipeline: create_pipeline(
                device,
                pipeline_description(
                    "overlay_triangles_on_top",
                    "triangle_vertex",
                    "triangle_fragment",
                    triangle_vertex_layouts,
                    blended_color_target.clone(),
                    Some(on_top_depth_state.clone()),
                ),
            ),
            on_top_points_pipeline: create_pipeline(
                device,
                pipeline_description(
                    "overlay_points_on_top",
                    "point_vertex",
                    "point_fragment",
                    point_vertex_layouts,
                    blended_color_target,
                    Some(on_top_depth_state),
                ),
            ),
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

    /// Builds and uploads one surface's debug geometry: the lines at their
    /// three depth looks, the gizmo triangles and the points.
    ///
    /// `editor_view_surface` is the surface's id when it is an editor view,
    /// and `None` for a game's surface, which draws no editor chrome.
    pub(crate) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        debug_frame: &DebugFrame,
        view_projection: &Matrix4f,
        viewport_size: (f32, f32),
        editor_view_surface: Option<SurfaceId>,
    ) -> PreparedDebugDraw {
        let (tested_vertices, dimmed_vertices, on_top_vertices) = line_vertices(
            debug_frame,
            view_projection,
            viewport_size,
            editor_view_surface,
        );
        let triangles = triangle_vertices(
            debug_frame,
            view_projection,
            viewport_size,
            editor_view_surface,
        );
        let points = point_vertices(
            debug_frame,
            view_projection,
            viewport_size,
            editor_view_surface.is_some(),
        );
        let depth_tested_lines = upload_vertices(
            &mut self.tested_lines_buffer,
            device,
            queue,
            bytemuck::cast_slice(&tested_vertices),
            tested_vertices.len() as u32,
        );
        let dimmed_lines = upload_vertices(
            &mut self.dimmed_lines_buffer,
            device,
            queue,
            bytemuck::cast_slice(&dimmed_vertices),
            dimmed_vertices.len() as u32,
        );
        let on_top_lines = upload_vertices(
            &mut self.on_top_lines_buffer,
            device,
            queue,
            bytemuck::cast_slice(&on_top_vertices),
            on_top_vertices.len() as u32,
        );
        let gizmo_triangles = upload_vertices(
            &mut self.triangles_buffer,
            device,
            queue,
            bytemuck::cast_slice(&triangles),
            triangles.len() as u32,
        );
        let gizmo_points = upload_vertices(
            &mut self.points_buffer,
            device,
            queue,
            bytemuck::cast_slice(&points),
            points.len() as u32,
        );
        PreparedDebugDraw {
            depth_tested_lines,
            dimmed_lines,
            on_top_lines,
            gizmo_triangles,
            gizmo_points,
        }
    }

    /// Draws the prepared debug geometry into the overlay's pass: tested,
    /// dimmed and on-top lines, then gizmo triangles, then points.
    pub(crate) fn draw(
        &self,
        pass: &mut wgpu::RenderPass,
        camera_bind_group: &wgpu::BindGroup,
        prepared: &PreparedDebugDraw,
    ) {
        pass.set_bind_group(0, camera_bind_group, &[]);
        let debug_draws = [
            (
                &self.depth_tested_lines_pipeline,
                &prepared.depth_tested_lines,
            ),
            (&self.dimmed_lines_pipeline, &prepared.dimmed_lines),
            (&self.on_top_lines_pipeline, &prepared.on_top_lines),
            (&self.on_top_triangles_pipeline, &prepared.gizmo_triangles),
            (&self.on_top_points_pipeline, &prepared.gizmo_points),
        ];
        for (pipeline, draw) in debug_draws {
            if let Some((buffer, vertex_count)) = draw {
                pass.set_pipeline(pipeline);
                pass.set_vertex_buffer(0, buffer.slice(..));
                pass.draw(0..*vertex_count, 0..1);
            }
        }
    }
}

/// Uploads one vertex list and keeps its buffer and count, or `None` when the
/// list is empty.
fn upload_vertices(
    stream_buffer: &mut StreamBuffer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    bytes: &[u8],
    vertex_count: u32,
) -> Option<(wgpu::Buffer, u32)> {
    stream_buffer
        .write(device, queue, bytes)
        .cloned()
        .map(|buffer| (buffer, vertex_count))
}

/// Turns the frame's debug lines and gizmo lines into screen-space quads. The
/// result is three lists: the ones the scene's depth hides, the ones that show
/// through the scene in a muted look, and the ones drawn on top.
///
/// Each quad is the segment widened by the line's half width plus its feather
/// on each side. Every corner carries its distance from the line's centre, so
/// the fragment shader can fade the edge. The widening happens in screen space
/// after projection, so a line keeps the same width at any depth. When
/// `editor_view_surface` is `None` (a game's surface), the project's own debug
/// lines still draw but the editor's own line drawings - its drag guides and
/// its gizmo handles - do not. On an editor view, a gizmo line that names
/// another surface is left out.
fn line_vertices(
    debug_frame: &DebugFrame,
    view_projection: &Matrix4f,
    viewport_size: (f32, f32),
    editor_view_surface: Option<SurfaceId>,
) -> (Vec<LineVertex>, Vec<LineVertex>, Vec<LineVertex>) {
    let is_editor_view = editor_view_surface.is_some();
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
        if editor_view_surface.is_some_and(|surface| gizmo_line.is_drawn_on(surface)) {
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
/// when `editor_view_surface` is `None`; see [`line_vertices`]. A triangle
/// that names another surface is left out.
fn triangle_vertices(
    debug_frame: &DebugFrame,
    view_projection: &Matrix4f,
    viewport_size: (f32, f32),
    editor_view_surface: Option<SurfaceId>,
) -> Vec<TriangleVertex> {
    let Some(surface) = editor_view_surface else {
        return Vec::new();
    };
    let mut vertices = Vec::new();
    for triangle in debug_frame
        .gizmo_triangles
        .iter()
        .filter(|triangle| triangle.is_drawn_on(surface))
    {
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
    view_projection: &Matrix4f,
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
    view_projection: &Matrix4f,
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
    use pill_ui_frame::DrawList;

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
        let (tested, dimmed, on_top) =
            line_vertices(&frame, &projection, (100.0, 100.0), Some(SurfaceId(0)));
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
        let (tested, dimmed, on_top) =
            line_vertices(&frame, &projection, (100.0, 100.0), Some(SurfaceId(0)));
        assert_eq!(tested.len(), 6, "the visible part keeps the line's colour");
        assert_eq!(dimmed.len(), 6, "the covered part is drawn too");
        assert!(on_top.is_empty());
        assert_eq!(dimmed[0].checker, 1.0, "the covered part is checkered");
        assert!(
            dimmed[0].color[0] < tested[0].color[0],
            "the covered part is muted"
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
        let (tested, dimmed, on_top) =
            line_vertices(&behind, &projection, (100.0, 100.0), Some(SurfaceId(0)));
        assert!(tested.is_empty() && dimmed.is_empty() && on_top.is_empty());

        draw.line([-0.2, 2.0, 5.0], [1.0, -1.0, -5.0], style);
        let in_view = draw.collect_frame(0.016);
        let (tested, dimmed, on_top) =
            line_vertices(&in_view, &projection, (100.0, 100.0), Some(SurfaceId(0)));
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
        let vertices = triangle_vertices(&frame, &projection, (100.0, 100.0), Some(SurfaceId(0)));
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
        assert!(
            triangle_vertices(&behind, &projection, (100.0, 100.0), Some(SurfaceId(0))).is_empty()
        );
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
        let (tested, dimmed, on_top) = line_vertices(&frame, &projection, (100.0, 100.0), None);
        assert_eq!(
            tested.len() + dimmed.len() + on_top.len(),
            6,
            "the project's own line stays, and the editor's guide does not"
        );
        assert!(triangle_vertices(&frame, &projection, (100.0, 100.0), None).is_empty());
        // The same frame on an editor view draws the chrome as well.
        let (editor_tested, editor_dimmed, editor_on_top) =
            line_vertices(&frame, &projection, (100.0, 100.0), Some(SurfaceId(0)));
        assert_eq!(
            editor_tested.len() + editor_dimmed.len() + editor_on_top.len(),
            18,
            "the guide joins the gizmo line on an editor view"
        );
        assert_eq!(editor_on_top.len(), 12, "the guide is drawn on top");
        assert_eq!(
            triangle_vertices(&frame, &projection, (100.0, 100.0), Some(SurfaceId(0))).len(),
            3
        );
    }

    /// A gizmo line or triangle that names a surface draws on that editor view
    /// alone, so each view can show a gizmo sized for its own camera.
    #[test]
    fn a_gizmo_naming_one_surface_draws_on_that_surface_alone() {
        let mut draw = pill_renderer_api::DebugDraw::new(true);
        draw.push_gizmo_line(pill_renderer_api::GizmoLine {
            start: [-1.0, 0.0, -5.0],
            end: [1.0, 0.0, -5.0],
            color: [1.0, 1.0, 1.0, 1.0],
            handle: 5,
            surface: Some(SurfaceId(2)),
        });
        draw.push_gizmo_triangle(pill_renderer_api::GizmoTriangle {
            corners: [[-1.0, -1.0, -5.0], [1.0, -1.0, -5.0], [0.0, 1.0, -5.0]],
            color: [1.0, 1.0, 1.0, 1.0],
            handle: 7,
            surface: Some(SurfaceId(2)),
        });
        let frame = draw.collect_frame(0.016);
        let projection = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0);
        let (_, _, named_on_top) =
            line_vertices(&frame, &projection, (100.0, 100.0), Some(SurfaceId(2)));
        assert_eq!(named_on_top.len(), 6, "the named surface draws the line");
        assert_eq!(
            triangle_vertices(&frame, &projection, (100.0, 100.0), Some(SurfaceId(2))).len(),
            3,
            "the named surface draws the triangle"
        );
        let (_, _, other_on_top) =
            line_vertices(&frame, &projection, (100.0, 100.0), Some(SurfaceId(3)));
        assert!(
            other_on_top.is_empty(),
            "another editor view leaves the line out"
        );
        assert!(
            triangle_vertices(&frame, &projection, (100.0, 100.0), Some(SurfaceId(3))).is_empty(),
            "another editor view leaves the triangle out"
        );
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
