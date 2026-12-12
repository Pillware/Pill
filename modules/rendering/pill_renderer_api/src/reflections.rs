//! Whether the game asks for the frame's reflections to be traced with
//! hardware ray tracing.
//!
//! # Responsibilities
//!
//! - Carry the game's answer as one resource ([`RayTracedReflections`]).
//!
//! # Design
//!
//! The switch says what the game wants, not how the renderer does it. A
//! renderer that cannot trace rays reads the flag and ignores it, the same way
//! it treats the shadow switch ([`crate::RayTracedShadows`]). The host copies
//! the flag into [`crate::RenderFrame::provider_toggles`] under the
//! [`crate::providers::Role::ReflectionColour`] role, so a renderer never reads
//! the world for it.
//!
//! Reflections have a switch of their own instead of sharing the shadow one.
//! Each trace feeds a different part of the lit shading, and a game may want
//! one and not the other. A build or an adapter without ray tracing draws the
//! frame with its usual shading whatever either flag says.

// =============================================================================
// RayTracedReflections
// =============================================================================

/// The game's request to draw the frame's reflections with ray tracing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RayTracedReflections {
    /// Whether the game asks for ray-traced reflections.
    pub enabled: bool,
}

impl Default for RayTracedReflections {
    /// Returns the switch with tracing on. A build that can trace draws traced
    /// reflections, and one that cannot ignores the flag.
    fn default() -> Self {
        Self { enabled: true }
    }
}

impl pill_engine::Resource for RayTracedReflections {
    /// This switch is infrastructure, not game state. Play leaves the value
    /// alone and Stop does not restore it, so a switch changed while the game
    /// runs keeps its value on the next Play.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    fn shared_name() -> Option<&'static str> {
        Some("pill_renderer_api::RayTracedReflections")
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    // Current crate
    use super::*;

    #[test]
    fn default_reflections_are_ray_traced() {
        assert!(RayTracedReflections::default().enabled);
    }

    #[test]
    fn the_reflections_switch_is_separate_from_the_shadow_switch() {
        let ray_traced_reflections = RayTracedReflections { enabled: false };
        assert!(!ray_traced_reflections.enabled);
        assert!(crate::RayTracedShadows::default().enabled);
    }

    #[test]
    fn the_resource_keeps_its_shared_identity() {
        use pill_engine::Resource as _;
        assert_eq!(
            RayTracedReflections::shared_name(),
            Some("pill_renderer_api::RayTracedReflections")
        );
    }
}
