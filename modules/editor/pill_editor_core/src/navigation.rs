//! The viewport navigation gizmo: where it sits, what its parts are, and what a
//! click on one asks a view's camera to do.
//!
//! # Responsibilities
//!
//! - The figure's geometry ([`NavigationLayout`]): the circle in a viewport's
//!   corner, where each of the six world axes lands for a given camera, and the
//!   rows under it.
//! - Which part a point names ([`NavigationHit`]), so the shell draws what the
//!   model says and the suite clicks rectangles the model produced.
//! - The vocabulary a click queues ([`SceneCameraRequest`]), which the executable
//!   applies to the camera it owns.
//!
//! # Design
//!
//! The whole figure is plain numbers over egui's `Pos2`/`Rect`, so it can be
//! tested without a window, a world or a camera. The camera arrives as
//! [`SceneCameraView`] - yaw, pitch and the projection - because those are the
//! only three things the figure needs, and they are what the executable
//! publishes on the editor's snapshot.
//!
//! An axis is placed by dotting its unit direction with the camera's right and
//! up directions: the first gives the screen x, the second the screen y (which
//! grows downward, so it is negated), and the dot with forward is the depth that
//! orders the balls. The one axis pointing straight at the viewer lands on the
//! centre; the one pointing away hides behind it, which is what keeps a
//! straight-on view readable.

// External crates
use egui::{Pos2, Rect, Vec2};

// Current crate
use crate::camera::OrbitCamera;
use crate::icons::Icon;

// =============================================================================
// Constants
// =============================================================================

/// The gap between the figure and the viewport's top-right corner, in points.
pub const NAVIGATION_MARGIN: f32 = 14.0;

/// The radius of the circle the axis balls sit on, in points.
pub const NAVIGATION_RADIUS: f32 = 34.0;

/// The radius of one axis ball, in points.
pub const NAVIGATION_BALL_RADIUS: f32 = 9.0;

/// How close two balls may come before the farther one is hidden, in points.
///
/// The balls of a view looking down an axis would otherwise land on top of each
/// other, and the nearer one is the only one a person can tell apart.
pub const NAVIGATION_MIN_SEPARATION: f32 = 6.0;

/// The side of one row under the figure, in points.
pub const NAVIGATION_ROW_SIZE: f32 = 18.0;

/// The gap between the circle and the rows, and between two rows, in points.
pub const NAVIGATION_ROW_GAP: f32 = 3.0;

/// How far below the circle's gap the rows sit, in points, so the row line
/// stands apart from the axis balls.
pub const NAVIGATION_ROW_DROP: f32 = 16.0;

/// The zoom lines one point of a vertical drag on the zoom row feeds the
/// camera, the unit the wheel uses.
pub const NAVIGATION_ZOOM_LINES_PER_POINT: f32 = 0.05;

/// How many rows the figure carries: the projection toggle, the zoom handle
/// and the pan handle.
pub const NAVIGATION_ROW_COUNT: usize = 3;

// =============================================================================
// The camera the figure is drawn for
// =============================================================================

/// One scene view's camera as the figure reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneCameraView {
    /// Rotation around the world's Y axis, in radians.
    pub yaw: f32,
    /// Downward tilt, in radians; positive looks down at the pivot.
    pub pitch: f32,
    /// Whether the view is orthographic.
    pub orthographic: bool,
    /// The world height an orthographic view covers.
    pub orthographic_height: f32,
}

impl Default for SceneCameraView {
    fn default() -> Self {
        let camera = OrbitCamera::default();
        Self {
            yaw: camera.yaw,
            pitch: camera.pitch,
            orthographic: false,
            orthographic_height: 10.0,
        }
    }
}

impl SceneCameraView {
    /// The rotation-only camera this view's directions come from.
    ///
    /// The pivot and the distance play no part in a direction, so the figure
    /// reads them from the default ones.
    fn direction_camera(&self) -> OrbitCamera {
        OrbitCamera {
            yaw: self.yaw,
            pitch: self.pitch,
            ..OrbitCamera::default()
        }
    }

    /// Where the camera looks, as a unit direction.
    pub fn forward(&self) -> [f32; 3] {
        self.direction_camera().forward()
    }

    /// The camera's right direction, always horizontal.
    pub fn right(&self) -> [f32; 3] {
        self.direction_camera().right()
    }

    /// The camera's up direction.
    pub fn up(&self) -> [f32; 3] {
        self.direction_camera().up()
    }
}

// =============================================================================
// Axes
// =============================================================================

/// One of the six world axes the figure offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NavigationAxis {
    /// The world's +X axis.
    PositiveX,
    /// The world's -X axis.
    NegativeX,
    /// The world's +Y axis.
    PositiveY,
    /// The world's -Y axis.
    NegativeY,
    /// The world's +Z axis.
    PositiveZ,
    /// The world's -Z axis.
    NegativeZ,
}

impl NavigationAxis {
    /// The six axes, in the order the figure declares them.
    pub const ALL: [NavigationAxis; 6] = [
        NavigationAxis::PositiveX,
        NavigationAxis::NegativeX,
        NavigationAxis::PositiveY,
        NavigationAxis::NegativeY,
        NavigationAxis::PositiveZ,
        NavigationAxis::NegativeZ,
    ];

    /// The world direction this axis points along.
    pub fn direction(self) -> [f32; 3] {
        match self {
            NavigationAxis::PositiveX => [1.0, 0.0, 0.0],
            NavigationAxis::NegativeX => [-1.0, 0.0, 0.0],
            NavigationAxis::PositiveY => [0.0, 1.0, 0.0],
            NavigationAxis::NegativeY => [0.0, -1.0, 0.0],
            NavigationAxis::PositiveZ => [0.0, 0.0, 1.0],
            NavigationAxis::NegativeZ => [0.0, 0.0, -1.0],
        }
    }

    /// The name a log line, a scripted command and a menu row use.
    pub fn name(self) -> &'static str {
        match self {
            NavigationAxis::PositiveX => "x",
            NavigationAxis::NegativeX => "-x",
            NavigationAxis::PositiveY => "y",
            NavigationAxis::NegativeY => "-y",
            NavigationAxis::PositiveZ => "z",
            NavigationAxis::NegativeZ => "-z",
        }
    }

    /// The axis a name picks out, or `None` for a name that is not an axis.
    pub fn from_name(name: &str) -> Option<Self> {
        NavigationAxis::ALL
            .into_iter()
            .find(|axis| axis.name() == name.trim().to_lowercase())
    }

    /// The letter the positive ball shows: the axis's own.
    pub fn letter(self) -> &'static str {
        match self {
            NavigationAxis::PositiveX | NavigationAxis::NegativeX => "X",
            NavigationAxis::PositiveY | NavigationAxis::NegativeY => "Y",
            NavigationAxis::PositiveZ | NavigationAxis::NegativeZ => "Z",
        }
    }

    /// Whether the ball shows the axis pointing the other way, which draws
    /// dimmer than the positive one.
    pub fn is_negative(self) -> bool {
        matches!(
            self,
            NavigationAxis::NegativeX | NavigationAxis::NegativeY | NavigationAxis::NegativeZ
        )
    }

    /// Whether the ball shows its letter: the positive axes do, and a negative
    /// axis draws as a plain circle.
    pub fn shows_letter(self) -> bool {
        !self.is_negative()
    }

    /// The slot of the axis colour in the editor palette: X, Y then Z.
    pub fn color_index(self) -> usize {
        match self {
            NavigationAxis::PositiveX | NavigationAxis::NegativeX => 0,
            NavigationAxis::PositiveY | NavigationAxis::NegativeY => 1,
            NavigationAxis::PositiveZ | NavigationAxis::NegativeZ => 2,
        }
    }
}

// =============================================================================
// Rows
// =============================================================================

/// One control under the figure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigationRow {
    /// Switches the view between perspective and orthographic.
    ToggleProjection,
    /// Zooms the view while it is dragged.
    Zoom,
    /// Pans the view while it is dragged.
    Pan,
}

impl NavigationRow {
    /// The rows, in the order the figure runs them left to right.
    pub const ALL: [NavigationRow; NAVIGATION_ROW_COUNT] = [
        NavigationRow::ToggleProjection,
        NavigationRow::Zoom,
        NavigationRow::Pan,
    ];

    /// The label the row shows.
    pub fn label(self) -> &'static str {
        match self {
            NavigationRow::ToggleProjection => "Persp/Ortho",
            NavigationRow::Zoom => "Zoom",
            NavigationRow::Pan => "Pan",
        }
    }

    /// The one word a log line and the scripted channel name the row by.
    pub fn name(self) -> &'static str {
        match self {
            NavigationRow::ToggleProjection => "projection",
            NavigationRow::Zoom => "zoom",
            NavigationRow::Pan => "pan",
        }
    }

    /// The icon the row's button shows.
    ///
    /// The projection row shows the projection the view is in - the straight
    /// grid for orthographic, the perspective grid for perspective - and the
    /// others show the mark their control means; the full label is the
    /// button's hover text.
    pub fn select_icon(self, orthographic: bool) -> Icon {
        match self {
            NavigationRow::ToggleProjection => {
                if orthographic {
                    Icon::GridFour
                } else {
                    Icon::Perspective
                }
            }
            NavigationRow::Zoom => Icon::MagnifyingGlass,
            NavigationRow::Pan => Icon::ArrowsOutCardinal,
        }
    }
}

// =============================================================================
// Requests
// =============================================================================

/// What a click or a drag on the figure asks a view's camera to do.
///
/// The camera is the executable's, not the world's, so these travel as their own
/// request list rather than as an [`crate::editor_state::EditorCommand`]: none
/// of them is an undoable edit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SceneCameraRequest {
    /// Animate the camera into that axis's orthographic view.
    SnapToAxis {
        /// The axis the ball stands for.
        axis: NavigationAxis,
    },
    /// Turn the camera by a pointer drag's pixel delta.
    Orbit {
        /// Horizontal delta, in points.
        delta_x: f32,
        /// Vertical delta, in points.
        delta_y: f32,
    },
    /// Switch the view between perspective and orthographic.
    ToggleProjection,
    /// Feed the view's zoom the way a wheel does.
    Zoom {
        /// Lines of zoom; positive moves the eye closer.
        lines: f32,
    },
    /// Slide the view by a pointer drag's pixel delta.
    Pan {
        /// Horizontal delta, in points.
        delta_x: f32,
        /// Vertical delta, in points.
        delta_y: f32,
    },
}

impl SceneCameraRequest {
    /// The line one request logs and the scripted channel names it by.
    pub fn describe(&self) -> String {
        match self {
            SceneCameraRequest::SnapToAxis { axis } => format!("snap axis={}", axis.name()),
            SceneCameraRequest::Orbit { delta_x, delta_y } => {
                format!("orbit dx={delta_x:.1} dy={delta_y:.1}")
            }
            SceneCameraRequest::ToggleProjection => "toggle projection".to_string(),
            SceneCameraRequest::Zoom { lines } => format!("zoom lines={lines:.1}"),
            SceneCameraRequest::Pan { delta_x, delta_y } => {
                format!("pan dx={delta_x:.1} dy={delta_y:.1}")
            }
        }
    }
}

/// The request one click on a row queues, or `None` for a row that only
/// answers a drag.
pub fn row_request(row: NavigationRow) -> Option<SceneCameraRequest> {
    match row {
        NavigationRow::ToggleProjection => Some(SceneCameraRequest::ToggleProjection),
        NavigationRow::Zoom | NavigationRow::Pan => None,
    }
}

/// The zoom lines a drag of the zoom row by `delta_y` screen points feeds the
/// view's camera.
///
/// Dragging up (a negative screen delta) zooms in, the way a wheel up does; a
/// 40-point drag is the `zoom lines=2` step a click used to send.
pub fn compute_zoom_drag_lines(delta_y: f32) -> f32 {
    -delta_y * NAVIGATION_ZOOM_LINES_PER_POINT
}

/// The yaw and pitch that look at the scene from `axis`, which is what a click
/// on its ball shows.
///
/// The camera sits on the axis and looks back at the pivot. The two Y axes have
/// no yaw that matters, so a caller keeps the view's own yaw for them; the pitch
/// is the orbit limit rather than a right angle, because the camera never
/// reaches the poles.
pub fn axis_view(axis: NavigationAxis) -> (f32, f32) {
    use std::f32::consts::{FRAC_PI_2, PI};
    match axis {
        NavigationAxis::PositiveX => (FRAC_PI_2, 0.0),
        NavigationAxis::NegativeX => (-FRAC_PI_2, 0.0),
        NavigationAxis::PositiveY => (0.0, crate::camera::MAX_PITCH),
        NavigationAxis::NegativeY => (0.0, -crate::camera::MAX_PITCH),
        NavigationAxis::PositiveZ => (0.0, 0.0),
        NavigationAxis::NegativeZ => (PI, 0.0),
    }
}

/// Whether the axis a click names leaves the view's yaw alone: the top and
/// bottom views look down the pole, so every yaw shows the same picture.
pub fn axis_keeps_yaw(axis: NavigationAxis) -> bool {
    matches!(axis, NavigationAxis::PositiveY | NavigationAxis::NegativeY)
}

// =============================================================================
// The figure
// =============================================================================

/// One axis ball: which axis, where it sits from the figure's centre, and how
/// far away it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavigationBall {
    /// The axis the ball stands for.
    pub axis: NavigationAxis,
    /// Offset from the centre, in points; y grows downward.
    pub offset: Vec2,
    /// Dot with the camera's forward direction: larger is farther away.
    pub depth: f32,
    /// Whether the ball draws: the one a nearer ball covers does not.
    pub visible: bool,
}

/// What a point over the figure names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigationHit {
    /// One axis ball.
    Ball(NavigationAxis),
    /// One of the rows under the figure.
    Row(NavigationRow),
    /// Nothing the figure owns.
    Nothing,
}

/// The figure as one viewport draws it: its centre, its balls and its rows.
#[derive(Clone, Debug)]
pub struct NavigationLayout {
    /// The centre of the circle, in viewport coordinates.
    pub centre: Pos2,
    /// The balls, farthest first, so drawing them in order leaves the nearest on
    /// top.
    pub balls: Vec<NavigationBall>,
    /// The rows under the figure, in the order they run left to right.
    pub rows: Vec<(NavigationRow, Rect)>,
    /// The circle's square: the part of the figure that hides a pointer from the
    /// scene.
    pub circle: Rect,
}

impl NavigationLayout {
    /// Builds the figure for `viewport`, drawn for `camera`, with its top
    /// `top_inset` points below the viewport's edge so a toolbar drawn there
    /// never covers it.
    pub fn at(viewport: Rect, camera: &SceneCameraView, top_inset: f32) -> Self {
        let centre = Pos2::new(
            viewport.right() - NAVIGATION_MARGIN - NAVIGATION_RADIUS,
            viewport.top() + top_inset + NAVIGATION_MARGIN + NAVIGATION_RADIUS,
        );
        let circle = Rect::from_center_size(centre, Vec2::splat(NAVIGATION_RADIUS * 2.0));
        let mut balls = place_balls(camera);
        // Farthest first, so painting them in order leaves the nearest on top.
        balls.sort_by(|left, right| {
            right
                .depth
                .partial_cmp(&left.depth)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        hide_covered_balls(&mut balls);
        // The rows sit in one horizontal line centred under the circle.
        let row_span = NAVIGATION_ROW_COUNT as f32 * NAVIGATION_ROW_SIZE
            + (NAVIGATION_ROW_COUNT - 1) as f32 * NAVIGATION_ROW_GAP;
        let row_left = centre.x - row_span * 0.5;
        let row_top = circle.bottom() + NAVIGATION_ROW_GAP + NAVIGATION_ROW_DROP;
        let mut rows = Vec::with_capacity(NAVIGATION_ROW_COUNT);
        for (index, row) in NavigationRow::ALL.into_iter().enumerate() {
            let left = row_left + index as f32 * (NAVIGATION_ROW_SIZE + NAVIGATION_ROW_GAP);
            let rect =
                Rect::from_min_size(Pos2::new(left, row_top), Vec2::splat(NAVIGATION_ROW_SIZE));
            rows.push((row, rect));
        }
        Self {
            centre,
            balls,
            rows,
            circle,
        }
    }

    /// The rectangle of one row.
    pub fn row_rect(&self, row: NavigationRow) -> Rect {
        self.rows
            .iter()
            .find(|(candidate, _)| *candidate == row)
            .map(|(_, rect)| *rect)
            .unwrap_or(Rect::NOTHING)
    }

    /// The ball one axis draws as, when it draws at all.
    pub fn ball(&self, axis: NavigationAxis) -> Option<NavigationBall> {
        self.balls
            .iter()
            .copied()
            .find(|ball| ball.axis == axis && ball.visible)
    }

    /// Every rectangle the figure owns, in the order a hit test reads them: the
    /// balls that draw, nearest first, then the rows.
    pub fn parts(&self) -> Vec<Rect> {
        let mut parts: Vec<Rect> = Vec::with_capacity(self.balls.len() + self.rows.len());
        for ball in self.balls.iter().rev().filter(|ball| ball.visible) {
            parts.push(self.ball_rect(ball.axis));
        }
        for (_, rect) in &self.rows {
            parts.push(*rect);
        }
        parts
    }

    /// The rectangle one axis ball draws in.
    pub fn ball_rect(&self, axis: NavigationAxis) -> Rect {
        let offset = self
            .balls
            .iter()
            .find(|ball| ball.axis == axis)
            .map(|ball| ball.offset)
            .unwrap_or_default();
        Rect::from_center_size(
            self.centre + offset,
            Vec2::splat(NAVIGATION_BALL_RADIUS * 2.0),
        )
    }

    /// The rectangle that holds the whole figure: the circle with every ball on
    /// it, and the rows under it.
    ///
    /// It is what takes the pointer, because a ball on the circle's rim reaches
    /// past the circle itself. A press inside it is the figure's even in the gap
    /// between two balls, which is what Blender does too.
    pub fn bounds(&self) -> Rect {
        let mut bounds = self.circle;
        for ball in self.balls.iter().filter(|ball| ball.visible) {
            bounds = bounds.union(self.ball_rect(ball.axis));
        }
        for (_, rect) in &self.rows {
            bounds = bounds.union(*rect);
        }
        bounds
    }

    /// What `point` names.
    pub fn hit(&self, point: Pos2) -> NavigationHit {
        // Step 1: The balls, nearest first, so a click where two overlap takes
        // the one drawn on top.
        for ball in self.balls.iter().rev().filter(|ball| ball.visible) {
            if self.ball_rect(ball.axis).contains(point) {
                return NavigationHit::Ball(ball.axis);
            }
        }
        // Step 2: The rows.
        for (row, rect) in &self.rows {
            if rect.contains(point) {
                return NavigationHit::Row(*row);
            }
        }
        NavigationHit::Nothing
    }

    /// The rectangles that keep a pointer away from the scene: the circle, every
    /// ball on it and every row under it.
    pub fn overlay_rects(&self) -> Vec<Rect> {
        let mut rects = Vec::with_capacity(2 + self.balls.len() + self.rows.len());
        rects.push(self.circle);
        for ball in self.balls.iter().filter(|ball| ball.visible) {
            rects.push(self.ball_rect(ball.axis));
        }
        for (_, rect) in &self.rows {
            rects.push(*rect);
        }
        rects
    }
}

/// Places the six balls for one camera, relative to the figure's centre.
fn place_balls(camera: &SceneCameraView) -> Vec<NavigationBall> {
    let right = camera.right();
    let up = camera.up();
    let forward = camera.forward();
    NavigationAxis::ALL
        .into_iter()
        .map(|axis| {
            let direction = axis.direction();
            let horizontal = dot(direction, right);
            // The viewport's y grows downward, so a direction along the camera's
            // up has to move the ball up the screen.
            let vertical = -dot(direction, up);
            NavigationBall {
                axis,
                offset: Vec2::new(horizontal, vertical) * NAVIGATION_RADIUS,
                depth: dot(direction, forward),
                visible: true,
            }
        })
        .collect()
}

/// Hides a ball a nearer one covers, which is what a view down an axis looks
/// like: the axis pointing away sits under the one pointing at the viewer.
fn hide_covered_balls(balls: &mut [NavigationBall]) {
    for index in 0..balls.len() {
        if !balls[index].visible {
            continue;
        }
        for other in index + 1..balls.len() {
            if !balls[other].visible {
                continue;
            }
            // `balls` is sorted farthest first, so a later ball is nearer.
            let distance = (balls[index].offset - balls[other].offset).length();
            if distance < NAVIGATION_MIN_SEPARATION {
                balls[index].visible = false;
                break;
            }
        }
    }
}

/// The dot product of two plain 3D vectors.
fn dot(left: [f32; 3], right: [f32; 3]) -> f32 {
    left[0] * right[0] + left[1] * right[1] + left[2] * right[2]
}

/// The camera a snap is heading to, and how far along it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraSnap {
    /// The camera the snap started from.
    pub from: OrbitCamera,
    /// The camera it lands on.
    pub to: OrbitCamera,
    /// How much of the smooth view has run, from 0 to 1.
    pub progress: f32,
}

/// How long the navigation gizmo's smooth view takes, in seconds.
///
/// Blender's default is 200 ms, and it reads as an animation rather than a cut
/// without delaying the work that follows it.
pub const SMOOTH_VIEW_SECONDS: f32 = 0.2;

impl CameraSnap {
    /// Starts a snap from `from` to `to`.
    pub fn new(from: OrbitCamera, to: OrbitCamera) -> Self {
        Self {
            from,
            to,
            progress: 0.0,
        }
    }

    /// The camera at this moment, and whether the snap has landed.
    pub fn sample(&self) -> (OrbitCamera, bool) {
        let landed = self.progress >= 1.0;
        if landed {
            return (self.to, true);
        }
        (approach(&self.from, &self.to, self.progress), false)
    }
}

/// The camera partway from `from` to `to`, along an eased curve.
///
/// The yaw takes the shorter way round, so a snap from just past a half turn
/// does not spin the long way; the pitch, the pivot, the distance and the
/// orthographic height move linearly. The ease is the smoothstep curve, which
/// starts and ends at rest - what makes a 200 ms move read as smooth rather
/// than abrupt.
pub fn approach(from: &OrbitCamera, to: &OrbitCamera, progress: f32) -> OrbitCamera {
    let raw = progress.clamp(0.0, 1.0);
    let eased = raw * raw * (3.0 - 2.0 * raw);
    let yaw = from.yaw + shortest_angle_between(from.yaw, to.yaw) * eased;
    OrbitCamera {
        pivot: lerp3(from.pivot, to.pivot, eased),
        yaw,
        pitch: lerp(from.pitch, to.pitch, eased),
        distance: lerp(from.distance, to.distance, eased),
        orthographic: to.orthographic,
        orthographic_height: lerp(from.orthographic_height, to.orthographic_height, eased),
    }
}

/// The signed turn from `from` to `to` that is no larger than half a turn.
fn shortest_angle_between(from: f32, to: f32) -> f32 {
    use std::f32::consts::TAU;
    let mut delta = (to - from) % TAU;
    if delta > TAU * 0.5 {
        delta -= TAU;
    } else if delta < -TAU * 0.5 {
        delta += TAU;
    }
    delta
}

/// One interpolated value.
fn lerp(from: f32, to: f32, fraction: f32) -> f32 {
    from + (to - from) * fraction
}

/// Three interpolated values.
fn lerp3(from: [f32; 3], to: [f32; 3], fraction: f32) -> [f32; 3] {
    [
        lerp(from[0], to[0], fraction),
        lerp(from[1], to[1], fraction),
        lerp(from[2], to[2], fraction),
    ]
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod navigation_tests;
