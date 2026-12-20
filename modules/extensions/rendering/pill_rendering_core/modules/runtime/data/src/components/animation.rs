//! # Responsibilities
//! - Defines [`AnimationComponent`], which plays a clip of the mesh its entity draws.

// External crates
use pill_engine::{component, World};

/// Plays the clip of that number on the skinned mesh its entity draws, from `time` in seconds.
/// Entities that draw one mesh share its pose, so each needs a clone of the mesh to itself.
#[component(shared = "pill_rendering::AnimationComponent", persistable)]
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnimationComponent {
    pub clip: u32,
    pub time: f32,
    pub speed: f32,
    pub looping: bool,
}

impl Default for AnimationComponent {
    fn default() -> Self {
        Self {
            clip: 0,
            time: 0.0,
            speed: 1.0,
            looping: true,
        }
    }
}

impl AnimationComponent {
    /// The time it is at after `seconds` more of a clip that lasts `duration`: from the start
    /// again when it loops, else at the end it ran into. An endless speed leaves it at the start.
    pub fn time_after(&self, seconds: f32, duration: f32) -> f32 {
        let time = self.time + seconds * self.speed;
        if duration <= 0.0 || !time.is_finite() {
            0.0
        } else if self.looping {
            time.rem_euclid(duration)
        } else {
            time.clamp(0.0, duration)
        }
    }
}

/// The derive's registration is private to this module.
pub(crate) fn register(world: &mut World) {
    __pill_register_AnimationComponent(world);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_of_2_seconds_loops_or_stops_at_its_end() {
        let playing = AnimationComponent {
            time: 1.5,
            speed: 2.0,
            ..Default::default()
        };
        assert_eq!(playing.time_after(0.5, 2.0), 0.5);
        let once = AnimationComponent {
            looping: false,
            ..playing
        };
        assert_eq!(once.time_after(0.5, 2.0), 2.0);
        assert_eq!(playing.time_after(0.5, 0.0), 0.0);
        let endless = AnimationComponent {
            speed: f32::INFINITY,
            ..playing
        };
        assert_eq!(endless.time_after(0.5, 2.0), 0.0);
    }
}
