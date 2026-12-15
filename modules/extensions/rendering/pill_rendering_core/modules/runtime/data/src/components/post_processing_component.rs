//! The post-processing look a scene draws with, as the profile its rendering chain
//! passes take their materials from.
//!
//! # Responsibilities
//!
//! - Define [`PostProcessingComponent`]: the profile a scene names.
//!
//! # Design
//!
//! The component is the scene's half of post-processing, the way
//! `SkyComponent` is the scene's half of the sky and the rendering chain is the
//! renderer's. The rendering chain declares the passes and the shaders they run; the
//! profile the component names supplies the materials, and the frame matches a
//! material to the running pass whose shader equals the material's own.
//!
//! The component changes values, never structure. It cannot add or remove a
//! pass, and its profile has no switch per entry: turning an effect off is a
//! value (a bloom strength of zero), because the rendering chain is what decides which
//! passes run. A scene with no component draws every pass with the values the
//! rendering chain gives it.

// External crates
use pill_engine::{component, Handle, World};

// Current crate
use crate::PostProcessProfile;

// =============================================================================
// PostProcessingComponent
// =============================================================================

/// The post-processing profile a scene's rendering chain passes take their values from.
///
/// A scene that carries more than one draws the profile on the lowest entity
/// id. A scene that carries none draws every pass with its own values.
#[component(shared = "pill_rendering::PostProcessingComponent", persistable)]
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PostProcessingComponent {
    /// The profile the scene's post-processing draws with. A handle that does
    /// not resolve leaves every pass with its own values rather than failing
    /// the frame, the same rule a mesh follows.
    pub profile: Handle<PostProcessProfile>,
}

impl Default for PostProcessingComponent {
    fn default() -> Self {
        Self {
            profile: Handle::INVALID,
        }
    }
}

impl PostProcessingComponent {
    /// A scene drawn with `profile`: a `.post_profile` file a project authored,
    /// or one built with [`PostProcessProfile::new`].
    pub fn new(profile: Handle<PostProcessProfile>) -> Self {
        Self { profile }
    }
}

// =============================================================================
// Registration
// =============================================================================

/// Registers [`PostProcessingComponent`] with the world, field layout included.
///
/// The derive generates `__pill_register_PostProcessingComponent` as a private
/// item of this module, so [`crate::components::register_components`] cannot
/// call it by path and calls this function instead.
pub(crate) fn register(world: &mut World) {
    __pill_register_PostProcessingComponent(world);
}
