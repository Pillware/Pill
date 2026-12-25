//! The job runner where there are no threads (the web, the embedded device): jobs run inline.
//! # Responsibilities: hand each job back to the caller, which runs it when its result is taken.

/// Hands `run` back; the caller runs it when its result is taken.
pub(crate) fn submit<F: FnOnce() + Send + 'static>(run: F) -> Option<F> {
    Some(run)
}

/// Builds nothing: Rayon runs on the calling thread here, or on the pool the device's frontend built.
pub(crate) fn start(_ecs_setting: usize, _job_setting: usize) {}

/// Jobs run on the calling thread only.
pub(crate) fn thread_count() -> usize {
    1
}
