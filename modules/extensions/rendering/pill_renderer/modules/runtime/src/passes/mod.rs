//! # Responsibilities
//! - Holds the passes that need this renderer itself instead of only its `Gpu` interface.

mod file;
mod gbuffer;
mod gbuffer_view;
mod overlay;
mod ui;

pub(crate) use file::FilePasses;
pub(crate) use gbuffer::{GBufferPass, GBufferTargets, OwnStages, ShaderParts};
pub(crate) use gbuffer_view::{GBufferViewPass, Shown};
pub(crate) use overlay::OverlayPass;
pub(crate) use ui::UiPass;

// External crates
use pill_renderer_api::gpu::Gpu;
#[cfg(ray_tracing_enabled)]
use pill_renderer_api::{
    pass::{FrameContext, PixelBuffer},
    providers::Role,
};

// Current crate
use crate::error::{RendererError, Result};
#[cfg(ray_tracing_enabled)]
use crate::renderer::not_drawing;
use crate::Renderer;

/// The renderer behind the interface. Only a test draws these passes with anything else.
pub(crate) fn renderer(gpu: &mut dyn Gpu) -> Result<&mut Renderer> {
    gpu.downcast_mut::<Renderer>()
        .ok_or_else(|| RendererError::Other {
            detail: "this pass draws only with the wgpu renderer".to_owned(),
        })
}

/// Has the lit shaders read this buffer as `role` for the rest of the surface's frame.
#[cfg(ray_tracing_enabled)]
pub(crate) fn publish_role(
    frame: &mut FrameContext<'_>,
    role: Role,
    values: PixelBuffer,
) -> Result<()> {
    let values = frame.buffer(values)?;
    let Renderer {
        state,
        objects,
        recording,
        ..
    } = renderer(frame.gpu)?;
    let values = objects.buffer(&state.renderer_resource_storage, values)?;
    let recording = recording.as_mut().ok_or_else(not_drawing)?;
    recording.roles.push((role, values.clone()));
    Ok(())
}
