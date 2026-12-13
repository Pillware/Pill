//! Renderer failures that a host receives.
//!
//! # Responsibilities
//!
//! - Declare [`RendererError`], the failures a renderer reports while it is
//!   built, when a surface is attached and while frames are presented.
//! - Provide the [`Result`] alias and [`ErrorContext`], so a call site can
//!   attach a description of what it was doing to any failure beneath it.
//!
//! # Design
//!
//! The variants carry plain strings rather than `wgpu` error values. The host
//! links this crate in every build and reports a renderer failure without
//! naming a graphics type. The GPU renderer module turns its wgpu errors into
//! these.
//!
//! The `engine::renderer` namespace gives each variant its diagnostic code,
//! the identifier a diagnostics report shows. For
//! [`RendererError::SurfaceCreation`] that code is
//! `engine::renderer::surface_creation`.

// External crates
use pill_core_macros::engine_error;

// =============================================================================
// Renderer Errors
// =============================================================================

/// A failure the renderer reports to its host.
///
/// A failure gets its own variant only when a host or frontend acts on it.
/// The GPU module's startup and swapchain failures all arrive as
/// [`Self::Backend`], with the text that module wrote. A new way for a device
/// to fail therefore needs no change in this enum.
#[engine_error(namespace = engine::renderer, runtime = ::pill_core::error)]
pub enum RendererError {
    /// The GPU surface could not be created. The window gave no usable
    /// handles, or the GPU cannot present to a surface on that window.
    #[message("failed to create the GPU surface: ", value(detail))]
    SurfaceCreation { detail: String },
    /// The GPU backend failed. The run found no adapter or no device, the
    /// surface offered no format or alpha mode to present with, or the
    /// provider host had no ray tracing provider. The driver refused the
    /// configuration, or the swapchain stayed lost and gave no texture.
    ///
    /// wgpu's error values stay inside the renderer module, which writes their
    /// text into `detail`. The host reads only one thing from the variant: the
    /// backend either did not start, or did not hand this frame a surface.
    #[message("the GPU backend failed: ", value(detail))]
    Backend { detail: String },
    /// The renderer cannot draw into the surface the caller asked for.
    ///
    /// That happens when the renderer draws one surface only. It also happens
    /// when the id names the surface the renderer was built on, or when the
    /// surface offers no format the renderer can draw with.
    #[message("the renderer cannot draw into this surface: ", value(detail))]
    UnsupportedSurface { detail: String },

    /// A resource the call named, such as a camera or a shader, is not in the
    /// renderer's resource storage.
    #[message("renderer resource was not found")]
    RendererResourceNotFound,
    /// A failure that has no variant of its own. The code that ran into it
    /// describes it in its own words. For example, a pass reads a target that
    /// no earlier pass writes, a texture is not loaded, wgpu refuses a shader,
    /// or the device cannot submit the frame.
    ///
    /// The message is the detail alone, with no generic prefix. The detail
    /// already says what failed, as in `pass shadow reads light_depth, which
    /// no earlier pass writes`, so a prefix would repeat it.
    #[message(value(detail))]
    Other { detail: String },
}

// =============================================================================
// Result Alias
// =============================================================================

/// The result type used across this crate: the value on success,
/// [`RendererError`] on failure.
pub type Result<T> = std::result::Result<T, RendererError>;

// =============================================================================
// Error Context
// =============================================================================

/// Turns a failure from a lower layer into a [`RendererError::Other`] that
/// also says what the caller was doing.
///
/// It is implemented for every `Result<T, E>` whose error implements
/// `Display`, and for `Option<T>`. A call site then names its own operation,
/// such as loading this texture or building this pass, and the enum needs no
/// variant for each one.
pub trait ErrorContext<T> {
    /// Returns the value, or [`RendererError::Other`] saying why it is absent.
    ///
    /// `message` says what the caller was doing.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::Other`] when the value is absent. For an
    /// `Option` the detail is `message` alone. For a `Result` it is `message`,
    /// then `: `, then the text of the wrapped error.
    fn context(self, message: impl Into<String>) -> Result<T>;
}

impl<T, E: std::fmt::Display> ErrorContext<T> for std::result::Result<T, E> {
    fn context(self, message: impl Into<String>) -> Result<T> {
        let message = message.into();
        self.map_err(|error| RendererError::Other {
            detail: format!("{message}: {error}"),
        })
    }
}

impl<T> ErrorContext<T> for Option<T> {
    fn context(self, message: impl Into<String>) -> Result<T> {
        self.ok_or_else(|| RendererError::Other {
            detail: message.into(),
        })
    }
}
