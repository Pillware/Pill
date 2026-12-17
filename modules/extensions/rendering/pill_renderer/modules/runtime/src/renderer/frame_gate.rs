//! Bounds a frame's GPU wait: Metal's acquire has no timeout, so the gate waits before it instead.
//! # Responsibilities: wait for the previous frame until the deadline, skip the draw when late

// Standard library
use std::time::Duration;

// External crates
use pill_core::info;
use pill_core::platform::Instant;
use pill_core::telemetry::telemetry_target;

/// The period a surface assumes until the frontend names its display's.
const DEFAULT_FRAME_PERIOD: Duration = Duration::from_nanos(16_666_667);

/// How often the skipped draws are reported, at most.
const SKIP_REPORT_INTERVAL: Duration = Duration::from_secs(3);

/// One surface's frames in flight and the deadline its next frame has.
pub(crate) struct FrameGate {
    period: Duration,
    previous_submission: Option<wgpu::SubmissionIndex>,
    previous_frame_end: Option<Instant>,
    record_time: Duration,
    gate_passed_at: Option<Instant>,
    skipped_draws: u32,
    skips_reported_at: Option<Instant>,
}

impl Default for FrameGate {
    fn default() -> Self {
        Self {
            period: DEFAULT_FRAME_PERIOD,
            previous_submission: None,
            previous_frame_end: None,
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

    /// Waits for the previous frame until its end plus one period, less the last record time.
    /// Returns `false` when that frame is still on the GPU then; the caller skips this draw.
    pub(crate) fn wait(&mut self, device: &wgpu::Device) -> bool {
        let now = Instant::now();
        if let Some(previous) = self.previous_submission.clone() {
            let deadline = self.previous_frame_end.unwrap_or(now) + self.period;
            let remaining = deadline
                .saturating_duration_since(now)
                .saturating_sub(self.record_time);
            let waited = device.poll(wgpu::PollType::Wait {
                submission_index: Some(previous),
                timeout: Some(remaining),
            });
            if let Err(wgpu::PollError::Timeout) = waited {
                self.skip();
                return false;
            }
            self.previous_submission = None;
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
        self.previous_frame_end = Some(now);
        self.previous_submission = submission;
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
