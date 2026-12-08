//! The two halves of a loadable artifact's entry point, kept apart.
//!
//! # Responsibilities
//!
//! - Proves that a later generation's registration call runs the artifact's
//!   `register` and never its one-time `init`.
//! - Proves that a first load still runs both, registration then `init`.
//! - Proves that a registration that fails leaves `init` unrun, so a broken
//!   image cannot seed a world.

// Standard library
use std::sync::Mutex;

// External crates
use pill_engine::component_registry::{run_artifact_init, run_artifact_registration};
use pill_engine::Engine;

/// What the entry points called, in order, for the test that is running.
///
/// A `static` because the entry points take plain `fn` pointers, which cannot
/// capture a local. One test runs at a time: [`lock_tests`] serializes them,
/// because the log is shared.
static CALLS: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Held for a whole test, so two tests never write [`CALLS`] at once.
static TEST_LOCK: Mutex<()> = Mutex::new(());

/// Takes the one-test-at-a-time slot, after emptying the call log.
fn lock_tests() -> std::sync::MutexGuard<'static, ()> {
    let test_lock_guard = TEST_LOCK.lock().expect("the test lock is never poisoned");
    CALLS
        .lock()
        .expect("the call log is never poisoned")
        .clear();
    test_lock_guard
}

/// An artifact's registration half: what a reload repeats.
fn register(_engine: &mut Engine) -> u32 {
    CALLS
        .lock()
        .expect("the call log is never poisoned")
        .push("register");
    0
}

/// An artifact's one-time half: it seeds the world, and a reload never repeats
/// it.
fn init(_engine: &mut Engine) -> u32 {
    CALLS
        .lock()
        .expect("the call log is never poisoned")
        .push("init");
    0
}

/// A registration that reports failure.
fn register_failing(_engine: &mut Engine) -> u32 {
    CALLS
        .lock()
        .expect("the call log is never poisoned")
        .push("register");
    7
}

/// Empties the call log and takes it, so one test's calls cannot leak into the
/// next.
fn take_calls() -> Vec<&'static str> {
    let mut call_log_guard = CALLS.lock().expect("the call log is never poisoned");
    std::mem::take(&mut *call_log_guard)
}

#[test]
fn a_later_generation_registers_and_does_not_init() {
    let _serial_test_guard = lock_tests();
    let mut engine = Engine::new();
    let artifact_status = run_artifact_registration(&mut engine, register);
    assert_eq!(artifact_status, 0, "registration reports its own status");
    assert_eq!(
        take_calls(),
        vec!["register"],
        "a reload repeats registration and never the one-time init"
    );
}

#[test]
fn a_first_load_registers_and_then_inits() {
    let _serial_test_guard = lock_tests();
    let mut engine = Engine::new();
    let artifact_status = run_artifact_init(&mut engine, register, init);
    assert_eq!(artifact_status, 0);
    assert_eq!(
        take_calls(),
        vec!["register", "init"],
        "the registration runs before the one-time init"
    );
}

#[test]
fn a_failed_registration_skips_init() {
    let _serial_test_guard = lock_tests();
    let mut engine = Engine::new();
    let artifact_status = run_artifact_init(&mut engine, register_failing, init);
    assert_eq!(
        artifact_status, 7,
        "the artifact's own status is what the host sees"
    );
    assert_eq!(
        take_calls(),
        vec!["register"],
        "a world is not seeded on top of a failed registration"
    );
}
