//! The span stream: every recorded scope as one line in `PILL_SPAN_EXPORT`.
//!
//! # Responsibilities
//!
//! - Open the file named by `PILL_SPAN_EXPORT`, once, and write its header.
//! - Write the call-site and thread tables once each, then one span line per
//!   scope.
//! - Drain per-thread senders on a writer thread of this crate's own, which
//!   never blocks a recording thread: a full buffer drops spans and counts
//!   them.
//! - Hand every line to the live capture stream as well, when one is
//!   listening; see [`crate::capture`].
//!
//! # Design
//!
//! A scope closes on an arbitrary thread, so it formats its line and hands it
//! to a bounded channel; when the channel is full the span is dropped and a
//! counter moves. The writer thread belongs to `pill_core.dll`, which never
//! unloads, exactly like the metrics writer.
//!
//! The file is JSON lines:
//!
//! ```text
//! {"format":"pill-spans","version":1,"pid":1}
//! {"kind":"call_site","id":3,"name":"frame","function":"module","file":"x.rs","line":40,"lane":"coarse"}
//! {"kind":"thread","id":0,"name":"main","root":"frame"}
//! {"kind":"span","s":7,"n":12,"p":6,"th":0,"b":1000,"e":250000}
//! {"kind":"frame","n":41,"t_ns":250000}
//! {"kind":"dropped","total":4}
//! ```
//!
//! A `frame` record closes one measured frame: `n` is its index and `t_ns` its
//! end on the same clock the spans use, so a reader places every span in the
//! frame it belongs to instead of counting frame spans.

// Standard library
use std::collections::HashSet;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Mutex, OnceLock};

// Current crate
use crate::platform::Instant;
use crate::profiling::call_site::Lane;

const BUFFER_LINES: usize = 8192;

/// One message for the writer thread.
enum Message {
    /// A table line, written once.
    Table(String),
    /// One scope's span.
    Span(String),
    /// The end of one measured frame.
    Marker(String),
    /// How many spans have been dropped in total.
    Dropped(u64),
}

static SENDER: OnceLock<Option<SyncSender<Message>>> = OnceLock::new();
static INSTALLED: AtomicBool = AtomicBool::new(false);
static DROPPED: AtomicU64 = AtomicU64::new(0);
static CALL_SITE_TABLES: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();
static THREAD_TABLES: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();
static ORIGIN: OnceLock<Instant> = OnceLock::new();

/// Opens the span stream named by `PILL_SPAN_EXPORT`, when that is set.
///
/// Does nothing on a second call or when the variable is unset or empty.
pub fn install_from_environment() {
    let Some(path) = std::env::var_os("PILL_SPAN_EXPORT") else {
        return;
    };
    if path.is_empty() {
        return;
    }
    install(Path::new(&path));
}

/// Opens `path` and starts the writer thread.
pub fn install(path: &Path) {
    if INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    ORIGIN.get_or_init(Instant::now);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    let writer_path = path.to_path_buf();
    let (sender, receiver) = sync_channel::<Message>(BUFFER_LINES);
    let spawn = std::thread::Builder::new()
        .name("pill-span-export".to_owned())
        .spawn(move || run_writer(&writer_path, receiver));
    match spawn {
        Ok(_) => {
            let _ = SENDER.set(Some(sender));
        }
        Err(_) => {
            INSTALLED.store(false, Ordering::SeqCst);
        }
    }
}

/// Whether a span sink is open: the export file, the live capture stream, or
/// both.
pub fn is_installed() -> bool {
    INSTALLED.load(Ordering::Relaxed) || crate::capture::is_active()
}

/// Nanoseconds since this stream's clock started.
pub fn now_ns() -> u64 {
    ORIGIN.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

/// Writes the table line for one call site, the first time it is seen.
pub fn ensure_call_site(
    call_site: u32,
    name: &str,
    function: &str,
    file: &str,
    line: u32,
    lane: Lane,
) {
    if !is_installed() {
        return;
    }
    let seen = CALL_SITE_TABLES.get_or_init(|| Mutex::new(HashSet::new()));
    let Ok(mut seen) = seen.lock() else {
        return;
    };
    if !seen.insert(call_site) {
        return;
    }
    let text = format!(
        "{{\"kind\":\"call_site\",\"id\":{},\"name\":{},\"function\":{},\"file\":{},\"line\":{},\"lane\":\"{}\"}}",
        call_site,
        quoted(name),
        quoted(function),
        quoted(file),
        line,
        lane.as_str()
    );
    send(Message::Table(text));
}

/// Writes the table line for one thread, the first time it is seen.
pub fn ensure_thread(thread: u32, frame_thread: bool) {
    if !is_installed() {
        return;
    }
    let seen = THREAD_TABLES.get_or_init(|| Mutex::new(HashSet::new()));
    let Ok(mut seen) = seen.lock() else {
        return;
    };
    if !seen.insert(thread) {
        return;
    }
    let name = std::thread::current()
        .name()
        .unwrap_or("unnamed")
        .to_owned();
    let root = if frame_thread { "frame" } else { "other" };
    let text = format!(
        "{{\"kind\":\"thread\",\"id\":{},\"name\":{},\"root\":\"{}\"}}",
        thread,
        quoted(&name),
        root
    );
    send(Message::Table(text));
}

/// Writes one span line.
pub fn emit_span(span: u64, node: u32, parent: u64, thread: u32, begin_ns: u64, end_ns: u64) {
    if !is_installed() {
        return;
    }
    let text = format!(
        "{{\"kind\":\"span\",\"s\":{},\"n\":{},\"p\":{},\"th\":{},\"b\":{},\"e\":{}}}",
        span, node, parent, thread, begin_ns, end_ns
    );
    send(Message::Span(text));
}

/// Writes one frame marker: the frame's index and the time it ended.
///
/// Emitted at the frame boundary, after the frame's spans closed, so a reader
/// can close the frame there and know which frame the spans that follow belong
/// to.
pub fn emit_frame_marker(frame: u64, end_ns: u64) {
    if !is_installed() {
        return;
    }
    let text = format!("{{\"kind\":\"frame\",\"n\":{frame},\"t_ns\":{end_ns}}}");
    send(Message::Marker(text));
}

fn send(message: Message) {
    // Both sinks receive every line; a table line also joins the preamble, so
    // a client that connects later can read the spans that follow.
    match &message {
        Message::Table(text) => {
            crate::capture::preamble(text);
            crate::capture::forward(text);
        }
        Message::Span(text) | Message::Marker(text) => crate::capture::forward(text),
        Message::Dropped(_) => {}
    }
    let Some(sender) = SENDER.get().and_then(Option::as_ref) else {
        return;
    };
    match sender.try_send(message) {
        Ok(()) => {}
        Err(std::sync::mpsc::TrySendError::Full(_)) => {
            // A full buffer drops the span and moves a counter; the running
            // total goes out as a `dropped` line every so often.
            let total = DROPPED.fetch_add(1, Ordering::Relaxed) + 1;
            if total.is_multiple_of(1024) {
                let _ = sender.try_send(Message::Dropped(total));
            }
        }
        Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {}
    }
}

fn run_writer(path: &Path, receiver: std::sync::mpsc::Receiver<Message>) {
    let Ok(mut file) = std::fs::File::create(path) else {
        INSTALLED.store(false, Ordering::SeqCst);
        return;
    };
    let _ = writeln!(
        file,
        "{{\"format\":\"pill-spans\",\"version\":1,\"pid\":{}}}",
        std::process::id()
    );
    let _ = file.flush();
    for message in receiver {
        let line = match message {
            Message::Table(text) | Message::Span(text) | Message::Marker(text) => text,
            Message::Dropped(total) => format!("{{\"kind\":\"dropped\",\"total\":{total}}}"),
        };
        if writeln!(file, "{line}").is_err() {
            break;
        }
        if let Err(error) = file.flush() {
            let _ = error;
            break;
        }
    }
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"?\"".to_owned())
}
