//! The fly camera: WASD moves, Q and E sink and rise, Shift goes faster, and a drag with
//! either mouse button or a two-finger swipe looks around. The first takes the camera off the rail.

// External crates
use glam::{EulerRot, Quat, Vec3};
use pill_engine::{
    system, Input, KeyCode, MouseButton, Query, Res, ResMut, Resource, SystemError, Time, World,
};
use pill_project_ui::GameUi;
use pill_rendering::{CameraComponent, TransformComponent};

const METRES_PER_SECOND: f32 = 8.0;
const FAST_MULTIPLIER: f32 = 4.0;
const LOOK_DEGREES_PER_PIXEL: f32 = 0.15;
/// A touchpad swipe counts screen pixels, about two for each unit of mouse movement.
const LOOK_DEGREES_PER_SWIPE_PIXEL: f32 = 0.08;
const MAX_PITCH_DEGREES: f32 = 89.0;

/// Whether the player flies the camera. Missing when flying is off.
pub struct FlyCamera {
    pub(crate) active: bool,
}

impl Resource for FlyCamera {}

/// Off when the ride length is set, as PillMark does, so a stray key cannot spoil a run.
pub(crate) fn insert_state(world: &mut World) {
    if crate::env_seconds(crate::rail::RIDE_SECONDS_VARIABLE).is_none() {
        world.insert_resource(FlyCamera { active: false });
    }
}

/// Runs before the rail, so the frame that takes the camera over already flies.
#[system(name = "bistro_fly", order = 509)]
pub(crate) fn fly_system(
    input: Res<Input>,
    time: Res<Time>,
    game_ui: Res<GameUi>,
    mut fly: ResMut<FlyCamera>,
    mut cameras: Query<(&mut TransformComponent, &CameraComponent)>,
) -> Result<(), SystemError> {
    let (Some(input), Some(time), Some(mut fly)) = (input.get(), time.get(), fly.get_mut()) else {
        return Ok(());
    };
    let axis = |forwards, backwards| {
        f32::from(input.key_held(forwards)) - f32::from(input.key_held(backwards))
    };
    let right = axis(KeyCode::KeyD, KeyCode::KeyA);
    let up = axis(KeyCode::KeyE, KeyCode::KeyQ);
    let ahead = axis(KeyCode::KeyW, KeyCode::KeyS);
    let drags = [MouseButton::Left, MouseButton::Right]
        .iter()
        .any(|&button| input.mouse_button_held(button));
    let mut turn_degrees = input.scroll_pixels() * LOOK_DEGREES_PER_SWIPE_PIXEL;
    if drags {
        turn_degrees += input.mouse_delta() * LOOK_DEGREES_PER_PIXEL;
    }
    if game_ui.get().is_some_and(GameUi::wants_pointer) {
        turn_degrees = glam::Vec2::ZERO;
    }
    fly.active |= turn_degrees != glam::Vec2::ZERO || [right, up, ahead] != [0.0; 3];
    if !fly.active {
        return Ok(());
    }

    let turn = turn_degrees * 1.0_f32.to_radians();
    let speed = if input.key_held(KeyCode::ShiftLeft) {
        METRES_PER_SECOND * FAST_MULTIPLIER
    } else {
        METRES_PER_SECOND
    };
    let max_pitch = MAX_PITCH_DEGREES.to_radians();
    for (mut transform, _) in cameras.iter_mut() {
        let (yaw, pitch, _) = Quat::from_array(transform.rotation).to_euler(EulerRot::YXZ);
        let pitch = (pitch - turn.y).clamp(-max_pitch, max_pitch);
        let rotation = Quat::from_euler(EulerRot::YXZ, yaw - turn.x, pitch, 0.0);
        let direction = rotation * Vec3::new(right, 0.0, -ahead) + Vec3::Y * up;
        let step = direction.normalize_or_zero() * speed * time.delta_seconds();
        transform.translation = (Vec3::from_array(transform.translation) + step).to_array();
        transform.rotation = rotation.to_array();
    }
    Ok(())
}
