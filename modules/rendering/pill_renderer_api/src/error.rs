//! Public renderer failures at the host boundary.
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
//! naming a graphics type. The renderer module turns its wgpu errors into
//! these.
//!
//! The `engine::renderer` namespace gives each variant its diagnostic code, so
//! `engine::renderer::surface_creation` names the surface-creation failure.

// External crates
use pill_core_macros::engine_error;

// =============================================================================
// Renderer Errors
// =============================================================================

/// Failures the renderer reports to its host.
///
/// A failure gets a variant of its own only when a host or frontend acts on
/// it. The GPU module's own startup and swapchain failures all arrive as
/// [`Self::Backend`], with the text that module wrote. A new way for a device
/// to fail therefore needs no change here.
#[engine_error(namespace = engine::renderer, runtime = ::pill_core::error)]
pub enum RendererError {
    /// The GPU surface could not be created. The window gave no usable
    /// handles, or the GPU refused to create or use a surface on it.
    #[message("failed to create the GPU surface: ", value(detail))]
    SurfaceCreation { detail: String },
    /// The GPU backend failed. The run found no adapter or no device, and the
    /// surface offered no format or alpha mode to present with. The driver
    /// refused the configuration, or the swapchain stayed lost or gave no
    /// texture.
    ///
    /// wgpu's error values stay inside the renderer module, which writes their
    /// text into `detail`. The host reads one thing from the variant: the
    /// backend did not start, or did not hand this frame a surface.
    #[message("the GPU backend failed: ", value(detail))]
    Backend { detail: String },
    /// The renderer cannot draw into the surface the caller asked for. A
    /// renderer may draw one surface only, the id may name the surface the
    /// renderer was built on, or the surface may not accept the format the
    /// renderer draws with.
    #[message("the renderer cannot draw into this surface: ", value(detail))]
    UnsupportedSurface { detail: String },

    /// A resource the call named - a camera, a shader - is not in the
    /// renderer's resource storage.
    #[message("renderer resource was not found")]
    RendererResourceNotFound,
    /// A failure that has no variant of its own. The code that ran into it
    /// describes it in its own words. Examples are a pass that reads a target
    /// no earlier pass writes, a texture that is not loaded, and a shader that
    /// wgpu refused.
    ///
    /// The message is the detail alone, with no generic prefix. The detail
    /// already says what failed - `pass shadow reads light_depth, which no
    /// earlier pass writes` - so a prefix would repeat it.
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

/// Turns any lower-level failure into a [`RendererError::Other`] that also
/// says what the caller was doing.
///
/// It is implemented for every `Result<T, E>` whose error implements
/// `Display`, and for `Option<T>`. A call site can then name its own
/// operation - loading this texture, building this pass - and the enum needs
/// no variant for each one.
pub trait ErrorContext<T> {
    /// Returns the value, or [`RendererError::Other`] describing the failure.
    ///
    /// `message` says what the caller was doing.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::Other`] when the value is absent. For an
    /// `Option` the detail is `message` alone. For a `Result` it is `message`,
    /// then `: `, then the original error's text.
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
