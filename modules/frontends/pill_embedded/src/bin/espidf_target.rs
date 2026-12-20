//! The ESP-IDF binary: the entry point, the worker pool, the frame pacing, the
//! heap probe and the float cost measurement.
//!
//! # Responsibilities
//!
//! - Own the process. With its `binstart` feature, `esp-idf-sys` supplies an
//!   `app_main` with C linkage that the ESP-IDF runtime calls, and that
//!   `app_main` calls this binary's `main`.
//! - Supply the five pieces the run needs: the entry point, a Rayon pool with
//!   one worker, the frame pacing, the free-heap query and the measured cost of
//!   a float operation.
//!
//! # Design
//!
//! `main` first calls `link_patches`. That keeps the two ESP-IDF patches that
//! `esp-idf-sys` writes in Rust (`atexit` and `lstat`) in the image, so the
//! linker does not drop them. When `main` returns, the process ends and the
//! embedded device restarts. So a failed run prints its report to the console and then
//! sleeps forever instead of returning.
//!
//! Everything else is a [`pill_embedded::Sdk`] implementation that the shared
//! run calls. A second SDK would add a sibling binary with its own feature, and
//! nothing in this file would change.
//!
//! The pacing is the one piece that holds a policy. ESP-IDF has no event loop
//! to set the frame rate, so this binary decides how long a frame may take.
//! `MINIMUM_YIELD_MICROSECONDS` explains why its sleep never goes below one
//! tick.

// Standard library
use std::hint::black_box;
use std::thread;
use std::time::Duration;

// External crates
use pill_core::telemetry::telemetry_target;
use pill_embedded::Sdk;

// =============================================================================
// Constants
// =============================================================================

/// The frame budget in microseconds: 60 frames a second.
const FRAME_BUDGET_MICROSECONDS: u64 = 16_667;

/// The shortest pacing sleep, in microseconds: one FreeRTOS tick, worked out
/// from the tick rate the SDK config sets (1000 Hz, so 1 ms).
///
/// A frame that used its whole budget still sleeps this long, because the sleep
/// is what lets the main task yield. Without it the idle task never runs, and
/// the task watchdog resets the embedded device.
///
/// A shorter sleep does not help. ESP-IDF's sleep yields the CPU only in whole
/// ticks and busy-waits when asked for less than one. So a 1 ms floor under the
/// default 10 ms tick would never yield, and the task watchdog would reset the
/// embedded device after its five-second timeout. Reading the tick rate here keeps the
/// floor at exactly one tick, whatever the config says. The sleep ends at the
/// next tick interrupt, so on average it lasts half a tick.
const MINIMUM_YIELD_MICROSECONDS: u64 = 1_000_000 / esp_idf_sys::configTICK_RATE_HZ as u64;

/// The Rayon worker's stack size in bytes. The stack comes out of the embedded device's
/// internal DRAM, so Rayon's 2 MB desktop default would not fit.
const RAYON_WORKER_STACK_BYTES: usize = 64 * 1024;

/// How many multiply-adds the start-up float measurement runs.
///
/// Enough that the microsecond timer's resolution does not matter, and few
/// enough that the cost goes unnoticed. On the ESP32-C6, which has no FPU,
/// 20,000 of them take about 14 ms.
const FLOAT_MEASUREMENT_MULTIPLY_ADD_COUNT: u32 = 20_000;

// =============================================================================
// The SDK
// =============================================================================

/// The ESP-IDF SDK. Its runtime calls this binary's `main` through `app_main`,
/// and its allocator answers the heap query.
struct EspIdf;

impl Sdk for EspIdf {
    fn prepare_runtime() {
        // One worker with an explicit stack size. Rayon's default pool would take
        // its worker count from a CPU count the target reports as zero, and its
        // stack size from a desktop default. Building the pool here, before
        // anything uses Rayon, stops the default one from being created.
        if let Err(error) = pill_core::rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .stack_size(RAYON_WORKER_STACK_BYTES)
            .thread_name(|index| format!("pill worker {index}"))
            .build_global()
        {
            pill_core::warn!(
                target: telemetry_target::SYSTEM,
                error = %error,
                "[embedded_device] the worker pool was not installed; frames run on an existing pool"
            );
        }
    }

    fn pace_frame(frame_duration: Duration) {
        // A frame that ran over the budget still sleeps one tick. A frame that
        // finished early sleeps only for the rest of the budget.
        let frame_duration_microseconds =
            u64::try_from(frame_duration.as_micros()).unwrap_or(u64::MAX);
        let sleep_microseconds = FRAME_BUDGET_MICROSECONDS
            .saturating_sub(frame_duration_microseconds)
            .max(MINIMUM_YIELD_MICROSECONDS);
        thread::sleep(Duration::from_micros(sleep_microseconds));
    }

    fn minimum_free_heap_bytes() -> Option<usize> {
        // SAFETY: the call reads a statistic the allocator keeps about its own
        // heap. It takes no arguments, cannot fail, and touches no memory this
        // code owns, so there is nothing for the caller to uphold.
        let minimum_free_heap_bytes = unsafe { esp_idf_sys::esp_get_minimum_free_heap_size() };
        Some(minimum_free_heap_bytes as usize)
    }

    fn float_multiply_add_nanoseconds() -> Option<u64> {
        // Each step needs the result of the step before it, so the steps cannot
        // run side by side. `black_box` stops the compiler from working out the
        // final value ahead of time. One iteration costs one multiply and one
        // add, plus the small cost of the loop itself.
        let mut accumulator = black_box(1.0f32);
        let measurement_started_at = pill_core::platform::Instant::now();
        for _ in 0..FLOAT_MEASUREMENT_MULTIPLY_ADD_COUNT {
            accumulator = accumulator * 1.000_001 + 0.5;
        }
        let measurement_duration = measurement_started_at.elapsed();
        black_box(accumulator);

        let multiply_add_count = u64::from(FLOAT_MEASUREMENT_MULTIPLY_ADD_COUNT);
        let nanoseconds_per_multiply_add =
            u64::try_from(measurement_duration.as_nanos()).unwrap_or(u64::MAX) / multiply_add_count;
        // A result under one nanosecond rounds down to zero. Zero would read as
        // "free", so it is returned as `None` (not measured) instead.
        (nanoseconds_per_multiply_add > 0).then_some(nanoseconds_per_multiply_add)
    }
}

// =============================================================================
// Entry Point
// =============================================================================

/// The ESP-IDF entry point, called by `esp-idf-sys`'s `app_main`.
fn main() {
    // Step 1: keep the ESP-IDF patches that `esp-idf-sys` writes in Rust in the
    // image.
    esp_idf_sys::link_patches();
    // Step 2: run the project. A failed run prints its report and then sleeps
    // forever instead of returning (see the file header).
    if let Err(report) = pill_embedded::run::<EspIdf>() {
        println!("pill_embedded stopped: {report}");
        loop {
            thread::sleep(Duration::from_secs(1));
        }
    }
}
