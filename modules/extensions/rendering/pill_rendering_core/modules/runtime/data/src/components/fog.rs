//! The fog a scene stands in: how thick it is, and what colour it blends
//! toward.
//!
//! # Responsibilities
//!
//! - Define [`FogComponent`]: the density every lit shader already reads from
//!   its engine block, and where its colour comes from.
//! - Define [`FogColorSource`], the stored tag the editor draws as a dropdown,
//!   and [`FogColor`], the same choice as code writes it.
//!
//! # Design
//!
//! The shading half of fog already exists: every lit fragment stage blends
//! toward `engine.fog_color` by `engine.fog_density`, and a density of zero
//! leaves the picture bit-identical. What was missing is the scene's way to set
//! those two values, and that is this component.
//!
//! The colour is stored as a tag beside the colour it may need, rather than as
//! an enum carrying the colour, because a component field is plain data: the
//! editor's dropdown, the scene file and the C# mirror all read a fieldless
//! `#[repr(u8)]` enum, and none of them can describe a variant with a payload.
//! [`FogColor`] is the code-facing spelling of the same choice, and
//! [`FogComponent::requested_fog_color`] converts between them.
//!
//! `Sky` asks for the panorama's horizon, which the renderer resolves when it
//! builds the frame: a scene that swaps or rotates its sky keeps one
//! environment instead of two. When the scene stands in no sky, the colour
//! field answers instead, so fog never turns into a black wall.

// External crates
use pill_engine::{component, PillMirror, World};
use serde::{Deserialize, Serialize};

// =============================================================================
// FogColorSource
// =============================================================================

/// Where a fog's colour comes from.
///
/// Fieldless, so the inspector draws it as a dropdown, a scene file stores the
/// variant's name and the C# mirror gets a real `enum`.
#[repr(u8)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, PillMirror)]
pub enum FogColorSource {
    /// The horizon of the scene's sky, resolved each frame. A scene with no sky
    /// falls back to the component's own colour.
    #[default]
    Sky,
    /// The component's own colour, whatever sky the scene stands in.
    Fixed,
}

// =============================================================================
// FogColor
// =============================================================================

/// The colour a fog draws with, as code writes it.
///
/// The component stores the same choice as [`FogColorSource`] beside the colour
/// it may need; this type is the one call sites name.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FogColor {
    /// The sky's horizon, so the fog and the sky stay one environment.
    Sky,
    /// A colour of the scene's own.
    Fixed([f32; 3]),
}

// =============================================================================
// FogComponent
// =============================================================================

/// The fog a scene draws: its thickness, and the colour it blends toward.
///
/// A scene with no entity carrying this component has no fog, and the lit
/// shaders keep the picture they had before fog existed: a density of zero
/// leaves their colour bit-identical.
#[component(shared = "pill_rendering::FogComponent", persistable)]
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FogComponent {
    /// How quickly the colour builds up with distance. 0 draws no fog.
    pub density: f32,
    /// The colour fog blends toward, used when [`color_source`](Self::color_source)
    /// is [`Fixed`](FogColorSource::Fixed) and when the scene stands in no sky.
    #[pill(color)]
    pub color: [f32; 3],
    /// Where the colour comes from.
    pub color_source: FogColorSource,
}

impl Default for FogComponent {
    fn default() -> Self {
        Self {
            density: 0.0,
            // A mid grey rather than black: the fallback is only reached by a
            // scene that has fog but no sky, and black fog is a wall.
            color: [0.5; 3],
            color_source: FogColorSource::Sky,
        }
    }
}

impl FogComponent {
    /// The colour this fog asks for.
    pub fn requested_fog_color(&self) -> FogColor {
        match self.color_source {
            FogColorSource::Sky => FogColor::Sky,
            FogColorSource::Fixed => FogColor::Fixed(self.color),
        }
    }

    /// Sets the colour this fog asks for.
    pub fn set_requested_fog_color(&mut self, fog_color: FogColor) {
        match fog_color {
            FogColor::Sky => self.color_source = FogColorSource::Sky,
            FogColor::Fixed(rgb) => {
                self.color_source = FogColorSource::Fixed;
                self.color = rgb;
            }
        }
    }
}

// =============================================================================
// Registration
// =============================================================================

/// Registers [`FogComponent`] with the world, field layout included.
///
/// The derive generates `__pill_register_FogComponent` as a private item of
/// this module, so [`crate::components::register_components`] cannot call it by
/// path and calls this function instead.
pub(crate) fn register(world: &mut World) {
    __pill_register_FogComponent(world);
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A fog nobody configured draws nothing, and its colour is the one a
    /// scene without a sky falls back to rather than black.
    #[test]
    fn a_default_fog_draws_nothing() {
        let fog = FogComponent::default();
        assert_eq!(fog.density, 0.0);
        assert_eq!(fog.requested_fog_color(), FogColor::Sky);
    }

    /// Setting a colour fixes it, and asking for the sky again stops the
    /// component from answering with the old one.
    #[test]
    fn the_colour_round_trips_through_the_source() {
        let mut fog = FogComponent::default();
        fog.set_requested_fog_color(FogColor::Fixed([0.1, 0.2, 0.3]));
        assert_eq!(fog.color_source, FogColorSource::Fixed);
        assert_eq!(fog.requested_fog_color(), FogColor::Fixed([0.1, 0.2, 0.3]));

        fog.set_requested_fog_color(FogColor::Sky);
        assert_eq!(fog.color_source, FogColorSource::Sky);
        assert_eq!(fog.requested_fog_color(), FogColor::Sky);
    }
}
