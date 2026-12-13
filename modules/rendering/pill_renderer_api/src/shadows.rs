//! Whether the game asks for the frame's shadows to be traced with hardware
//! ray tracing.
//!
//! # Responsibilities
//!
//! - Carry the game's answer as one resource ([`RayTracedShadows`]).
//!
//! # Design
//!
//! The switch is renderer-neutral. It says what the game wants, not how a
//! renderer does it, so a renderer that cannot trace rays reads the flag and
//! ignores it. The editor's grid works the same way:
//! [`crate::editor::SceneGrid`] carries a request, and a renderer draws the
//! grid when it can.
//!
//! This flag reaches the renderer in
//! [`crate::RenderFrame::provider_toggles`], under the
//! [`crate::providers::Role::ShadowVisibility`] role. The drawing code reads
//! the value from the frame, not from the world.
//!
//! A build traces rays only when it was compiled with the renderer's ray
//! tracing option. Even then it needs a Vulkan adapter that supports tracing.
//! Such a build asks for a device that can trace rays, and the game then
//! chooses per frame with this flag. No environment variable takes part in the
//! decision.

// =============================================================================
// RayTracedShadows
// =============================================================================

/// Whether the game wants the frame's shadows traced with ray tracing.
///
/// The game sets it as a world resource and the renderer copies it into the
/// frame's provider toggles. A world that never inserts the resource keeps the
/// default, which is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RayTracedShadows {
    /// Whether ray-traced shadows are asked for.
    pub enabled: bool,
}

impl Default for RayTracedShadows {
    /// Ray-traced shadows are on by default: a build that can trace rays draws
    /// them, and one that cannot ignores the flag.
    fn default() -> Self {
        Self { enabled: true }
    }
}

impl pill_engine::Resource for RayTracedShadows {
    /// This value is infrastructure, not game state. The editor's Play does not
    /// copy it and Stop does not put it back, so a switch turned off during a
    /// run stays off the next time Play starts.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    /// One identity for every artifact that compiles this type, so a reload
    /// still finds the value as the same resource.
    fn shared_name() -> Option<&'static str> {
        Some("pill_renderer_api::RayTracedShadows")
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_shadows_are_ray_traced() {
        assert!(RayTracedShadows::default().enabled);
    }

    #[test]
    fn the_switch_can_be_set_by_the_game() {
        let ray_traced_shadows = RayTracedShadows { enabled: false };
        assert!(!ray_traced_shadows.enabled);
    }
}
