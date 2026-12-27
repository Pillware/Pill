//! # Responsibilities
//! - Defines [`SpotLightComponent`], a light that shines in a cone from its entity's position.

// External crates
use pill_engine::{component, World};

/// A light that shines in a cone from its entity's position along the rotation's `-Z`, up to
/// `range`. It falls off with the square of the distance.
#[component(shared = "pill_rendering::SpotLightComponent", persistable)]
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SpotLightComponent {
    /// Linear RGB colour the light emits: red, green, blue, one value each.
    #[pill(color)]
    pub color: [f32; 3],
    /// Brightness one metre away, multiplied into each colour channel.
    pub intensity: f32,
    /// The distance past which the light reaches nothing.
    pub range: f32,
    /// The angle between the axis and the edge of the fully lit part, in degrees.
    pub inner_angle: f32,
    /// The angle between the axis and the edge of the cone, in degrees.
    pub outer_angle: f32,
    /// Whether what stands in the light throws a shadow.
    pub casts_shadows: bool,
}

impl Default for SpotLightComponent {
    fn default() -> Self {
        Self {
            color: [1.0; 3],
            intensity: 20.0,
            range: 10.0,
            inner_angle: 20.0,
            outer_angle: 30.0,
            casts_shadows: false,
        }
    }
}

/// Registers [`SpotLightComponent`] with the world, together with its field layout.
pub(crate) fn register(world: &mut World) {
    __pill_register_SpotLightComponent(world);
}
