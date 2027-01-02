//! The engine's one background job pool: modules hand it off-frame work, never start threads.
//! # Responsibilities: run jobs below frame priority, return results and panics, run inline.

// Standard library
use std::any::Any;
use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

// Current crate
use crate::platform::threads;
use crate::platform::Instant;
use crate::profiling::ScopeName;

/// How long one [`JobSet::take_finished`] may run inline jobs where there are no pool threads.
const INLINE_TIME_BUDGET: Duration = Duration::from_millis(4);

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
            run();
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
/// `name` labels the job's profiler scope; inline, the work runs when its result is taken.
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
            let _scope = crate::profile_scope!(name = ScopeName::from_static_label(name));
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
        let _scope = crate::profile_scope!(name = ScopeName::from_static_label(name));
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
}

impl<T> Default for JobSet<T> {
    fn default() -> Self {
        Self {
            jobs: VecDeque::new(),
        }
    }
}

impl<T: Send + 'static> JobSet<T> {
    /// Runs `work` on the background pool as one more job of this set.
    pub fn spawn(&mut self, name: &'static str, work: impl FnOnce() -> T + Send + 'static) {
        self.jobs.push_back(spawn(name, work));
    }

    /// The results of every job that ended. Inline, runs queued jobs for 4 ms, at least one.
    pub fn take_finished(&mut self) -> Vec<Result<T, String>> {
        let mut results = Vec::new();
        let started = Instant::now();
        let mut index = 0;
        while index < self.jobs.len() {
            let job = &mut self.jobs[index];
            if job.is_inline() && !results.is_empty() && started.elapsed() >= INLINE_TIME_BUDGET {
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
