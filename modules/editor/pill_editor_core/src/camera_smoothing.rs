//! Smoothing for the scene viewports' cameras.
//!
//! # Responsibilities
//!
//! - [`SmoothedCamera`]: one scene view's camera as two poses, the goal the
//!   gestures move and the displayed pose that eases toward it.
//! - [`CameraSmoothing`]: how long each kind of motion eases for, which the
//!   editor settings set.
//! - Keep the fixed point of a gesture fixed while easing: the pivot for an
//!   orbit, a pan or a zoom, and the eye for a free-fly flight.
//! - Report when the displayed pose reached the goal, so an idle editor stops
//!   drawing frames.
//!
//! # Design
//!
//! Every gesture changes the goal at once, so no input is lost or delayed and
//! the pose a gesture ends at does not depend on the frame rate. The displayed
//! pose covers a share of the remaining way that depends only on the elapsed
//! time. Everything that reads what is on the screen, such as picking, the
//! transform gizmo and the renderer, reads the displayed pose.

// Current crate
use crate::camera::OrbitCamera;

// =============================================================================
// Constants
// =============================================================================

/// The default smoothing time of a pan, in seconds.
pub const DEFAULT_PAN_SMOOTHING_SECONDS: f32 = 0.024;

/// The default smoothing time of a free-fly movement, in seconds.
pub const DEFAULT_FLIGHT_SMOOTHING_SECONDS: f32 = 0.064;

/// The default smoothing time of an orbit or a free-fly look, in seconds.
pub const DEFAULT_ROTATION_SMOOTHING_SECONDS: f32 = 0.02;

/// The default smoothing time of a zoom or a dolly, in seconds.
pub const DEFAULT_ZOOM_SMOOTHING_SECONDS: f32 = 0.032;

/// The longest step one frame may ease by, in seconds.
///
/// An idle editor sleeps between frames, so the first frame of a gesture
/// reports the whole sleep as its duration. Without this limit that frame would
/// jump most of the way.
const MAX_STEP_SECONDS: f32 = 1.0 / 30.0;

/// The remaining angle, in radians, and the remaining share of the view's size
/// under which the camera counts as arrived. Both are below one pixel.
const SETTLED_TOLERANCE: f32 = 1e-4;

// =============================================================================
// Types
// =============================================================================

/// The point of a camera that eases in a straight line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EasedPoint {
    /// The point the camera orbits, so an orbit turns around a still pivot.
    Pivot,
    /// The camera's own position, so a free-fly look turns in place.
    Eye,
}

/// How long each kind of camera motion eases for.
///
/// A smoothing time is how long the displayed camera takes to cover about two
/// thirds of the way to its goal, in seconds. After three times that long, 95
/// percent is covered. A time of zero makes that motion immediate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraSmoothing {
    /// The smoothing time of a pan.
    pub pan_seconds: f32,
    /// The smoothing time of a free-fly movement with the keys.
    pub flight_seconds: f32,
    /// The smoothing time of a turn: an orbit or a free-fly look.
    pub rotation_seconds: f32,
    /// The smoothing time of a zoom or a dolly.
    pub zoom_seconds: f32,
}

impl CameraSmoothing {
    /// No smoothing: every motion is immediate.
    pub const OFF: Self = Self {
        pan_seconds: 0.0,
        flight_seconds: 0.0,
        rotation_seconds: 0.0,
        zoom_seconds: 0.0,
    };
}

impl Default for CameraSmoothing {
    fn default() -> Self {
        Self {
            pan_seconds: DEFAULT_PAN_SMOOTHING_SECONDS,
            flight_seconds: DEFAULT_FLIGHT_SMOOTHING_SECONDS,
            rotation_seconds: DEFAULT_ROTATION_SMOOTHING_SECONDS,
            zoom_seconds: DEFAULT_ZOOM_SMOOTHING_SECONDS,
        }
    }
}

/// One scene view's camera, which eases toward the pose its gestures ask for.
#[derive(Clone, Copy, Debug)]
pub struct SmoothedCamera {
    /// The pose the view draws with.
    displayed: OrbitCamera,
    /// The pose the gestures asked for.
    goal: OrbitCamera,
    /// Which point the last gesture keeps still or moves straight.
    eased_point: EasedPoint,
}

impl SmoothedCamera {
    /// Creates a camera at rest at `camera`.
    pub fn new(camera: OrbitCamera) -> Self {
        Self {
            displayed: camera,
            goal: camera,
            eased_point: EasedPoint::Pivot,
        }
    }

    /// The pose the view draws with.
    pub fn displayed(&self) -> &OrbitCamera {
        &self.displayed
    }

    /// The pose the displayed camera eases toward.
    pub fn goal(&self) -> &OrbitCamera {
        &self.goal
    }

    /// The goal, for a gesture that works around the pivot: an orbit, a pan, a
    /// dolly or a zoom.
    pub fn goal_around_pivot(&mut self) -> &mut OrbitCamera {
        self.eased_point = EasedPoint::Pivot;
        &mut self.goal
    }

    /// The goal, for a free-fly flight, which turns and moves the eye.
    pub fn goal_from_eye(&mut self) -> &mut OrbitCamera {
        self.eased_point = EasedPoint::Eye;
        &mut self.goal
    }

    /// Puts the camera at `camera` at once, with nothing left to ease.
    pub fn set_camera(&mut self, camera: OrbitCamera) {
        self.displayed = camera;
        self.goal = camera;
    }

    /// Stops the camera at the pose it draws now, dropping the rest of the way.
    pub fn stop(&mut self) {
        self.goal = self.displayed;
    }

    /// Switches between the perspective and the orthographic projection. The
    /// switch itself is immediate, because no pose lies between the two.
    pub fn toggle_projection(&mut self) {
        self.goal.orthographic = !self.goal.orthographic;
        self.displayed.orthographic = self.goal.orthographic;
    }

    /// Whether the displayed pose is the goal.
    pub fn is_settled(&self) -> bool {
        self.displayed == self.goal
    }

    /// Eases the displayed pose toward the goal by one frame of
    /// `delta_seconds`, and returns whether it moved. `smoothing` holds the
    /// smoothing time of each kind of motion.
    ///
    /// The distance and the orthographic height ease by ratio, so a zoom moves
    /// at the same apparent speed near and far.
    pub fn advance(&mut self, delta_seconds: f32, smoothing: &CameraSmoothing) -> bool {
        if self.is_settled() || delta_seconds <= 0.0 {
            return false;
        }
        let step_seconds = delta_seconds.min(MAX_STEP_SECONDS);
        let point_seconds = match self.eased_point {
            EasedPoint::Pivot => smoothing.pan_seconds,
            EasedPoint::Eye => smoothing.flight_seconds,
        };
        let point_share = compute_covered_share(step_seconds, point_seconds);
        let rotation_share = compute_covered_share(step_seconds, smoothing.rotation_seconds);
        let zoom_share = compute_covered_share(step_seconds, smoothing.zoom_seconds);
        let previous = self.displayed;
        let mut next = OrbitCamera {
            pivot: interpolate_point(previous.pivot, self.goal.pivot, point_share),
            yaw: interpolate_number(previous.yaw, self.goal.yaw, rotation_share),
            pitch: interpolate_number(previous.pitch, self.goal.pitch, rotation_share),
            distance: interpolate_ratio(previous.distance, self.goal.distance, zoom_share),
            orthographic: self.goal.orthographic,
            orthographic_height: interpolate_ratio(
                previous.orthographic_height,
                self.goal.orthographic_height,
                zoom_share,
            ),
        };
        if self.eased_point == EasedPoint::Eye {
            let eye = interpolate_point(previous.eye(), self.goal.eye(), point_share);
            let forward = next.forward();
            next.pivot = std::array::from_fn(|axis_index| {
                eye[axis_index] + forward[axis_index] * next.distance
            });
        }
        // Far from the origin the remaining way can be smaller than a float
        // step, so a pose that no longer changes counts as arrived too.
        let has_arrived = next == previous || is_nearly_at(&next, &self.goal);
        self.displayed = if has_arrived { self.goal } else { next };
        true
    }
}

impl Default for SmoothedCamera {
    fn default() -> Self {
        Self::new(OrbitCamera::default())
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Computes the share of the remaining way one step covers, from 0 to 1.
fn compute_covered_share(step_seconds: f32, smoothing_seconds: f32) -> f32 {
    if smoothing_seconds <= 0.0 {
        return 1.0;
    }
    1.0 - (-step_seconds / smoothing_seconds).exp()
}

/// Moves `current` toward `goal` by `covered_share` of the difference.
fn interpolate_number(current: f32, goal: f32, covered_share: f32) -> f32 {
    current + (goal - current) * covered_share
}

/// Moves a positive `current` toward a positive `goal` by `covered_share` of
/// their ratio.
fn interpolate_ratio(current: f32, goal: f32, covered_share: f32) -> f32 {
    current * (goal / current).powf(covered_share)
}

/// Moves a world point toward `goal` along a straight line.
fn interpolate_point(current: [f32; 3], goal: [f32; 3], covered_share: f32) -> [f32; 3] {
    std::array::from_fn(|axis_index| {
        interpolate_number(current[axis_index], goal[axis_index], covered_share)
    })
}

/// Whether `camera` is so close to `goal` that the rest cannot be seen.
fn is_nearly_at(camera: &OrbitCamera, goal: &OrbitCamera) -> bool {
    let view_size = if goal.orthographic {
        goal.orthographic_height
    } else {
        goal.distance
    };
    let is_pivot_near = (0..3).all(|axis_index| {
        (camera.pivot[axis_index] - goal.pivot[axis_index]).abs() < SETTLED_TOLERANCE * view_size
    });
    is_pivot_near
        && (camera.yaw - goal.yaw).abs() < SETTLED_TOLERANCE
        && (camera.pitch - goal.pitch).abs() < SETTLED_TOLERANCE
        && (camera.distance / goal.distance - 1.0).abs() < SETTLED_TOLERANCE
        && (camera.orthographic_height / goal.orthographic_height - 1.0).abs() < SETTLED_TOLERANCE
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::FlyAxes;

    const FRAME_SECONDS: f32 = 1.0 / 60.0;

    /// Advances `camera` until it settles, and returns the seconds it took.
    fn settle(camera: &mut SmoothedCamera) -> f32 {
        for frame_count in 0..1_000 {
            if camera.is_settled() {
                return frame_count as f32 * FRAME_SECONDS;
            }
            camera.advance(FRAME_SECONDS, &CameraSmoothing::default());
        }
        panic!("the camera never settled: {camera:?}");
    }

    fn measure_distance(left: [f32; 3], right: [f32; 3]) -> f32 {
        crate::gizmo::distance(left, right)
    }

    #[test]
    fn a_gesture_eases_to_exactly_where_it_would_have_jumped() {
        let mut expected_camera = OrbitCamera::default();
        let mut camera = SmoothedCamera::new(expected_camera);
        expected_camera.orbit(60.0, 20.0);
        expected_camera.pan(30.0, 10.0, 0.02);
        expected_camera.zoom(3.0);
        camera.goal_around_pivot().orbit(60.0, 20.0);
        camera.goal_around_pivot().pan(30.0, 10.0, 0.02);
        camera.goal_around_pivot().zoom(3.0);
        assert_eq!(*camera.displayed(), OrbitCamera::default());
        assert!(camera.advance(FRAME_SECONDS, &CameraSmoothing::default()));
        assert!(!camera.is_settled(), "one frame covered the whole way");
        let settle_seconds = settle(&mut camera);
        assert!(settle_seconds < 1.0, "settling took {settle_seconds} s");
        assert_eq!(*camera.displayed(), expected_camera);
        assert!(
            !camera.advance(FRAME_SECONDS, &CameraSmoothing::default()),
            "a settled camera moved"
        );
    }

    #[test]
    fn the_easing_does_not_depend_on_the_frame_rate() {
        let mut slow_camera = SmoothedCamera::default();
        slow_camera.goal_around_pivot().zoom(2.0);
        let mut fast_camera = slow_camera;
        for _ in 0..3 {
            slow_camera.advance(1.0 / 30.0, &CameraSmoothing::default());
        }
        for _ in 0..12 {
            fast_camera.advance(1.0 / 120.0, &CameraSmoothing::default());
        }
        let difference = slow_camera.displayed().distance - fast_camera.displayed().distance;
        assert!(difference.abs() < 1e-3, "difference {difference}");
    }

    #[test]
    fn an_orbit_keeps_the_pivot_and_the_distance() {
        let mut camera = SmoothedCamera::default();
        camera.goal_around_pivot().orbit(200.0, 50.0);
        while !camera.is_settled() {
            camera.advance(FRAME_SECONDS, &CameraSmoothing::default());
            let displayed = camera.displayed();
            assert_eq!(displayed.pivot, OrbitCamera::default().pivot);
            let distance_change =
                measure_distance(displayed.eye(), displayed.pivot) - displayed.distance;
            assert!(distance_change.abs() < 1e-3);
            assert_eq!(displayed.distance, OrbitCamera::default().distance);
        }
    }

    #[test]
    fn a_flight_look_turns_around_a_still_eye() {
        let mut camera = SmoothedCamera::default();
        let eye = camera.displayed().eye();
        camera.goal_from_eye().change_view_in_flight(300.0, 80.0);
        while !camera.is_settled() {
            camera.advance(FRAME_SECONDS, &CameraSmoothing::default());
            assert!(
                measure_distance(camera.displayed().eye(), eye) < 1e-3,
                "the eye drifted: {camera:?}"
            );
        }
    }

    #[test]
    fn a_flight_far_from_the_origin_still_settles() {
        let mut camera = SmoothedCamera::new(OrbitCamera {
            pivot: [100_000.0, 0.0, 100_000.0],
            distance: 0.25,
            ..OrbitCamera::default()
        });
        let flight_axes = FlyAxes {
            forward_axis: 1.0,
            ..FlyAxes::default()
        };
        camera.goal_from_eye().move_in_flight(flight_axes, 1.0, 1.0);
        settle(&mut camera);
    }

    #[test]
    fn switched_off_smoothing_reaches_the_goal_in_one_frame() {
        let mut camera = SmoothedCamera::default();
        camera.goal_around_pivot().orbit(100.0, 30.0);
        camera.goal_around_pivot().pan(20.0, 10.0, 0.02);
        camera.goal_around_pivot().zoom(2.0);
        assert!(camera.advance(FRAME_SECONDS, &CameraSmoothing::OFF));
        assert!(camera.is_settled());
        camera.goal_from_eye().change_view_in_flight(100.0, 30.0);
        assert!(camera.advance(FRAME_SECONDS, &CameraSmoothing::OFF));
        assert!(camera.is_settled());
    }

    #[test]
    fn each_kind_of_motion_eases_by_its_own_time() {
        let mut goal_camera = OrbitCamera::default();
        goal_camera.orbit(100.0, 0.0);
        goal_camera.zoom(2.0);
        goal_camera.pan(50.0, 0.0, 0.02);
        let mut camera = SmoothedCamera::default();
        *camera.goal_around_pivot() = goal_camera;

        // Only the pan has no smoothing, so only the pivot arrives.
        let mut pan_camera = camera;
        let immediate_pan = CameraSmoothing {
            pan_seconds: 0.0,
            ..CameraSmoothing::default()
        };
        pan_camera.advance(FRAME_SECONDS, &immediate_pan);
        assert_eq!(pan_camera.displayed().pivot, goal_camera.pivot);
        assert_ne!(pan_camera.displayed().yaw, goal_camera.yaw);
        assert_ne!(pan_camera.displayed().distance, goal_camera.distance);

        // Only the turn has no smoothing, so only the angles arrive.
        let mut turning_camera = camera;
        let immediate_rotation = CameraSmoothing {
            rotation_seconds: 0.0,
            ..CameraSmoothing::default()
        };
        turning_camera.advance(FRAME_SECONDS, &immediate_rotation);
        assert_eq!(turning_camera.displayed().yaw, goal_camera.yaw);
        assert_ne!(turning_camera.displayed().pivot, goal_camera.pivot);
        assert_ne!(turning_camera.displayed().distance, goal_camera.distance);

        // Only the zoom has no smoothing, so only the distance arrives.
        let immediate_zoom = CameraSmoothing {
            zoom_seconds: 0.0,
            ..CameraSmoothing::default()
        };
        camera.advance(FRAME_SECONDS, &immediate_zoom);
        assert!((camera.displayed().distance - goal_camera.distance).abs() < 1e-4);
        assert_ne!(camera.displayed().pivot, goal_camera.pivot);
        assert_ne!(camera.displayed().yaw, goal_camera.yaw);
    }

    #[test]
    fn a_flight_uses_the_flight_time_and_not_the_pan_time() {
        let mut camera = SmoothedCamera::default();
        let flight_axes = FlyAxes {
            forward_axis: 1.0,
            ..FlyAxes::default()
        };
        camera.goal_from_eye().move_in_flight(flight_axes, 0.5, 1.0);
        let immediate_pan = CameraSmoothing {
            pan_seconds: 0.0,
            ..CameraSmoothing::default()
        };
        let mut panning_camera = camera;
        panning_camera.advance(FRAME_SECONDS, &immediate_pan);
        assert!(!panning_camera.is_settled());
        let immediate_flight = CameraSmoothing {
            flight_seconds: 0.0,
            ..CameraSmoothing::default()
        };
        camera.advance(FRAME_SECONDS, &immediate_flight);
        assert!(camera.is_settled());
    }

    #[test]
    fn a_long_idle_frame_does_not_jump_to_the_goal() {
        let mut camera = SmoothedCamera::default();
        let start_distance = camera.displayed().distance;
        let slow_zoom = CameraSmoothing {
            zoom_seconds: 0.06,
            ..CameraSmoothing::default()
        };
        camera.goal_around_pivot().zoom(3.0);
        camera.advance(0.25, &slow_zoom);
        let covered_share = (camera.displayed().distance / start_distance).ln()
            / (camera.goal().distance / start_distance).ln();
        assert!(covered_share < 0.5, "covered {covered_share}");
    }

    #[test]
    fn stopping_and_jumping_leave_nothing_to_ease() {
        let mut camera = SmoothedCamera::default();
        camera.goal_around_pivot().orbit(100.0, 0.0);
        camera.advance(FRAME_SECONDS, &CameraSmoothing::default());
        let stopped_camera = *camera.displayed();
        camera.stop();
        assert!(camera.is_settled());
        assert_eq!(*camera.displayed(), stopped_camera);
        camera.goal_around_pivot().zoom(1.0);
        camera.set_camera(OrbitCamera::default());
        assert!(camera.is_settled());
    }

    #[test]
    fn the_projection_switches_at_once_and_the_rest_keeps_easing() {
        let mut camera = SmoothedCamera::default();
        camera.goal_around_pivot().orbit(100.0, 0.0);
        camera.toggle_projection();
        assert!(camera.displayed().orthographic);
        assert!(!camera.is_settled());
    }
}
