//! The ambient light a scene declares.
//!
//! # Responsibilities
//!
//! - Define [`AmbientLightComponent`]: the flat fill light every surface
//!   receives, whatever direction it faces.
//!
//! # Design
//!
//! The component is shared and persistable, so a scene keeps it and the C#
//! side sees the same type. Both renderers read it: their frame builder sums
//! every ambient light in the world into one term of the light block the
//! shaders read. Its intensity defaults to zero, so a scene that declares no
//! ambient light is lit only by what it does declare. The shared name is
//! written out in full rather than derived from the module path;
//! [`crate::components`] explains why.

// External crates
use pill_engine::{component, World};

// =============================================================================
// AmbientLightComponent
// =============================================================================

/// A flat ambient light: a colour and a strength added to every surface.
///
/// Ambient light stands in for the light a scene bounces around but the
/// renderer does not trace. Every ambient light in the world is summed into one
/// term, so two of them add their values together.
#[component(
    shared = "pill_rendering::AmbientLightComponent",
    former = "pill_master_renderer::AmbientLightComponent",
    persistable
)]
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AmbientLightComponent {
    /// Linear RGB colour of the fill light: red, green, blue.
    #[pill(color)]
    pub color: [f32; 3],
    /// Brightness of the fill light, multiplied into each colour channel.
    pub intensity: f32,
}

impl Default for AmbientLightComponent {
    fn default() -> Self {
        Self {
            color: [1.0; 3],
            intensity: 0.0,
        }
    }
}

// =============================================================================
// Registration
// =============================================================================

/// Registers [`AmbientLightComponent`] with the world, together with its field
/// layout.
///
/// The derive generates `__pill_register_AmbientLightComponent` as a private
/// item of this module, so [`crate::components::register_components`] cannot
/// call it by path and calls this function instead.
pub(crate) fn register(world: &mut World) {
    __pill_register_AmbientLightComponent(world);
}
