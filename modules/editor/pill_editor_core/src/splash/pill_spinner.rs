//! The pill spinner: the Pill mark split in two, spun, squashed and clicked
//! back together.
//!
//! # Responsibilities
//!
//! - [`draw`]: paint the mark and its sparks into a painter for one moment of
//!   the cycle.
//! - [`PillFrame`]: the pose at a moment of the cycle - the spin, the squash,
//!   the two halves' own drift and growth and the sparks - as plain numbers, so
//!   the timing is testable without a texture or a window.
//! - The keyframe tables: the animation, transcribed from the browser mock-up it
//!   was designed in, with the same easings.
//! - The icon's three contours: the hollow half's outer outline and its hole,
//!   and the solid half. They are the Pill mark, transcribed from
//!   `assets/pill_mark.svg` and compared with it by
//!   `devops/tests/test_pill_spinner.py`, so the spinner is the brand mark
//!   rather than a shape that resembles it.
//!
//! # Design
//!
//! Every frame of the mock-up is two static outlines under 2D affine
//! transforms, so nothing here rasterizes, decodes or uploads: the outlines come
//! from the icon's own bezier contours, each transform is a 2x2 matrix with a
//! translation, and the halves are emitted as epaint meshes. That keeps the mark
//! crisp at any scale, lets it take the theme's colour, and keeps the animation
//! a pure function of time - no clock, no frame counter.
//!
//! epaint smooths the edges of its own shapes but not of a mesh it is handed,
//! so each half carries its own smooth edge: a band one physical pixel wide,
//! centred on the outline, that fades from the mark's colour to transparent.
//!
//! The pose composes the way the mock-up's CSS nests its layers: each half
//! drifts and grows inside a squash, which happens inside a spin. The keyframes
//! are `(fraction of the cycle, value, easing to the next keyframe)` triples, so
//! each table reads like the CSS it came from.
//!
//! CSS easings are cubic beziers solved here for `x`. The mock-up's snap comes
//! from the overshooting ones, so approximating them with a smoothstep would
//! quietly change the feel.

// Standard library
use std::sync::Arc;

// External crates
use egui::{Color32, Mesh, Painter, Pos2, Shape, Stroke, Vec2};

// Current crate
use crate::style;

// =============================================================================
// Constants
// =============================================================================

/// How long one spin, drift, click and settle takes, in seconds.
pub const CYCLE_SECONDS: f32 = 4.5;

/// The centre of the icon's own drawing box, in the icon's units. The box is
/// square and the mark is centred in it, so this is the point the mark's
/// outlines are measured from.
const ICON_CENTRE: [f32; 2] = [536.4355, 796.662];

/// The side of the icon's drawing box, in the icon's units: it maps onto the
/// mark's box, margins and all.
const ICON_SIZE: f32 = 160.0;

/// How many straight pieces each bezier of the icon is flattened into.
const CURVE_STEP_COUNT: usize = 14;

/// How many rays the hollow half's wall is built from.
const RING_SEGMENT_COUNT: usize = 96;

/// How wide the fading band along each outline is, in physical pixels.
const EDGE_FADE_PIXELS: f32 = 1.0;

/// How far a sharp corner of an offset outline may reach, as a multiple of the
/// offset, so a pointed corner does not grow a spike.
const CORNER_REACH_LIMIT: f32 = 2.0;

/// The pill's axis, in degrees: the halves drift along it, the squash happens
/// along and across it, and the whole mark spins around the centre. Up and to
/// the right, which in screen coordinates is a negative angle.
const AXIS_DEGREES: f32 = -45.0;

/// The two halves' own scale origins, as fractions of the box from its centre:
/// each half scales about its own visual centre, which is what keeps the drift
/// from looking like a slide. They are the mock-up's `transform-origin`s.
const HOLLOW_SCALE_ORIGIN: [f32; 2] = [0.126, -0.126];
const SOLID_SCALE_ORIGIN: [f32; 2] = [-0.114, 0.118];

/// The sparks' angles, in degrees: three fan out from the seam's lower right
/// end and three from its upper left end.
const SPARK_ANGLES_DEGREES: [f32; 6] = [20.0, 45.0, 70.0, 200.0, 225.0, 250.0];

/// A spark's own length and thickness, as shares of the box.
const SPARK_LENGTH: f32 = 0.08;
const SPARK_THICKNESS: f32 = 0.018;

// =============================================================================
// Keyframes
// =============================================================================

/// How one segment of a keyframed value gets from its start to its end.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Easing {
    Linear,
    EaseOut,
    EaseInOut,
    /// A cubic bezier, as CSS spells it: the two control points' x and y.
    Cubic(f32, f32, f32, f32),
}

/// One keyframe: its time as a fraction of the cycle, its value, and how the
/// value changes from here to the next keyframe.
type Keyframe = (f32, f32, Easing);

/// The spin: an anticipation wind-back, three turns with an overshoot, then a
/// damped settle. Three turns is visually zero, so the loop is seamless.
const SPIN: &[Keyframe] = &[
    (0.0, 0.0, Easing::Cubic(0.3, 0.0, 0.4, 1.0)),
    (0.07, -28.0, Easing::Cubic(0.55, 0.0, 0.25, 1.0)),
    (0.40, 1096.0, Easing::EaseInOut),
    (0.45, 1074.0, Easing::EaseInOut),
    (0.49, 1082.0, Easing::EaseInOut),
    (0.52, 1080.0, Easing::Linear),
    (1.0, 1080.0, Easing::Linear),
];

/// The squash along the pill's own axis: a crouch on the anticipation, a stretch
/// at speed, a hard squash on the click, then an elastic wobble back.
const SQUASH_ALONG: &[Keyframe] = &[
    (0.0, 1.0, Easing::EaseOut),
    (0.07, 0.93, Easing::EaseInOut),
    (0.22, 1.07, Easing::EaseInOut),
    (0.40, 0.97, Easing::EaseOut),
    (0.46, 1.0, Easing::Cubic(0.7, 0.0, 1.0, 0.5)),
    (0.72, 0.8, Easing::EaseOut),
    (0.755, 1.1, Easing::EaseInOut),
    (0.79, 0.95, Easing::EaseInOut),
    (0.83, 1.02, Easing::EaseInOut),
    (0.87, 1.0, Easing::Linear),
    (1.0, 1.0, Easing::Linear),
];

/// The same squash across the axis, which is what makes it a squash rather than
/// a zoom.
const SQUASH_ACROSS: &[Keyframe] = &[
    (0.0, 1.0, Easing::EaseOut),
    (0.07, 1.07, Easing::EaseInOut),
    (0.22, 0.94, Easing::EaseInOut),
    (0.40, 1.03, Easing::EaseOut),
    (0.46, 1.0, Easing::Cubic(0.7, 0.0, 1.0, 0.5)),
    (0.72, 1.18, Easing::EaseOut),
    (0.755, 0.92, Easing::EaseInOut),
    (0.79, 1.04, Easing::EaseInOut),
    (0.83, 0.99, Easing::EaseInOut),
    (0.87, 1.0, Easing::Linear),
    (1.0, 1.0, Easing::Linear),
];

/// How far a half drifts from the seam, as a percentage of the box along the
/// pill's axis: out with an overshoot, held, wound up further, snapped past the
/// seam, then settled. The other half is its mirror image.
const HALF_DRIFT_PERCENT: &[Keyframe] = &[
    (0.0, 0.0, Easing::Linear),
    (0.56, 0.0, Easing::Cubic(0.22, 1.4, 0.36, 1.0)),
    (0.62, 3.0, Easing::EaseInOut),
    (0.66, 3.0, Easing::EaseOut),
    (0.695, 3.8, Easing::Cubic(0.7, 0.0, 1.0, 0.5)),
    (0.72, -1.2, Easing::EaseOut),
    (0.76, 0.8, Easing::EaseInOut),
    (0.81, 0.0, Easing::Linear),
    (1.0, 0.0, Easing::Linear),
];

/// How much a half grows while it drifts, and the little bounce it takes when it
/// snaps back.
const HALF_SCALE: &[Keyframe] = &[
    (0.0, 1.0, Easing::Linear),
    (0.56, 1.0, Easing::Cubic(0.22, 1.4, 0.36, 1.0)),
    (0.62, 1.04, Easing::EaseInOut),
    (0.66, 1.04, Easing::EaseOut),
    (0.695, 1.07, Easing::Cubic(0.7, 0.0, 1.0, 0.5)),
    (0.72, 0.95, Easing::EaseOut),
    (0.76, 1.02, Easing::EaseInOut),
    (0.81, 1.0, Easing::Linear),
    (1.0, 1.0, Easing::Linear),
];

/// The sparks' fade: nothing until the click, then a burst and a quick fade.
const SPARK_OPACITY: &[Keyframe] = &[
    (0.0, 0.0, Easing::Linear),
    (0.719, 0.0, Easing::Linear),
    (0.72, 1.0, Easing::Cubic(0.1, 0.8, 0.3, 1.0)),
    (0.78, 1.0, Easing::Linear),
    (0.85, 0.0, Easing::Linear),
    (1.0, 0.0, Easing::Linear),
];

/// How far along its own angle a spark starts, as a share of the box.
const SPARK_START: &[Keyframe] = &[
    (0.0, 0.14, Easing::Linear),
    (0.719, 0.14, Easing::Linear),
    (0.72, 0.15, Easing::Cubic(0.1, 0.8, 0.3, 1.0)),
    (0.78, 0.24, Easing::Linear),
    (0.85, 0.30, Easing::Linear),
    (1.0, 0.30, Easing::Linear),
];

/// How much of its length a spark has: short at the burst, longest just before
/// the fade starts, then shrinking while it fades.
const SPARK_STRETCH: &[Keyframe] = &[
    (0.0, 0.2, Easing::Linear),
    (0.719, 0.2, Easing::Linear),
    (0.72, 0.4, Easing::Cubic(0.1, 0.8, 0.3, 1.0)),
    (0.78, 1.0, Easing::Linear),
    (0.85, 0.1, Easing::Linear),
    (1.0, 0.1, Easing::Linear),
];

/// One piece of an outline: a straight line to a point, or a cubic bezier to
/// one with two control points.
#[derive(Debug, Clone, Copy)]
enum Segment {
    Line([f32; 2]),
    Curve([f32; 2], [f32; 2], [f32; 2]),
}

/// A closed outline: the point it starts at, then the pieces back around to it.
type Contour = ([f32; 2], &'static [Segment]);

/// The hollow half's outer outline: a rounded square with a round seat scooped
/// out of the side that faces the seam.
const HOLLOW_OUTER: Contour = (
    [532.6, 800.5],
    &[
        Segment::Curve([525.0, 792.89], [520.98, 783.06], [520.54, 773.1]),
        Segment::Line([545.47, 748.17]),
        Segment::Curve([556.39, 737.64], [573.79, 737.77], [584.56, 748.54]),
        Segment::Curve([595.33, 759.31], [595.45, 776.71], [584.92, 787.63]),
        Segment::Line([560.0, 812.56]),
        Segment::Curve([550.04, 812.12], [540.21, 808.1], [532.6, 800.5]),
    ],
);

/// The hole inside the hollow half: the same shape, inset by the wall.
const HOLLOW_INNER: Contour = (
    [577.9, 780.74],
    &[
        Segment::Curve([584.71, 773.67], [584.64, 762.41], [577.66, 755.44]),
        Segment::Curve([570.69, 748.47], [559.43, 748.39], [552.36, 755.2]),
        Segment::Line([530.93, 776.63]),
        Segment::Curve([531.67, 782.92], [534.45, 789.01], [539.27, 793.83]),
        Segment::Curve([544.09, 798.65], [550.18, 801.43], [556.47, 802.17]),
        Segment::Line([577.9, 780.74]),
    ],
);

/// The solid half: a rounded cap on the far side and the seat's own curve
/// facing the seam, which is what makes the two halves nest.
const SOLID: Contour = (
    [527.77, 844.79],
    &[
        Segment::Curve([516.88, 855.68], [499.2, 855.68], [488.31, 844.79]),
        Segment::Curve([477.42, 833.9], [477.42, 816.22], [488.31, 805.33]),
        Segment::Line([516.79, 776.85]),
        Segment::Curve([517.95, 786.56], [522.25, 795.96], [529.7, 803.4]),
        Segment::Curve([537.14, 810.84], [546.54, 815.14], [556.24, 816.31]),
        Segment::Line([527.77, 844.79]),
    ],
);

// =============================================================================
// Types
// =============================================================================

/// The pose of the whole spinner at one moment of its cycle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PillFrame {
    /// How far the mark has spun, in degrees.
    pub spin_degrees: f32,
    /// The squash along the pill's axis and across it.
    pub squash: (f32, f32),
    /// How far each half has drifted from the seam, as a percentage of the box
    /// along the pill's axis: the hollow half first, then the solid one.
    pub drift_percent: (f32, f32),
    /// How much each half has grown: the hollow half first, then the solid one.
    pub scale: (f32, f32),
    /// How visible the sparks are.
    pub spark_opacity: f32,
    /// Where a spark starts along its angle, as a share of the box.
    pub spark_start: f32,
    /// How much of its length a spark has.
    pub spark_stretch: f32,
}

impl PillFrame {
    /// The pose `seconds` into the cycle, wrapped so the animation repeats.
    #[must_use]
    pub fn from_elapsed_seconds(seconds: f32) -> Self {
        let cycle_fraction = seconds.max(0.0).rem_euclid(CYCLE_SECONDS) / CYCLE_SECONDS;
        Self {
            spin_degrees: sample_track(SPIN, cycle_fraction),
            squash: (
                sample_track(SQUASH_ALONG, cycle_fraction),
                sample_track(SQUASH_ACROSS, cycle_fraction),
            ),
            drift_percent: (
                sample_track(HALF_DRIFT_PERCENT, cycle_fraction),
                -sample_track(HALF_DRIFT_PERCENT, cycle_fraction),
            ),
            scale: (
                sample_track(HALF_SCALE, cycle_fraction),
                sample_track(HALF_SCALE, cycle_fraction),
            ),
            spark_opacity: sample_track(SPARK_OPACITY, cycle_fraction),
            spark_start: sample_track(SPARK_START, cycle_fraction),
            spark_stretch: sample_track(SPARK_STRETCH, cycle_fraction),
        }
    }
}

/// A 2D affine transform: the maths the whole pose is made of.
#[derive(Debug, Clone, Copy)]
struct Affine {
    /// The linear part, by rows.
    matrix: [[f32; 2]; 2],
    /// The translation, in the same units as the points it is applied to.
    translation: [f32; 2],
}

impl Affine {
    /// The transform that only moves.
    fn translate(offset: [f32; 2]) -> Self {
        Self {
            matrix: [[1.0, 0.0], [0.0, 1.0]],
            translation: offset,
        }
    }

    /// The transform that only rotates, from degrees.
    fn rotate(degrees: f32) -> Self {
        let (sin, cos) = degrees.to_radians().sin_cos();
        Self {
            matrix: [[cos, -sin], [sin, cos]],
            translation: [0.0, 0.0],
        }
    }

    /// The transform that only scales.
    fn scale(scale_factors: [f32; 2]) -> Self {
        Self {
            matrix: [[scale_factors[0], 0.0], [0.0, scale_factors[1]]],
            translation: [0.0, 0.0],
        }
    }

    /// The transform that scales by `scale_factors` around `origin`.
    fn scale_about(scale_factors: [f32; 2], origin: [f32; 2]) -> Self {
        Affine::translate(origin)
            .then(Affine::scale(scale_factors))
            .then(Affine::translate([-origin[0], -origin[1]]))
    }

    /// `self` followed by `next`.
    fn then(self, next: Affine) -> Self {
        let first_matrix = self.matrix;
        let next_matrix = next.matrix;
        Self {
            matrix: [
                [
                    next_matrix[0][0] * first_matrix[0][0] + next_matrix[0][1] * first_matrix[1][0],
                    next_matrix[0][0] * first_matrix[0][1] + next_matrix[0][1] * first_matrix[1][1],
                ],
                [
                    next_matrix[1][0] * first_matrix[0][0] + next_matrix[1][1] * first_matrix[1][0],
                    next_matrix[1][0] * first_matrix[0][1] + next_matrix[1][1] * first_matrix[1][1],
                ],
            ],
            translation: [
                next_matrix[0][0] * self.translation[0]
                    + next_matrix[0][1] * self.translation[1]
                    + next.translation[0],
                next_matrix[1][0] * self.translation[0]
                    + next_matrix[1][1] * self.translation[1]
                    + next.translation[1],
            ],
        }
    }

    /// One point through the transform.
    fn transform_point(self, point: [f32; 2]) -> [f32; 2] {
        [
            self.matrix[0][0] * point[0] + self.matrix[0][1] * point[1] + self.translation[0],
            self.matrix[1][0] * point[0] + self.matrix[1][1] * point[1] + self.translation[1],
        ]
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Paints the spinner with its centre at `centre`, in a box `size` points
/// across, `elapsed_seconds` into its cycle.
pub fn draw(painter: &Painter, centre: Pos2, size: f32, elapsed_seconds: f32) {
    let frame = PillFrame::from_elapsed_seconds(elapsed_seconds);
    draw_mark(painter, centre, size, &frame);
    draw_sparks(painter, centre, size, &frame);
}

/// The value of one keyframed track at `cycle_fraction` of the whole cycle.
fn sample_track(track: &[Keyframe], cycle_fraction: f32) -> f32 {
    let cycle_fraction = cycle_fraction.clamp(0.0, 1.0);
    for pair in track.windows(2) {
        let (start_fraction, start_value, easing) = pair[0];
        let (end_fraction, end_value, _) = pair[1];
        if cycle_fraction <= end_fraction {
            let segment_length = end_fraction - start_fraction;
            if segment_length <= f32::EPSILON {
                return end_value;
            }
            let eased_share = ease(easing, (cycle_fraction - start_fraction) / segment_length);
            return start_value + (end_value - start_value) * eased_share;
        }
    }
    track
        .last()
        .map(|(_, keyframe_value, _)| *keyframe_value)
        .unwrap_or_default()
}

/// The eased share of a segment's change after `linear_share` of its time.
fn ease(easing: Easing, linear_share: f32) -> f32 {
    let linear_share = linear_share.clamp(0.0, 1.0);
    match easing {
        Easing::Linear => linear_share,
        // The CSS keywords, as the beziers the specification names them by.
        Easing::EaseOut => evaluate_cubic_bezier(0.0, 0.0, 0.58, 1.0, linear_share),
        Easing::EaseInOut => evaluate_cubic_bezier(0.42, 0.0, 0.58, 1.0, linear_share),
        Easing::Cubic(first_control_x, first_control_y, second_control_x, second_control_y) => {
            evaluate_cubic_bezier(
                first_control_x,
                first_control_y,
                second_control_x,
                second_control_y,
                linear_share,
            )
        }
    }
}

/// The y of a cubic bezier at `x`, with both endpoints at zero and one - CSS's
/// timing function. Solved for the curve's own parameter: Newton first, because
/// it converges in a few steps, with bisection for the curves Newton cannot
/// follow.
fn evaluate_cubic_bezier(
    first_control_x: f32,
    first_control_y: f32,
    second_control_x: f32,
    second_control_y: f32,
    x: f32,
) -> f32 {
    let x = x.clamp(0.0, 1.0);
    let evaluate_curve = |curve_parameter: f32, first_control: f32, second_control: f32| {
        let complement = 1.0 - curve_parameter;
        3.0 * complement * complement * curve_parameter * first_control
            + 3.0 * complement * curve_parameter * curve_parameter * second_control
            + curve_parameter * curve_parameter * curve_parameter
    };
    let evaluate_slope = |curve_parameter: f32, first_control: f32, second_control: f32| {
        let complement = 1.0 - curve_parameter;
        3.0 * complement * complement * first_control
            + 6.0 * complement * curve_parameter * (second_control - first_control)
            + 3.0 * curve_parameter * curve_parameter * (1.0 - second_control)
    };
    let mut curve_parameter = x;
    for _ in 0..8 {
        let distance = evaluate_curve(curve_parameter, first_control_x, second_control_x) - x;
        if distance.abs() < 1e-4 {
            return evaluate_curve(curve_parameter, first_control_y, second_control_y);
        }
        let derivative = evaluate_slope(curve_parameter, first_control_x, second_control_x);
        if derivative.abs() < 1e-6 {
            break;
        }
        let next_parameter = curve_parameter - distance / derivative;
        if !(0.0..=1.0).contains(&next_parameter) {
            break;
        }
        curve_parameter = next_parameter;
    }
    let (mut lower_parameter, mut upper_parameter) = (0.0_f32, 1.0_f32);
    let mut curve_parameter = x;
    for _ in 0..24 {
        let curve_x = evaluate_curve(curve_parameter, first_control_x, second_control_x);
        if (curve_x - x).abs() < 1e-4 {
            break;
        }
        if curve_x < x {
            lower_parameter = curve_parameter;
        } else {
            upper_parameter = curve_parameter;
        }
        curve_parameter = 0.5 * (lower_parameter + upper_parameter);
    }
    evaluate_curve(curve_parameter, first_control_y, second_control_y)
}

/// The transform a half is drawn under: its own drift and growth, inside the
/// squash, inside the spin - the order the mock-up's layers nest in.
fn build_half_transform(
    frame: &PillFrame,
    drift_share: f32,
    scale: f32,
    scale_origin: [f32; 2],
) -> Affine {
    let axis_radians = AXIS_DEGREES.to_radians();
    let squash_transform = Affine::rotate(AXIS_DEGREES)
        .then(Affine::scale([frame.squash.0, frame.squash.1]))
        .then(Affine::rotate(-AXIS_DEGREES));
    Affine::translate([
        drift_share * axis_radians.cos(),
        drift_share * axis_radians.sin(),
    ])
    .then(Affine::scale_about([scale, scale], scale_origin))
    .then(squash_transform)
    .then(Affine::rotate(frame.spin_degrees))
}

/// One point of a cubic bezier.
fn compute_bezier_point(
    start: [f32; 2],
    control_points: ([f32; 2], [f32; 2]),
    end: [f32; 2],
    curve_parameter: f32,
) -> [f32; 2] {
    let complement = 1.0 - curve_parameter;
    let start_weight = complement * complement * complement;
    let first_control_weight = 3.0 * complement * complement * curve_parameter;
    let second_control_weight = 3.0 * complement * curve_parameter * curve_parameter;
    let end_weight = curve_parameter * curve_parameter * curve_parameter;
    [
        start_weight * start[0]
            + first_control_weight * control_points.0[0]
            + second_control_weight * control_points.1[0]
            + end_weight * end[0],
        start_weight * start[1]
            + first_control_weight * control_points.0[1]
            + second_control_weight * control_points.1[1]
            + end_weight * end[1],
    ]
}

/// An outline as straight pieces, in units of the mark's box: the icon's own
/// drawing box maps onto it, so the mark keeps the icon's margins.
fn flatten_contour(contour: &Contour) -> Vec<[f32; 2]> {
    let to_box = |point: [f32; 2]| {
        [
            (point[0] - ICON_CENTRE[0]) / ICON_SIZE,
            (point[1] - ICON_CENTRE[1]) / ICON_SIZE,
        ]
    };
    let mut points = Vec::with_capacity(contour.1.len() * CURVE_STEP_COUNT);
    let mut current_point = contour.0;
    for segment in contour.1 {
        match *segment {
            Segment::Line(to) => {
                points.push(to_box(to));
                current_point = to;
            }
            Segment::Curve(first_control, second_control, to) => {
                for step in 1..=CURVE_STEP_COUNT {
                    let curve_parameter = step as f32 / CURVE_STEP_COUNT as f32;
                    points.push(to_box(compute_bezier_point(
                        current_point,
                        (first_control, second_control),
                        to,
                        curve_parameter,
                    )));
                }
                current_point = to;
            }
        }
    }
    // Drop a last point that repeats the first one: the loops that use these
    // points already join the last point to the first.
    if let (Some(last), Some(first)) = (points.last().copied(), points.first().copied()) {
        if (last[0] - first[0]).abs() < 1e-6 && (last[1] - first[1]).abs() < 1e-6 {
            points.pop();
        }
    }
    points
}

/// How far an outline reaches from `origin` along `degrees`: where the ray
/// leaves it. Zero when the ray misses, which a closed outline cannot do from
/// a point inside it.
fn measure_reach(outline: &[[f32; 2]], origin: [f32; 2], degrees: f32) -> f32 {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let direction = [cos, sin];
    let mut furthest_distance = 0.0_f32;
    for index in 0..outline.len() {
        let edge_start = outline[index];
        let edge_end = outline[(index + 1) % outline.len()];
        let edge = [edge_end[0] - edge_start[0], edge_end[1] - edge_start[1]];
        // Where the ray `origin + ray_distance * direction` meets the edge's
        // own line.
        let determinant = -direction[0] * edge[1] + edge[0] * direction[1];
        if determinant.abs() < 1e-9 {
            continue;
        }
        let edge_start_offset = [edge_start[0] - origin[0], edge_start[1] - origin[1]];
        let ray_distance =
            (-edge_start_offset[0] * edge[1] + edge[0] * edge_start_offset[1]) / determinant;
        let edge_fraction = (direction[0] * edge_start_offset[1]
            - direction[1] * edge_start_offset[0])
            / determinant;
        if (-1e-4..=1.0 + 1e-4).contains(&edge_fraction) && ray_distance > furthest_distance {
            furthest_distance = ray_distance;
        }
    }
    furthest_distance
}

/// The middle of an outline, as the average of its points: inside both halves
/// and inside the hole, which is all the meshes below ask of it.
fn compute_outline_middle(points: &[Pos2]) -> Pos2 {
    Pos2::ZERO
        + points
            .iter()
            .fold(Vec2::ZERO, |sum, point| sum + point.to_vec2())
            / points.len().max(1) as f32
}

/// Paints the two halves: the hollow one above the seam and the solid one
/// below it, each under its own drift and growth.
fn draw_mark(painter: &Painter, centre: Pos2, size: f32, frame: &PillFrame) {
    let place_outline = |transform: Affine, outline: &[[f32; 2]]| -> Vec<Pos2> {
        outline
            .iter()
            .map(|point| {
                let placed = transform.transform_point(*point);
                Pos2::new(centre.x + placed[0] * size, centre.y + placed[1] * size)
            })
            .collect()
    };

    let hollow_transform = build_half_transform(
        frame,
        frame.drift_percent.0 / 100.0,
        frame.scale.0,
        HOLLOW_SCALE_ORIGIN,
    );
    let solid_transform = build_half_transform(
        frame,
        frame.drift_percent.1 / 100.0,
        frame.scale.1,
        SOLID_SCALE_ORIGIN,
    );

    // One physical pixel in points, whatever the display's scale is.
    let fade_width = EDGE_FADE_PIXELS / painter.pixels_per_point();
    let hollow_outer_points = place_outline(hollow_transform, &flatten_contour(&HOLLOW_OUTER));
    let hollow_inner_points = place_outline(hollow_transform, &flatten_contour(&HOLLOW_INNER));
    painter.add(Shape::Mesh(Arc::new(build_ring_mesh(
        &hollow_outer_points,
        &hollow_inner_points,
        style::text(),
        fade_width,
    ))));

    let solid_points = place_outline(solid_transform, &flatten_contour(&SOLID));
    painter.add(Shape::Mesh(Arc::new(build_fan_mesh(
        &solid_points,
        style::text(),
        fade_width,
    ))));
}

/// A mesh for the hollow half: a wall between the outer outline and its hole,
/// with a fading band `fade_width` points wide along both.
///
/// epaint fills a path as a fan, which is only right for a convex outline, and
/// this one has a hole in it - so the wall is emitted as triangles, one quad
/// per ray through both outlines.
fn build_ring_mesh(
    outer_points: &[Pos2],
    inner_points: &[Pos2],
    colour: Color32,
    fade_width: f32,
) -> Mesh {
    // Step 1: both outlines sampled along the same rays, so each point of one
    // has a partner on the other.
    let middle = compute_outline_middle(outer_points);
    let sample_along_rays = |outline_points: &[Pos2]| -> Vec<Pos2> {
        let outline: Vec<[f32; 2]> = outline_points
            .iter()
            .map(|point| [point.x, point.y])
            .collect();
        (0..RING_SEGMENT_COUNT)
            .map(|step| {
                let degrees = 360.0 * step as f32 / RING_SEGMENT_COUNT as f32;
                let (sin, cos) = degrees.to_radians().sin_cos();
                let reach = measure_reach(&outline, [middle.x, middle.y], degrees);
                middle + Vec2::new(cos, sin) * reach
            })
            .collect()
    };
    let outer_outline = sample_along_rays(outer_points);
    let hole_outline = sample_along_rays(inner_points);

    // Step 2: the opaque wall, drawn half a band short of each outline, and a
    // band over each outline that fades away from the wall.
    let half_fade = fade_width * 0.5;
    let outer_opaque = build_offset_outline(&outer_outline, -half_fade);
    let outer_transparent = build_offset_outline(&outer_outline, half_fade);
    let hole_opaque = build_offset_outline(&hole_outline, half_fade);
    let hole_transparent = build_offset_outline(&hole_outline, -half_fade);
    let mut mesh = Mesh::default();
    add_band(&mut mesh, (&outer_opaque, colour), (&hole_opaque, colour));
    add_band(
        &mut mesh,
        (&outer_opaque, colour),
        (&outer_transparent, Color32::TRANSPARENT),
    );
    add_band(
        &mut mesh,
        (&hole_opaque, colour),
        (&hole_transparent, Color32::TRANSPARENT),
    );
    mesh
}

/// A mesh for the solid half: a fan of triangles from its middle point, with a
/// fading band `fade_width` points wide along its outline. The seat curves in
/// only slightly, so the fan never leaves the outline.
fn build_fan_mesh(points: &[Pos2], colour: Color32, fade_width: f32) -> Mesh {
    let half_fade = fade_width * 0.5;
    let opaque_outline = build_offset_outline(points, -half_fade);
    let transparent_outline = build_offset_outline(points, half_fade);
    let mut mesh = Mesh::default();
    mesh.colored_vertex(compute_outline_middle(points), colour);
    for point in &opaque_outline {
        mesh.colored_vertex(*point, colour);
    }
    for point_index in 0..points.len() {
        let next_point_index = (point_index + 1) % points.len();
        mesh.add_triangle(0, point_index as u32 + 1, next_point_index as u32 + 1);
    }
    add_band(
        &mut mesh,
        (&opaque_outline, colour),
        (&transparent_outline, Color32::TRANSPARENT),
    );
    mesh
}

/// Adds the closed band between two outlines with the same number of points,
/// each in its own colour; the colours blend across the band.
fn add_band(mesh: &mut Mesh, first_side: (&[Pos2], Color32), second_side: (&[Pos2], Color32)) {
    let (first_outline, first_colour) = first_side;
    let (second_outline, second_colour) = second_side;
    debug_assert_eq!(first_outline.len(), second_outline.len());
    let first_vertex_index = mesh.vertices.len() as u32;
    for (first_point, second_point) in first_outline.iter().zip(second_outline) {
        mesh.colored_vertex(*first_point, first_colour);
        mesh.colored_vertex(*second_point, second_colour);
    }
    let point_count = first_outline.len() as u32;
    for point_index in 0..point_count {
        let pair_index = first_vertex_index + point_index * 2;
        let next_pair_index = first_vertex_index + (point_index + 1) % point_count * 2;
        mesh.add_triangle(pair_index, next_pair_index, next_pair_index + 1);
        mesh.add_triangle(pair_index, next_pair_index + 1, pair_index + 1);
    }
}

/// Builds a closed outline with every edge moved `distance` points outwards,
/// or inwards when `distance` is negative. The points may run either way round.
fn build_offset_outline(points: &[Pos2], distance: f32) -> Vec<Pos2> {
    let point_count = points.len();
    let doubled_area: f32 = (0..point_count)
        .map(|index| {
            let point = points[index];
            let next_point = points[(index + 1) % point_count];
            point.x * next_point.y - next_point.x * point.y
        })
        .sum();
    let outward_sign = doubled_area.signum();
    // The unit vector that points out of the outline from the edge after
    // `index`.
    let compute_edge_normal = |index: usize| -> Vec2 {
        let edge = points[(index + 1) % point_count] - points[index];
        Vec2::new(edge.y, -edge.x).normalized() * outward_sign
    };
    (0..point_count)
        .map(|index| {
            let previous_normal = compute_edge_normal((index + point_count - 1) % point_count);
            let corner_normal = (previous_normal + compute_edge_normal(index)).normalized();
            // A corner moves further than its edges do, so the edges stay
            // parallel to where they were.
            let corner_cosine = corner_normal.dot(previous_normal);
            let corner_reach = 1.0 / corner_cosine.max(1.0 / CORNER_REACH_LIMIT);
            points[index] + corner_normal * distance * corner_reach
        })
        .collect()
}

/// Paints the sparks: short dashes thrown out from the seam on the click.
fn draw_sparks(painter: &Painter, centre: Pos2, size: f32, frame: &PillFrame) {
    if frame.spark_opacity <= 0.01 {
        return;
    }
    let colour = style::accent().gamma_multiply(frame.spark_opacity);
    let thickness = (SPARK_THICKNESS * size).max(1.0);
    let length = SPARK_LENGTH * size * frame.spark_stretch;
    let start_distance = frame.spark_start * size;
    for degrees in SPARK_ANGLES_DEGREES {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let direction = Vec2::new(cos, sin);
        let dash_start = centre + direction * start_distance;
        let dash_end = centre + direction * (start_distance + length);
        painter.add(Shape::line_segment(
            [dash_start, dash_end],
            Stroke::new(thickness, colour),
        ));
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The pose at `cycle_fraction` of the whole cycle.
    fn build_frame_at(cycle_fraction: f32) -> PillFrame {
        PillFrame::from_elapsed_seconds(cycle_fraction * CYCLE_SECONDS)
    }

    /// The spin, folded into one turn: three whole turns are visually no turn.
    fn compute_spin_in_one_turn(frame: &PillFrame) -> f32 {
        frame.spin_degrees.rem_euclid(360.0)
    }

    #[test]
    fn the_cycle_wraps_without_a_jump() {
        let start_frame = build_frame_at(0.0);
        let end_frame = PillFrame::from_elapsed_seconds(CYCLE_SECONDS);
        assert!(
            (compute_spin_in_one_turn(&start_frame) - compute_spin_in_one_turn(&end_frame)).abs()
                < 0.01
        );
        assert!((start_frame.drift_percent.0 - end_frame.drift_percent.0).abs() < 1e-3);
        assert!((start_frame.squash.0 - end_frame.squash.0).abs() < 1e-3);
        assert!((start_frame.spark_opacity - end_frame.spark_opacity).abs() < 1e-3);
    }

    #[test]
    fn the_click_squashes_the_mark_at_seventy_two_percent() {
        let click_frame = build_frame_at(0.72);
        assert!(
            (click_frame.squash.0 - 0.8).abs() < 0.01,
            "the axis is crushed on impact: {}",
            click_frame.squash.0
        );
        assert!(
            (click_frame.squash.1 - 1.18).abs() < 0.01,
            "and bulges across it: {}",
            click_frame.squash.1
        );
        assert!(build_frame_at(0.9).squash.0 > 0.95, "and it settles back");
    }

    #[test]
    fn the_halves_drift_apart_and_snap_past_the_seam() {
        assert_eq!(
            build_frame_at(0.0).drift_percent.0,
            0.0,
            "they start as one mark"
        );
        assert!(
            (build_frame_at(0.695).drift_percent.0 - 3.8).abs() < 0.01,
            "the furthest apart, just before the click: {}",
            build_frame_at(0.695).drift_percent.0
        );
        assert!(
            build_frame_at(0.72).drift_percent.0 < 0.0,
            "the click carries each half past the seam"
        );
        assert!(
            (build_frame_at(0.0).drift_percent.0 + build_frame_at(0.0).drift_percent.1).abs()
                < 1e-4,
            "the two halves mirror each other"
        );
    }

    #[test]
    fn the_sparks_only_show_after_the_click() {
        assert_eq!(build_frame_at(0.5).spark_opacity, 0.0);
        assert!(
            build_frame_at(0.78).spark_opacity > 0.99,
            "the burst is at full strength"
        );
        assert_eq!(build_frame_at(0.9).spark_opacity, 0.0, "and it fades out");
        assert!(
            build_frame_at(0.78).spark_start > build_frame_at(0.72).spark_start,
            "they travel outward"
        );
    }

    #[test]
    fn the_spin_winds_back_before_it_turns() {
        assert_eq!(build_frame_at(0.0).spin_degrees, 0.0);
        assert!(
            build_frame_at(0.07).spin_degrees < 0.0,
            "the anticipation winds back"
        );
        assert!(
            build_frame_at(0.40).spin_degrees > 1080.0,
            "and the turn overshoots before it settles"
        );
    }

    #[test]
    fn the_easing_reaches_both_ends_and_never_goes_backwards() {
        for easing in [
            Easing::Linear,
            Easing::EaseOut,
            Easing::EaseInOut,
            Easing::Cubic(0.3, 0.0, 0.4, 1.0),
        ] {
            assert!(ease(easing, 0.0).abs() < 1e-3, "{easing:?} starts at zero");
            assert!(
                (ease(easing, 1.0) - 1.0).abs() < 1e-3,
                "{easing:?} ends at one"
            );
            let mut previous_share = 0.0;
            for step in 0..=20 {
                let eased_share = ease(easing, step as f32 / 20.0);
                assert!(
                    eased_share >= previous_share - 1e-3,
                    "{easing:?} went backwards at {step}"
                );
                previous_share = eased_share;
            }
        }
    }

    #[test]
    fn an_overshooting_easing_passes_one_and_comes_back() {
        // The mock-up's drift uses this one for its overshoot; it has to leave
        // the 0..1 band or the halves would not overshoot at all.
        let overshoot = Easing::Cubic(0.22, 1.4, 0.36, 1.0);
        let peak = (0..=100)
            .map(|step| ease(overshoot, step as f32 / 100.0))
            .fold(0.0_f32, f32::max);
        assert!(peak > 1.0, "the curve overshoots: {peak}");
        assert!((ease(overshoot, 1.0) - 1.0).abs() < 1e-3);
    }

    #[test]
    fn an_outline_moves_outwards_whichever_way_its_points_run() {
        let mut square = vec![
            Pos2::new(0.0, 0.0),
            Pos2::new(10.0, 0.0),
            Pos2::new(10.0, 10.0),
            Pos2::new(0.0, 10.0),
        ];
        assert!((build_offset_outline(&square, 1.0)[0] - Pos2::new(-1.0, -1.0)).length() < 1e-4);
        assert!((build_offset_outline(&square, -1.0)[2] - Pos2::new(9.0, 9.0)).length() < 1e-4);
        square.reverse();
        assert!((build_offset_outline(&square, 1.0)[3] - Pos2::new(-1.0, -1.0)).length() < 1e-4);
    }

    /// Each half fades to transparent just outside its outline, which is what
    /// keeps its edges smooth.
    #[test]
    fn both_halves_fade_out_along_their_outlines() {
        let to_points = |contour: &Contour| -> Vec<Pos2> {
            flatten_contour(contour)
                .iter()
                .map(|point| Pos2::new(point[0] * 80.0, point[1] * 80.0))
                .collect()
        };
        let solid_points = to_points(&SOLID);
        let solid_mesh = build_fan_mesh(&solid_points, style::text(), 1.0);
        let hollow_mesh = build_ring_mesh(
            &to_points(&HOLLOW_OUTER),
            &to_points(&HOLLOW_INNER),
            style::text(),
            1.0,
        );
        for (mesh, expected_transparent_count) in [
            (&solid_mesh, solid_points.len()),
            (&hollow_mesh, RING_SEGMENT_COUNT * 2),
        ] {
            let transparent_count = mesh
                .vertices
                .iter()
                .filter(|vertex| vertex.color == Color32::TRANSPARENT)
                .count();
            assert_eq!(transparent_count, expected_transparent_count);
            assert!(mesh.is_valid(), "every triangle names a vertex it holds");
            assert!(mesh.vertices.iter().all(|vertex| vertex.pos.is_finite()));
        }
    }

    #[test]
    fn the_two_halves_fill_the_box_and_leave_the_hollow_one_open() {
        let outer_points = flatten_contour(&HOLLOW_OUTER);
        let inner_points = flatten_contour(&HOLLOW_INNER);
        let solid_points = flatten_contour(&SOLID);

        let mut furthest_coordinate = 0.0_f32;
        for outline in [&outer_points, &inner_points, &solid_points] {
            for point in outline.iter() {
                furthest_coordinate = furthest_coordinate.max(point[0].abs()).max(point[1].abs());
            }
        }
        assert!(
            furthest_coordinate <= 0.5,
            "the mark keeps the icon's margins in its box: {furthest_coordinate}"
        );

        // The hole is inside the wall everywhere, so the pair reads as an
        // outline rather than as a fill.
        let origin = [
            inner_points.iter().map(|point| point[0]).sum::<f32>() / inner_points.len() as f32,
            inner_points.iter().map(|point| point[1]).sum::<f32>() / inner_points.len() as f32,
        ];
        let mut thinnest_wall = f32::MAX;
        let mut widest_wall = 0.0_f32;
        let mut furthest_hole_reach = 0.0_f32;
        for step in 0..180 {
            let degrees = step as f32 * 2.0;
            let outer_reach = measure_reach(&outer_points, origin, degrees);
            let inner_reach = measure_reach(&inner_points, origin, degrees);
            assert!(
                inner_reach < outer_reach,
                "the hole stays inside the wall at {degrees} degrees"
            );
            thinnest_wall = thinnest_wall.min(outer_reach - inner_reach);
            widest_wall = widest_wall.max(outer_reach - inner_reach);
            furthest_hole_reach = furthest_hole_reach.max(inner_reach);
        }
        assert!(
            thinnest_wall > 0.02,
            "the wall has a thickness: {thinnest_wall}"
        );
        assert!(
            widest_wall < thinnest_wall * 2.5,
            "and about the same one all the way round: {thinnest_wall}..{widest_wall}"
        );
        assert!(
            furthest_hole_reach > 0.15,
            "the hole is a hole, not a thicker wall: {furthest_hole_reach}"
        );

        // The solid half reaches the box's other corner, so the two halves
        // together read as the whole mark.
        let furthest = solid_points.iter().fold(0.0_f32, |far, point| {
            far.max((point[0] * point[0] + point[1] * point[1]).sqrt())
        });
        assert!(
            furthest > 0.35,
            "the solid half reaches its end: {furthest}"
        );
    }
}
