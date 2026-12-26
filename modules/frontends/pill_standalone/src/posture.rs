//! Sets up what this binary runs. A build runs either the development host or
//! a shipped project.
//!
//! # Responsibilities
//!
//! - Name the project type, the headless and windowed drivers, and the steps
//!   that set them up, for the posture this binary was built with.
//!
//! # Design
//!
//! The build mode picks what this binary runs. `development` compiles the
//! development host and `shipping` compiles the linked project. The other
//! mode's code is not in the binary at all. "Posture" is the crate's word for
//! what a mode compiles to.
//!
//! The loops in `headless_standalone` and `windowed_standalone` work against
//! [`pill_player::FrameDriver`], so both postures share them. Only the setup of
//! a driver differs, and that setup lives here. The file defines the same
//! private module twice, one definition per build mode, and the `development`
//! and `shipping` features pick which one compiles.
//!
//! `main.rs` refuses a build that has neither mode or both. A shipping build
//! does not compile `pill_development_host` at all, and the windowed driver
//! and its attach step exist only under the `rendering` feature.

// =============================================================================
// Development Posture
// =============================================================================

/// The development posture. Here `pill_development_host` builds, loads and
/// reloads the project.
#[cfg(feature = "development")]
mod compiled_posture {
    // External crates
    use pill_core::error::HostError;
    #[cfg(feature = "rendering")]
    use pill_player::{RendererWindow, RenderingError};

    /// The development host's configuration, holding the project and the
    /// extensions it builds, watches and reloads.
    pub type ProjectSource = pill_development_host::HostConfig;
    /// The development host before a renderer window is attached.
    pub type HeadlessDriver = pill_development_host::DevHost;
    /// The development host with the renderer attached to one window.
    #[cfg(feature = "rendering")]
    pub type WindowedDriver = pill_development_host::RenderingHost;

    /// Builds and loads the project and its extensions, then starts their
    /// source watchers.
    ///
    /// # Errors
    ///
    /// Returns a [`HostError`] naming the failing subsystem, which can be
    /// configuration, build, library loading, extension initialization,
    /// watcher startup or managed backend startup.
    pub fn setup_driver(project: ProjectSource) -> Result<HeadlessDriver, HostError> {
        #[cfg(feature = "rendering")]
        {
            // A windowed run loads the renderer module here too, so only the
            // window's own part of attaching is left for the frame thread.
            let mut host = pill_development_host::setup(project)?;
            pill_development_host::start_renderer(&mut host)?;
            Ok(host)
        }
        #[cfg(not(feature = "rendering"))]
        pill_development_host::setup(project)
    }

    /// Stops the builds still running, and any that would start, because the
    /// process is exiting: a cargo build left running would outlive it.
    #[cfg(feature = "rendering")]
    pub fn stop_builds() {
        pill_development_host::stop_builds_for_exit();
    }

    /// Loads the renderer module and attaches it to `window`.
    ///
    /// Call it after [`setup_driver`], once a window exists, so a slow first build
    /// never shows a blank surface. `window_width_pixels` and
    /// `window_height_pixels` hold the window's size in physical pixels.
    ///
    /// # Errors
    ///
    /// Returns a [`RenderingError`]. It holds a [`HostError`] when the renderer
    /// module cannot be built, loaded or initialized, and a `RendererError`
    /// when attaching it to the window fails.
    #[cfg(feature = "rendering")]
    pub fn attach_renderer<W: RendererWindow>(
        headless_driver: HeadlessDriver,
        window: W,
        window_width_pixels: u32,
        window_height_pixels: u32,
    ) -> Result<WindowedDriver, RenderingError> {
        pill_development_host::attach_renderer(
            headless_driver,
            window,
            window_width_pixels,
            window_height_pixels,
        )
    }
}

// =============================================================================
// Shipping Posture
// =============================================================================

/// The shipping posture. `pill_player` runs the project that the bundle links
/// into this binary.
#[cfg(feature = "shipping")]
mod compiled_posture {
    // External crates
    use pill_core::error::HostError;
    #[cfg(feature = "rendering")]
    use pill_player::{RendererWindow, RenderingError};

    /// The project and the extensions linked into this binary, which the
    /// shipping runtime runs.
    pub type ProjectSource = pill_player::StaticProject;
    /// The engine and its frame, before a renderer window is attached.
    pub type HeadlessDriver = pill_player::Runtime;
    /// The linked project running in a window.
    #[cfg(feature = "rendering")]
    pub type WindowedDriver = pill_player::RenderingRuntime;

    /// Mounts the asset pack the project embeds, then registers the linked
    /// extensions and the project, in that order.
    ///
    /// # Errors
    ///
    /// Returns a [`HostError`] when the embedded pack cannot be parsed as an
    /// asset pack. It also returns one when an extension's or the project's
    /// entry point reports a non-zero initialization status, or when an
    /// external backend fails to start.
    pub fn setup_driver(project: ProjectSource) -> Result<HeadlessDriver, HostError> {
        pill_player::setup(project)
    }

    /// The shipping runtime builds nothing, so there is nothing to stop.
    #[cfg(feature = "rendering")]
    pub fn stop_builds() {}

    /// Registers the linked renderer and attaches it to `window`.
    ///
    /// Attaching is asynchronous because building the renderer is
    /// asynchronous. This frontend waits for it once, before the first frame.
    /// `window_width_pixels` and `window_height_pixels` hold the window's size
    /// in physical pixels.
    ///
    /// # Errors
    ///
    /// Returns a [`RenderingError`] when the renderer's registration fails,
    /// when it cannot attach to the window, or when this build links no
    /// renderer.
    #[cfg(feature = "rendering")]
    pub fn attach_renderer<W: RendererWindow>(
        headless_driver: HeadlessDriver,
        window: W,
        window_width_pixels: u32,
        window_height_pixels: u32,
    ) -> Result<WindowedDriver, RenderingError> {
        pill_core::platform::futures::block_on(pill_player::attach_renderer(
            headless_driver,
            window,
            window_width_pixels,
            window_height_pixels,
        ))
    }
}

// =============================================================================
// Re-exports
// =============================================================================

/// The compiled posture's project type, drivers and setup steps.
pub use compiled_posture::*;
