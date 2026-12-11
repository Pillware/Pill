//! The sky a scene stands in: one panorama, and how bright and which way round
//! it is.
//!
//! # Responsibilities
//!
//! - Define [`SkyboxComponent`]: the equirectangular panorama drawn behind the
//!   scene, with the exposure, tint and rotation the skybox shaders take.
//!
//! # Design
//!
//! The component is the project's half of a sky; the renderer's half is the sky
//! pass the chain already holds. A system in the renderer reads the first
//! entity that carries this component and turns its value into one sky
//! material, so a scene declares its sky the same way it declares its light and
//! nobody hand-builds a material file to see one.
//!
//! The texture has to be an [`Equirect`](crate::TextureType::Equirect)
//! panorama, which is what a Radiance `.hdr` imports as when its `.meta` says
//! so. The rotation is in degrees and turns the panorama about the vertical
//! axis, which is how a sky is aimed without editing the image.

// External crates
use pill_engine::{component, Handle, World};

// Current crate
use crate::Texture;

// =============================================================================
// SkyboxComponent
// =============================================================================

/// The sky a scene draws: a panorama, and the exposure, tint and rotation it is
/// drawn with.
///
/// A scene with no sky has no entity carrying this component, and then the
/// chain draws no sky at all: the surfaces keep whatever their passes produced.
#[component(
    shared = "pill_rendering::SkyboxComponent",
    former = "pill_master_renderer::SkyboxComponent",
    persistable
)]
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SkyboxComponent {
    /// The equirectangular panorama. A handle that does not resolve draws no
    /// sky rather than failing the frame, the same rule a mesh follows.
    pub texture: Handle<Texture>,
    /// Multiplies the panorama's radiance. 1 is the image as it was stored.
    pub exposure: f32,
    /// Linear RGB colour multiplied into the panorama: a tint.
    #[pill(color)]
    pub tint: [f32; 3],
    /// Degrees the panorama is turned about the vertical axis, so the part of
    /// the image behind the camera can be brought into view.
    pub rotation_degrees: f32,
}

impl Default for SkyboxComponent {
    fn default() -> Self {
        Self {
            texture: Handle::INVALID,
            exposure: 1.0,
            tint: [1.0; 3],
            rotation_degrees: 0.0,
        }
    }
}

impl SkyboxComponent {
    /// A sky that draws `texture` at its stored brightness, untilted and in its
    /// own orientation.
    pub fn new(texture: Handle<Texture>) -> Self {
        Self {
            texture,
            ..Self::default()
        }
    }
}

// =============================================================================
// Registration
// =============================================================================

/// Registers [`SkyboxComponent`] with the world, field layout included.
///
/// The derive generates `__pill_register_SkyboxComponent` as a private item of
/// this module, so [`crate::components::register_components`] cannot call it by
/// path and calls this function instead.
pub(crate) fn register(world: &mut World) {
    __pill_register_SkyboxComponent(world);
}
