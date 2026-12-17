//! Errors of the standalone frontend. [`WindowedFrontendError`] holds the failures of
//! the `winit` event loop and of the native window, and [`RunError`] is the
//! error a run can end with.
//!
//! # Responsibilities
//!
//! - Declares [`WindowedFrontendError`], the failures a windowed build reports when the
//!   `winit` event loop cannot be created or run, or when the native window
//!   cannot be created.
//! - Declares [`RunError`], the error a run ends with: the host or the runtime
//!   failed to start, the frontend failed, or the renderer failed.
//!
//! # Design
//!
//! Both types live in the crate that owns the event loop. `pill_core` is the
//! shared dylib that every module, project and hot patch imports, so a `winit`
//! type placed there would add the windowing library to all of their
//! dependency graphs, for an error that only this binary constructs.
//!
//! `pill_player::RenderingError` already combines the windowed runtime's setup
//! failure and its renderer failure. [`RunError`] adds the frontend arm, and a
//! build without the `rendering` feature has neither that arm nor the renderer
//! arm.

// Standard library
use std::convert::Infallible;

// External crates
use pill_core_macros::engine_error;

// =============================================================================
// Frontend Errors
// =============================================================================

/// Failures of the windowed frontend. Every one of them comes from `winit`.
///
/// Only a build with the `rendering` feature has this type. The run reports one
/// while the event loop is created or run, or while the main window is created.
#[cfg(feature = "rendering")]
#[engine_error(namespace = host::frontend, runtime = ::pill_core::error)]
pub enum WindowedFrontendError {
    /// The `winit` event loop could not be created, or failed while running.
    #[message("failed to create or run the event loop")]
    EventLoopFailure {
        #[source]
        source: winit::error::EventLoopError,
    },

    /// The main window could not be created.
    #[message("failed to create the standalone host window")]
    WindowCreation {
        #[source]
        source: winit::error::OsError,
    },

    /// The thread that sets the project up could not be started.
    #[message("failed to start the setup thread")]
    SetupThread {
        #[source]
        source: std::io::Error,
    },
}

// =============================================================================
// Run Errors
// =============================================================================

/// Anything that can end a standalone run.
///
/// Every arm passes through to the error it carries, so `?` keeps the original
/// error's diagnostic code, message and source chain.
#[engine_error(namespace = standalone::run, runtime = ::pill_core::error)]
pub enum RunError {
    /// Setting up the host or runtime failed before any frame ran.
    #[transparent]
    Host(#[from] pill_core::error::HostError),

    /// The event loop could not be created or run, or the window could not be
    /// created.
    #[cfg(feature = "rendering")]
    #[transparent]
    Frontend(#[from] WindowedFrontendError),

    /// The renderer failed. It could not create the GPU surface or device, a
    /// resource the call named is missing, it cannot draw into the requested
    /// surface, or it could not draw a frame.
    #[cfg(feature = "rendering")]
    #[transparent]
    Renderer(#[from] pill_player::RendererError),
}

#[cfg(feature = "rendering")]
impl From<pill_player::RenderingError> for RunError {
    /// `pill_player::RenderingError` has the same two arms as this enum, minus
    /// the frontend one, so each of its arms goes into the matching arm here.
    fn from(error: pill_player::RenderingError) -> Self {
        match error {
            pill_player::RenderingError::Host(host_error) => Self::Host(host_error),
            pill_player::RenderingError::Renderer(renderer_error) => Self::Renderer(renderer_error),
        }
    }
}

impl From<Infallible> for RunError {
    /// The headless driver's frame cannot fail, so its error type is
    /// `Infallible`. The headless loop's `?` needs `RunError: From<Infallible>`,
    /// and this conversion provides it.
    fn from(never: Infallible) -> Self {
        match never {}
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    // `code()` is a method of `miette::Diagnostic`, and `#[engine_error]`
    // derives that trait for the error types in this file.
    use miette::Diagnostic as _;

    /// The `Host` arm passes through to the error it carries, so it reports
    /// that error's code rather than one of its own.
    #[test]
    fn a_composed_arm_reports_the_leaf_code() {
        let host_failure = RunError::from(pill_core::error::HostError::from(
            pill_core::error::ConfigError::EmptyModuleName,
        ));
        assert_eq!(
            host_failure.code().map(|code| code.to_string()).as_deref(),
            Some("host::config::empty_module_name")
        );
    }
}
