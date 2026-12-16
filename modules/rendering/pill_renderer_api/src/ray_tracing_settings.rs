//! The knobs the traced lighting path reads.
//!
//! # Responsibilities
//!
//! - Define [`RayTracingSettings`]: every knob the ray-traced passes read, with
//!   its starting value and its range, and [`RayTracingSettings::sanitized`],
//!   which clamps a value into range and names every field it changed.
//! - Keep the value across the editor's Play and Stop, and give it one identity
//!   in every artifact that links this crate.
//!
//! # Design
//!
//! The struct is the only place a traced knob is named: the frame copies it
//! into [`crate::RenderFrame::ray_tracing_settings`], the renderer copies it
//! into the traced passes' frame block, and the shaders read the fields from
//! that block. A world that never inserts the resource keeps the defaults.

// =============================================================================
// RayTracingSettings
// =============================================================================

/// Every knob the ray-traced lighting passes read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RayTracingSettings {
    /// Half-angle of each directional light's disc, in degrees; the penumbra
    /// source. Zero draws hard shadows.
    pub sun_angular_radius_degrees: f32,
    /// Cone rays per pixel per traced light per frame.
    pub shadow_rays_per_light: u32,
    /// Casting lights traced per frame. With more casting lights than this,
    /// they take turns.
    pub shadow_lights_per_frame: u32,
    /// Bounce rays per pixel per frame.
    pub indirect_rays_per_pixel: u32,
    /// GGX lobe rays per pixel per frame.
    pub reflection_rays_per_pixel: u32,
    /// Multiplier on the precision-scaled origin offset of a secondary ray.
    pub ray_bias: f32,
    /// Weight of the new frame in the shadow and indirect history blend. One
    /// turns accumulation off.
    pub temporal_feedback: f32,
    /// Multiple of the frame's reference radiance one secondary sample may
    /// reach.
    pub firefly_clamp: f32,
    /// Spatial filter radius in pixels. Zero turns the filter off.
    pub denoise_radius: u32,
}

impl Default for RayTracingSettings {
    fn default() -> Self {
        Self {
            sun_angular_radius_degrees: 0.5,
            shadow_rays_per_light: 1,
            shadow_lights_per_frame: 1,
            indirect_rays_per_pixel: 2,
            reflection_rays_per_pixel: 2,
            ray_bias: 1.0,
            temporal_feedback: 0.1,
            firefly_clamp: 1.0,
            denoise_radius: 2,
        }
    }
}

impl RayTracingSettings {
    /// Clamps every field into its range, and reports the names of the fields
    /// that had to change.
    ///
    /// The names are the struct's own field names, so a caller can log the
    /// changed fields once per change.
    pub fn sanitized(self) -> (Self, Vec<&'static str>) {
        let mut changed = Vec::new();
        let mut clamped = self;

        if clamped.sun_angular_radius_degrees.is_nan() || clamped.sun_angular_radius_degrees < 0.0 {
            clamped.sun_angular_radius_degrees = 0.0;
            changed.push("sun_angular_radius_degrees");
        } else if clamped.sun_angular_radius_degrees > 5.0 {
            clamped.sun_angular_radius_degrees = 5.0;
            changed.push("sun_angular_radius_degrees");
        }

        if !(1..=4).contains(&clamped.shadow_rays_per_light) {
            clamped.shadow_rays_per_light = clamped.shadow_rays_per_light.clamp(1, 4);
            changed.push("shadow_rays_per_light");
        }
        if !(1..=4).contains(&clamped.shadow_lights_per_frame) {
            clamped.shadow_lights_per_frame = clamped.shadow_lights_per_frame.clamp(1, 4);
            changed.push("shadow_lights_per_frame");
        }
        if !(1..=16).contains(&clamped.indirect_rays_per_pixel) {
            clamped.indirect_rays_per_pixel = clamped.indirect_rays_per_pixel.clamp(1, 16);
            changed.push("indirect_rays_per_pixel");
        }
        if !(1..=4).contains(&clamped.reflection_rays_per_pixel) {
            clamped.reflection_rays_per_pixel = clamped.reflection_rays_per_pixel.clamp(1, 4);
            changed.push("reflection_rays_per_pixel");
        }

        if clamped.ray_bias.is_nan() || clamped.ray_bias < 0.1 {
            clamped.ray_bias = 0.1;
            changed.push("ray_bias");
        } else if clamped.ray_bias > 100.0 {
            clamped.ray_bias = 100.0;
            changed.push("ray_bias");
        }
        if clamped.temporal_feedback.is_nan() || clamped.temporal_feedback < 0.02 {
            clamped.temporal_feedback = 0.02;
            changed.push("temporal_feedback");
        } else if clamped.temporal_feedback > 1.0 {
            clamped.temporal_feedback = 1.0;
            changed.push("temporal_feedback");
        }
        if clamped.firefly_clamp.is_nan() || clamped.firefly_clamp < 1.0 {
            clamped.firefly_clamp = 1.0;
            changed.push("firefly_clamp");
        } else if clamped.firefly_clamp > 100.0 {
            clamped.firefly_clamp = 100.0;
            changed.push("firefly_clamp");
        }
        if clamped.denoise_radius > 4 {
            clamped.denoise_radius = 4;
            changed.push("denoise_radius");
        }

        (clamped, changed)
    }
}

impl pill_engine::Resource for RayTracingSettings {
    /// The editor's Play does not copy the settings and Stop does not put them
    /// back: they are infrastructure the session leaves alone.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    /// One identity for every artifact that compiles this type, so a reload
    /// still finds the value as the same resource.
    fn shared_name() -> Option<&'static str> {
        Some("pill_renderer_api::RayTracingSettings")
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_are_the_starting_values() {
        let settings = RayTracingSettings::default();
        assert_eq!(settings.sun_angular_radius_degrees, 0.5);
        assert_eq!(settings.shadow_rays_per_light, 1);
        assert_eq!(settings.shadow_lights_per_frame, 1);
        assert_eq!(settings.indirect_rays_per_pixel, 2);
        assert_eq!(settings.reflection_rays_per_pixel, 2);
        assert_eq!(settings.ray_bias, 1.0);
        assert_eq!(settings.temporal_feedback, 0.1);
        assert_eq!(settings.firefly_clamp, 1.0);
        assert_eq!(settings.denoise_radius, 2);
        let (sanitized, changed) = settings.sanitized();
        assert_eq!(sanitized, settings);
        assert!(changed.is_empty());
    }

    #[test]
    fn every_out_of_range_field_is_clamped_and_named() {
        let settings = RayTracingSettings {
            sun_angular_radius_degrees: 9.0,
            shadow_rays_per_light: 0,
            shadow_lights_per_frame: 9,
            indirect_rays_per_pixel: 99,
            reflection_rays_per_pixel: 0,
            ray_bias: 0.0,
            temporal_feedback: 4.0,
            firefly_clamp: 0.0,
            denoise_radius: 12,
        };
        let (sanitized, changed) = settings.sanitized();
        assert_eq!(sanitized.sun_angular_radius_degrees, 5.0);
        assert_eq!(sanitized.shadow_rays_per_light, 1);
        assert_eq!(sanitized.shadow_lights_per_frame, 4);
        assert_eq!(sanitized.indirect_rays_per_pixel, 16);
        assert_eq!(sanitized.reflection_rays_per_pixel, 1);
        assert_eq!(sanitized.ray_bias, 0.1);
        assert_eq!(sanitized.temporal_feedback, 1.0);
        assert_eq!(sanitized.firefly_clamp, 1.0);
        assert_eq!(sanitized.denoise_radius, 4);
        for field in [
            "sun_angular_radius_degrees",
            "shadow_rays_per_light",
            "shadow_lights_per_frame",
            "indirect_rays_per_pixel",
            "reflection_rays_per_pixel",
            "ray_bias",
            "temporal_feedback",
            "firefly_clamp",
            "denoise_radius",
        ] {
            assert!(changed.contains(&field), "{field} was not named");
        }
    }

    #[test]
    fn the_settings_are_kept_across_play_and_share_one_identity() {
        assert_eq!(
            <RayTracingSettings as pill_engine::Resource>::play_state(),
            pill_engine::resource::PlayState::Keep
        );
        assert_eq!(
            <RayTracingSettings as pill_engine::Resource>::shared_name(),
            Some("pill_renderer_api::RayTracingSettings")
        );
    }
}
