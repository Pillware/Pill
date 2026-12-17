//! Live capture: recording a number by name, and the socket a lab watches one on.
//!
//! # Responsibilities
//!
//! - Record a histogram sample or a gauge value by name from any DLL
//!   ([`record_histogram`], [`record_histogram_labelled`], [`set_gauge`]).
//! - Keep every recorded value for a running profiling trace, in every build,
//!   until the trace drains it once per frame ([`begin_profiling_collection`],
//!   [`take_profiling_samples`]).
//! - Stream the capture's records - the same JSON lines the export files hold -
//!   to a connected client over a local TCP socket ([`install_from_environment`],
//!   [`forward`]).
//! - Hold the table lines a client needs before the live records ([`preamble`]).
//! - Count the frames the process measured, so every per-frame series in a
//!   capture can name the frame a sample came from ([`frame_index`],
//!   [`advance_frame`]).
//!
//! # Design
//!
//! Two needs share this module because both are "a number the process reports".
//! A recording is a histogram sample or a gauge value: the `metrics` macros
//! cannot cross a DLL boundary, because each DLL that calls one resolves the
//! recorder in its own copy of the `metrics` crate. A module or a project
//! therefore calls these functions, which live in `pill_core.dll` and reach the
//! one recorder the host installed - and the one profiling trace that is
//! collecting, whenever the build carries no `metrics` feature at all. A
//! shipped build has no metrics recorder, so this module is what keeps the
//! engine's own numbers available to a profiling trace in every posture.
//!
//! The stream is opt-in. [`install_from_environment`] reads
//! [`STREAM_PORT_VARIABLE`] and [`STREAM_BIND_VARIABLE`]; with a port set the
//! process listens, and one client is served at a time - a newer connection
//! replaces an older one, so a page reload never needs the game restarted.
//! Every line the export files receive is written to the socket too, after the
//! table lines a client needs in order to read a span.
//!
//! A client that stalls must never slow a frame down. The socket is owned by a
//! writer thread and a bounded queue stands in front of it; a full queue drops
//! lines and moves a counter. The file exports stay the durable form - this is
//! the live view.

// Standard library
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, OnceLock};

// Current crate
use crate::telemetry::telemetry_target;

// =============================================================================
// Constants
// =============================================================================

/// The variable naming the TCP port the capture stream listens on. Unset,
/// empty or `0` leaves the stream off.
pub const STREAM_PORT_VARIABLE: &str = "PILL_STREAM_PORT";

/// The variable naming the address the stream binds to. Defaults to the
/// loopback, so a capture is not exposed to the network unless asked for.
pub const STREAM_BIND_VARIABLE: &str = "PILL_STREAM_BIND";

/// How many lines may wait for the writer thread before new ones are dropped.
const QUEUE_LINES: usize = 8192;

/// How many preamble lines are kept for a client that connects later. Call
/// sites are the only table that grows, and a program has hundreds at most.
const PREAMBLE_LINES: usize = 4096;

// =============================================================================
// The Stream
// =============================================================================

/// The process's one capture stream: the client, the tables and the queue.
struct CaptureStream {
    /// The connected client, if any. The accept thread and the writer share it.
    client: Mutex<Option<TcpStream>>,
    /// Lines a client receives before the live records: the stream's format
    /// line, then the call-site and thread tables the export writes once.
    preamble: Mutex<Vec<String>>,
    /// Whether a client is connected, read on the recording path.
    connected: AtomicBool,
    /// Live lines waiting for the writer thread.
    sender: SyncSender<String>,
    /// Lines dropped because the queue was full.
    dropped: AtomicU64,
}

static STREAM: OnceLock<Arc<CaptureStream>> = OnceLock::new();

// =============================================================================
// Installation
// =============================================================================

/// Starts the capture stream when the environment names a port.
///
/// Returns whether a stream is listening. Calling it again, or after a stream
/// already started, changes nothing.
pub fn install_from_environment() -> bool {
    if let Some(stream) = STREAM.get() {
        let _ = stream;
        return true;
    }
    let Some(port) = stream_port_from_environment() else {
        return false;
    };
    install(port)
}

/// Starts the capture stream on `port` and returns whether it is listening.
fn install(port: u16) -> bool {
    let address = SocketAddr::from((bind_address(), port));
    let listener = match TcpListener::bind(address) {
        Ok(listener) => listener,
        Err(error) => {
            tracing::warn!(
                target: telemetry_target::ENGINE,
                %address,
                %error,
                "capture stream cannot listen"
            );
            return false;
        }
    };
    let (sender, receiver) = sync_channel::<String>(QUEUE_LINES);
    let stream = Arc::new(CaptureStream {
        client: Mutex::new(None),
        preamble: Mutex::new(Vec::new()),
        connected: AtomicBool::new(false),
        sender,
        dropped: AtomicU64::new(0),
    });
    let writer = Arc::clone(&stream);
    let spawned_writer = std::thread::Builder::new()
        .name("pill-capture-stream".to_owned())
        .spawn(move || run_writer(writer, receiver));
    let accepter = Arc::clone(&stream);
    let spawned_listener = std::thread::Builder::new()
        .name("pill-capture-listen".to_owned())
        .spawn(move || run_listener(accepter, listener));
    if spawned_writer.is_err() || spawned_listener.is_err() {
        return false;
    }
    preamble(&format!(
        "{{\"format\":\"pill-capture\",\"version\":1,\"pid\":{}}}",
        std::process::id()
    ));
    let _ = STREAM.set(stream);
    tracing::info!(
        target: telemetry_target::ENGINE,
        %address,
        "capture stream listening"
    );
    true
}

/// Whether a capture stream is listening, whether or not a client is connected.
pub fn is_active() -> bool {
    STREAM.get().is_some()
}

/// Whether a client is connected to the capture stream.
pub fn is_connected() -> bool {
    STREAM
        .get()
        .is_some_and(|stream| stream.connected.load(Ordering::Acquire))
}

/// How many lines the stream dropped because a client could not keep up.
pub fn dropped_lines() -> u64 {
    STREAM
        .get()
        .map_or(0, |stream| stream.dropped.load(Ordering::Relaxed))
}

// =============================================================================
// Frames
// =============================================================================

static FRAME_INDEX: AtomicU64 = AtomicU64::new(0);

/// The index of the frame being measured, counting from zero.
///
/// A metric sample recorded during a frame is stamped with this index, so a
/// per-frame series in a capture says which frame each value belongs to
/// instead of relying on the reader counting values.
pub fn frame_index() -> u64 {
    FRAME_INDEX.load(Ordering::Relaxed)
}

/// Records that a frame ended and answers the index of the frame that ended.
pub fn advance_frame() -> u64 {
    FRAME_INDEX.fetch_add(1, Ordering::Relaxed)
}

// =============================================================================
// Recording
// =============================================================================

/// Records one sample of a histogram, by name.
///
/// The name is the metric's full name; a module or a project prefixes its own
/// namespace (`open_world.rail.progress`). A running profiling trace collects
/// the sample in every build; with the `metrics` feature the host's recorder
/// receives it too, and without that feature nothing else does, so a project
/// may record unconditionally.
pub fn record_histogram(name: &'static str, value: f64) {
    keep_profiling_sample(|| name.to_owned(), value);
    record_histogram_impl(name, value);
}

/// Records one sample of a histogram that carries one label, by name.
///
/// The label names the part the sample belongs to, so one series holds
/// several parts: `renderer.gpu_pass_ms` records `pass=opaque` and
/// `pass=shadow` separately. The label's key is a constant; its value may be
/// a name built at run time.
///
/// A profiling trace collects the sample under its full name, labels in
/// braces (`renderer.gpu_pass_ms{pass=opaque}`).
pub fn record_histogram_labelled(
    name: &'static str,
    label_name: &'static str,
    label_value: &str,
    value: f64,
) {
    keep_profiling_sample(|| format!("{name}{{{label_name}={label_value}}}"), value);
    record_histogram_labelled_impl(name, label_name, label_value, value);
}

/// Sets a gauge by name.
///
/// A gauge keeps the last value set before a flush, so a series you want one
/// value per frame from is a histogram ([`record_histogram`]). A running
/// profiling trace collects the value in every build, like a histogram sample.
pub fn set_gauge(name: &'static str, value: f64) {
    keep_profiling_sample(|| name.to_owned(), value);
    set_gauge_impl(name, value);
}

#[cfg(feature = "metrics")]
fn record_histogram_impl(name: &'static str, value: f64) {
    // The leading `::` selects the external crate, not this crate's `metrics`
    // module.
    ::metrics::histogram!(name).record(value);
}

#[cfg(not(feature = "metrics"))]
fn record_histogram_impl(_name: &'static str, _value: f64) {}

#[cfg(feature = "metrics")]
fn record_histogram_labelled_impl(
    name: &'static str,
    label_name: &'static str,
    label_value: &str,
    value: f64,
) {
    ::metrics::histogram!(name, label_name => label_value.to_owned()).record(value);
}

#[cfg(not(feature = "metrics"))]
fn record_histogram_labelled_impl(
    _name: &'static str,
    _label_name: &'static str,
    _label_value: &str,
    _value: f64,
) {
}

#[cfg(feature = "metrics")]
fn set_gauge_impl(name: &'static str, value: f64) {
    ::metrics::gauge!(name).set(value);
}

#[cfg(not(feature = "metrics"))]
fn set_gauge_impl(_name: &'static str, _value: f64) {}

// =============================================================================
// Profiling Collection
// =============================================================================

/// One value the module kept for a running profiling trace: the name the
/// value was recorded under and the number recorded.
///
/// See [`begin_profiling_collection`] and [`take_profiling_samples`].
#[derive(Debug, Clone, PartialEq)]
pub struct CollectedSample {
    /// The recorded name, its labels in braces
    /// (`ecs.system_time_ms{system=physics}`).
    pub name: String,
    /// The number recorded.
    pub value: f64,
}

/// Whether a profiling trace is collecting the recorded values. Read on every
/// recording, so a run with no trace pays one atomic load.
static PROFILING_COLLECTION_ACTIVE: AtomicBool = AtomicBool::new(false);

/// The values collected since the last drain, in the order recorded.
static PROFILING_SAMPLES: Mutex<Vec<CollectedSample>> = Mutex::new(Vec::new());

/// Starts collecting the recorded values for a running profiling trace.
///
/// While collection is on, every histogram sample and gauge value the module
/// records is kept in the order recorded, and [`take_profiling_samples`]
/// drains them. Anything collected before this call is dropped, so a trace
/// never sees a value recorded before it started.
///
/// Collection is part of every build, including a shipped one with no
/// `metrics` feature: it is how a profiling trace reads the engine's own
/// numbers there.
pub fn begin_profiling_collection() {
    PROFILING_SAMPLES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    PROFILING_COLLECTION_ACTIVE.store(true, Ordering::Relaxed);
}

/// Stops collecting and drops the values that were not drained.
pub fn end_profiling_collection() {
    PROFILING_COLLECTION_ACTIVE.store(false, Ordering::Relaxed);
    PROFILING_SAMPLES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
}

/// Takes every value collected since the last call, in the order recorded.
///
/// The buffer is emptied, so no value is reported twice. Without a running
/// collection this returns nothing.
pub fn take_profiling_samples() -> Vec<CollectedSample> {
    std::mem::take(
        &mut *PROFILING_SAMPLES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    )
}

/// Keeps one value for a running profiling trace, when a trace is collecting.
///
/// The name is built by `sample_name` only while something collects, so a run
/// with no trace builds no name for a value nothing reads.
fn keep_profiling_sample(sample_name: impl FnOnce() -> String, value: f64) {
    if !PROFILING_COLLECTION_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let name = sample_name();
    PROFILING_SAMPLES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(CollectedSample { name, value });
}

// =============================================================================
// Sending
// =============================================================================

/// Adds a line to what a client receives before the live records.
///
/// The format line, the call-site table and the thread table are written once
/// each, so a client that connects in the middle of a run still learns them.
pub fn preamble(line: &str) {
    let Some(stream) = STREAM.get() else {
        return;
    };
    let Ok(mut preamble) = stream.preamble.lock() else {
        return;
    };
    if preamble.len() < PREAMBLE_LINES {
        preamble.push(line.to_owned());
    }
}

/// Sends one capture line to the connected client, if there is one.
///
/// Never blocks: with no client connected the line is dropped, and a full
/// queue drops it too and moves [`dropped_lines`].
pub fn forward(line: &str) {
    let Some(stream) = STREAM.get() else {
        return;
    };
    if !stream.connected.load(Ordering::Acquire) {
        return;
    }
    let mut text = String::with_capacity(line.len() + 1);
    text.push_str(line);
    text.push('\n');
    match stream.sender.try_send(text) {
        Ok(()) | Err(TrySendError::Disconnected(_)) => {}
        Err(TrySendError::Full(_)) => {
            stream.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

// =============================================================================
// Threads
// =============================================================================

/// Accepts one client at a time; a newer connection replaces an older one.
fn run_listener(stream: Arc<CaptureStream>, listener: TcpListener) {
    for incoming in listener.incoming() {
        let Ok(client) = incoming else {
            continue;
        };
        // A frame's records are small; without this a local client would wait
        // for the next packet before seeing them.
        let _ = client.set_nodelay(true);
        let Ok(mut slot) = stream.client.lock() else {
            continue;
        };
        let preamble = stream
            .preamble
            .lock()
            .map(|lines| lines.clone())
            .unwrap_or_default();
        *slot = Some(client);
        if let Some(client) = slot.as_mut() {
            for line in &preamble {
                let _ = writeln!(client, "{line}");
            }
            let _ = client.flush();
        }
        stream.connected.store(true, Ordering::Release);
    }
}

/// Writes queued lines to the client; a failed write disconnects it.
fn run_writer(stream: Arc<CaptureStream>, receiver: Receiver<String>) {
    while let Ok(line) = receiver.recv() {
        let Ok(mut slot) = stream.client.lock() else {
            continue;
        };
        let Some(client) = slot.as_mut() else {
            continue;
        };
        if client.write_all(line.as_bytes()).is_err() {
            *slot = None;
            stream.connected.store(false, Ordering::Release);
        }
    }
}

// =============================================================================
// Environment
// =============================================================================

/// The port the environment names, if any.
fn stream_port_from_environment() -> Option<u16> {
    let value = std::env::var(STREAM_PORT_VARIABLE).ok()?;
    value.trim().parse::<u16>().ok().filter(|port| *port != 0)
}

/// The address the stream binds to: the loopback unless the environment names
/// another one.
fn bind_address() -> IpAddr {
    std::env::var(STREAM_BIND_VARIABLE)
        .ok()
        .and_then(|value| value.trim().parse::<IpAddr>().ok())
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    // Standard library
    use std::sync::MutexGuard;

    // Current crate
    use super::*;

    /// Serializes the tests that read the process-wide collection, which other
    /// tests recording at the same time would otherwise add to.
    fn collection_test_lock() -> MutexGuard<'static, ()> {
        static COLLECTION_TEST_LOCK: Mutex<()> = Mutex::new(());
        COLLECTION_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A running collection keeps every recorded value under its name, labels
    /// included, in the order recorded, and one drain empties it.
    ///
    /// Only this test's own names are compared: another test can record while
    /// this collection is open, and its values are not this test's samples.
    #[test]
    fn profiling_collection_keeps_what_is_recorded_until_drained() {
        let _guard = collection_test_lock();
        let collected = || -> Vec<CollectedSample> {
            take_profiling_samples()
                .into_iter()
                .filter(|sample| sample.name.starts_with("test.collected"))
                .collect()
        };

        begin_profiling_collection();
        set_gauge("test.collected_gauge", 3.5);
        record_histogram("test.collected_ms", 1.25);
        record_histogram("test.collected_ms", 2.0);
        record_histogram_labelled("test.collected_ms", "part", "gap", 4.0);

        assert_eq!(
            collected(),
            vec![
                CollectedSample {
                    name: "test.collected_gauge".to_owned(),
                    value: 3.5,
                },
                CollectedSample {
                    name: "test.collected_ms".to_owned(),
                    value: 1.25,
                },
                CollectedSample {
                    name: "test.collected_ms".to_owned(),
                    value: 2.0,
                },
                CollectedSample {
                    name: "test.collected_ms{part=gap}".to_owned(),
                    value: 4.0,
                },
            ]
        );
        assert!(collected().is_empty(), "a drain leaves nothing behind");

        record_histogram("test.collected_ms", 9.0);
        assert!(
            collected().iter().any(|sample| sample.value == 9.0),
            "a running collection keeps collecting after a drain"
        );

        end_profiling_collection();
        set_gauge("test.collected_gauge", 4.0);
        record_histogram("test.collected_ms", 9.5);
        assert!(
            collected().is_empty(),
            "nothing is kept once the collection ended"
        );

        // A new collection drops whatever was left of the one before it.
        begin_profiling_collection();
        set_gauge("test.collected_gauge", 1.0);
        begin_profiling_collection();
        assert!(
            collected().is_empty(),
            "beginning a collection drops what was collected before it"
        );
        end_profiling_collection();
    }
}
