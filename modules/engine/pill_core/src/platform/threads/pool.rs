//! The native thread pools: the cores split between the ECS pool and the job pool, `pill-job-N`.
//! # Responsibilities: size and build both pools once, start jobs, lower the job threads' priority.

// External crates
use rayon::{ThreadPool, ThreadPoolBuilder};

// Current crate
use crate::telemetry::telemetry_target;

/// Whether jobs run on the thread that takes their results.
pub(crate) const RUNS_INLINE: bool = false;

/// The job pool's size, once [`start`] or the first job has chosen it.
static JOB_THREADS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

/// Builds the ECS pool (Rayon's global one) and the job pool; a count of 0 takes the default.
/// Only the first call builds anything.
pub(crate) fn start(ecs_setting: usize, job_setting: usize) {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let (ecs_threads, job_threads) = thread_counts(core_count(), ecs_setting, job_setting);
        let _ = JOB_THREADS.set(job_threads);
        if let Err(error) = ThreadPoolBuilder::new()
            .num_threads(ecs_threads)
            .build_global()
        {
            crate::warn!(
                target: telemetry_target::SYSTEM,
                error = %error,
                ecs_threads = rayon::current_num_threads(),
                job_threads,
                "the ECS pool was already running; job threads come on top of its threads"
            );
        }
        job_pool();
    });
}

/// Threads for the ECS pool and for the job pool. By default a quarter of the cores, rounded up,
/// run jobs and the rest run the ECS; a setting other than 0 replaces its count.
fn thread_counts(cores: usize, ecs_setting: usize, job_setting: usize) -> (usize, usize) {
    let job_threads = match job_setting {
        0 => cores.div_ceil(4).max(1),
        count => count,
    };
    let ecs_threads = match ecs_setting {
        0 => cores.saturating_sub(job_threads).max(1),
        count => count,
    };
    (ecs_threads, job_threads)
}

fn core_count() -> usize {
    std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get)
}

/// Starts `run` on the pool, or hands it back to run inline when the pool did not start.
pub(crate) fn submit<F: FnOnce() + Send + 'static>(run: F) -> Option<F> {
    match job_pool() {
        Some(pool) => {
            pool.spawn_fifo(run);
            None
        }
        None => Some(run),
    }
}

/// How many threads run jobs; 1 when the pool did not start.
pub(crate) fn thread_count() -> usize {
    job_pool().map_or(1, ThreadPool::current_num_threads)
}

/// The job pool, built on first use, or `None` when it could not start.
fn job_pool() -> Option<&'static ThreadPool> {
    static POOL: std::sync::OnceLock<Option<ThreadPool>> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        let thread_count = *JOB_THREADS.get_or_init(|| thread_counts(core_count(), 0, 0).1);
        let built = ThreadPoolBuilder::new()
            .num_threads(thread_count)
            .thread_name(|index| format!("pill-job-{index}"))
            .start_handler(|_| lower_current_thread_priority())
            .build();
        match built {
            Ok(pool) => Some(pool),
            Err(error) => {
                crate::error!(
                    target: telemetry_target::SYSTEM,
                    error = %error,
                    "the job pool did not start; jobs run on the thread that takes their result"
                );
                None
            }
        }
    })
    .as_ref()
}

/// Moves the calling thread below the frame's scheduling priority. Failure leaves it as it was.
fn lower_current_thread_priority() {
    #[cfg(target_vendor = "apple")]
    {
        const QOS_CLASS_USER_INITIATED: u32 = 0x19;
        extern "C" {
            fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
        }
        // SAFETY: changes only the calling thread's scheduling class.
        unsafe {
            pthread_set_qos_class_self_np(QOS_CLASS_USER_INITIATED, 0);
        }
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        const PRIO_PROCESS: i32 = 0;
        extern "C" {
            fn setpriority(which: i32, who: u32, priority: i32) -> i32;
        }
        // SAFETY: with `who` 0, Linux changes only the calling thread's nice value.
        unsafe {
            setpriority(PRIO_PROCESS, 0, 10);
        }
    }
    #[cfg(windows)]
    {
        const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentThread() -> *mut std::ffi::c_void;
            fn SetThreadPriority(thread: *mut std::ffi::c_void, priority: i32) -> i32;
        }
        // SAFETY: the pseudo handle names the calling thread and needs no closing.
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::thread_counts;

    #[test]
    fn thread_counts_settings_zero_take_quarter_for_jobs_rest_for_ecs() {
        #[rustfmt::skip]
        let cases = [
            ((1,  0, 0), (1, 1)),
            ((2,  0, 0), (1, 1)),
            ((4,  0, 0), (3, 1)),
            ((10, 0, 0), (7, 3)),
            ((16, 0, 0), (12, 4)),
        ];
        for ((cores, ecs_setting, job_setting), counts) in cases {
            assert_eq!(
                thread_counts(cores, ecs_setting, job_setting),
                counts,
                "{cores} cores"
            );
        }
    }

    #[test]
    fn thread_counts_settings_set_replace_their_count_ecs_takes_rest_of_jobs() {
        #[rustfmt::skip]
        let cases = [
            ((10, 5, 5), (5, 5)),
            ((10, 0, 5), (5, 5)),
            ((10, 8, 0), (8, 3)),
            ((10, 12, 12), (12, 12)),
        ];
        for ((cores, ecs_setting, job_setting), counts) in cases {
            assert_eq!(
                thread_counts(cores, ecs_setting, job_setting),
                counts,
                "{ecs_setting}/{job_setting}"
            );
        }
    }
}
