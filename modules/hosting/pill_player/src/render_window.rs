//! Attaching a renderer to a frontend's window.
//!
//! # Responsibilities
//!
//! - Define [`RendererWindow`], the trait a frontend's window type must
//!   satisfy: any window that hands out `raw-window-handle` 0.6 handles,
//!   such as a winit or tao window.
//! - Attach a renderer to such a window using its handles as plain data, and
//!   keep the window alive beside it. Call [`attach_renderer_to_window`], or
//!   [`attach_renderer_to_window_async`] when the renderer is built by a
//!   future.
//!
//! # Design
//!
//! The renderer never sees a window type, only [`RawWindowData`]. This keeps
//! a windowing crate out of the renderer, so every frontend attaches its own
//! window type the same way.
//!
//! The handles do not keep the window alive. The window is therefore
//! returned beside the renderer as an [`AttachedWindow`]. Whoever stores
//! both must drop the renderer first.

// Standard library
use std::any::Any;
use std::future::Future;

// External crates
use pill_renderer_api::raw_window::raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use pill_renderer_api::{PillRenderer, RawWindowData, RendererError};

// =============================================================================
// Renderer Window
// =============================================================================

/// A window the renderer can be attached to.
///
/// The trait is implemented for every type that hands out
/// `raw-window-handle` 0.6 window and display handles, so a frontend passes
/// its own window type without writing an implementation. That covers
/// winit's and tao's windows, and an `Arc` that holds one of them.
pub trait RendererWindow: HasWindowHandle + HasDisplayHandle + 'static {}
impl<T> RendererWindow for T where T: HasWindowHandle + HasDisplayHandle + 'static {}

/// A frontend window held for the lifetime of the renderer drawn on it.
///
/// The value is a `Box<dyn Any>`, so the window's type is lost and the value
/// can only be stored, not used. Keep it in a field declared after the
/// renderer's field, so the renderer is dropped first.
pub(crate) type AttachedWindow = Box<dyn Any>;

// =============================================================================
// Window Attachment
// =============================================================================

/// Attaches a renderer to `window` and returns the renderer, the window it
/// must not outlive, and the window's handles as plain data.
///
/// `attach_renderer` builds the renderer from the window's handles. A caller
/// that wants to attach another renderer to the same window later keeps the
/// returned handles as well.
///
/// The surface that `attach_renderer` creates is built from the window's
/// handles, so the renderer must be dropped before the window. In a struct,
/// declare the renderer field before the window field: fields drop in
/// declaration order.
///
/// # Errors
///
/// Returns [`RendererError::SurfaceCreation`] if the window cannot give its
/// handles, if its platform is one [`RawWindowData`] does not carry, or if
/// its window and display handles come from different platforms. It also
/// returns whatever error `attach_renderer` returns.
pub(crate) fn attach_renderer_to_window<W: RendererWindow>(
    window: W,
    attach_renderer: impl FnOnce(RawWindowData) -> Result<Box<dyn PillRenderer>, RendererError>,
) -> Result<(Box<dyn PillRenderer>, AttachedWindow, RawWindowData), RendererError> {
    let window_data = RawWindowData::from_window(&window)?;
    let renderer = attach_renderer(window_data)?;
    Ok((renderer, Box::new(window), window_data))
}

/// Attaches a renderer that is built asynchronously to `window`, like
/// [`attach_renderer_to_window`], except that `attach_renderer` returns a
/// future, and the window is kept while that future runs.
///
/// # Errors
///
/// Returns the same errors as [`attach_renderer_to_window`], plus whatever
/// error the future returns.
pub(crate) async fn attach_renderer_to_window_async<W, F>(
    window: W,
    attach_renderer: impl FnOnce(RawWindowData) -> F,
) -> Result<(Box<dyn PillRenderer>, AttachedWindow, RawWindowData), RendererError>
where
    W: RendererWindow,
    F: Future<Output = Result<Box<dyn PillRenderer>, RendererError>>,
{
    let window_data = RawWindowData::from_window(&window)?;
    let renderer = attach_renderer(window_data).await?;
    Ok((renderer, Box::new(window), window_data))
}
