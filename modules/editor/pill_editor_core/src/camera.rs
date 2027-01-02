//! The scene viewports' orbit cameras and the mouse gestures that drive them.
//!
//! # Responsibilities
//!
//! - [`OrbitCamera`]: one scene view's view state. It holds the pivot the
//!   camera orbits, its yaw, pitch and distance, and derives the eye position,
//!   the forward, right and up directions and the rotation from them.
//! - The four gestures a camera answers - [`OrbitCamera::orbit`],
//!   [`OrbitCamera::pan`], [`OrbitCamera::dolly`] and [`OrbitCamera::zoom`].
//!   Orbit stops the pitch just short of the poles. Dolly and zoom keep the
//!   distance inside its range, and push the pivot forward once the eye is as
//!   close to it as it may come.
//! - Free-fly motion: [`OrbitCamera::move_in_flight`] moves the camera along its own axes
//!   scaled by the orbit distance, [`OrbitCamera::change_view_in_flight`] turns it in place,
//!   and [`apply_shift_boost`] and [`compute_tuned_fly_speed`] shape the speed multiplier.
//! - [`CameraSpeeds`]: the multipliers the editor settings put on a pan, a turn and
//!   a zoom.
//! - [`find_navigation_binding`]: which gesture a mouse button and the keyboard
//!   modifiers mean under a keymap preset. The default preset orbits on the
//!   middle button.
//! - The projection a view draws with: [`OrbitCamera::orthographic`] with the
//!   world height it covers, which dolly and zoom scale instead of the distance.
//!
//! # Design
//!
//! The camera is plain arrays and scalars. The executable owns the pointer and
//! the surface, so a camera's numbers are testable with no window. The chords
//! live in this module instead of inside the event handlers, and the
//! editor settings file only names the preset it wants. A viewport's camera lives
//! beside its window, so the scene views navigate independently. A mouse press
//! makes its viewport the active one, so a drag moves that viewport's camera.
//! The wheel and the navigation gizmo move the camera of the viewport they are
//! used over, active or not.

// Current crate
use crate::commands::KeymapPreset;
use crate::gizmo::quaternion_product;

// =============================================================================
// Constants
// =============================================================================

/// The closest the eye may come to its pivot, in world units. The scene
/// camera's near clip plane is 0.1 away, so this limit keeps the point being
/// orbited in front of it.
pub const MIN_ORBIT_DISTANCE: f32 = 0.25;

/// The farthest the eye may go from its pivot, in world units.
pub const MAX_ORBIT_DISTANCE: f32 = 2_000.0;

/// The pitch stops just short of the poles. At exactly +-90 degrees the
/// camera looks straight down or up, the look direction has no horizontal
/// part left, and turning the yaw would only roll the view around the look
/// axis instead of turning it.
pub const MAX_PITCH: f32 = std::f32::consts::FRAC_PI_2 - 0.02;

/// How far one pixel of an orbit drag turns the view, in radians.
pub const ORBIT_RADIANS_PER_PIXEL: f32 = 0.008;

/// How far one pixel of a free-fly look turns the view, in radians. It is
/// lower than [`ORBIT_RADIANS_PER_PIXEL`] because the camera turns in place, so
/// the whole scene moves across the screen with every pixel.
pub const FLY_LOOK_RADIANS_PER_PIXEL: f32 = 0.004;

/// How far one pixel of a dolly drag moves the eye one world unit away from the
/// pivot, in world units. [`ZOOM_DISTANCE_EXPONENT`] scales it farther out.
pub const DOLLY_UNITS_PER_PIXEL: f32 = 0.006;

/// How far one wheel line moves the eye one world unit away from the pivot, in
/// world units. At the default zoom speed of 0.6 a line moves it 0.12 units.
pub const ZOOM_UNITS_PER_LINE: f32 = 0.2;

/// How strongly a dolly or zoom step grows with the distance to the pivot.
///
/// Beyond one world unit a step is its length at one unit times the distance
/// raised to this power: 0 would make every step equally long and 1 would make
/// it a fixed share of the distance. Within one unit the step stays the same.
const ZOOM_DISTANCE_EXPONENT: f32 = 0.85;

/// How fast a dolly drag changes the height an orthographic view covers, as a
/// power of two per pixel.
const ORTHOGRAPHIC_DOLLY_EXPONENT_PER_PIXEL: f32 = 0.006;

/// How much one wheel line scales the height an orthographic view covers.
const ORTHOGRAPHIC_ZOOM_RATIO_PER_LINE: f32 = 1.15;

/// The downward pitch a new camera starts with, in radians.
const DEFAULT_PITCH: f32 = 0.30;

/// How many orbit distances per second a free-fly camera covers at a speed
/// multiplier of one.
///
/// Scaling the speed by the orbit distance keeps a flight feeling the same
/// from a quarter unit away to two thousand.
pub const FLY_DISTANCE_PER_SECOND: f32 = 1.0;

/// The multiplier Shift applies to the free-fly speed while held.
pub const FLY_SHIFT_BOOST: f32 = 3.0;

/// The factor one wheel line applies to the free-fly speed multiplier.
pub const FLY_SPEED_RATIO_PER_LINE: f32 = 1.15;

/// The distance a new camera keeps from its pivot, in world units.
const DEFAULT_ORBIT_DISTANCE: f32 = 16.0;

/// The world height an orthographic view covers when it starts, in world units.
const DEFAULT_ORTHOGRAPHIC_HEIGHT: f32 = 10.0;

/// The smallest world height an orthographic view may cover: below it the view
/// is a plane and the grid of the scene fills the frame with noise.
pub const MIN_ORTHOGRAPHIC_HEIGHT: f32 = 0.01;

/// The largest world height an orthographic view may cover.
pub const MAX_ORTHOGRAPHIC_HEIGHT: f32 = 100_000.0;

// =============================================================================
// Types
// =============================================================================

/// One scene viewport's orbit camera.
///
/// The camera is not a world entity. The executable publishes it to the scene
/// surface as a view camera, so project systems can neither see nor move it.
/// Each scene view keeps its own, so navigating one view leaves the others
/// where they are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrbitCamera {
    /// The point the camera looks at and orbits around.
    pub pivot: [f32; 3],
    /// Rotation around the world's Y axis, in radians.
    pub yaw: f32,
    /// Downward tilt, in radians; positive looks down at the pivot.
    pub pitch: f32,
    /// Distance from the pivot.
    pub distance: f32,
    /// Whether the view is orthographic, which draws parallel edges without the
    /// foreshortening a field of view gives. A navigation gizmo's axis click
    /// turns it on.
    pub orthographic: bool,
    /// The world height an orthographic view covers, in world units. The width
    /// follows from the viewport's aspect. It stays set while the view is
    /// perspective, so toggling the projection keeps the framing.
    pub orthographic_height: f32,
}

impl OrbitCamera {
    /// The direction the camera looks along.
    pub fn forward(&self) -> [f32; 3] {
        let (sin_yaw, cos_yaw) = self.yaw.sin_cos();
        let (sin_pitch, cos_pitch) = self.pitch.sin_cos();
        [-cos_pitch * sin_yaw, -sin_pitch, -cos_pitch * cos_yaw]
    }

    /// The camera's right direction. It is always horizontal, and the gizmo
    /// builds its screen-space rays from it.
    pub fn right(&self) -> [f32; 3] {
        let forward = self.forward();
        let horizontal_length = (forward[0] * forward[0] + forward[2] * forward[2]).sqrt();
        if horizontal_length <= f32::EPSILON {
            return [1.0, 0.0, 0.0];
        }
        [
            -forward[2] / horizontal_length,
            0.0,
            forward[0] / horizontal_length,
        ]
    }

    /// The camera's up direction. It is perpendicular to the look and right
    /// directions, so it tilts with the pitch.
    pub fn up(&self) -> [f32; 3] {
        [
            self.right()[1] * self.forward()[2] - self.right()[2] * self.forward()[1],
            self.right()[2] * self.forward()[0] - self.right()[0] * self.forward()[2],
            self.right()[0] * self.forward()[1] - self.right()[1] * self.forward()[0],
        ]
    }

    /// The world position of the eye: the pivot moved back along the look
    /// direction by `distance`.
    pub fn eye(&self) -> [f32; 3] {
        let forward = self.forward();
        [
            self.pivot[0] - forward[0] * self.distance,
            self.pivot[1] - forward[1] * self.distance,
            self.pivot[2] - forward[2] * self.distance,
        ]
    }

    /// The camera's orientation as an `[x, y, z, w]` quaternion built from
    /// yaw and pitch, ready for a transform's rotation field.
    pub fn rotation(&self) -> [f32; 4] {
        let half_yaw = self.yaw * 0.5;
        let half_pitch = self.pitch * 0.5;
        let yaw_quaternion = [0.0, half_yaw.sin(), 0.0, half_yaw.cos()];
        let pitch_quaternion = [(-half_pitch).sin(), 0.0, 0.0, half_pitch.cos()];
        quaternion_product(yaw_quaternion, pitch_quaternion)
    }

    /// Turns the camera around the pivot by a drag's pixel delta. Dragging
    /// right turns the view right, and dragging down raises the eye so it
    /// looks more steeply down at the pivot.
    pub fn orbit(&mut self, delta_x_pixels: f32, delta_y_pixels: f32) {
        self.yaw -= delta_x_pixels * ORBIT_RADIANS_PER_PIXEL;
        self.pitch =
            (self.pitch + delta_y_pixels * ORBIT_RADIANS_PER_PIXEL).clamp(-MAX_PITCH, MAX_PITCH);
    }

    /// Moves the pivot so the world follows the drag, which means the pivot
    /// moves the opposite way. `world_per_pixel` is the world height of one
    /// screen pixel at the pivot's depth. The caller computes it from the
    /// distance and the field of view, or from the covered height for an
    /// orthographic view.
    pub fn pan(&mut self, delta_x_pixels: f32, delta_y_pixels: f32, world_per_pixel: f32) {
        let right = self.right();
        let up_direction = self.up();
        for axis_index in 0..3 {
            self.pivot[axis_index] += (up_direction[axis_index] * delta_y_pixels
                - right[axis_index] * delta_x_pixels)
                * world_per_pixel;
        }
    }

    /// Moves the eye along the view by a drag's pixel delta. Dragging up moves
    /// closer and dragging down moves farther, in steps that grow with the
    /// distance to the pivot. At the closest distance the pivot moves forward
    /// with the eye.
    ///
    /// An orthographic view has no eye to move further away - the size of what
    /// it covers is what changes - so the drag scales
    /// [`Self::orthographic_height`] instead, keeping the distance for the
    /// switch back.
    pub fn dolly(&mut self, delta_y_pixels: f32) {
        if self.orthographic {
            self.scale_orthographic_height(
                2.0f32.powf(delta_y_pixels * ORTHOGRAPHIC_DOLLY_EXPONENT_PER_PIXEL),
            );
        } else {
            self.move_eye_from_pivot(delta_y_pixels * DOLLY_UNITS_PER_PIXEL);
        }
    }

    /// Zooms by a wheel's line count. A positive count (wheel up) moves the
    /// eye closer and a negative one moves it farther, the way
    /// [`Self::dolly`] does.
    ///
    /// An orthographic view scales what it covers, like [`Self::dolly`] does.
    pub fn zoom(&mut self, wheel_lines: f32) {
        if self.orthographic {
            self.scale_orthographic_height(ORTHOGRAPHIC_ZOOM_RATIO_PER_LINE.powf(-wheel_lines));
        } else {
            self.move_eye_from_pivot(-wheel_lines * ZOOM_UNITS_PER_LINE);
        }
    }

    /// Scales the height an orthographic view covers, inside its range.
    fn scale_orthographic_height(&mut self, zoom_factor: f32) {
        self.orthographic_height = (self.orthographic_height * zoom_factor)
            .clamp(MIN_ORTHOGRAPHIC_HEIGHT, MAX_ORTHOGRAPHIC_HEIGHT);
    }

    /// Moves the eye away from the pivot by `zoom_offset`, or toward it when
    /// the offset is negative. The offset is the length of the step at one world
    /// unit from the pivot.
    ///
    /// The part of a step that would bring the eye closer than
    /// [`MIN_ORBIT_DISTANCE`] moves the pivot forward instead, so the eye never
    /// stops in front of a pivot that lies in empty space.
    fn move_eye_from_pivot(&mut self, zoom_offset: f32) {
        let distance = convert_to_distance(convert_to_zoom_position(self.distance) + zoom_offset);
        let pivot_push = (MIN_ORBIT_DISTANCE - distance).max(0.0);
        let forward = self.forward();
        for (pivot_coordinate, forward_coordinate) in self.pivot.iter_mut().zip(forward) {
            *pivot_coordinate += forward_coordinate * pivot_push;
        }
        self.distance = distance.clamp(MIN_ORBIT_DISTANCE, MAX_ORBIT_DISTANCE);
    }

    /// Flies the camera along its own forward, right and up axes.
    ///
    /// The speed is `fly_speed` times [`FLY_DISTANCE_PER_SECOND`] orbit
    /// distances per second, so a flight feels the same at every distance. The
    /// pivot travels with the eye, so the distance and the look direction stay
    /// put; an orthographic view moves the same way and keeps its height.
    pub fn move_in_flight(&mut self, flight_axes: FlyAxes, delta_seconds: f32, fly_speed: f32) {
        let flight_distance =
            self.distance * FLY_DISTANCE_PER_SECOND * fly_speed * delta_seconds.max(0.0);
        if flight_distance == 0.0 {
            return;
        }
        let forward = self.forward();
        let right = self.right();
        let up_direction = self.up();
        for axis_index in 0..3 {
            let displacement = forward[axis_index] * flight_axes.forward_axis
                + right[axis_index] * flight_axes.right_axis
                + up_direction[axis_index] * flight_axes.up_axis;
            self.pivot[axis_index] += displacement * flight_distance;
        }
    }

    /// Turns the camera in place by a mouse delta, for a free-fly look.
    ///
    /// The eye stays where it is and the pivot swings around it, so looking
    /// around never orbits the view. Dragging right turns the view right and
    /// dragging down tilts it down, under the same pitch clamp as [`Self::orbit`].
    pub fn change_view_in_flight(&mut self, delta_x_pixels: f32, delta_y_pixels: f32) {
        let eye = self.eye();
        self.yaw -= delta_x_pixels * FLY_LOOK_RADIANS_PER_PIXEL;
        self.pitch =
            (self.pitch + delta_y_pixels * FLY_LOOK_RADIANS_PER_PIXEL).clamp(-MAX_PITCH, MAX_PITCH);
        let forward = self.forward();
        for axis_index in 0..3 {
            self.pivot[axis_index] = eye[axis_index] + forward[axis_index] * self.distance;
        }
    }
}

impl Default for OrbitCamera {
    fn default() -> Self {
        Self {
            pivot: [0.0, 0.0, 0.0],
            yaw: 0.0,
            pitch: DEFAULT_PITCH,
            distance: DEFAULT_ORBIT_DISTANCE,
            orthographic: false,
            orthographic_height: DEFAULT_ORTHOGRAPHIC_HEIGHT,
        }
    }
}

/// The mouse buttons a navigation gesture can bind to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraButton {
    /// The left button.
    Left,
    /// The middle button.
    Middle,
    /// The right button.
    Right,
}

/// The keyboard modifiers held during a press, as plain booleans. The event
/// handler converts winit's modifier state into this, because the navigation
/// rules compare booleans.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyboardModifiers {
    /// Shift held.
    pub shift_held: bool,
    /// Control held.
    pub control_held: bool,
    /// Alt held.
    pub alt_held: bool,
}

/// One camera navigation gesture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraNavigation {
    /// Turn around the pivot.
    Orbit,
    /// Slide the pivot in the view's plane.
    Pan,
    /// Move the eye along the view.
    Dolly,
}

/// How fast the mouse gestures move a camera, as multipliers on their pointer
/// travel or wheel lines.
///
/// At a pan speed of one, the world follows the pointer exactly.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraSpeeds {
    /// The multiplier on a pan.
    pub pan_speed: f32,
    /// The multiplier on a turn: an orbit or a free-fly look.
    pub rotation_speed: f32,
    /// The multiplier on a dolly and on the wheel's zoom.
    pub zoom_speed: f32,
}

impl CameraSpeeds {
    /// Finds the multiplier `navigation` moves by.
    pub fn find_gesture_speed(&self, navigation: CameraNavigation) -> f32 {
        match navigation {
            CameraNavigation::Orbit => self.rotation_speed,
            CameraNavigation::Pan => self.pan_speed,
            CameraNavigation::Dolly => self.zoom_speed,
        }
    }
}

impl Default for CameraSpeeds {
    fn default() -> Self {
        Self {
            pan_speed: crate::editor_settings::PAN_SPEED_DEFAULT,
            rotation_speed: crate::editor_settings::ROTATION_SPEED_DEFAULT,
            zoom_speed: crate::editor_settings::ZOOM_SPEED_DEFAULT,
        }
    }
}

/// The held movement keys of a camera flight, on the camera's own axes.
///
/// Each value is positive for forward, right and up and negative for the
/// opposite direction.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FlyAxes {
    /// Forward (positive) or back (negative).
    pub forward_axis: f32,
    /// Right (positive) or left (negative).
    pub right_axis: f32,
    /// Up along the camera's own up axis (positive) or down (negative).
    pub up_axis: f32,
}

// =============================================================================
// Free Functions
// =============================================================================

/// The gesture a press means under `preset`, or `None` when no camera gesture
/// claims the press.
///
/// Pill, the default preset, and Godot orbit with a plain middle-button drag and
/// pan with Shift+middle. Blender pans with the plain drag and orbits with
/// Shift+middle. All three dolly with Ctrl+middle. Unity and Unreal orbit with Alt
/// and the left button, pan with Alt and the middle button, and dolly with Alt
/// and the right button.
pub fn find_navigation_binding(
    preset: KeymapPreset,
    button: CameraButton,
    modifiers: KeyboardModifiers,
) -> Option<CameraNavigation> {
    match preset {
        KeymapPreset::Unity | KeymapPreset::Unreal => match (button, modifiers.alt_held) {
            (CameraButton::Left, true) => Some(CameraNavigation::Orbit),
            (CameraButton::Middle, true) => Some(CameraNavigation::Pan),
            (CameraButton::Right, true) => Some(CameraNavigation::Dolly),
            _ => None,
        },
        KeymapPreset::Blender => find_middle_button_navigation(
            button,
            modifiers,
            CameraNavigation::Pan,
            CameraNavigation::Orbit,
        ),
        KeymapPreset::Pill | KeymapPreset::Godot => find_middle_button_navigation(
            button,
            modifiers,
            CameraNavigation::Orbit,
            CameraNavigation::Pan,
        ),
    }
}

/// Converts a distance to the pivot into a position on the zoom scale, where
/// every wheel line covers the same length.
///
/// The scale is zero at one world unit. Steps added on it join up: two half
/// lines end where one line does, and zooming out undoes zooming in.
fn convert_to_zoom_position(distance: f32) -> f32 {
    if distance <= 1.0 {
        return distance - 1.0;
    }
    let growth = 1.0 - ZOOM_DISTANCE_EXPONENT;
    (distance.powf(growth) - 1.0) / growth
}

/// Converts a position on the zoom scale back into a distance to the pivot, the
/// reverse of [`convert_to_zoom_position`]. The result is negative for a
/// position past the pivot.
fn convert_to_distance(zoom_position: f32) -> f32 {
    if zoom_position <= 0.0 {
        return zoom_position + 1.0;
    }
    let growth = 1.0 - ZOOM_DISTANCE_EXPONENT;
    (zoom_position * growth + 1.0).powf(1.0 / growth)
}

/// Returns the fly-speed multiplier with the Shift boost applied.
pub fn apply_shift_boost(fly_speed: f32, shift_held: bool) -> f32 {
    if shift_held {
        fly_speed * FLY_SHIFT_BOOST
    } else {
        fly_speed
    }
}

/// Returns the fly-speed multiplier after `wheel_lines` wheel lines.
///
/// A positive count speeds the flight up and a negative one slows it down; the
/// result stays inside the editor setting's [`crate::editor_settings::FLY_SPEED_RANGE`].
pub fn compute_tuned_fly_speed(fly_speed: f32, wheel_lines: f32) -> f32 {
    (fly_speed * FLY_SPEED_RATIO_PER_LINE.powf(wheel_lines)).clamp(
        crate::editor_settings::FLY_SPEED_RANGE.0,
        crate::editor_settings::FLY_SPEED_RANGE.1,
    )
}

/// The middle-button navigation Pill, Blender and Godot share: a plain drag answers
/// `plain_navigation`, Shift+drag `shift_navigation`, and Ctrl+drag dollies.
fn find_middle_button_navigation(
    button: CameraButton,
    modifiers: KeyboardModifiers,
    plain_navigation: CameraNavigation,
    shift_navigation: CameraNavigation,
) -> Option<CameraNavigation> {
    if button != CameraButton::Middle || modifiers.alt_held {
        return None;
    }
    match (modifiers.shift_held, modifiers.control_held) {
        (false, false) => Some(plain_navigation),
        (true, false) => Some(shift_navigation),
        (false, true) => Some(CameraNavigation::Dolly),
        // Both held: no chord, so a stray press does nothing.
        (true, true) => None,
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn is_close(left: f32, right: f32) -> bool {
        (left - right).abs() < 1e-5
    }

    #[test]
    fn the_default_camera_looks_down_at_its_pivot() {
        let camera = OrbitCamera::default();
        let forward = camera.forward();
        assert!(forward[1] < 0.0, "the default looks down: {forward:?}");
        assert!(is_close(
            camera.eye()[1] - camera.pivot[1],
            DEFAULT_PITCH.sin() * camera.distance
        ));
        // The eye sits exactly `distance` away from the pivot, in the
        // direction opposite to `forward`.
        let offset = [
            camera.eye()[0] - camera.pivot[0],
            camera.eye()[1] - camera.pivot[1],
            camera.eye()[2] - camera.pivot[2],
        ];
        let eye_distance =
            (offset[0] * offset[0] + offset[1] * offset[1] + offset[2] * offset[2]).sqrt();
        assert!(
            is_close(eye_distance, camera.distance),
            "eye distance {eye_distance}"
        );
    }

    #[test]
    fn orbiting_turns_the_view_and_stops_at_the_poles() {
        let mut camera = OrbitCamera::default();
        let forward_before = camera.forward();
        camera.orbit(40.0, 0.0);
        assert!(
            !is_close(camera.forward()[0], forward_before[0]),
            "yaw moved the view"
        );
        // A horizontal drag turns the view, and its direction is part of the
        // contract: a drag to the right turns the view to the right. From a
        // camera looking down -Z, that swings the forward vector toward +X.
        assert!(camera.yaw < 0.0, "a rightward drag turned the view left");
        assert!(
            camera.forward()[0] > 0.0,
            "the view turned toward -X on a rightward drag"
        );
        // A drag far past the pole clamps the pitch instead of flipping it
        // over.
        camera.orbit(0.0, 100_000.0);
        assert!(is_close(camera.pitch, MAX_PITCH));
        camera.orbit(0.0, -1_000_000.0);
        assert!(is_close(camera.pitch, -MAX_PITCH));
    }

    #[test]
    fn panning_moves_the_pivot_in_the_view_plane() {
        let mut camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            ..OrbitCamera::default()
        };
        // At pitch 0 the view looks along -Z, so right is +X and up is +Y.
        camera.pan(10.0, 0.0, 0.5);
        assert!(
            is_close(camera.pivot[0], -5.0),
            "drag right moves left: {:?}",
            camera.pivot
        );
        camera.pan(0.0, 10.0, 0.5);
        assert!(
            is_close(camera.pivot[1], 5.0),
            "drag down moves up: {:?}",
            camera.pivot
        );
        assert!(
            is_close(camera.pivot[2], 0.0),
            "pan stays in the view plane"
        );
    }

    #[test]
    fn dolly_and_zoom_clamp_their_distances() {
        let mut camera = OrbitCamera::default();
        camera.dolly(100.0);
        assert!(camera.distance > 16.0, "dragging down backs off");
        camera.dolly(1_000_000.0);
        assert!(is_close(camera.distance, MAX_ORBIT_DISTANCE));
        camera.dolly(-1_000_000.0);
        assert!(is_close(camera.distance, MIN_ORBIT_DISTANCE));
        camera.zoom(1.0);
        assert!(
            camera.distance < MIN_ORBIT_DISTANCE * 1.5,
            "wheel up comes closer"
        );
        camera.zoom(-1_000.0);
        assert!(is_close(camera.distance, MAX_ORBIT_DISTANCE));
    }

    /// A wheel line at the default zoom speed covers 0.12 units at one unit,
    /// and more farther out, but less than in proportion to the distance.
    #[test]
    fn a_zoom_step_grows_slower_than_the_distance() {
        let wheel_lines = crate::editor_settings::ZOOM_SPEED_DEFAULT;
        let measure_step = |distance: f32| {
            let mut camera = OrbitCamera {
                distance,
                ..OrbitCamera::default()
            };
            camera.zoom(wheel_lines);
            distance - camera.distance
        };
        assert!(is_close(measure_step(1.0), 0.12));
        assert!(is_close(measure_step(0.5), 0.12));
        let far_step = measure_step(16.0);
        assert!(
            far_step > 1.0 && far_step < 0.12 * 16.0,
            "step at 16 units: {far_step}"
        );
    }

    #[test]
    fn zooming_out_undoes_zooming_in() {
        let mut camera = OrbitCamera::default();
        let start_distance = camera.distance;
        camera.zoom(2.0);
        camera.zoom(2.0);
        camera.zoom(-4.0);
        assert!((camera.distance - start_distance).abs() < 1e-3);
    }

    /// At the closest distance the pivot moves on with the eye, and the eye
    /// keeps covering a full step.
    #[test]
    fn zooming_past_the_closest_distance_pushes_the_pivot() {
        let mut camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            distance: MIN_ORBIT_DISTANCE,
            ..OrbitCamera::default()
        };
        let eye_before = camera.eye();
        camera.zoom(crate::editor_settings::ZOOM_SPEED_DEFAULT);
        assert!(is_close(camera.distance, MIN_ORBIT_DISTANCE));
        assert!(is_close(camera.pivot[2], -0.12), "{:?}", camera.pivot);
        assert!(is_close(camera.eye()[2] - eye_before[2], -0.12));
    }

    #[test]
    fn an_orthographic_zoom_scales_the_height_and_keeps_the_eye() {
        let mut camera = OrbitCamera {
            orthographic: true,
            ..OrbitCamera::default()
        };
        camera.zoom(1.0);
        assert!(camera.orthographic_height < DEFAULT_ORTHOGRAPHIC_HEIGHT);
        assert_eq!(camera.eye(), OrbitCamera::default().eye());
    }

    #[test]
    fn each_gesture_uses_its_own_speed() {
        let camera_speeds = CameraSpeeds {
            pan_speed: 2.0,
            rotation_speed: 3.0,
            zoom_speed: 4.0,
        };
        for (navigation, expected_speed) in [
            (CameraNavigation::Pan, 2.0),
            (CameraNavigation::Orbit, 3.0),
            (CameraNavigation::Dolly, 4.0),
        ] {
            assert_eq!(camera_speeds.find_gesture_speed(navigation), expected_speed);
        }
    }

    #[test]
    fn the_default_preset_orbits_on_the_middle_button() {
        let default_preset = KeymapPreset::default();
        assert_eq!(
            find_navigation_binding(
                default_preset,
                CameraButton::Middle,
                KeyboardModifiers::default()
            ),
            Some(CameraNavigation::Orbit)
        );
        assert_eq!(
            find_navigation_binding(
                default_preset,
                CameraButton::Middle,
                KeyboardModifiers {
                    shift_held: true,
                    ..KeyboardModifiers::default()
                }
            ),
            Some(CameraNavigation::Pan)
        );
    }

    #[test]
    fn the_blender_preset_pans_on_the_middle_button() {
        let no_modifiers = KeyboardModifiers::default();
        assert_eq!(
            find_navigation_binding(KeymapPreset::Blender, CameraButton::Middle, no_modifiers),
            Some(CameraNavigation::Pan)
        );
        assert_eq!(
            find_navigation_binding(
                KeymapPreset::Blender,
                CameraButton::Middle,
                KeyboardModifiers {
                    shift_held: true,
                    ..KeyboardModifiers::default()
                }
            ),
            Some(CameraNavigation::Orbit)
        );
        assert_eq!(
            find_navigation_binding(
                KeymapPreset::Blender,
                CameraButton::Middle,
                KeyboardModifiers {
                    control_held: true,
                    ..KeyboardModifiers::default()
                }
            ),
            Some(CameraNavigation::Dolly)
        );
        // Unity and Unreal navigate on Alt chords, so Blender's table treats a
        // middle-button drag with Alt held as no gesture at all.
        assert_eq!(
            find_navigation_binding(
                KeymapPreset::Blender,
                CameraButton::Middle,
                KeyboardModifiers {
                    alt_held: true,
                    ..KeyboardModifiers::default()
                }
            ),
            None
        );
        // In Blender's table the left button belongs to selection, whatever
        // the modifiers.
        assert_eq!(
            find_navigation_binding(KeymapPreset::Blender, CameraButton::Left, no_modifiers),
            None
        );
        // Godot orbits on the plain drag, as its own editor does.
        assert_eq!(
            find_navigation_binding(KeymapPreset::Godot, CameraButton::Middle, no_modifiers),
            Some(CameraNavigation::Orbit)
        );
    }

    #[test]
    fn unity_navigation_uses_alt_and_the_left_button() {
        let alt_modifiers = KeyboardModifiers {
            alt_held: true,
            ..KeyboardModifiers::default()
        };
        assert_eq!(
            find_navigation_binding(KeymapPreset::Unity, CameraButton::Left, alt_modifiers),
            Some(CameraNavigation::Orbit)
        );
        assert_eq!(
            find_navigation_binding(KeymapPreset::Unity, CameraButton::Middle, alt_modifiers),
            Some(CameraNavigation::Pan)
        );
        assert_eq!(
            find_navigation_binding(KeymapPreset::Unity, CameraButton::Right, alt_modifiers),
            Some(CameraNavigation::Dolly)
        );
        assert_eq!(
            find_navigation_binding(
                KeymapPreset::Unity,
                CameraButton::Middle,
                KeyboardModifiers::default()
            ),
            None
        );
    }

    #[test]
    fn flying_moves_the_pivot_and_eye_along_the_cameras_own_axes() {
        let mut camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            distance: 10.0,
            ..OrbitCamera::default()
        };
        let eye_before = camera.eye();
        camera.move_in_flight(
            FlyAxes {
                forward_axis: 1.0,
                ..FlyAxes::default()
            },
            0.5,
            1.0,
        );
        assert!(
            is_close(camera.pivot[2], -5.0),
            "forward: {:?}",
            camera.pivot
        );
        assert!(
            is_close(camera.distance, 10.0),
            "forward keeps the distance"
        );
        let moved_eye = camera.eye();
        for axis_index in 0..3 {
            assert!(is_close(
                moved_eye[axis_index] - eye_before[axis_index],
                camera.pivot[axis_index]
            ));
        }
        camera.move_in_flight(
            FlyAxes {
                right_axis: 1.0,
                ..FlyAxes::default()
            },
            0.5,
            1.0,
        );
        assert!(is_close(camera.pivot[0], 5.0), "right: {:?}", camera.pivot);
        camera.move_in_flight(
            FlyAxes {
                up_axis: 1.0,
                ..FlyAxes::default()
            },
            0.5,
            1.0,
        );
        assert!(is_close(camera.pivot[1], 5.0), "up: {:?}", camera.pivot);
        assert!(is_close(camera.distance, 10.0), "flying keeps the distance");
    }

    #[test]
    fn flying_scales_its_speed_by_distance_and_multiplier() {
        let mut camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            distance: 20.0,
            ..OrbitCamera::default()
        };
        camera.move_in_flight(
            FlyAxes {
                forward_axis: 1.0,
                ..FlyAxes::default()
            },
            0.25,
            2.0,
        );
        assert!(
            is_close(camera.pivot[2], -10.0),
            "distance 20 at multiplier 2 for a quarter second should travel 10: {:?}",
            camera.pivot
        );
    }

    #[test]
    fn fly_look_turns_the_view_about_the_eye_and_clamps_pitch() {
        let mut camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            distance: 16.0,
            ..OrbitCamera::default()
        };
        let eye_before = camera.eye();
        camera.change_view_in_flight(50.0, 20.0);
        assert!(camera.yaw < 0.0, "a rightward turn turns the view right");
        assert!(camera.pitch > 0.0, "a downward drag tilts the view down");
        let eye_after = camera.eye();
        for axis_index in 0..3 {
            assert!(
                is_close(eye_after[axis_index], eye_before[axis_index]),
                "looking around moved the eye on axis {axis_index}: {eye_after:?} from {eye_before:?}"
            );
        }
        assert!(
            is_close(camera.distance, 16.0),
            "looking keeps the distance"
        );
        camera.change_view_in_flight(0.0, 1_000_000.0);
        assert!(is_close(camera.pitch, MAX_PITCH));
        camera.change_view_in_flight(0.0, -1_000_000.0);
        assert!(is_close(camera.pitch, -MAX_PITCH));
    }

    #[test]
    fn an_orthographic_camera_flies_the_same_way() {
        let mut camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            distance: 8.0,
            orthographic: true,
            orthographic_height: 4.0,
            ..OrbitCamera::default()
        };
        let height_before = camera.orthographic_height;
        camera.move_in_flight(
            FlyAxes {
                forward_axis: 1.0,
                ..FlyAxes::default()
            },
            0.5,
            1.0,
        );
        assert!(is_close(camera.pivot[2], -4.0), "pivot: {:?}", camera.pivot);
        let eye_before = camera.eye();
        camera.change_view_in_flight(40.0, 10.0);
        assert!(is_close(camera.orthographic_height, height_before));
        let eye_after = camera.eye();
        for axis_index in 0..3 {
            assert!(
                is_close(eye_after[axis_index], eye_before[axis_index]),
                "axis {axis_index}"
            );
        }
        assert!(camera.yaw < 0.0, "the orthographic view turns too");
    }

    #[test]
    fn the_fly_speed_boosts_and_tunes_within_its_range() {
        assert_eq!(apply_shift_boost(1.0, true), FLY_SHIFT_BOOST);
        assert_eq!(apply_shift_boost(2.0, false), 2.0);
        let raised_fly_speed = compute_tuned_fly_speed(1.0, 1.0);
        assert!(
            is_close(raised_fly_speed, FLY_SPEED_RATIO_PER_LINE),
            "a wheel line up speeds the flight: {raised_fly_speed}"
        );
        assert!(
            compute_tuned_fly_speed(1.0, -1.0) < 1.0,
            "a wheel line down slows the flight"
        );
        assert_eq!(
            compute_tuned_fly_speed(1.0, 1_000.0),
            crate::editor_settings::FLY_SPEED_RANGE.1
        );
        assert_eq!(
            compute_tuned_fly_speed(1.0, -1_000.0),
            crate::editor_settings::FLY_SPEED_RANGE.0
        );
    }
}
