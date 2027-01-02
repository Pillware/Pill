//! The viewport navigation gizmo: where it sits, what its parts are, and what a
//! click on one asks a view's camera to do.
//!
//! # Responsibilities
//!
//! - The figure's geometry ([`NavigationLayout`]): the circle in a viewport's
//!   corner, where each of the six world axes lands for a given camera, and the
//!   row of buttons under it.
//! - Which part a point names ([`NavigationHit`]), so the shell draws what the
//!   model says and the suite clicks rectangles the model produced.
//! - The vocabulary a click queues ([`SceneCameraRequest`]), which the executable
//!   applies to the camera it owns.
//!
//! # Design
//!
//! The whole figure is plain numbers over egui's `Pos2`/`Rect`, so it can be
//! tested without a window, a world or a camera. The camera arrives as
//! [`SceneCameraView`], which the executable publishes on the editor's
//! snapshot. The figure reads its yaw and pitch to place the balls and its
//! projection to pick the toggle's icon.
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
use crate::gizmo::dot;
use crate::icons::Icon;

// =============================================================================
// Constants
// =============================================================================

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
        Self::from_camera(&OrbitCamera::default())
    }
}

impl SceneCameraView {
    /// The view of one orbit camera: its rotation and projection, without the
    /// pivot and distance the figure never reads.
    pub fn from_camera(camera: &OrbitCamera) -> Self {
        Self {
            yaw: camera.yaw,
            pitch: camera.pitch,
            orthographic: camera.orthographic,
            orthographic_height: camera.orthographic_height,
        }
    }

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

    /// The name the log lines use for the axis.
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
    pub fn from_name(axis_name: &str) -> Option<Self> {
        NavigationAxis::ALL
            .into_iter()
            .find(|axis| axis.name() == axis_name.trim().to_lowercase())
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
    /// The rows, in the order the figure lines them up, left to right.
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

    /// The one word the log lines and the row's widget id name it by.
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
    /// Turn the camera by a pointer drag's delta.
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
    /// Slide the view by a pointer drag's delta.
    Pan {
        /// Horizontal delta, in points.
        delta_x: f32,
        /// Vertical delta, in points.
        delta_y: f32,
    },
}

impl SceneCameraRequest {
    /// The text a log line names the request by.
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
pub fn resolve_row_click_request(row: NavigationRow) -> Option<SceneCameraRequest> {
    match row {
        NavigationRow::ToggleProjection => Some(SceneCameraRequest::ToggleProjection),
        NavigationRow::Zoom | NavigationRow::Pan => None,
    }
}

/// The zoom lines a drag of the zoom row by `delta_y_points` screen points
/// feeds the view's camera.
///
/// Dragging up (a negative screen delta) zooms in, the way a wheel up does; a
/// 40-point drag feeds two lines.
pub fn compute_zoom_drag_lines(delta_y_points: f32) -> f32 {
    -delta_y_points * NAVIGATION_ZOOM_LINES_PER_POINT
}

/// The yaw and pitch that look at the scene from `axis`, which is what a click
/// on its ball shows.
///
/// The camera sits on the axis and looks back at the pivot. The two Y axes have
/// no yaw that matters, so a caller keeps the view's own yaw for them; the pitch
/// is the orbit limit rather than a right angle, because the camera never
/// reaches the poles.
pub fn compute_axis_view_angles(axis: NavigationAxis) -> (f32, f32) {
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
    /// The buttons under the figure, in the order they run left to right.
    pub rows: Vec<(NavigationRow, Rect)>,
    /// The square around the circle. The balls on its rim reach past it, so
    /// [`Self::overlay_rects`] lists every part that hides a pointer from the
    /// scene.
    pub circle_rect: Rect,
}

impl NavigationLayout {
    /// Builds the figure for `viewport`, drawn for `camera`. The circle starts
    /// `top_inset` points plus the figure's margin below the viewport's top
    /// edge, so a toolbar drawn there never covers it.
    pub fn for_viewport(viewport: Rect, camera: &SceneCameraView, top_inset: f32) -> Self {
        let navigation_metrics = crate::style::editor_tokens().navigation;
        let centre = Pos2::new(
            viewport.right() - navigation_metrics.margin - navigation_metrics.radius,
            viewport.top() + top_inset + navigation_metrics.margin + navigation_metrics.radius,
        );
        let circle_rect =
            Rect::from_center_size(centre, Vec2::splat(navigation_metrics.radius * 2.0));
        let mut balls = place_balls(camera);
        // Farthest first, so painting them in order leaves the nearest on top.
        balls.sort_by(|left, right| {
            right
                .depth
                .partial_cmp(&left.depth)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        hide_covered_balls(&mut balls);
        // The buttons run along one row centred under the circle.
        let button_top =
            circle_rect.bottom() + navigation_metrics.row_gap + navigation_metrics.row_drop;
        let button_step = navigation_metrics.row_size + navigation_metrics.row_gap;
        let buttons_width = button_step * NAVIGATION_ROW_COUNT as f32 - navigation_metrics.row_gap;
        let buttons_left = centre.x - buttons_width * 0.5;
        let mut rows = Vec::with_capacity(NAVIGATION_ROW_COUNT);
        for (index, row) in NavigationRow::ALL.into_iter().enumerate() {
            let rect = Rect::from_min_size(
                Pos2::new(buttons_left + index as f32 * button_step, button_top),
                Vec2::splat(navigation_metrics.row_size),
            );
            rows.push((row, rect));
        }
        Self {
            centre,
            balls,
            rows,
            circle_rect,
        }
    }

    /// The rectangle of one row.
    pub fn find_row_rect(&self, row: NavigationRow) -> Rect {
        self.rows
            .iter()
            .find(|(candidate, _)| *candidate == row)
            .map(|(_, rect)| *rect)
            .unwrap_or(Rect::NOTHING)
    }

    /// The ball one axis draws as, when it draws at all.
    pub fn find_visible_ball(&self, axis: NavigationAxis) -> Option<NavigationBall> {
        self.balls
            .iter()
            .copied()
            .find(|ball| ball.axis == axis && ball.visible)
    }

    /// Every rectangle the figure owns, in the order a hit test reads them: the
    /// balls that draw, nearest first, then the rows.
    pub fn hit_test_rects(&self) -> Vec<Rect> {
        let mut hit_test_rects: Vec<Rect> = Vec::with_capacity(self.balls.len() + self.rows.len());
        for ball in self.balls.iter().rev().filter(|ball| ball.visible) {
            hit_test_rects.push(self.compute_ball_rect(ball.axis));
        }
        for (_, rect) in &self.rows {
            hit_test_rects.push(*rect);
        }
        hit_test_rects
    }

    /// The rectangle one axis ball draws in.
    pub fn compute_ball_rect(&self, axis: NavigationAxis) -> Rect {
        let navigation_metrics = crate::style::editor_tokens().navigation;
        let offset = self
            .balls
            .iter()
            .find(|ball| ball.axis == axis)
            .map(|ball| ball.offset)
            .unwrap_or_default();
        Rect::from_center_size(
            self.centre + offset,
            Vec2::splat(navigation_metrics.ball_radius * 2.0),
        )
    }

    /// The rectangle that holds the whole figure: the circle with every ball on
    /// it, and the rows under it.
    ///
    /// It is what takes the pointer, because a ball on the circle's rim reaches
    /// past the circle itself. A press inside it is the figure's even in the gap
    /// between two balls, which is what Blender does too.
    pub fn bounds(&self) -> Rect {
        let mut bounds = self.circle_rect;
        for ball in self.balls.iter().filter(|ball| ball.visible) {
            bounds = bounds.union(self.compute_ball_rect(ball.axis));
        }
        for (_, rect) in &self.rows {
            bounds = bounds.union(*rect);
        }
        bounds
    }

    /// What `point` names.
    pub fn find_hit(&self, point: Pos2) -> NavigationHit {
        // Step 1: The balls, nearest first, so a click where two overlap takes
        // the one drawn on top.
        for ball in self.balls.iter().rev().filter(|ball| ball.visible) {
            if self.compute_ball_rect(ball.axis).contains(point) {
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
        rects.push(self.circle_rect);
        for ball in self.balls.iter().filter(|ball| ball.visible) {
            rects.push(self.compute_ball_rect(ball.axis));
        }
        for (_, rect) in &self.rows {
            rects.push(*rect);
        }
        rects
    }
}

/// Places the six balls for one camera, relative to the figure's centre.
fn place_balls(camera: &SceneCameraView) -> Vec<NavigationBall> {
    let navigation_metrics = crate::style::editor_tokens().navigation;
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
                offset: Vec2::new(horizontal, vertical) * navigation_metrics.radius,
                depth: dot(direction, forward),
                visible: true,
            }
        })
        .collect()
}

/// Hides a ball a nearer one covers, which is what a view down an axis looks
/// like: the axis pointing away sits under the one pointing at the viewer.
fn hide_covered_balls(balls: &mut [NavigationBall]) {
    let navigation_metrics = crate::style::editor_tokens().navigation;
    for ball_index in 0..balls.len() {
        if !balls[ball_index].visible {
            continue;
        }
        for nearer_ball_index in ball_index + 1..balls.len() {
            if !balls[nearer_ball_index].visible {
                continue;
            }
            // `balls` is sorted farthest first, so a later ball is nearer.
            let distance = (balls[ball_index].offset - balls[nearer_ball_index].offset).length();
            if distance < navigation_metrics.min_separation {
                balls[ball_index].visible = false;
                break;
            }
        }
    }
}

/// The camera a snap is heading to, and how far along it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraSnap {
    /// The camera the snap started from.
    pub start_camera: OrbitCamera,
    /// The camera it lands on.
    pub target_camera: OrbitCamera,
    /// How much of the smooth view has run, from 0 to 1.
    pub progress: f32,
}

/// How long the navigation gizmo's smooth view takes, in seconds.
///
/// Blender's default is 200 ms, and it reads as an animation rather than a cut
/// without delaying the work that follows it.
pub const SMOOTH_VIEW_SECONDS: f32 = 0.2;

impl CameraSnap {
    /// Starts a snap from `start_camera` to `target_camera`.
    pub fn new(start_camera: OrbitCamera, target_camera: OrbitCamera) -> Self {
        Self {
            start_camera,
            target_camera,
            progress: 0.0,
        }
    }

    /// The camera at this moment, and whether the snap has landed.
    pub fn sample(&self) -> (OrbitCamera, bool) {
        let landed = self.progress >= 1.0;
        if landed {
            return (self.target_camera, true);
        }
        (
            interpolate_camera(&self.start_camera, &self.target_camera, self.progress),
            false,
        )
    }
}

/// The camera partway from `start_camera` to `target_camera`, along an eased
/// curve.
///
/// The yaw takes the shorter way round, so a snap from just past a half turn
/// does not spin the long way. The pitch, the pivot, the distance and the
/// orthographic height go straight from one value to the other, and the
/// projection is the target's from the start. The ease is the smoothstep
/// curve, which starts and ends at rest - what makes a 200 ms move read as
/// smooth rather than abrupt.
pub fn interpolate_camera(
    start_camera: &OrbitCamera,
    target_camera: &OrbitCamera,
    progress: f32,
) -> OrbitCamera {
    let clamped_progress = progress.clamp(0.0, 1.0);
    let eased_progress = clamped_progress * clamped_progress * (3.0 - 2.0 * clamped_progress);
    let yaw = start_camera.yaw
        + compute_shortest_turn(start_camera.yaw, target_camera.yaw) * eased_progress;
    OrbitCamera {
        pivot: lerp3(start_camera.pivot, target_camera.pivot, eased_progress),
        yaw,
        pitch: lerp(start_camera.pitch, target_camera.pitch, eased_progress),
        distance: lerp(
            start_camera.distance,
            target_camera.distance,
            eased_progress,
        ),
        orthographic: target_camera.orthographic,
        orthographic_height: lerp(
            start_camera.orthographic_height,
            target_camera.orthographic_height,
            eased_progress,
        ),
    }
}

/// The signed turn from the first angle to the second, in radians, that is no
/// larger than half a turn.
fn compute_shortest_turn(start_radians: f32, target_radians: f32) -> f32 {
    use std::f32::consts::TAU;
    let mut turn_radians = (target_radians - start_radians) % TAU;
    if turn_radians > TAU * 0.5 {
        turn_radians -= TAU;
    } else if turn_radians < -TAU * 0.5 {
        turn_radians += TAU;
    }
    turn_radians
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
