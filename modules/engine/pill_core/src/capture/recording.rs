//! Per-thread capture recording and frame-value assembly.
//!
//! # Responsibilities
//!
//! - Keep one buffer per recording thread, keyed by metric id, behind a short
//!   thread-local lock instead of a process-wide lock.
//! - Drain every thread buffer once per frame into one [`FrameValues`] value,
//!   applying gauge last-value/change-only rules.
//! - Place explicit-frame values into future or late buckets so a late GPU
//!   timing reaches the frame it measured.
//! - Switch recording on only while a capture sink is open.
//!
//! # Design
//!
//! The hot path is a thread-local `Arc<Mutex<Vec<RecordedValue>>>`: an
//! unlabelled value pushes a small record (metric id, kind, value, frame) with
//! no string allocation and no process-wide contention. The thread registers a
//! weak reference to its buffer, so taking a frame drains every live thread
//! once. Values recorded for the current frame become that frame's values;
//! values recorded for an earlier frame become `late_values`; values recorded
//! for a later frame wait in a future bucket.

// Standard library
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

// Current crate
use super::metric::MetricType;

// =============================================================================
// Types
// =============================================================================

/// One metric value recorded for one frame.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameValue {
    /// The metric's process-wide id.
    pub metric_id: u32,
    /// The label value, when the metric is labelled.
    pub label: Option<String>,
    /// The recorded number.
    pub value: f64,
}

/// The values gathered for one frame, plus values that arrived late for older
/// frames.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrameValues {
    /// The frame these values belong to.
    pub frame: u64,
    /// Histogram samples and changed gauges for this frame.
    pub values: Vec<FrameValue>,
    /// Late values keyed by the earlier frame they measured.
    pub late_values: BTreeMap<u64, Vec<FrameValue>>,
}

#[derive(Debug, Clone)]
struct RecordedValue {
    metric_id: u32,
    metric_type: MetricType,
    label: Option<String>,
    value: f64,
    target_frame: u64,
}

#[derive(Default)]
struct FrameAssembly {
    future_values: BTreeMap<u64, Vec<RecordedValue>>,
    last_gauge_values: HashMap<(u32, Option<String>), f64>,
}

static CAPTURE_RECORDING_ACTIVE: AtomicBool = AtomicBool::new(false);
static FRAME_ASSEMBLY: OnceLock<Mutex<FrameAssembly>> = OnceLock::new();
type ThreadBufferRegistry = Vec<Weak<Mutex<Vec<RecordedValue>>>>;
static THREAD_BUFFERS: OnceLock<Mutex<ThreadBufferRegistry>> = OnceLock::new();
static RETIRED_VALUES: OnceLock<Mutex<Vec<RecordedValue>>> = OnceLock::new();

/// Hands a finished thread's remaining values to the next drain.
struct ThreadRecordingHandle(RefCell<Option<Arc<Mutex<Vec<RecordedValue>>>>>);

impl Drop for ThreadRecordingHandle {
    fn drop(&mut self) {
        if let Some(buffer) = self.0.borrow_mut().take() {
            let mut values = buffer
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if values.is_empty() {
                return;
            }
            retired_values().append(&mut values);
        }
    }
}

thread_local! {
    static THREAD_BUFFER: ThreadRecordingHandle =
        const { ThreadRecordingHandle(RefCell::new(None)) };
}

pub(crate) use super::frame_index;

fn assembly() -> MutexGuard<'static, FrameAssembly> {
    FRAME_ASSEMBLY
        .get_or_init(|| Mutex::new(FrameAssembly::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn thread_registry() -> MutexGuard<'static, ThreadBufferRegistry> {
    THREAD_BUFFERS
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn retired_values() -> MutexGuard<'static, Vec<RecordedValue>> {
    RETIRED_VALUES
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Whether capture recording is on.
pub fn is_capture_recording_active() -> bool {
    CAPTURE_RECORDING_ACTIVE.load(Ordering::Relaxed)
}

/// Turns capture recording on or off.
///
/// A capture sink calls this when it opens and closes. Turning it off drains
/// and drops the thread buffers so a later capture starts fresh.
pub fn set_capture_recording_active(active: bool) {
    CAPTURE_RECORDING_ACTIVE.store(active, Ordering::Relaxed);
    if !active {
        let _ = drain_thread_buffers();
    }
}

/// Starts a fresh capture session with no buffered values or gauge baseline.
pub(crate) fn reset_capture_session() {
    let _ = drain_thread_buffers();
    let mut frame_assembly = assembly();
    frame_assembly.future_values.clear();
    frame_assembly.last_gauge_values.clear();
}

/// Records one value against its metric id.
pub(crate) fn record_metric_value(
    metric_id: u32,
    metric_type: MetricType,
    label: Option<String>,
    value: f64,
    target_frame: Option<u64>,
) {
    if !is_capture_recording_active() {
        return;
    }
    let arrival_frame = frame_index();
    let target_frame = target_frame.unwrap_or(arrival_frame);
    let buffer = thread_buffer();
    let mut values = buffer
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    values.push(RecordedValue {
        metric_id,
        metric_type,
        label,
        value,
        target_frame,
    });
}

fn thread_buffer() -> Arc<Mutex<Vec<RecordedValue>>> {
    THREAD_BUFFER.with(|handle| {
        if let Some(buffer) = handle.0.borrow().as_ref() {
            return Arc::clone(buffer);
        }
        let buffer = Arc::new(Mutex::new(Vec::new()));
        thread_registry().push(Arc::downgrade(&buffer));
        *handle.0.borrow_mut() = Some(Arc::clone(&buffer));
        buffer
    })
}

fn drain_thread_buffers() -> Vec<RecordedValue> {
    let mut drained = std::mem::take(&mut *retired_values());
    let mut registry = thread_registry();
    registry.retain(|weak_buffer| {
        let Some(buffer) = weak_buffer.upgrade() else {
            return false;
        };
        let mut values = buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        drained.append(&mut values);
        true
    });
    drained
}

/// Takes the current frame's values and any late or future values ready now.
///
/// Every live thread's buffer is drained once. Values targeting the current
/// frame become its histogram samples and changed gauges; values targeting an
/// earlier frame are returned under [`FrameValues::late_values`]; values
/// targeting a later frame wait until that frame is taken.
pub fn take_frame_values() -> FrameValues {
    // Step 1: Drain every thread's buffer and group the records by frame.
    let current_frame = frame_index();
    let drained = drain_thread_buffers();
    let mut frame_assembly = assembly();
    let mut by_target: BTreeMap<u64, Vec<RecordedValue>> = BTreeMap::new();
    for value in drained {
        by_target.entry(value.target_frame).or_default().push(value);
    }
    if let Some(future_for_current) = frame_assembly.future_values.remove(&current_frame) {
        by_target
            .entry(current_frame)
            .or_default()
            .extend(future_for_current);
    }

    // Step 2: Sort records into this frame, older frames and future frames.
    let current_values = by_target.remove(&current_frame).unwrap_or_default();
    let mut late_values: BTreeMap<u64, Vec<FrameValue>> = BTreeMap::new();
    for (target_frame, recorded_values) in by_target {
        if target_frame < current_frame {
            late_values.insert(
                target_frame,
                recorded_values.into_iter().map(to_frame_value).collect(),
            );
        } else {
            frame_assembly
                .future_values
                .entry(target_frame)
                .or_default()
                .extend(recorded_values);
        }
    }

    // Step 3: Keep every histogram sample and each changed gauge's final value.
    let mut values = Vec::new();
    let mut gauges: BTreeMap<(u32, Option<String>), f64> = BTreeMap::new();
    for recorded in current_values {
        match recorded.metric_type {
            MetricType::Histogram => values.push(to_frame_value(recorded)),
            MetricType::Gauge => {
                gauges.insert((recorded.metric_id, recorded.label), recorded.value);
            }
        }
    }
    for ((metric_id, label), value) in gauges {
        let key = (metric_id, label.clone());
        let changed = frame_assembly
            .last_gauge_values
            .get(&key)
            .is_none_or(|previous| previous.to_bits() != value.to_bits());
        if changed {
            frame_assembly.last_gauge_values.insert(key, value);
            values.push(FrameValue {
                metric_id,
                label,
                value,
            });
        }
    }

    FrameValues {
        frame: current_frame,
        values,
        late_values,
    }
}

fn to_frame_value(recorded: RecordedValue) -> FrameValue {
    FrameValue {
        metric_id: recorded.metric_id,
        label: recorded.label,
        value: recorded.value,
    }
}

/// Clears the recording buffers and frame assembly state for a test.
#[cfg(test)]
pub(crate) fn clear_for_test() {
    let _ = drain_thread_buffers();
    let mut frame_assembly = assembly();
    frame_assembly.future_values.clear();
    frame_assembly.last_gauge_values.clear();
}
