//! The engine's one background job pool: modules hand it off-frame work, never start threads.
//! # Responsibilities: run jobs below frame priority, return results and panics, run inline.

// Standard library
use std::any::Any;
use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

// Current crate
use crate::platform::threads;
use crate::platform::Instant;
use crate::profiling::ScopeName;

/// Whether jobs run on the thread that takes their results, so that long work has to be sliced.
pub const RUN_INLINE: bool = threads::RUNS_INLINE;

/// How long the inline work of one frame may take, all its callers together.
const INLINE_TIME_BUDGET: Duration = Duration::from_millis(4);

static INLINE_FRAME: Mutex<InlineFrame> = Mutex::new(InlineFrame::new());

/// The inline work of the current frame: its time, `None` before any ran, and the callers that
/// found no time, longest-waiting first, each with the last frame it asked in.
struct InlineFrame {
    number: u64,
    spent: Option<Duration>,
    waiting: VecDeque<(u64, u64)>,
}

impl InlineFrame {
    const fn new() -> Self {
        Self {
            number: 0,
            spent: None,
            waiting: VecDeque::new(),
        }
    }

    fn lock() -> MutexGuard<'static, Self> {
        INLINE_FRAME
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Starts the next frame. A caller that did not ask in the last one loses its place.
    fn begin(&mut self) {
        let last = self.number;
        self.waiting.retain(|&(_, asked)| asked == last);
        self.number += 1;
        self.spent = None;
    }

    /// Whether `caller` may run its next piece of work. The frame's first always runs, however
    /// long it takes, and belongs to the longest-waiting caller.
    fn may_run(&mut self, caller: u64) -> bool {
        let may_run = match self.spent {
            Some(spent) => spent < INLINE_TIME_BUDGET,
            None => self
                .waiting
                .front()
                .is_none_or(|&(first, _)| first == caller),
        };
        let place = self.waiting.iter().position(|&(id, _)| id == caller);
        match (may_run, place) {
            (true, Some(place)) => drop(self.waiting.remove(place)),
            (true, None) => {}
            (false, Some(place)) => self.waiting[place].1 = self.number,
            (false, None) => self.waiting.push_back((caller, self.number)),
        }
        may_run
    }

    fn charge(&mut self, took: Duration) {
        self.spent = Some(self.spent.unwrap_or_default() + took);
    }
}

/// Gives inline work a new frame's time. The engine calls it as each frame starts.
pub fn begin_frame() {
    InlineFrame::lock().begin();
}

/// One caller's share of the frame's time for inline work. Where pool threads run the jobs it
/// may always run and nothing is charged.
#[derive(Clone, Copy, Debug)]
pub struct InlineTurn(u64);

impl Default for InlineTurn {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

impl InlineTurn {
    /// Whether the caller may run its next piece of work this frame. Ask only with work to run:
    /// a caller that is refused goes first in the next frame.
    pub fn may_run(self) -> bool {
        !threads::RUNS_INLINE || InlineFrame::lock().may_run(self.0)
    }

    /// Counts work the caller ran itself, outside a [`Job`].
    pub fn charge(self, took: Duration) {
        if threads::RUNS_INLINE {
            InlineFrame::lock().charge(took);
        }
    }
}

/// A job's result, as the pool thread and the handle both see it.
enum Slot<T> {
    Queued,
    Cancelled,
    Running,
    Done(Result<T, String>),
    Taken,
}

struct Shared<T> {
    slot: Mutex<Slot<T>>,
    done: AtomicBool,
    finished: Condvar,
}

impl<T> Shared<T> {
    fn lock(&self) -> MutexGuard<'_, Slot<T>> {
        self.slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// A handle to one background job. Dropping it before the job starts means the job never runs.
pub struct Job<T> {
    shared: Arc<Shared<T>>,
    inline: Mutex<Option<InlineWork>>,
}

/// A job's work, kept on its handle where there are no pool threads and run when it is taken.
type InlineWork = Box<dyn FnOnce() + Send>;

impl<T: Send + 'static> Job<T> {
    /// Whether the job ended, with a value or a panic.
    pub fn is_finished(&self) -> bool {
        !self.is_inline() && self.shared.done.load(Ordering::Acquire)
    }

    /// The job's result once it ended, without waiting; inline, runs the job first.
    /// A panic in the job comes back as `Err("panicked: <message>")`.
    pub fn try_take(&mut self) -> Option<Result<T, String>> {
        self.run_inline();
        let mut slot = self.shared.lock();
        match std::mem::replace(&mut *slot, Slot::Taken) {
            Slot::Done(result) => Some(result),
            other => {
                *slot = other;
                None
            }
        }
    }

    /// Blocks until the job ended and returns its result.
    pub fn wait(mut self) -> Result<T, String> {
        self.run_inline();
        let mut slot = self.shared.lock();
        loop {
            match std::mem::replace(&mut *slot, Slot::Taken) {
                Slot::Done(result) => return result,
                Slot::Taken => return Err("the job's result was already taken".to_owned()),
                other => *slot = other,
            }
            slot = self
                .shared
                .finished
                .wait(slot)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    fn is_inline(&self) -> bool {
        self.inline
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some()
    }

    fn run_inline(&mut self) {
        let run = self
            .inline
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(run) = run {
            let started = Instant::now();
            run();
            InlineFrame::lock().charge(started.elapsed());
        }
    }
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        let mut slot = self.shared.lock();
        if matches!(*slot, Slot::Queued) {
            *slot = Slot::Cancelled;
        }
    }
}

/// Runs `work` on the background pool and returns its handle.
/// `name` labels the job's profiler zone; inline, the work runs when its result is taken.
pub fn spawn<T: Send + 'static>(
    name: &'static str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Job<T> {
    let shared = Arc::new(Shared {
        slot: Mutex::new(Slot::Queued),
        done: AtomicBool::new(false),
        finished: Condvar::new(),
    });
    let job_shared = Arc::clone(&shared);
    let run = move || {
        {
            let mut slot = job_shared.lock();
            if !matches!(*slot, Slot::Queued) {
                return;
            }
            *slot = Slot::Running;
        }
        let result = {
            let _zone = crate::profile_scope!(name = ScopeName::from_static_label(name));
            catch_unwind(AssertUnwindSafe(work)).map_err(|payload| panic_text(payload.as_ref()))
        };
        *job_shared.lock() = Slot::Done(result);
        job_shared.done.store(true, Ordering::Release);
        job_shared.finished.notify_all();
    };
    let inline = threads::submit(run).map(|run| Box::new(run) as InlineWork);
    Job {
        shared,
        inline: Mutex::new(inline),
    }
}

/// Runs `work` on the background pool with no handle; inline, runs it now. A panic is logged.
pub fn spawn_detached(name: &'static str, work: impl FnOnce() + Send + 'static) {
    let run = move || {
        let _zone = crate::profile_scope!(name = ScopeName::from_static_label(name));
        if let Err(payload) = catch_unwind(AssertUnwindSafe(work)) {
            crate::error!(
                target: crate::telemetry::telemetry_target::SYSTEM,
                job = name,
                reason = panic_text(payload.as_ref()).as_str(),
                "a detached job failed"
            );
        }
    };
    if let Some(run) = threads::submit(run) {
        run();
    }
}

/// How many threads run jobs; 1 where jobs run inline.
pub fn thread_count() -> usize {
    threads::thread_count()
}

/// The text of a panic payload, as `panicked: <message>`.
pub fn panic_text(payload: &(dyn Any + Send)) -> String {
    let message = payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "no message".to_owned());
    format!("panicked: {message}")
}

/// Jobs of one kind whose results are taken in the order they finish.
pub struct JobSet<T> {
    jobs: VecDeque<Job<T>>,
    turn: InlineTurn,
}

impl<T> Default for JobSet<T> {
    fn default() -> Self {
        Self {
            jobs: VecDeque::new(),
            turn: InlineTurn::default(),
        }
    }
}

impl<T: Send + 'static> JobSet<T> {
    /// Runs `work` on the background pool as one more job of this set.
    pub fn spawn(&mut self, name: &'static str, work: impl FnOnce() -> T + Send + 'static) {
        self.jobs.push_back(spawn(name, work));
    }

    /// The results of every job that ended. Inline, runs queued jobs while the
    /// frame has time for them ([`begin_frame`]).
    pub fn take_finished(&mut self) -> Vec<Result<T, String>> {
        let mut results = Vec::new();
        let mut index = 0;
        while index < self.jobs.len() {
            let job = &mut self.jobs[index];
            if job.is_inline() && !self.turn.may_run() {
                break;
            }
            if job.is_inline() || job.is_finished() {
                if let Some(result) = job.try_take() {
                    results.push(result);
                }
                self.jobs.remove(index);
            } else {
                index += 1;
            }
        }
        results
    }

    /// How many jobs have not been taken yet.
    pub fn len(&self) -> usize {
        self.jobs.len()
    }

    /// Whether every job has been taken.
    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }
}

#[cfg(test)]
mod tests {
    // Standard library
    use std::sync::atomic::AtomicUsize;
    use std::thread;
    use std::time::Duration;

    // Current crate
    use super::*;

    fn take_within(job: &mut Job<String>, limit: Duration) -> Result<String, String> {
        let started = Instant::now();
        loop {
            if let Some(result) = job.try_take() {
                return result;
            }
            assert!(started.elapsed() < limit, "the job did not end in time");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn spawn_try_take_returns_value() {
        let mut job = spawn("test value", || "done".to_owned());

        assert_eq!(
            take_within(&mut job, Duration::from_secs(10)),
            Ok("done".to_owned())
        );
        assert!(job.try_take().is_none());
    }

    #[test]
    fn work_panics_err_next_job_runs() {
        let mut failing = spawn("test panic", || -> String { panic!("bad input") });
        let failed = take_within(&mut failing, Duration::from_secs(10));
        let next = spawn("test after panic", || "ran".to_owned()).wait();

        assert_eq!(failed, Err("panicked: bad input".to_owned()));
        assert_eq!(next, Ok("ran".to_owned()));
    }

    #[test]
    fn job_dropped_before_start_never_runs() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let blockers: Vec<Job<()>> = (0..thread_count())
            .map(|_| {
                let gate = Arc::clone(&gate);
                spawn("test blocker", move || {
                    let (open, opened) = &*gate;
                    let mut open = open.lock().unwrap();
                    while !*open {
                        open = opened.wait(open).unwrap();
                    }
                })
            })
            .collect();
        let ran = Arc::new(AtomicUsize::new(0));
        let job_ran = Arc::clone(&ran);
        drop(spawn("test dropped", move || {
            job_ran.fetch_add(1, Ordering::SeqCst);
        }));
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        for blocker in blockers {
            blocker.wait().unwrap();
        }
        spawn("test flush", || ()).wait().unwrap();

        assert_eq!(ran.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn pool_threads_named_pill_job() {
        let name = spawn("test name", || thread::current().name().map(str::to_owned)).wait();

        assert!(
            matches!(&name, Ok(Some(name)) if name.starts_with("pill-job-")),
            "{name:?}"
        );
    }

    #[test]
    fn inline_frame_first_work_always_runs_then_the_budget_is_shared() {
        let mut frame = InlineFrame::new();
        assert!(frame.may_run(1));
        frame.charge(INLINE_TIME_BUDGET / 2);
        assert!(frame.may_run(2));
        frame.charge(INLINE_TIME_BUDGET / 2);
        assert!(!frame.may_run(1));
    }

    #[test]
    fn inline_frame_three_long_callers_take_turns() {
        let mut frame = InlineFrame::new();
        let mut ran = Vec::new();
        for _ in 0..6 {
            frame.begin();
            for caller in [1, 2, 3] {
                if frame.may_run(caller) {
                    frame.charge(INLINE_TIME_BUDGET * 2);
                    ran.push(caller);
                }
            }
        }
        assert_eq!(ran, [1, 2, 3, 1, 2, 3]);
    }

    #[test]
    fn inline_frame_waiting_caller_gone_holds_up_one_frame() {
        let mut frame = InlineFrame::new();
        frame.charge(INLINE_TIME_BUDGET);
        assert!(!frame.may_run(1));
        frame.begin();
        assert!(!frame.may_run(2));
        frame.begin();
        assert!(frame.may_run(2));
    }

    #[test]
    fn job_set_three_jobs_take_finished_returns_three() {
        let mut set = JobSet::default();
        for index in 0..3 {
            set.spawn("test set", move || index);
        }
        let started = Instant::now();
        let mut results = Vec::new();
        while results.len() < 3 {
            results.extend(set.take_finished());
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "the jobs did not end in time"
            );
            thread::sleep(Duration::from_millis(1));
        }
        results.sort_by_key(|result| *result.as_ref().unwrap());

        assert_eq!(results, vec![Ok(0), Ok(1), Ok(2)]);
        assert!(set.is_empty());
    }
}
