//! The job runner where there are no threads (the web, the embedded device): jobs run inline.
//! # Responsibilities: hand each job back to the caller, which runs it when its result is taken.

/// Hands `run` back; the caller runs it when its result is taken.
pub(crate) fn submit<F: FnOnce() + Send + 'static>(run: F) -> Option<F> {
    Some(run)
}

/// Jobs run on the calling thread only.
pub(crate) fn thread_count() -> usize {
    1
}
