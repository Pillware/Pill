//! Bounds a frame's GPU wait: Metal's acquire has no timeout, so the gate waits before it instead.
//! # Responsibilities: wait for the oldest frame in flight until the deadline, skip the draw when late

// Standard library
use std::collections::VecDeque;
use std::time::Duration;

// External crates
use pill_core::info;
use pill_core::platform::Instant;
use pill_core::telemetry::telemetry_target;

/// The period a surface assumes until the frontend names its display's.
const DEFAULT_FRAME_PERIOD: Duration = Duration::from_nanos(16_666_667);

/// How often the skipped draws are reported, at most.
const SKIP_REPORT_INTERVAL: Duration = Duration::from_secs(3);

/// The time from one submitted surface frame to the next: what the display shows.
const FRAME_INTERVAL_METRIC: &str = "renderer.frame_interval_ms";

/// Frames a surface may have on the GPU while the CPU records the next one.
pub(crate) const FRAMES_IN_FLIGHT: usize = 2;

/// One surface's frames in flight and the deadline its next frame has.
pub(crate) struct FrameGate {
    period: Duration,
    in_flight: VecDeque<wgpu::SubmissionIndex>,
    previous_frame_end: Option<Instant>,
    previous_submitted_at: Option<Instant>,
    record_time: Duration,
    gate_passed_at: Option<Instant>,
    skipped_draws: u32,
    skips_reported_at: Option<Instant>,
}

impl Default for FrameGate {
    fn default() -> Self {
        Self {
            period: DEFAULT_FRAME_PERIOD,
            in_flight: VecDeque::with_capacity(FRAMES_IN_FLIGHT),
            previous_frame_end: None,
            previous_submitted_at: None,
            record_time: Duration::ZERO,
            gate_passed_at: None,
            skipped_draws: 0,
            skips_reported_at: None,
        }
    }
}

impl FrameGate {
    /// Sets the display period the deadline is measured in.
    pub(crate) fn set_period(&mut self, period: Duration) {
        if !period.is_zero() {
            self.period = period;
        }
    }

    /// Once [`FRAMES_IN_FLIGHT`] are on the GPU, waits for the oldest until last end + period -
    /// last record time; `false` when it is still running then, and the caller skips the draw.
    pub(crate) fn wait(&mut self, device: &wgpu::Device) -> bool {
        let now = Instant::now();
        if self.in_flight.len() >= FRAMES_IN_FLIGHT {
            let oldest = self.in_flight[0].clone();
            let deadline = self.previous_frame_end.unwrap_or(now) + self.period;
            let remaining = deadline
                .saturating_duration_since(now)
                .saturating_sub(self.record_time);
            let waited = device.poll(wgpu::PollType::Wait {
                submission_index: Some(oldest),
                timeout: Some(remaining),
            });
            if let Err(wgpu::PollError::Timeout) = waited {
                self.skip();
                return false;
            }
            self.in_flight.pop_front();
        }
        self.gate_passed_at = Some(Instant::now());
        true
    }

    /// Records a submitted frame, `None` where the backend cannot wait on one.
    pub(crate) fn submitted(&mut self, submission: Option<wgpu::SubmissionIndex>) {
        let now = Instant::now();
        if let Some(gate_passed_at) = self.gate_passed_at.take() {
            self.record_time = now.saturating_duration_since(gate_passed_at);
        }
        if let Some(previous) = self.previous_submitted_at.replace(now) {
            let interval = now.saturating_duration_since(previous);
            pill_engine::record_histogram(FRAME_INTERVAL_METRIC, interval.as_secs_f64() * 1000.0);
        }
        self.previous_frame_end = Some(now);
        self.in_flight.extend(submission);
        self.report_skips(now);
    }

    fn skip(&mut self) {
        let now = Instant::now();
        self.previous_frame_end = Some(now);
        self.skipped_draws += 1;
        self.report_skips(now);
    }

    /// Logs the draws skipped since the last line: the first skip at once,
    /// later ones at most once per interval.
    fn report_skips(&mut self, now: Instant) {
        if self.skipped_draws == 0
            || self.skips_reported_at.is_some_and(|reported_at| {
                now.saturating_duration_since(reported_at) < SKIP_REPORT_INTERVAL
            })
        {
            return;
        }
        info!(
            target: telemetry_target::RENDERING,
            skipped_draws = self.skipped_draws,
            period_ms = %format_args!("{:.1}", self.period.as_secs_f64() * 1000.0),
            "GPU behind"
        );
        self.skipped_draws = 0;
        self.skips_reported_at = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::gpu::windowless_device;

    fn submit_empty(queue: &wgpu::Queue) -> Option<wgpu::SubmissionIndex> {
        queue.submit(std::iter::empty())
    }

    #[test]
    fn wait_one_frame_in_flight_passes_without_polling() {
        let Some((device, queue)) = windowless_device() else {
            return;
        };
        let mut gate = FrameGate::default();
        gate.set_period(Duration::from_nanos(1));
        assert!(gate.wait(&device));
        gate.submitted(submit_empty(&queue));
        assert!(gate.wait(&device));
        assert_eq!(gate.in_flight.len(), 1);
    }

    #[test]
    fn wait_frames_in_flight_full_oldest_done_passes_and_frees_one() {
        let Some((device, queue)) = windowless_device() else {
            return;
        };
        let mut gate = FrameGate::default();
        // A busy machine can take longer than one display period to finish even
        // an empty submission.
        gate.set_period(Duration::from_secs(30));
        for _ in 0..FRAMES_IN_FLIGHT {
            assert!(gate.wait(&device));
            gate.submitted(submit_empty(&queue));
        }
        assert_eq!(gate.in_flight.len(), FRAMES_IN_FLIGHT);
        assert!(gate.wait(&device));
        assert_eq!(gate.in_flight.len(), FRAMES_IN_FLIGHT - 1);
    }

    #[test]
    fn submitted_none_nothing_to_wait_on() {
        let Some((device, _queue)) = windowless_device() else {
            return;
        };
        let mut gate = FrameGate::default();
        for _ in 0..=FRAMES_IN_FLIGHT {
            assert!(gate.wait(&device));
            gate.submitted(None);
        }
        assert!(gate.in_flight.is_empty());
    }
}
