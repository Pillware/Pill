//! Redraw cadence: how the editor decides when to draw the next frame.
//!
//! # Responsibilities
//!
//! - Name every reason a frame is asked for: input, a scripted command, a
//!   changed snapshot, a resize, something moving, egui's own repaint request
//!   or a changed scene badge.
//! - Decide whether the loop draws at once or sleeps for the idle poll.
//! - Count the frames it drew, how many of them were asked for, and how often
//!   it waited.
//! - Draw every frame when the editor's `editor.continuous_redraw`
//!   preference asks for it, the switch a profile or a suite sets.
//!
//! # Rules
//!
//! Any one of those reasons gets a frame drawn at once. A running project
//! always counts as moving, so it keeps drawing at the display rate. When there
//! is no reason to draw, the loop sleeps for [`IDLE_POLL_INTERVAL`] between
//! frames.
//!
//! # Design
//!
//! The decision is plain data, so it can be tested without an event loop. The
//! frontend collects this frame's [`FrameDemand`] and asks a [`RedrawCadence`]
//! what to do next. Nothing here touches a window, a clock or the world.

// Standard library
use std::time::Duration;

// =============================================================================
// Constants
// =============================================================================

/// How long an idle editor sleeps between frames.
///
/// A change the host makes on one of its own threads - a notice, a build
/// finishing, a console line - cannot wake the waiting loop the way a window
/// event does. The loop wakes on this timer instead and draws the change, so
/// this value is the Console tab's worst-case delay. Input still wakes the
/// loop sooner.
pub const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// How much of each new frame's rate goes into the displayed FPS; the rest
/// keeps the running average.
const NEW_FRAME_FPS_WEIGHT: f32 = 0.1;

// =============================================================================
// Types
// =============================================================================

/// What asks for the next frame.
///
/// The code that notices a reason sets its flag. The event handler sets
/// `input_arrived` and `window_resized`. The scripted channel sets
/// `scripted_command_arrived`, and also `input_arrived` when it moves the
/// pointer. The frame itself sets the other flags, and `input_arrived` after a
/// drag out of the editor. All flags are cleared at the end of each frame, once
/// the next wake is decided.
///
/// Any flag asks for a frame at once. `animating` and `repaint_requested` are
/// set again on each frame while something is moving or egui has asked to
/// repaint, so the loop keeps drawing until both stay unset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameDemand {
    /// Input arrived from a window - a pointer move or button, a key or text,
    /// the wheel - or a drag out of the editor finished.
    pub input_arrived: bool,
    /// A scripted command arrived from the test channel.
    pub scripted_command_arrived: bool,
    /// The snapshot this frame published differs from the last one.
    pub snapshot_changed: bool,
    /// The window's size or its scale factor changed.
    pub window_resized: bool,
    /// Something is moving: the engine is not paused, or a camera navigation
    /// or scripted drag is in progress.
    pub animating: bool,
    /// egui asked for another repaint. The delay egui gave is ignored, so the
    /// next frame is drawn at once.
    pub repaint_requested: bool,
    /// The scene badge under the pointer, or the one being pressed, changed.
    /// The renderer draws the badges before the shell reports this state, so
    /// the new highlight only shows on the next frame. This flag makes sure
    /// that frame is drawn.
    pub scene_badge_changed: bool,
}

impl FrameDemand {
    /// Whether any reason to draw is set.
    pub fn has_any_reason(&self) -> bool {
        self.input_arrived
            || self.scripted_command_arrived
            || self.snapshot_changed
            || self.window_resized
            || self.animating
            || self.repaint_requested
            || self.scene_badge_changed
    }
}

/// When the loop draws next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameWake {
    /// Draw again without sleeping first.
    Immediate,
    /// Sleep this long first; input still wakes the loop sooner.
    After(Duration),
}

/// The editor's redraw counters, and the mode that sets when it draws next.
#[derive(Clone, Debug)]
pub struct RedrawCadence {
    draws_every_frame: bool,
    /// Frames drawn since startup.
    drawn_frame_count: u64,
    /// Frames drawn because something asked for one; the continuous mode
    /// counts every frame.
    demanded_frame_count: u64,
    /// Times the loop went to sleep instead of drawing again at once.
    wait_count: u64,
}

impl RedrawCadence {
    /// Creates a cadence with all counters at zero. When `draws_every_frame` is
    /// true the loop never sleeps, whatever the demand is.
    pub fn new(draws_every_frame: bool) -> Self {
        Self {
            draws_every_frame,
            drawn_frame_count: 0,
            demanded_frame_count: 0,
            wait_count: 0,
        }
    }

    /// Whether every frame is drawn regardless of demand.
    pub fn draws_every_frame(&self) -> bool {
        self.draws_every_frame
    }

    /// Frames drawn since startup.
    pub fn drawn_frame_count(&self) -> u64 {
        self.drawn_frame_count
    }

    /// Frames drawn because something asked for one; the continuous mode
    /// counts every frame.
    pub fn demanded_frame_count(&self) -> u64 {
        self.demanded_frame_count
    }

    /// How many times the loop slept between frames.
    pub fn wait_count(&self) -> u64 {
        self.wait_count
    }

    /// Counts the frame the loop just drew, and counts it as demanded when
    /// `demand` holds a reason or the cadence is continuous.
    pub fn record_frame(&mut self, demand: FrameDemand) {
        self.drawn_frame_count += 1;
        if self.draws_every_frame || demand.has_any_reason() {
            self.demanded_frame_count += 1;
        }
    }

    /// Counts one sleep of the loop.
    pub fn record_wait(&mut self) {
        self.wait_count += 1;
    }

    /// Decides when to draw next.
    ///
    /// The loop draws at once when the cadence is continuous or
    /// [`FrameDemand::has_any_reason`] reports a reason to draw. Otherwise it
    /// sleeps for [`IDLE_POLL_INTERVAL`].
    pub fn decide_next_wake(&self, demand: FrameDemand) -> FrameWake {
        if self.draws_every_frame || demand.has_any_reason() {
            FrameWake::Immediate
        } else {
            FrameWake::After(IDLE_POLL_INTERVAL)
        }
    }
}

impl Default for RedrawCadence {
    fn default() -> Self {
        Self::new(false)
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Computes the displayed frame rate after one frame.
///
/// `delta_seconds` is the frame's duration; a non-positive duration leaves
/// `previous_fps` unchanged. When `previous_fps` is zero or less there is no
/// average yet, so this frame's own rate is returned.
pub fn compute_smoothed_fps(previous_fps: f32, delta_seconds: f32) -> f32 {
    if delta_seconds <= 0.0 {
        return previous_fps;
    }
    let instantaneous_fps = 1.0 / delta_seconds;
    if previous_fps > 0.0 {
        previous_fps * (1.0 - NEW_FRAME_FPS_WEIGHT) + instantaneous_fps * NEW_FRAME_FPS_WEIGHT
    } else {
        instantaneous_fps
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_smoothed_rate_seeds_from_the_first_frame_and_moves_by_one_weight() {
        assert!((compute_smoothed_fps(0.0, 0.02) - 50.0).abs() < f32::EPSILON);
        let smoothed_rate = compute_smoothed_fps(50.0, 0.04);
        let expected_rate = 50.0 * (1.0 - NEW_FRAME_FPS_WEIGHT) + 25.0 * NEW_FRAME_FPS_WEIGHT;
        assert!((smoothed_rate - expected_rate).abs() < 1e-4);
        assert_eq!(compute_smoothed_fps(smoothed_rate, 0.0), smoothed_rate);
        assert_eq!(compute_smoothed_fps(smoothed_rate, -1.0), smoothed_rate);
    }

    #[test]
    fn a_continuous_cadence_always_draws_at_once() {
        let cadence = RedrawCadence::new(true);
        assert_eq!(
            cadence.decide_next_wake(FrameDemand::default()),
            FrameWake::Immediate
        );
    }

    #[test]
    fn each_urgent_reason_draws_at_once() {
        let cadence = RedrawCadence::new(false);
        for demand in [
            FrameDemand {
                input_arrived: true,
                ..FrameDemand::default()
            },
            FrameDemand {
                scripted_command_arrived: true,
                ..FrameDemand::default()
            },
            FrameDemand {
                snapshot_changed: true,
                ..FrameDemand::default()
            },
            FrameDemand {
                window_resized: true,
                ..FrameDemand::default()
            },
            FrameDemand {
                scene_badge_changed: true,
                ..FrameDemand::default()
            },
        ] {
            assert!(demand.has_any_reason());
            assert_eq!(cadence.decide_next_wake(demand), FrameWake::Immediate);
        }
    }

    #[test]
    fn a_repaint_request_draws_at_once() {
        let cadence = RedrawCadence::new(false);
        let demand = FrameDemand {
            repaint_requested: true,
            ..FrameDemand::default()
        };
        assert_eq!(cadence.decide_next_wake(demand), FrameWake::Immediate);
    }

    #[test]
    fn an_idle_editor_sleeps_for_the_poll_interval() {
        let cadence = RedrawCadence::new(false);
        assert_eq!(
            cadence.decide_next_wake(FrameDemand::default()),
            FrameWake::After(IDLE_POLL_INTERVAL)
        );
    }

    #[test]
    fn something_moving_draws_at_once() {
        let demand = FrameDemand {
            animating: true,
            ..FrameDemand::default()
        };
        assert!(demand.has_any_reason());
        let cadence = RedrawCadence::new(false);
        assert_eq!(cadence.decide_next_wake(demand), FrameWake::Immediate);
    }

    #[test]
    fn the_counters_separate_demanded_frames_from_idle_ones() {
        let mut cadence = RedrawCadence::new(false);
        cadence.record_frame(FrameDemand {
            input_arrived: true,
            ..FrameDemand::default()
        });
        cadence.record_frame(FrameDemand::default());
        cadence.record_wait();
        assert_eq!(cadence.drawn_frame_count(), 2);
        assert_eq!(cadence.demanded_frame_count(), 1);
        assert_eq!(cadence.wait_count(), 1);
    }
}
