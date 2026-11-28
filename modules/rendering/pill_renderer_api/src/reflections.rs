//! Whether the frame's reflections are traced with hardware ray tracing.
//!
//! # Responsibilities
//!
//! - Carry the game's answer as one resource ([`RayTracedReflections`]).
//!
//! # Design
//!
//! The switch is renderer-neutral: it says what the game wants, not how it is
//! done. A renderer that cannot trace rays reads the flag and ignores it, which
//! is the same posture [`crate::RayTracedShadows`] takes for the shadows. The
//! flag travels in the frame as [`crate::RenderFrame::ray_traced_reflections`],
//! so a renderer never reaches back into the world for it.
//!
//! It is a switch of its own rather than a field of the shadow one: the two
//! passes trace different rays for different terms of the shading, and a game
//! that wants one and not the other says so. A build or an adapter without ray
//! tracing draws today's shading whatever either flag says.

// =============================================================================
// RayTracedReflections
// =============================================================================

/// Whether the game wants the frame's reflections traced with ray tracing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RayTracedReflections {
    /// Whether ray-traced reflections are asked for.
    pub enabled: bool,
}

impl Default for RayTracedReflections {
    /// Reflections start traced: a build that can trace draws them, and one
    /// that cannot ignores the flag.
    fn default() -> Self {
        Self { enabled: true }
    }
}

impl pill_engine::Resource for RayTracedReflections {
    /// Infrastructure, not game state: Play leaves this value alone and Stop
    /// does not restore it, so a switch flipped mid-run survives a replay.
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
    use super::*;

    #[test]
    fn reflections_start_traced() {
        assert!(RayTracedReflections::default().enabled);
    }

    #[test]
    fn the_switch_is_its_own_value_beside_the_shadow_one() {
        let reflections = RayTracedReflections { enabled: false };
        assert!(!reflections.enabled);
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
