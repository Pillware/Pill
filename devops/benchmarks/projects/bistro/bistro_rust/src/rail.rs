//! The camera rail `flythrough` measures: down the main street, along the
//! side street and round the plaza fountain, at eye height and constant speed.
//! Until the player flies, it records `open_world.rail.progress` every frame and
//! logs `[open_world] rail complete` once at the end.

//! # Responsibilities: move the camera along the rail, record its progress.

// External crates
use pill_engine::{system, Res, ResMut, Resource, SystemError, Time, World};
use pill_rendering::{CameraComponent, TransformComponent};

/// Street-level points (x, z) the rail passes, metres in the glTF frame; found
/// by routing between the street ends with at least 1 m from any wall.
#[rustfmt::skip]
const RAIL_POINTS: [[f32; 2]; 36] = [
    [22.7, -60.6], [22.4, -55.1], [19.6, -49.6], [16.2, -43.6], [12.9, -38.1], [9.2, -32.4],
    [5.1, -27.1], [0.9, -21.6], [-3.5, -16.3], [-8.0, -11.2], [-11.2, -5.6], [-11.5, 1.4],
    [-8.3, 7.3], [-3.4, 11.3], [2.7, 14.0], [8.8, 17.3], [14.0, 20.4], [21.1, 21.7],
    [27.4, 22.7], [33.1, 24.8], [39.1, 27.8], [44.9, 30.8], [51.0, 32.9], [58.1, 32.6],
    [63.6, 29.1], [69.4, 26.4], [76.5, 27.3], [81.5, 31.1], [84.8, 36.7], [84.3, 43.4],
    [83.2, 50.1], [81.3, 56.1], [76.0, 56.1], [71.1, 52.6], [64.5, 50.5], [59.4, 51.5],
];
/// Camera height; the street surface sits at y ≈ 0.33.
const EYE_HEIGHT: f32 = 2.0;
/// The camera looks at the rail this far ahead, which smooths its turns.
const LOOK_AHEAD_METRES: f32 = 6.0;
/// The environment variable that sets the ride length.
pub(crate) const RIDE_SECONDS_VARIABLE: &str = "OPEN_WORLD_RIDE_SECONDS";
/// Ride length when [`RIDE_SECONDS_VARIABLE`] is unset.
const DEFAULT_RIDE_SECONDS: f32 = 30.0;
/// Frames at the rail's start before the ride clock runs.
const SETTLE_FRAMES: u32 = 10;
/// Rail samples per segment for the arc-length table.
const SAMPLES_PER_SEGMENT: usize = 16;

/// The rail sampled by arc length, the ride's duration and its clock.
pub struct RailState {
    points: Vec<glam::Vec3>,
    distances: Vec<f32>,
    ride_seconds: f32,
    settle_frames_left: u32,
    started_at: Option<f32>,
    complete: bool,
}

impl Resource for RailState {}

pub(crate) fn insert_state(world: &mut World) {
    let ride_seconds =
        crate::env_seconds(RIDE_SECONDS_VARIABLE).unwrap_or(DEFAULT_RIDE_SECONDS);
    let (points, distances) = sample_rail();
    world.insert_resource(RailState {
        points,
        distances,
        ride_seconds,
        settle_frames_left: SETTLE_FRAMES,
        started_at: None,
        complete: false,
    });
}

/// Moves the camera along the rail until the player flies it; progress 0 → 1 over the ride.
#[system(name = "bistro_rail", order = 510)]
pub(crate) fn rail_system(
    time: Res<Time>,
    fly: Res<crate::fly::FlyCamera>,
    mut rail: ResMut<RailState>,
    mut cameras: pill_engine::Query<(&mut TransformComponent, &CameraComponent)>,
) -> Result<(), SystemError> {
    let (Some(time), Some(mut rail)) = (time.get(), rail.get_mut()) else {
        return Ok(());
    };
    if fly.get().is_some_and(|fly| fly.active) {
        return Ok(());
    }
    let now = time.elapsed_seconds();
    let progress = if rail.settle_frames_left > 0 {
        rail.settle_frames_left -= 1;
        0.0
    } else {
        let started_at = *rail.started_at.get_or_insert(now);
        ((now - started_at) / rail.ride_seconds).clamp(0.0, 1.0)
    };
    pill_engine::record_histogram("open_world.rail.progress", f64::from(progress));
    if progress >= 1.0 && !rail.complete {
        rail.complete = true;
        pill_core::info!(target: "project", "[open_world] rail complete");
    }

    let length = *rail.distances.last().unwrap_or(&0.0);
    let distance = progress * length;
    let position = rail.position_at(distance);
    let target = if distance + LOOK_AHEAD_METRES <= length {
        rail.position_at(distance + LOOK_AHEAD_METRES)
    } else {
        // Past the end, keep the last heading.
        position + (rail.position_at(length) - rail.position_at(length - LOOK_AHEAD_METRES))
    };
    let direction = (target - position).normalize_or(glam::Vec3::NEG_Z);
    let yaw = (-direction.x).atan2(-direction.z);
    let pitch = direction.y.asin();
    let rotation = glam::Quat::from_euler(glam::EulerRot::YXZ, yaw, pitch, 0.0);
    for (mut transform, _) in cameras.iter_mut() {
        transform.translation = position.to_array();
        transform.rotation = rotation.to_array();
    }
    Ok(())
}

impl RailState {
    /// The rail point `distance` metres from its start, linear between samples.
    fn position_at(&self, distance: f32) -> glam::Vec3 {
        let distance = distance.clamp(0.0, *self.distances.last().unwrap_or(&0.0));
        let after = self.distances.partition_point(|&d| d < distance).clamp(1, self.points.len() - 1);
        let (d0, d1) = (self.distances[after - 1], self.distances[after]);
        let t = if d1 > d0 { (distance - d0) / (d1 - d0) } else { 0.0 };
        self.points[after - 1].lerp(self.points[after], t)
    }
}

/// Catmull-Rom through [`RAIL_POINTS`], sampled densely, with each sample's
/// distance along the rail.
fn sample_rail() -> (Vec<glam::Vec3>, Vec<f32>) {
    let control: Vec<glam::Vec3> = RAIL_POINTS.iter().map(|&[x, z]| glam::Vec3::new(x, EYE_HEIGHT, z)).collect();
    let at = |index: isize| control[index.clamp(0, control.len() as isize - 1) as usize];
    let mut points = Vec::with_capacity(control.len() * SAMPLES_PER_SEGMENT);
    for segment in 0..control.len() as isize - 1 {
        let (p0, p1, p2, p3) = (at(segment - 1), at(segment), at(segment + 1), at(segment + 2));
        for step in 0..SAMPLES_PER_SEGMENT {
            let t = step as f32 / SAMPLES_PER_SEGMENT as f32;
            let (t2, t3) = (t * t, t * t * t);
            points.push(
                0.5 * (2.0 * p1
                    + (p2 - p0) * t
                    + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
                    + (3.0 * p1 - p0 - 3.0 * p2 + p3) * t3),
            );
        }
    }
    points.push(at(control.len() as isize - 1));
    let mut distances = Vec::with_capacity(points.len());
    let mut total = 0.0;
    for (index, point) in points.iter().enumerate() {
        if index > 0 {
            total += point.distance(points[index - 1]);
        }
        distances.push(total);
    }
    (points, distances)
}
