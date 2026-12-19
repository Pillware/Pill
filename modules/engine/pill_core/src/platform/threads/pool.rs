//! The native job pool: one thread per core but the frame's, named `pill-job-N`, low priority.
//! # Responsibilities: build the pool once, start jobs on it, lower its threads' priority.

// External crates
use rayon::{ThreadPool, ThreadPoolBuilder};

// Current crate
use crate::telemetry::telemetry_target;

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
        // One thread per core but the frame's: the frame thread and the rayon frame pool keep
        // their cores, and these threads only take what is left at the lower priority.
        let thread_count = std::thread::available_parallelism()
            .map_or(1, |count| count.get().saturating_sub(1))
            .max(1);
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
