//! # Responsibilities
//! - Defines [`PointLightComponent`], a light that shines from its entity's position in every direction.

// External crates
use pill_engine::{component, World};

/// A light that shines from its entity's position in every direction, up to `range`. It falls off
/// with the square of the distance.
#[component(shared = "pill_rendering::PointLightComponent", persistable)]
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PointLightComponent {
    /// Linear RGB colour the light emits: red, green, blue, one value each.
    #[pill(color)]
    pub color: [f32; 3],
    /// Brightness one metre away, multiplied into each colour channel.
    pub intensity: f32,
    /// The distance past which the light reaches nothing.
    pub range: f32,
    /// Whether what stands in the light throws a shadow.
    pub casts_shadows: bool,
}

impl Default for PointLightComponent {
    fn default() -> Self {
        Self {
            color: [1.0; 3],
            intensity: 10.0,
            range: 10.0,
            casts_shadows: false,
        }
    }
}

/// Registers [`PointLightComponent`] with the world, together with its field layout.
pub(crate) fn register(world: &mut World) {
    __pill_register_PointLightComponent(world);
}
