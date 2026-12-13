//! The directional light a scene declares.
//!
//! # Responsibilities
//!
//! - Define [`DirectionalLightComponent`]: the colour, strength and shadow
//!   flag of one directional light.
//!
//! # Design
//!
//! The component is shared and persistable, so a scene keeps it and the C#
//! side sees the same type. Both renderers read it: their frame builder puts
//! the world's first four directional lights, in entity order, into the light
//! block every lit shader reads. A light shines along its entity's own forward
//! axis, so rotating the entity aims it. The shared name is pinned in full
//! rather than left to the derive, which builds it from the crate's name;
//! [`crate::components`] explains why.

// External crates
use pill_engine::{component, World};

// =============================================================================
// DirectionalLightComponent
// =============================================================================

/// A directional light, described by the colour it emits and its strength.
///
/// The light has no position: it shines along its entity's forward axis, which
/// is the rotation's `-Z`, so a scene aims one by rotating its entity. A project
/// sets one to light the scene, and the editor edits its fields live. A scene
/// with no directional light is lit only by its ambient light, and a scene with
/// neither adds no light to a surface.
#[component(
    shared = "pill_rendering::DirectionalLightComponent",
    former = "pill_master_renderer::DirectionalLightComponent",
    persistable
)]
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DirectionalLightComponent {
    /// Linear RGB colour the light emits: red, green, blue, one value each.
    #[pill(color)]
    pub color: [f32; 3],
    /// Brightness of the light, multiplied into each colour channel.
    pub intensity: f32,
    /// Whether the light is meant to cast traced shadows.
    ///
    /// The value travels into the light block as `casts_shadows`, so a shader
    /// can read it. The traced mask still follows only the first directional
    /// light in the scene: it holds one value per pixel, built from that light's
    /// direction, and the PBR shader applies it to that light whatever this field
    /// says. A renderer that traces no rays builds no mask.
    pub casts_shadows: bool,
}

impl Default for DirectionalLightComponent {
    fn default() -> Self {
        Self {
            color: [1.0; 3],
            intensity: 3.0,
            casts_shadows: true,
        }
    }
}

// =============================================================================
// Registration
// =============================================================================

/// Registers [`DirectionalLightComponent`] with the world, together with its
/// field layout.
///
/// The derive generates `__pill_register_DirectionalLightComponent` as a
/// private item of this module, so
/// [`crate::components::register_components`] cannot call it by path and calls
/// this function instead. The layout is what the editor reads to show the
/// fields and what the C# code generator uses to type them.
pub(crate) fn register(world: &mut World) {
    __pill_register_DirectionalLightComponent(world);
}
