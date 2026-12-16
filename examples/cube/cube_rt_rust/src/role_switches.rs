//! The two ray tracing roles on the keys: what this project says about the
//! layer that fills the shadow and reflection roles.
//!
//! # Responsibilities
//!
//! - Turn traced shadows off and on with `1`, and traced reflections with `2`,
//!   so each role can be seen filling and standing in without a rebuild
//!   ([`role_switch_system`]).
//!
//! # Design
//!
//! The switches are resources the renderer reads through the frame, so writing
//! them is all a project has to do: no renderer code knows this scene exists.
//! Both roles default to wanted, which is what `init` inserts; a world that
//! never inserts them traces both anyway.
//!
//! The renderer logs one line per change, so a press is visible in a log-only
//! run as well as on screen: `ray traced shadows switch | enabled=false`, then
//! `ray traced shadows | shadowed=...` again when it comes back.

// External crates
use pill_engine::{system, Input, KeyCode, Res, ResMut, SystemError};
use pill_rendering::{RayTracedReflections, RayTracedShadows};

/// Toggles traced shadows on `1` and traced reflections on `2`.
///
/// Returns `Ok` and changes nothing while the frame's `Input` resource is
/// missing; the system never fails.
#[system(name = "role_switches", order = 520)]
pub(crate) fn role_switch_system(
    input: Res<Input>,
    mut shadows: ResMut<RayTracedShadows>,
    mut reflections: ResMut<RayTracedReflections>,
) -> Result<(), SystemError> {
    let Some(input) = input.get() else {
        return Ok(());
    };
    if input.key_pressed(KeyCode::Digit1) {
        if let Some(mut switch) = shadows.get_mut() {
            switch.enabled = !switch.enabled;
        }
    }
    if input.key_pressed(KeyCode::Digit2) {
        if let Some(mut switch) = reflections.get_mut() {
            switch.enabled = !switch.enabled;
        }
    }
    Ok(())
}
