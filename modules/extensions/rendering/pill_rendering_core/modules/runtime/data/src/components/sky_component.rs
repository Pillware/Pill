//! The sky a scene stands in, as the material the sky pass draws.
//!
//! # Responsibilities
//!
//! - Define [`SkyComponent`]: the material the rendering chain's sky pass draws behind
//!   the scene.
//!
//! # Design
//!
//! The component is the project's half of a sky; the renderer's half is the sky
//! pass the rendering chain already holds. A scene declares its sky the same way it
//! declares the material of a mesh: one entity carries this component, and the
//! frame compares the material's shader with the shader the rendering chain's sky pass
//! names. Equal means the pass draws that material and the scene is lit by it;
//! unequal means the pass is skipped and the log says why. Nothing writes the
//! rendering chain to make a sky appear.
//!
//! A sky material is an ordinary [`Material`]: one of the sky shaders with a
//! panorama in its `sky` slot and the `sky_tint`, `sky_exposure` and
//! `sky_rotation` parameters that shader reads. `pill_rendering_shaders`
//! ships `materials/pill.pbr.material.sky` as a sky to start from, and
//! [`sky_material`] builds the same value in code.

// External crates
use pill_engine::{component, Handle, World};

// Current crate
use crate::{Material, Shader, Texture};

/// The asset name of the sky shader that draws an equirectangular panorama.
pub const EQUIRECT_SHADER_PATH: &str = "shaders/sky/sky_equirect_fragment.hlsl";

/// The texture slot both sky shaders read the sky from.
pub const SKY_SLOT: &str = "sky";

// =============================================================================
// SkyComponent
// =============================================================================

/// The sky a scene draws: the material the rendering chain's sky pass draws behind the
/// scene.
///
/// A scene with no sky has no entity carrying this component, and then the
/// rendering chain draws no sky at all: the surfaces keep whatever their passes produced.
/// A scene that carries more than one draws the sky on the lowest entity id.
#[component(
    shared = "pill_rendering::SkyComponent",
    former = "pill_master_renderer::SkyComponent",
    former = "pill_rendering::SkyboxComponent",
    former = "pill_master_renderer::SkyboxComponent",
    persistable
)]
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SkyComponent {
    /// The sky material. A handle that does not resolve draws no sky rather
    /// than failing the frame, the same rule a mesh follows.
    pub material: Handle<Material>,
}

impl Default for SkyComponent {
    fn default() -> Self {
        Self {
            material: Handle::INVALID,
        }
    }
}

impl SkyComponent {
    /// A sky drawn with `material`: the sky material a project authored as a
    /// `.material` file, or built with [`sky_material`].
    pub fn new(material: Handle<Material>) -> Self {
        Self { material }
    }
}

/// A sky's material: `texture` by one of the two sky shaders, scaled by `exposure` and the linear
/// `tint`, turned about the vertical axis. Its parameter `sky_blur`, up to 1, blurs what shows.
pub fn sky_material(
    name: impl Into<String>,
    shader: Handle<Shader>,
    texture: Handle<Texture>,
    exposure: f32,
    tint: [f32; 3],
    rotation_degrees: f32,
) -> Material {
    Material::builder(name)
        .shader(&shader)
        .texture(SKY_SLOT, &texture)
        .color_parameter("sky_tint", tint)
        .scalar_parameter("sky_exposure", exposure)
        .scalar_parameter("sky_rotation", rotation_degrees)
        .build()
}

// =============================================================================
// Registration
// =============================================================================

/// Registers [`SkyComponent`] with the world, field layout included.
///
/// The derive generates `__pill_register_SkyComponent` as a private item of
/// this module, so [`crate::components::register_components`] cannot call it by
/// path and calls this function instead.
pub(crate) fn register(world: &mut World) {
    __pill_register_SkyComponent(world);
}
