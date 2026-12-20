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
//!   and the solid half. They are the Pill mark, so the spinner is the brand
//!   mark rather than a shape that resembles it.
//!
//! # Design
//!
//! Every frame of the mock-up is two static outlines under 2D affine
//! transforms, so nothing here rasterizes, decodes or uploads: the outlines come
//! from the icon's own bezier contours, the transforms are one 2x2 matrix, and
//! the result is emitted as epaint meshes. That keeps the mark crisp at any
//! scale, lets it take the theme's colour, and keeps the animation a pure
//! function of time - no clock, no frame counter.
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

/// The side of the mark's box, in points: the icon's own square, margins and
/// all, so the mark keeps the proportions it was drawn with.
pub const SIZE_POINTS: f32 = 96.0;

/// The centre of the icon's own drawing box, in the icon's units. The box is
/// square and the mark is centred in it, so this is the point the mark's
/// outlines are measured from.
const ICON_CENTRE: [f32; 2] = [536.4355, 796.662];

/// The side of the icon's drawing box, in the icon's units: it maps onto the
/// mark's box, margins and all.
const ICON_SIZE: f32 = 160.0;

/// How many straight pieces each bezier of the icon is flattened into.
const CURVE_STEPS: usize = 14;

/// How many rays the hollow half's wall is built from.
const RING_SEGMENTS: usize = 96;

/// The pill's axis, in degrees: the halves drift along it, the squash happens
/// along and across it, and the whole mark spins around the centre. Up and to
/// the right, which in screen coordinates is a negative angle.
const AXIS_DEGREES: f32 = -45.0;

/// The two halves' own scale origins, as fractions of the box from its centre:
/// each half scales about its own visual centre, which is what keeps the drift
/// from looking like a slide. They are the mock-up's `transform-origin`s.
const HOLLOW_ORIGIN: [f32; 2] = [0.126, -0.126];
const SOLID_ORIGIN: [f32; 2] = [-0.114, 0.118];

/// The sparks' angles, in degrees: three above the seam and three below it.
const SPARK_ANGLES: [f32; 6] = [20.0, 45.0, 70.0, 200.0, 225.0, 250.0];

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

/// One keyframe: where in the cycle it lands, what it holds, and how the value
/// travels from here to the next one.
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
const PART_DRIFT: &[Keyframe] = &[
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
const PART_SCALE: &[Keyframe] = &[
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

/// How much of its length a spark has: short at the burst, longest at its
/// furthest, then a thin streak as it fades.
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
    pub drift: (f32, f32),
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
    pub fn at(seconds: f32) -> Self {
        let cycle = seconds.max(0.0).rem_euclid(CYCLE_SECONDS) / CYCLE_SECONDS;
        Self {
            spin_degrees: sample(SPIN, cycle),
            squash: (sample(SQUASH_ALONG, cycle), sample(SQUASH_ACROSS, cycle)),
            drift: (sample(PART_DRIFT, cycle), -sample(PART_DRIFT, cycle)),
            scale: (sample(PART_SCALE, cycle), sample(PART_SCALE, cycle)),
            spark_opacity: sample(SPARK_OPACITY, cycle),
            spark_start: sample(SPARK_START, cycle),
            spark_stretch: sample(SPARK_STRETCH, cycle),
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

// =============================================================================
// Free Functions
// =============================================================================

/// Paints the spinner with its centre at `centre`, in a box `size` points
/// across, `elapsed_seconds` into its cycle.
pub fn draw(painter: &Painter, centre: Pos2, size: f32, elapsed_seconds: f32) {
    let frame = PillFrame::at(elapsed_seconds);
    draw_mark(painter, centre, size, &frame);
    draw_sparks(painter, centre, size, &frame);
}

/// The value of one keyframed track at `cycle`, a fraction of the whole cycle.
fn sample(track: &[Keyframe], cycle: f32) -> f32 {
    let cycle = cycle.clamp(0.0, 1.0);
    for pair in track.windows(2) {
        let (start_time, start_value, easing) = pair[0];
        let (end_time, end_value, _) = pair[1];
        if cycle <= end_time {
            let duration = end_time - start_time;
            if duration <= f32::EPSILON {
                return end_value;
            }
            let along = ease(easing, (cycle - start_time) / duration);
            return start_value + (end_value - start_value) * along;
        }
    }
    track.last().map(|(_, value, _)| *value).unwrap_or_default()
}

/// The eased share of a segment that a linear share `t` covers.
fn ease(easing: Easing, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    match easing {
        Easing::Linear => t,
        // The CSS keywords, as the beziers the specification names them by.
        Easing::EaseOut => cubic_bezier(0.0, 0.0, 0.58, 1.0, t),
        Easing::EaseInOut => cubic_bezier(0.42, 0.0, 0.58, 1.0, t),
        Easing::Cubic(x1, y1, x2, y2) => cubic_bezier(x1, y1, x2, y2, t),
    }
}

/// The y of a cubic bezier at `x`, with both endpoints at zero and one - CSS's
/// timing function. Solved for the curve's own parameter: Newton first, because
/// it converges in a few steps, with bisection for the curves Newton cannot
/// follow.
fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    let curve = |t: f32, p1: f32, p2: f32| {
        let inverse = 1.0 - t;
        3.0 * inverse * inverse * t * p1 + 3.0 * inverse * t * t * p2 + t * t * t
    };
    let slope = |t: f32, p1: f32, p2: f32| {
        let inverse = 1.0 - t;
        3.0 * inverse * inverse * p1 + 6.0 * inverse * t * (p2 - p1) + 3.0 * t * t * (1.0 - p2)
    };
    let mut t = x;
    for _ in 0..8 {
        let distance = curve(t, x1, x2) - x;
        if distance.abs() < 1e-4 {
            return curve(t, y1, y2);
        }
        let derivative = slope(t, x1, x2);
        if derivative.abs() < 1e-6 {
            break;
        }
        let next = t - distance / derivative;
        if !(0.0..=1.0).contains(&next) {
            break;
        }
        t = next;
    }
    let (mut low, mut high) = (0.0_f32, 1.0_f32);
    let mut t = x;
    for _ in 0..24 {
        let value = curve(t, x1, x2);
        if (value - x).abs() < 1e-4 {
            break;
        }
        if value < x {
            low = t;
        } else {
            high = t;
        }
        t = 0.5 * (low + high);
    }
    curve(t, y1, y2)
}

impl Affine {
    /// The transform that only moves.
    fn translate(by: [f32; 2]) -> Self {
        Self {
            matrix: [[1.0, 0.0], [0.0, 1.0]],
            translation: by,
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
    fn scale(by: [f32; 2]) -> Self {
        Self {
            matrix: [[by[0], 0.0], [0.0, by[1]]],
            translation: [0.0, 0.0],
        }
    }

    /// The transform that scales by `by` around `origin`.
    fn scale_about(by: [f32; 2], origin: [f32; 2]) -> Self {
        Affine::translate(origin)
            .then(Affine::scale(by))
            .then(Affine::translate([-origin[0], -origin[1]]))
    }

    /// `self` followed by `next`.
    fn then(self, next: Affine) -> Self {
        let m = self.matrix;
        let n = next.matrix;
        Self {
            matrix: [
                [
                    n[0][0] * m[0][0] + n[0][1] * m[1][0],
                    n[0][0] * m[0][1] + n[0][1] * m[1][1],
                ],
                [
                    n[1][0] * m[0][0] + n[1][1] * m[1][0],
                    n[1][0] * m[0][1] + n[1][1] * m[1][1],
                ],
            ],
            translation: [
                n[0][0] * self.translation[0] + n[0][1] * self.translation[1] + next.translation[0],
                n[1][0] * self.translation[0] + n[1][1] * self.translation[1] + next.translation[1],
            ],
        }
    }

    /// One point through the transform.
    fn apply(self, point: [f32; 2]) -> [f32; 2] {
        [
            self.matrix[0][0] * point[0] + self.matrix[0][1] * point[1] + self.translation[0],
            self.matrix[1][0] * point[0] + self.matrix[1][1] * point[1] + self.translation[1],
        ]
    }
}

/// The transform a half is drawn under: its own drift and growth, inside the
/// squash, inside the spin - the order the mock-up's layers nest in.
fn half_transform(frame: &PillFrame, drift: f32, scale: f32, origin: [f32; 2]) -> Affine {
    let axis = AXIS_DEGREES.to_radians();
    let squash = Affine::rotate(AXIS_DEGREES)
        .then(Affine::scale([frame.squash.0, frame.squash.1]))
        .then(Affine::rotate(-AXIS_DEGREES));
    Affine::translate([drift * axis.cos(), drift * axis.sin()])
        .then(Affine::scale_about([scale, scale], origin))
        .then(squash)
        .then(Affine::rotate(frame.spin_degrees))
}

/// One point of a cubic bezier.
fn bezier(start: [f32; 2], controls: ([f32; 2], [f32; 2]), end: [f32; 2], along: f32) -> [f32; 2] {
    let inverse = 1.0 - along;
    let a = inverse * inverse * inverse;
    let b = 3.0 * inverse * inverse * along;
    let c = 3.0 * inverse * along * along;
    let d = along * along * along;
    [
        a * start[0] + b * controls.0[0] + c * controls.1[0] + d * end[0],
        a * start[1] + b * controls.0[1] + c * controls.1[1] + d * end[1],
    ]
}

/// An outline as straight pieces, in units of the mark's box: the icon's own
/// drawing box maps onto it, so the mark keeps the icon's margins.
fn flatten(contour: &Contour) -> Vec<[f32; 2]> {
    let to_box = |point: [f32; 2]| {
        [
            (point[0] - ICON_CENTRE[0]) / ICON_SIZE,
            (point[1] - ICON_CENTRE[1]) / ICON_SIZE,
        ]
    };
    let mut points = Vec::with_capacity(contour.1.len() * CURVE_STEPS);
    let mut cursor = contour.0;
    for segment in contour.1 {
        match *segment {
            Segment::Line(to) => {
                points.push(to_box(to));
                cursor = to;
            }
            Segment::Curve(control1, control2, to) => {
                for step in 1..=CURVE_STEPS {
                    let along = step as f32 / CURVE_STEPS as f32;
                    points.push(to_box(bezier(cursor, (control1, control2), to, along)));
                }
                cursor = to;
            }
        }
    }
    // The last piece closes the outline back onto its first point, which the
    // loops that use these read as closed anyway.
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
fn reach(outline: &[[f32; 2]], origin: [f32; 2], degrees: f32) -> f32 {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let direction = [cos, sin];
    let mut furthest = 0.0_f32;
    for index in 0..outline.len() {
        let from = outline[index];
        let to = outline[(index + 1) % outline.len()];
        let edge = [to[0] - from[0], to[1] - from[1]];
        // Where the ray `origin + reach * direction` meets the edge's own line.
        let determinant = -direction[0] * edge[1] + edge[0] * direction[1];
        if determinant.abs() < 1e-9 {
            continue;
        }
        let offset = [from[0] - origin[0], from[1] - origin[1]];
        let along_ray = (-offset[0] * edge[1] + edge[0] * offset[1]) / determinant;
        let along_edge = (direction[0] * offset[1] - direction[1] * offset[0]) / determinant;
        if (-1e-4..=1.0 + 1e-4).contains(&along_edge) && along_ray > furthest {
            furthest = along_ray;
        }
    }
    furthest
}

/// The middle of an outline, as the average of its points: inside both halves
/// and inside the hole, which is all the meshes below ask of it.
fn middle_of(points: &[Pos2]) -> Pos2 {
    Pos2::ZERO
        + points
            .iter()
            .fold(Vec2::ZERO, |sum, point| sum + point.to_vec2())
            / points.len().max(1) as f32
}

/// Paints the two halves: the hollow one above the seam and the solid one
/// below it, each under its own drift and growth.
fn draw_mark(painter: &Painter, centre: Pos2, size: f32, frame: &PillFrame) {
    let to_points = |transform: Affine, outline: &[[f32; 2]]| -> Vec<Pos2> {
        outline
            .iter()
            .map(|point| {
                let placed = transform.apply(*point);
                Pos2::new(centre.x + placed[0] * size, centre.y + placed[1] * size)
            })
            .collect()
    };

    let hollow_transform =
        half_transform(frame, frame.drift.0 / 100.0, frame.scale.0, HOLLOW_ORIGIN);
    let solid_transform = half_transform(frame, frame.drift.1 / 100.0, frame.scale.1, SOLID_ORIGIN);

    let outer = to_points(hollow_transform, &flatten(&HOLLOW_OUTER));
    let inner = to_points(hollow_transform, &flatten(&HOLLOW_INNER));
    painter.add(Shape::Mesh(Arc::new(ring_mesh(
        &outer,
        &inner,
        style::text(),
    ))));

    let solid = to_points(solid_transform, &flatten(&SOLID));
    painter.add(Shape::Mesh(Arc::new(fan_mesh(&solid, style::text()))));
}

/// A mesh for the hollow half: a wall between the outer outline and its hole.
///
/// epaint fills a path as a fan, which is only right for a convex outline, and
/// this one has a hole in it - so the wall is emitted as triangles, one quad
/// per ray through both outlines.
fn ring_mesh(outer: &[Pos2], inner: &[Pos2], colour: Color32) -> Mesh {
    let middle = middle_of(outer);
    let outer_outline: Vec<[f32; 2]> = outer.iter().map(|point| [point.x, point.y]).collect();
    let inner_outline: Vec<[f32; 2]> = inner.iter().map(|point| [point.x, point.y]).collect();
    let origin = [middle.x, middle.y];
    let mut mesh = Mesh::default();
    for step in 0..=RING_SEGMENTS {
        let degrees = 360.0 * step as f32 / RING_SEGMENTS as f32;
        let (sin, cos) = degrees.to_radians().sin_cos();
        let direction = Vec2::new(cos, sin);
        let outer_reach = reach(&outer_outline, origin, degrees);
        let inner_reach = reach(&inner_outline, origin, degrees);
        mesh.colored_vertex(middle + direction * outer_reach, colour);
        mesh.colored_vertex(middle + direction * inner_reach, colour);
    }
    for step in 0..RING_SEGMENTS {
        let outer = (step * 2) as u32;
        let inner = (step * 2 + 1) as u32;
        let outer_next = (step * 2 + 2) as u32;
        let inner_next = (step * 2 + 3) as u32;
        mesh.add_triangle(outer, outer_next, inner_next);
        mesh.add_triangle(outer, inner_next, inner);
    }
    mesh
}

/// A mesh for the solid half: a fan from inside it, which its own shallow seat
/// keeps valid.
fn fan_mesh(points: &[Pos2], colour: Color32) -> Mesh {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(middle_of(points), colour);
    for point in points {
        mesh.colored_vertex(*point, colour);
    }
    for segment in 0..points.len() {
        let next = (segment + 1) % points.len();
        mesh.add_triangle(0, segment as u32 + 1, next as u32 + 1);
    }
    mesh
}

/// Paints the sparks: short dashes thrown out from the seam on the click.
fn draw_sparks(painter: &Painter, centre: Pos2, size: f32, frame: &PillFrame) {
    if frame.spark_opacity <= 0.01 {
        return;
    }
    let colour = style::accent().gamma_multiply(frame.spark_opacity);
    let thickness = (SPARK_THICKNESS * size).max(1.0);
    let length = SPARK_LENGTH * size * frame.spark_stretch;
    let start = frame.spark_start * size;
    for degrees in SPARK_ANGLES {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let direction = Vec2::new(cos, sin);
        let from = centre + direction * start;
        let to = centre + direction * (start + length);
        painter.add(Shape::line_segment(
            [from, to],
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

    /// A moment of the cycle, as a fraction of it.
    fn at(cycle: f32) -> PillFrame {
        PillFrame::at(cycle * CYCLE_SECONDS)
    }

    /// The spin, folded into one turn: three whole turns are visually no turn.
    fn spin_in_one_turn(frame: &PillFrame) -> f32 {
        frame.spin_degrees.rem_euclid(360.0)
    }

    #[test]
    fn the_cycle_wraps_without_a_jump() {
        let start = at(0.0);
        let end = PillFrame::at(CYCLE_SECONDS);
        assert!((spin_in_one_turn(&start) - spin_in_one_turn(&end)).abs() < 0.01);
        assert!((start.drift.0 - end.drift.0).abs() < 1e-3);
        assert!((start.squash.0 - end.squash.0).abs() < 1e-3);
        assert!((start.spark_opacity - end.spark_opacity).abs() < 1e-3);
    }

    #[test]
    fn the_click_squashes_the_mark_at_seventy_two_percent() {
        let click = at(0.72);
        assert!(
            (click.squash.0 - 0.8).abs() < 0.01,
            "the axis is crushed on impact: {}",
            click.squash.0
        );
        assert!(
            (click.squash.1 - 1.18).abs() < 0.01,
            "and bulges across it: {}",
            click.squash.1
        );
        assert!(at(0.9).squash.0 > 0.95, "and it settles back");
    }

    #[test]
    fn the_halves_drift_apart_and_snap_past_the_seam() {
        assert_eq!(at(0.0).drift.0, 0.0, "they start as one mark");
        assert!(
            (at(0.695).drift.0 - 3.8).abs() < 0.01,
            "the furthest apart, just before the click: {}",
            at(0.695).drift.0
        );
        assert!(
            at(0.72).drift.0 < 0.0,
            "the click carries each half past the seam"
        );
        assert!(
            (at(0.0).drift.0 + at(0.0).drift.1).abs() < 1e-4,
            "the two halves mirror each other"
        );
    }

    #[test]
    fn the_sparks_only_show_after_the_click() {
        assert_eq!(at(0.5).spark_opacity, 0.0);
        assert!(
            at(0.78).spark_opacity > 0.99,
            "the burst is at full strength"
        );
        assert_eq!(at(0.9).spark_opacity, 0.0, "and it fades out");
        assert!(
            at(0.78).spark_start > at(0.72).spark_start,
            "they travel outward"
        );
    }

    #[test]
    fn the_spin_winds_back_before_it_turns() {
        assert_eq!(at(0.0).spin_degrees, 0.0);
        assert!(at(0.07).spin_degrees < 0.0, "the anticipation winds back");
        assert!(
            at(0.40).spin_degrees > 1080.0,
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
            let mut previous = 0.0;
            for step in 0..=20 {
                let value = ease(easing, step as f32 / 20.0);
                assert!(
                    value >= previous - 1e-3,
                    "{easing:?} went backwards at {step}"
                );
                previous = value;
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
    fn the_two_halves_fill_the_box_and_leave_the_hollow_one_open() {
        let outer = flatten(&HOLLOW_OUTER);
        let inner = flatten(&HOLLOW_INNER);
        let solid = flatten(&SOLID);

        let mut reaches = 0.0_f32;
        for outline in [&outer, &inner, &solid] {
            for point in outline.iter() {
                reaches = reaches.max(point[0].abs()).max(point[1].abs());
            }
        }
        assert!(
            reaches <= 0.5,
            "the mark keeps the icon's margins in its box: {reaches}"
        );

        // The hole is inside the wall everywhere, so the pair reads as an
        // outline rather than as a fill.
        let origin = [
            inner.iter().map(|point| point[0]).sum::<f32>() / inner.len() as f32,
            inner.iter().map(|point| point[1]).sum::<f32>() / inner.len() as f32,
        ];
        let mut thinnest = f32::MAX;
        let mut widest = 0.0_f32;
        let mut across_hole = 0.0_f32;
        for step in 0..180 {
            let degrees = step as f32 * 2.0;
            let outer_reach = reach(&outer, origin, degrees);
            let inner_reach = reach(&inner, origin, degrees);
            assert!(
                inner_reach < outer_reach,
                "the hole stays inside the wall at {degrees} degrees"
            );
            thinnest = thinnest.min(outer_reach - inner_reach);
            widest = widest.max(outer_reach - inner_reach);
            across_hole = across_hole.max(inner_reach);
        }
        assert!(thinnest > 0.02, "the wall has a thickness: {thinnest}");
        assert!(
            widest < thinnest * 2.5,
            "and about the same one all the way round: {thinnest}..{widest}"
        );
        assert!(
            across_hole > 0.15,
            "the hole is a hole, not a thicker wall: {across_hole}"
        );

        // The solid half reaches the box's other corner, so the two halves
        // together read as the whole mark.
        let furthest = solid.iter().fold(0.0_f32, |far, point| {
            far.max((point[0] * point[0] + point[1] * point[1]).sqrt())
        });
        assert!(
            furthest > 0.35,
            "the solid half reaches its end: {furthest}"
        );
    }
}
