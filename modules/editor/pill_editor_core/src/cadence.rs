//! Redraw cadence: how the editor decides when to draw the next frame.
//!
//! # Responsibilities
//!
//! - Name every reason a frame is asked for: input, a scripted command, a
//!   changed snapshot, a resize, something moving, or egui's own repaint
//!   request.
//! - Decide whether the loop draws at once or sleeps for the idle poll.
//! - Count the frames it drew, how many of them were asked for, and how often
//!   it waited.
//! - Draw every frame when the editor's `editor.continuous_redraw`
//!   preference asks for it, the switch a profile or a suite sets.
//!
//! # Rules
//!
//! A frame is drawn at once when something asks for it - input arrived, a
//! scripted command arrived, the snapshot changed, the window resized, egui
//! asked for a repaint - or while something is moving, which keeps a running
//! project at the display rate. Only a settled editor sleeps for
//! [`IDLE_POLL`], so an idle one stops drawing.
//!
//! # Design
//!
//! The decision is plain data, so it can be tested without an event loop. The
//! frontend collects this frame's [`FrameDemand`] and asks a [`Cadence`] what
//! to do next. Nothing here touches a window, a clock or the world.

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
pub const IDLE_POLL: Duration = Duration::from_millis(250);

/// How much of each new frame's rate goes into the displayed FPS; the rest
/// keeps the running average.
const FPS_SMOOTHING: f32 = 0.1;

// =============================================================================
// Types
// =============================================================================

/// What asks for the next frame.
///
/// Each flag is set by whoever knows about it: the event handler sets `input`
/// and `resized`, the scripted channel sets `scripted`, and the frame itself
/// sets `snapshot`, `animating` and `repaint_requested`. The whole demand is
/// cleared at the end of the frame that honoured it.
///
/// Any flag asks for a frame at once. `animating` and `repaint_requested` are
/// set again on each frame while something is moving or egui has asked to
/// repaint, so the loop keeps drawing until both clear.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameDemand {
    /// Input arrived from a window - a pointer move or button, a key or text,
    /// the wheel - or a drag out of the editor finished.
    pub input: bool,
    /// A scripted command arrived from the test channel.
    pub scripted: bool,
    /// The snapshot this frame published differs from the last one.
    pub snapshot: bool,
    /// The window's size or its scale factor changed.
    pub resized: bool,
    /// Something is moving: the engine is not paused, or a camera navigation
    /// or scripted drag is in flight.
    pub animating: bool,
    /// egui asked for a repaint at its own pace.
    pub repaint_requested: bool,
    /// The pointer's scene badge changed - it went over one, pressed one or
    /// left it. The renderer builds its picture before the shell reports the
    /// state, so the style it carries lands on the following frame, and that
    /// frame is owed whether or not anything else asks for it.
    pub badge: bool,
}

impl FrameDemand {
    /// Whether any reason to draw is set.
    pub fn any(&self) -> bool {
        self.input
            || self.scripted
            || self.snapshot
            || self.resized
            || self.animating
            || self.repaint_requested
            || self.badge
    }
}

/// When the loop draws next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameWake {
    /// Draw as soon as the loop gets the turn.
    Immediate,
    /// Sleep this long first; input still wakes the loop sooner.
    After(Duration),
}

/// The editor's redraw counters, and the mode that sets when it draws next.
#[derive(Clone, Debug)]
pub struct Cadence {
    continuous: bool,
    /// Frames drawn since startup.
    frames: u64,
    /// Frames drawn because something asked for one; the continuous mode
    /// counts every frame.
    demanded: u64,
    /// Times the loop went to sleep instead of drawing.
    waits: u64,
}

impl Cadence {
    /// A cadence with an explicit mode: `continuous` draws every frame,
    /// whatever the demand is.
    pub fn new(continuous: bool) -> Self {
        Self {
            continuous,
            frames: 0,
            demanded: 0,
            waits: 0,
        }
    }

    /// Whether every frame is drawn regardless of demand.
    pub fn continuous(&self) -> bool {
        self.continuous
    }

    /// Frames drawn since startup.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Frames drawn because something asked for one; the continuous mode
    /// counts every frame.
    pub fn demanded(&self) -> u64 {
        self.demanded
    }

    /// How many times the loop slept between frames.
    pub fn waits(&self) -> u64 {
        self.waits
    }

    /// Count the frame the loop just drew.
    pub fn record_frame(&mut self, demand: FrameDemand) {
        self.frames += 1;
        if self.continuous || demand.any() {
            self.demanded += 1;
        }
    }

    /// Count a sleep the loop took.
    pub fn record_wait(&mut self) {
        self.waits += 1;
    }

    /// Decide when to draw next.
    ///
    /// The loop draws at once when the cadence is continuous or
    /// [`FrameDemand::any`] reports a reason to draw, and sleeps for
    /// [`IDLE_POLL`] otherwise.
    pub fn decide(&self, demand: FrameDemand) -> FrameWake {
        if self.continuous || demand.any() {
            FrameWake::Immediate
        } else {
            FrameWake::After(IDLE_POLL)
        }
    }
}

impl Default for Cadence {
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
/// `previous` unchanged. A non-positive `previous` seeds the average from the
/// first frame's rate.
pub fn compute_smoothed_fps(previous: f32, delta_seconds: f32) -> f32 {
    if delta_seconds <= 0.0 {
        return previous;
    }
    let instantaneous_fps = 1.0 / delta_seconds;
    if previous > 0.0 {
        previous * (1.0 - FPS_SMOOTHING) + instantaneous_fps * FPS_SMOOTHING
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
        let expected = 50.0 * (1.0 - FPS_SMOOTHING) + 25.0 * FPS_SMOOTHING;
        assert!((smoothed_rate - expected).abs() < 1e-4);
        assert_eq!(compute_smoothed_fps(smoothed_rate, 0.0), smoothed_rate);
        assert_eq!(compute_smoothed_fps(smoothed_rate, -1.0), smoothed_rate);
    }

    #[test]
    fn a_continuous_cadence_always_draws_at_once() {
        let cadence = Cadence::new(true);
        assert_eq!(cadence.decide(FrameDemand::default()), FrameWake::Immediate);
    }

    #[test]
    fn each_urgent_reason_draws_at_once() {
        let cadence = Cadence::new(false);
        for demand in [
            FrameDemand {
                input: true,
                ..FrameDemand::default()
            },
            FrameDemand {
                scripted: true,
                ..FrameDemand::default()
            },
            FrameDemand {
                snapshot: true,
                ..FrameDemand::default()
            },
            FrameDemand {
                resized: true,
                ..FrameDemand::default()
            },
            FrameDemand {
                badge: true,
                ..FrameDemand::default()
            },
        ] {
            assert!(demand.any());
            assert_eq!(cadence.decide(demand), FrameWake::Immediate);
        }
    }

    #[test]
    fn a_repaint_request_draws_at_once() {
        let cadence = Cadence::new(false);
        let demand = FrameDemand {
            repaint_requested: true,
            ..FrameDemand::default()
        };
        assert_eq!(cadence.decide(demand), FrameWake::Immediate);
    }

    #[test]
    fn an_idle_editor_sleeps_for_the_poll_interval() {
        let cadence = Cadence::new(false);
        assert_eq!(
            cadence.decide(FrameDemand::default()),
            FrameWake::After(IDLE_POLL)
        );
    }

    #[test]
    fn something_moving_draws_at_once() {
        let demand = FrameDemand {
            animating: true,
            ..FrameDemand::default()
        };
        assert!(demand.any());
        let cadence = Cadence::new(false);
        assert_eq!(cadence.decide(demand), FrameWake::Immediate);
    }

    #[test]
    fn the_counters_separate_demanded_frames_from_idle_ones() {
        let mut cadence = Cadence::new(false);
        cadence.record_frame(FrameDemand {
            input: true,
            ..FrameDemand::default()
        });
        cadence.record_frame(FrameDemand::default());
        cadence.record_wait();
        assert_eq!(cadence.frames(), 2);
        assert_eq!(cadence.demanded(), 1);
        assert_eq!(cadence.waits(), 1);
    }
}
