//! Whether the game asks for the frame's indirect light to come from the
//! declared ambient lights, from traced rays, or from both.
//!
//! # Responsibilities
//!
//! - Carry the game's two indirect-lighting answers as one resource
//!   ([`IndirectLighting`]): whether the declared ambient lights fill the scene
//!   (`ambient`), and whether the ray tracing provider traces the light that
//!   bounces onto each surface and its occlusion (`traced`).
//!
//! # Design
//!
//! The two answers are separate, because they are two different things a game
//! can want: the declared ambient lights are a flat fill a project adds on
//! purpose, and the traced light is what a provider gathers from the scene. A
//! game can turn either off and leave the other on.
//!
//! The resource says what the game wants, not how a renderer does it. The host
//! copies `traced` into [`crate::RenderFrame::provider_toggles`] under the two
//! roles the traced pass fills ([`crate::providers::Role::IndirectDiffuse`] and
//! [`crate::providers::Role::AmbientOcclusion`]), and `ambient` into the
//! frame's lights, so a renderer never reads the world for it. A renderer that
//! cannot trace rays draws its analytic light whatever `traced` says.

// =============================================================================
// IndirectLighting
// =============================================================================

/// The game's request for how the frame's indirect light is gathered.
///
/// The game sets it as a world resource and the renderer copies it into the
/// frame. A world that never inserts the resource keeps the default: both kinds
/// on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndirectLighting {
    /// Whether the ambient lights the world declares fill the scene. When this
    /// is off, the light a sky gives the surfaces stays; only the declared fill
    /// is dropped.
    pub ambient: bool,
    /// Whether the renderer asks its provider to trace the light that bounces
    /// onto each surface and how much of it reaches the surface.
    pub traced: bool,
}

impl Default for IndirectLighting {
    /// Both kinds are on by default: a build that can trace adds the traced
    /// light to the ambient fill, and one that cannot ignores the flag.
    fn default() -> Self {
        Self {
            ambient: true,
            traced: true,
        }
    }
}

impl pill_engine::Resource for IndirectLighting {
    /// This value is infrastructure, not game state. Play keeps it and Stop
    /// does not put it back, so a switch turned off during a run stays off the
    /// next time Play starts.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    /// One identity for every artifact that compiles this type, so a reload
    /// still finds the value as the same resource.
    fn shared_name() -> Option<&'static str> {
        Some("pill_renderer_api::IndirectLighting")
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_indirect_lighting_is_ambient_and_traced() {
        let indirect_lighting = IndirectLighting::default();
        assert!(indirect_lighting.ambient);
        assert!(indirect_lighting.traced);
    }

    /// The two answers are separate: a game can drop the declared fill and keep
    /// the traced light, or keep the fill and trace nothing.
    #[test]
    fn the_two_switches_are_independent() {
        let fill_only = IndirectLighting {
            ambient: true,
            traced: false,
        };
        let traced_only = IndirectLighting {
            ambient: false,
            traced: true,
        };
        assert!(fill_only.ambient && !fill_only.traced);
        assert!(!traced_only.ambient && traced_only.traced);
    }

    #[test]
    fn the_resource_keeps_its_shared_identity() {
        use pill_engine::Resource as _;
        assert_eq!(
            IndirectLighting::shared_name(),
            Some("pill_renderer_api::IndirectLighting")
        );
    }
}
