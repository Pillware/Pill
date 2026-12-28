//! The overlay: everything drawn on top of the scene, after the project's
//! rendering chain has drawn it.
//!
//! The overlay is two drawers recorded into one render pass: the debug drawer
//! draws the project's debug lines, gizmo handles and labels on every surface,
//! and the editor drawer draws the selection outline, the scene grid and the
//! scene icons on the surfaces the frame marks as editor views. Last, the
//! debug labels are laid out for the UI painter to draw.
//!
//! # Responsibilities
//!
//! - Build the two drawers' pipelines once, beside the rendering chain's
//!   ([`Overlay::new`]).
//! - Decide what one surface draws and record its one pass: the editor's grid
//!   and outline edge, the debug lines, gizmos and points, then the editor's
//!   scene icons ([`Overlay::record`]).
//! - Keep the pipeline building blocks both drawers share
//!   ([`PipelineDescription`], `create_pipeline`, `create_depth_state`,
//!   `set_viewport`).
//! - Hand the debug labels to the UI painter as a `pill_ui_frame` list over
//!   the bitmap font (`label_list`, [`font::texture_set`]).
//!
//! # Design
//!
//! None of this goes through the rendering chain. A project's rendering chain decides how its
//! scene looks, but an outline or a debug line has to look the same whatever
//! the rendering chain is. The overlay draws after the rendering chain into the same surface view
//! and reads the depth buffer the rendering chain's geometry passes left, so geometry in
//! front of a depth-tested line hides it. The mask pass draws the frame's
//! instances straight from the instance buffer the rendering chain already uploaded, so
//! a scene slot is also an instance index there.
//!
//! Both drawers share one `LoadOp::Load` pass per surface - a pass per drawer
//! would add a load/store per surface on tile-based GPUs: the editor drawer's
//! `draw_under` draws the grid and outline edge, the debug drawer's `draw`
//! draws the lines, triangles and points, and the editor drawer's `draw_over`
//! draws the icons last.
//!
//! Lines and gizmo triangles are anti-aliased without multisampling. Their
//! corners are projected on the processor, each shape is widened in screen
//! space by its feather, and the shape's fragment shader fades that band back
//! down to the edge the shape really has. The outline fades the outermost pixel
//! of the band it traces around the mask. Multisampling would cost every
//! surface of every frontend; this costs only the overlay's own primitives.
// Standard library

// External crates
use pill_renderer_api::editor::icons::IconQuad;
use pill_rendering_core::scene::SceneData;
use pill_ui_frame::UiTexture;

// Current crate
use crate::components::RenderViewport;
use crate::error::{try_run_gpu_work_capturing_errors, RendererError, Result};
use crate::frame::{render_queue::QueuedDraw, RenderFrame};
use crate::resources::{RendererCamera, RendererResourceStorage};

/// The bitmap font the debug labels are drawn in, and its painter texture.
pub(crate) mod font;

mod debug_drawer;
mod editor_drawer;

pub(crate) use debug_drawer::label_list;
use debug_drawer::DebugDrawer;
pub(crate) use editor_drawer::OverlayTargets;
use editor_drawer::{outlined_slots, EditorDrawInputs, EditorDrawer};

// =============================================================================
// Overlay Frame
// =============================================================================

/// One surface's frame, as the overlay needs it.
pub(crate) struct OverlayFrame<'a> {
    /// The surface being drawn.
    pub surface: u32,
    /// The view the rendering chain drew into.
    pub color_view: &'a wgpu::TextureView,
    /// The depth the rendering chain's geometry left.
    pub depth_view: &'a wgpu::TextureView,
    /// The region the scene was drawn into.
    pub viewport: RenderViewport,
    /// The camera the surface was drawn through.
    pub camera: &'a RendererCamera,
    /// The render frame this surface draws its overlay from.
    pub frame: &'a RenderFrame,
    pub render_queue: &'a [QueuedDraw],
    pub scene: &'a SceneData,
    /// The instance buffer the rendering chain drew from.
    pub instance_buffer: &'a wgpu::Buffer,
    /// The storage the queue's meshes are fetched from.
    pub storage: &'a RendererResourceStorage,
    /// The scene icons this surface shows, in the editor's own order.
    pub icons: &'a [IconQuad],
}

// =============================================================================
// Overlay
// =============================================================================

/// The overlay's two drawers: the project's debug drawing on every surface and
/// the editor's chrome on editor views.
///
/// One overlay serves every surface; what it draws into is made per surface
/// ([`OverlayTargets`]), because the mask is sized to the surface it belongs
/// to.
pub(crate) struct Overlay {
    /// The project's debug drawing: lines at their three depth looks, gizmo
    /// triangles and points.
    debug: DebugDrawer,
    /// The editor's chrome: the selection outline, the scene grid and the
    /// scene icons.
    editor: EditorDrawer,
}

/// A vertex attribute list for consecutive fields.
macro_rules! attributes {
    ($($location:expr => $format:ident),* $(,)?) => {
        &wgpu::vertex_attr_array![$($location => $format),*]
    };
}

pub(super) use attributes;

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
        Self {
            debug: DebugDrawer::new(device, color_format, depth_format, camera_bind_group_layout),
            editor: EditorDrawer::new(device, color_format, depth_format, camera_bind_group_layout),
        }
    }

    /// Creates the overlay targets for a surface `width` pixels wide and
    /// `height` pixels tall.
    ///
    /// They are made when the surface is attached or resized, so the overlay's
    /// targets follow the surface they are sized to rather than a cache keyed
    /// by size.
    pub(crate) fn new_targets(&self, device: &wgpu::Device, size: (u32, u32)) -> OverlayTargets {
        self.editor.new_targets(device, size)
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
        self.editor.set_icon_sheet(device, queue, icon_sheet);
    }

    /// Records one surface's overlay after its rendering chain has drawn: the outlines,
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
        let outlined_slots = if is_editor_view {
            outlined_slots(render_frame, overlay_frame.scene)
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
            && outlined_slots.is_empty()
            && grid_cell_size.is_none()
            && overlay_frame.icons.is_empty()
        {
            return;
        }

        // Step 2: Prepare the pass inputs. The editor drawer records the
        // outline mask pass and its uniforms; both drawers upload their vertex
        // buffers before the pass opens.
        let prepared_editor = self.editor.prepare(
            device,
            queue,
            encoder,
            &EditorDrawInputs {
                overlay_targets,
                overlay_frame: &overlay_frame,
                outlined_slots: &outlined_slots,
                grid_cell_size,
                grid_colour: render_frame.grid_colour,
                grid_line_width: render_frame.grid_line_width,
            },
        );
        let view_projection = &overlay_frame.camera.parameters_data.view_projection_matrix;
        let viewport_size = (
            overlay_frame.viewport.width.max(1) as f32,
            overlay_frame.viewport.height.max(1) as f32,
        );
        let prepared_debug = self.debug.prepare(
            device,
            queue,
            &render_frame.debug,
            view_projection,
            viewport_size,
            is_editor_view.then_some(pill_renderer_api::SurfaceId(overlay_frame.surface)),
        );

        // Step 3: Draw the overlay into the surface, in one pass: the editor's
        // grid and outline edge, the debug geometry, then the editor's icons.
        if !prepared_editor.is_empty() || !prepared_debug.is_empty() {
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
            self.editor.draw_under(
                &mut pass,
                overlay_targets,
                &overlay_frame.camera.bind_group,
                overlay_frame.viewport,
                &prepared_editor,
            );
            self.debug
                .draw(&mut pass, &overlay_frame.camera.bind_group, &prepared_debug);
            self.editor.draw_over(&mut pass, &prepared_editor);
        }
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

/// Creates one render pipeline from the settings [`PipelineDescription`]
/// carries.
fn create_pipeline(
    device: &wgpu::Device,
    description: PipelineDescription,
) -> wgpu::RenderPipeline {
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
}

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
