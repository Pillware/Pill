//! Which slots one view can see, as runs a draw call can cover.
//!
//! # Responsibilities
//!
//! - Turn a view-projection matrix into frustum planes ([`ViewFrustum`]).
//! - List the runs of slots whose world boxes meet them
//!   ([`find_visible_runs`]).
//!
//! # Design
//!
//! The test reads only the slots' world boxes. It never gives out or takes
//! away slots: an off-screen drawable keeps its slot and its matrix updates.

// Standard library
use std::ops::Range;

// External crates
use glam::{Mat4, Vec3, Vec4};
use pill_core::rayon::prelude::*;
use pill_renderer_api::pass::View;

// Current crate
use super::Aabb;
use crate::camera::CameraParameters;

// =============================================================================
// Constants
// =============================================================================

/// Unseen slots that a run draws through, as one more draw call costs more than
/// this many instances outside the view.
const RUN_GAP: u32 = 16;

/// The most runs one slot range is split into; a range that needs more is
/// returned whole.
const MAXIMUM_RUNS: usize = 64;

/// How many slots one parallel task tests.
const SLOTS_PER_TASK: usize = 4096;

// =============================================================================
// Types
// =============================================================================

/// The six planes of a view's frustum, each pointing inward.
#[derive(Clone, Copy, Debug)]
pub struct ViewFrustum {
    planes: [Vec4; 6],
}

impl ViewFrustum {
    /// The frustum of a view-projection matrix whose depth runs from 0 to 1,
    /// the range wgpu uses.
    pub fn from_view_projection(view_projection: &Mat4) -> Self {
        let row = |index: usize| view_projection.row(index);
        let (x, y, z, w) = (row(0), row(1), row(2), row(3));
        Self {
            planes: [w + x, w - x, w + y, w - y, z, w - z],
        }
    }

    /// The inside of a box.
    pub fn of_box(bounds: &Aabb) -> Self {
        let axes = [Vec3::X, Vec3::Y, Vec3::Z];
        let side = |axis: usize| {
            [
                axes[axis].extend(-bounds.min[axis]),
                (-axes[axis]).extend(bounds.max[axis]),
            ]
        };
        let [[left, right], [bottom, top], [near, far]] = [side(0), side(1), side(2)];
        Self {
            planes: [left, right, bottom, top, near, far],
        }
    }

    /// The same frustum, open toward the eye.
    pub fn without_near_plane(mut self) -> Self {
        self.planes[4] = Vec4::ZERO;
        self
    }

    /// What a surface's camera sees through its viewport.
    pub fn of_view(view: &View) -> Self {
        Self::from_view_projection(&CameraParameters::of_view(view).view_projection_matrix)
    }

    /// Whether any part of the box can be inside the frustum. An empty box's
    /// center is NaN, which fails every plane.
    pub fn intersects(&self, bounds: &Aabb) -> bool {
        let planes = self.planes.iter();
        planes
            .map(|plane| bounds.farthest_along(*plane))
            .all(|farthest| farthest >= 0.0)
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Lists in `runs`, in slot order, the parts of `slots` whose boxes meet the
/// frustum. Short gaps are kept in a run, and a range too scattered stays whole.
pub fn find_visible_runs(
    bounds: &[Aabb],
    frustum: &ViewFrustum,
    slots: Range<u32>,
    runs: &mut Vec<Range<u32>>,
) {
    runs.clear();
    if slots.len() <= SLOTS_PER_TASK {
        scan_slots(bounds, frustum, slots.clone(), runs);
    } else {
        let tasks: Vec<Vec<Range<u32>>> = (0..slots.len().div_ceil(SLOTS_PER_TASK))
            .into_par_iter()
            .map(|task| {
                let start = slots.start + (task * SLOTS_PER_TASK) as u32;
                let end = slots.end.min(start + SLOTS_PER_TASK as u32);
                let mut task_runs = Vec::new();
                scan_slots(bounds, frustum, start..end, &mut task_runs);
                task_runs
            })
            .collect();
        for run in tasks.into_iter().flatten() {
            add_run(run, runs);
        }
    }
    if runs.len() > MAXIMUM_RUNS {
        runs.clear();
        runs.push(slots);
    }
}

/// Adds the visible slots of one stretch, stopping once it needs too many runs.
fn scan_slots(
    bounds: &[Aabb],
    frustum: &ViewFrustum,
    slots: Range<u32>,
    runs: &mut Vec<Range<u32>>,
) {
    for slot in slots {
        if !frustum.intersects(&bounds[slot as usize]) {
            continue;
        }
        add_run(slot..slot + 1, runs);
        if runs.len() > MAXIMUM_RUNS {
            return;
        }
    }
}

/// Adds a run, joined to the one before it when only a short gap parts them.
fn add_run(run: Range<u32>, runs: &mut Vec<Range<u32>>) {
    match runs.last_mut() {
        Some(last) if run.start - last.end <= RUN_GAP => last.end = run.end,
        _ => runs.push(run),
    }
}
