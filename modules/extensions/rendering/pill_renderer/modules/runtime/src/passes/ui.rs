//! # Responsibilities
//! - Draws the debug labels, then the game's UI, over everything else.

// Standard library
use std::borrow::Cow;

// External crates
use pill_renderer_api::editor::GBufferDebugView;
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, Target};
use pill_renderer_api::{DebugDepth, DebugFrame, DebugLabel, LabelAlign, LabelAnchor};

// Current crate
use super::renderer;
use crate::error::Result;
use crate::overlay::label_list;
use crate::renderer::{not_drawing, RecordedPass};
use crate::Renderer;

/// Draws the debug labels and the UI over everything else.
pub(crate) struct UiPass {
    pub(crate) surface: Target,
}

impl Pass for UiPass {
    type Gpu = ();

    fn name(&self) -> &str {
        "ui"
    }

    fn io(&self, io: &mut PassIo) {
        io.write(self.surface);
    }

    fn init(&self, _ctx: &mut InitContext<'_>) -> Result<()> {
        Ok(())
    }

    fn draw(&mut self, _gpu: &mut (), frame: &mut FrameContext<'_>) -> Result<()> {
        let (data, view) = (frame.data, frame.view());
        frame.clear_if_unwritten(self.surface)?;
        let Renderer {
            state, recording, ..
        } = renderer(frame.gpu)?;
        let recording = recording.as_mut().ok_or_else(not_drawing)?;
        let camera = state.renderer_resource_storage.camera(recording.camera)?;
        let is_editor_view = data.editor_views.contains(&view.surface);
        let mut debug = Cow::Borrowed(&data.debug);
        if is_editor_view && data.gbuffer_debug_view == Some(GBufferDebugView::GraphSummary) {
            let corner = [view.viewport.x as f32 + 8.0, view.viewport.y as f32 + 8.0];
            list_passes(debug.to_mut(), view.surface.0, &recording.passes, corner);
        }
        let labels = label_list(
            &debug,
            &camera.parameters_data.view_projection_matrix,
            view.viewport,
            is_editor_view,
        );
        state.record_ui(
            view.surface.0,
            &mut recording.encoder,
            &recording.color_view,
            recording.size,
            data,
            &labels,
        );
        Ok(())
    }
}

/// Writes what each pass before this one did, one label a line.
fn list_passes(debug: &mut DebugFrame, surface: u32, passes: &[RecordedPass], corner: [f32; 2]) {
    let mut lines = vec![format!("GRAPH SURFACE {surface}")];
    lines.extend(passes.iter().map(|pass| {
        let name = pass.part.pass_name(&pass.name);
        match &pass.skipped {
            None => format!("RAN {name}"),
            Some(reason) => format!("DROP {name} {reason}"),
        }
    }));
    let labels = lines
        .into_iter()
        .enumerate()
        .map(|(line, text)| DebugLabel {
            anchor: LabelAnchor::Screen {
                x: corner[0],
                y: corner[1] + line as f32 * 12.0,
            },
            text,
            color: [0.9, 0.95, 1.0, 1.0],
            depth: DebugDepth::OnTop,
            editor_only: true,
            scale: 0.8,
            align: LabelAlign::Left,
            background: Some([0.0, 0.0, 0.0, 0.65]),
        });
    debug.labels.extend(labels);
}
