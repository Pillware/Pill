//! The ESP-IDF binary: the entry point, the worker pool, the frame pacing, the
//! heap probe and the float-arithmetic measurement.
//!
//! # Responsibilities
//!
//! - Own the process: `esp-idf-sys` binds this binary's `main` to the C
//!   `app_main` the ESP-IDF runtime calls.
//! - Supply the five pieces ESP-IDF needs: the entry point, the one-worker
//!   Rayon pool, the frame budget, the free-heap query and the measured cost of
//!   a float operation.
//!
//! # Design
//!
//! `link_patches` is what makes the binding: it must run before anything else,
//! because it is the patch table the runtime calls into. Returning from `main`
//! hands control back to ESP-IDF with nothing left to run, so a failed run
//! parks: the report goes to the UART and the board does not reboot-loop.
//!
//! Everything else is a [`pill_embedded::Sdk`] implementation over the shared
//! run. A second SDK adds a sibling binary with its own feature; nothing here
//! changes.
//!
//! The pacing is the one piece with a policy in it: ESP-IDF has no event loop to
//! pace a board, so this binary decides how long a frame may take. It waits out
//! what is left of the 60-frame budget rather than a fixed amount, because a
//! frame that costs ten budgets is slow enough already, and never waits less
//! than one tick, because that wait is what yields the main task and so feeds
//! the watchdog.

// Standard library
use std::thread;
use std::time::Duration;

// External crates
use pill_embedded::Sdk;

// =============================================================================
// Constants
// =============================================================================

/// The frame budget in microseconds: 60 frames a second.
const FRAME_MICROS: u64 = 16_667;

/// The shortest pacing sleep, in microseconds: one FreeRTOS tick, read from the
/// tick rate the SDK config sets (1000 Hz, so 1 ms).
///
/// A frame that already used the whole budget still waits this long, because the
/// wait is what yields the main task: without it the idle task never runs and
/// the task watchdog resets the board. A shorter wait is not enough - ESP-IDF's
/// sleep busy-waits instead of yielding when it is asked for less than one tick,
/// which is how a 1 ms floor under the default 10 ms tick made the watchdog fire
/// every five seconds. Reading the tick here keeps the floor at exactly one tick
/// whatever the config says. The wait lasts until the next tick interrupt, so
/// on average half a tick.
const MIN_YIELD_MICROS: u64 = 1_000_000 / esp_idf_sys::configTICK_RATE_HZ as u64;

/// The Rayon worker stack in bytes: what fits the module's internal DRAM.
const WORKER_STACK_BYTES: usize = 64 * 1024;

/// The multiply-adds the start-up float measurement runs.
///
/// Enough that the microsecond timer's resolution does not matter - 20,000 of
/// them is a couple of milliseconds on a core without an FPU - and few enough
/// that the measurement costs nothing a person would notice.
const FLOAT_MEASUREMENT_MULTIPLY_ADDS: u32 = 20_000;

// =============================================================================
// The SDK
// =============================================================================

/// ESP-IDF: the runtime supplies `app_main`, and the allocator answers the heap
/// query.
struct EspIdf;

impl Sdk for EspIdf {
    fn prepare_runtime() {
        // One worker with an explicit stack: Rayon's default would take its
        // worker count from a CPU count the target reports as zero, and its
        // stack size from a desktop default. Building it here keeps anything
        // else from spawning the default pool first.
        let _ = pill_core::rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .stack_size(WORKER_STACK_BYTES)
            .build_global();
    }

    fn pace_frame(frame_elapsed: Duration) {
        // A frame that overran the budget still yields for one tick; one that
        // finished early waits only the remainder.
        let elapsed_micros = u64::try_from(frame_elapsed.as_micros()).unwrap_or(u64::MAX);
        let wait_micros = FRAME_MICROS
            .saturating_sub(elapsed_micros)
            .max(MIN_YIELD_MICROS);
        thread::sleep(Duration::from_micros(wait_micros));
    }
    fn minimum_free_heap_bytes() -> Option<usize> {
        // SAFETY: the call only reads the allocator's own low-water statistic.
        // It takes no arguments, cannot fail and touches no memory this code
        // owns.
        let free_bytes = unsafe { esp_idf_sys::esp_get_minimum_free_heap_size() };
        Some(free_bytes as usize)
    }

    fn float_multiply_add_nanos() -> Option<u64> {
        use std::hint::black_box;

        // A chain of `value = value * factor + offset` cannot be folded away or
        // widened: each step needs the one before it, so the loop measures one
        // multiply and one add per iteration and nothing else.
        let mut value = black_box(1.0f32);
        let started = pill_core::platform::Instant::now();
        for _ in 0..FLOAT_MEASUREMENT_MULTIPLY_ADDS {
            value = value * 1.000_001 + 0.5;
        }
        let elapsed = started.elapsed();
        black_box(value);

        let operations = u64::from(FLOAT_MEASUREMENT_MULTIPLY_ADDS);
        let nanos = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX) / operations;
        (nanos > 0).then_some(nanos)
    }
}

// =============================================================================
// Entry Point
// =============================================================================

/// The ESP-IDF entry point, called by `esp-idf-sys`'s `app_main`.
fn main() {
    esp_idf_sys::link_patches();
    if let Err(report) = pill_embedded::run::<EspIdf>() {
        println!("pill_embedded stopped: {report}");
        loop {
            thread::sleep(Duration::from_secs(1));
        }
    }
}
