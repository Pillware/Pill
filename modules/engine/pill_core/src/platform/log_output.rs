//! Where log output goes on every target.
//!
//! # Responsibilities
//!
//! - Provide the terminal writer: stdout on native, the browser console on the
//!   web.
//! - Start the file writer: on a desktop, a new log file each day, written by
//!   a background thread. The web and the device have no log file, so they
//!   report an error.
//!
//! # Design
//!
//! Only this module chooses the writer for each target.
//! [`TelemetryBuilder`](crate::telemetry::TelemetryBuilder) builds the
//! subscriber from these items, so its own code is the same everywhere.

// Standard library
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
use std::fs::{File, OpenOptions};
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
use std::io::{BufWriter, Write};
use std::path::Path;
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
use std::path::PathBuf;
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
use std::sync::{mpsc, Arc};
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
use std::thread::JoinHandle;
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
use std::time::Duration;

// External crates
#[cfg(target_arch = "wasm32")]
use tracing::{Level, Metadata};
#[cfg(not(target_os = "espidf"))]
use tracing_subscriber::fmt::MakeWriter;

// Current crate
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
use crate::platform::Instant;

// =============================================================================
// Constants
// =============================================================================

/// Queued writes the buffer holds before a log call has to wait for the file
/// thread. The queue exists so a slow disk never stalls a frame until it is
/// this deep.
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
const PENDING_WRITE_CAPACITY: usize = 64 * 1024;

/// How long the file thread waits for a write before checking the shutdown
/// flag. It bounds how long the thread takes to notice a stop request; a drop
/// can then still wait for the queue to drain.
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
const WRITE_IDLE_POLL: Duration = Duration::from_millis(200);

/// How often the file thread re-reads the date to decide whether the log rolls
/// over to a new file.
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
const DATE_CHECK_INTERVAL: Duration = Duration::from_secs(1);

// =============================================================================
// Types
// =============================================================================

/// The terminal writer on native: stdout.
#[cfg(not(target_arch = "wasm32"))]
pub type TerminalWriter = fn() -> std::io::Stdout;

/// The terminal writer on the web: the browser console.
#[cfg(target_arch = "wasm32")]
pub type TerminalWriter = ConsoleWriter;

/// The file writer on a target with a writable filesystem: a background thread
/// over one file per day.
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
pub type FileWriter = DailyFileWriter;

/// The file writer where there is no log file to write: the web and the
/// device both discard every line.
#[cfg(any(target_arch = "wasm32", target_os = "espidf"))]
pub type FileWriter = fn() -> std::io::Sink;

/// Keeps the file writer's background thread alive. Dropping it writes out the
/// lines still waiting in the buffer.
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
pub type FileGuard = DailyFileGuard;

/// Without a file writer there is nothing to keep alive.
#[cfg(any(target_arch = "wasm32", target_os = "espidf"))]
pub type FileGuard = ();

/// Hands log bytes to the thread that writes them, so a log call never waits
/// for the disk.
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
#[derive(Clone, Debug)]
pub struct DailyFileWriter {
    sender: mpsc::SyncSender<Vec<u8>>,
}

#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
impl Write for DailyFileWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        // A closed receiver means the guard is gone, so the run is ending and
        // the write has nowhere to go. Returning an error would make the
        // formatter report a broken layer. Dropping the write is quiet and
        // does no harm.
        let _ = self.sender.send(bytes.to_vec());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
impl<'writer> MakeWriter<'writer> for DailyFileWriter {
    type Writer = DailyFileWriter;

    fn make_writer(&'writer self) -> Self::Writer {
        self.clone()
    }
}

/// Stops the file thread and waits for the queued lines to reach the file.
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
#[derive(Debug)]
pub struct DailyFileGuard {
    shutdown: Arc<AtomicBool>,
    file_thread_handle: Option<JoinHandle<()>>,
}

#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
impl Drop for DailyFileGuard {
    fn drop(&mut self) {
        // Step 1: Tell the thread to stop after draining what is already
        // queued.
        self.shutdown.store(true, Ordering::Release);
        // Step 2: Wait for it, so the last lines are on disk before the
        // process exits.
        if let Some(file_thread_handle) = self.file_thread_handle.take() {
            let _ = file_thread_handle.join();
        }
    }
}

/// The thread that owns the open file and writes the queued lines into it.
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
struct DailyFileThread {
    directory: PathBuf,
    file_name: String,
    today: Arc<dyn Fn() -> String + Send + Sync>,
    current_date: String,
    file: BufWriter<File>,
    last_date_check_at: Instant,
}

#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
impl DailyFileThread {
    /// Writes one queued slice, rolling to a new file when the date changed.
    fn write_line(&mut self, bytes: &[u8]) {
        self.roll_over_if_the_date_changed();
        // A full disk or a vanished directory cannot be reported from here, and
        // a log line is never worth stopping the engine for.
        let _ = self.file.write_all(bytes);
        let _ = self.file.flush();
    }

    /// Reopens the file under the current date when that date has moved on.
    fn roll_over_if_the_date_changed(&mut self) {
        // Reading and formatting the date on every line would cost more than
        // the write itself, so it is re-read at most once a second.
        if self.last_date_check_at.elapsed() < DATE_CHECK_INTERVAL {
            return;
        }
        self.last_date_check_at = Instant::now();
        let today = (self.today)();
        if today == self.current_date {
            return;
        }
        if let Ok(file) = open_daily_file(&self.directory, &self.file_name, &today) {
            self.file = file;
            self.current_date = today;
        }
    }
}

/// The browser console, used as the terminal layer's `tracing` writer.
///
/// Every event becomes one console message, at the console level that matches
/// the event's severity.
#[cfg(target_arch = "wasm32")]
#[derive(Clone, Copy, Debug, Default)]
pub struct ConsoleWriter;

#[cfg(target_arch = "wasm32")]
impl<'writer> MakeWriter<'writer> for ConsoleWriter {
    type Writer = ConsoleLine;

    // The writer used when an event arrives without metadata. Such lines are
    // logged at INFO.
    fn make_writer(&'writer self) -> Self::Writer {
        ConsoleLine::new(Level::INFO)
    }

    fn make_writer_for(&'writer self, metadata: &Metadata<'_>) -> Self::Writer {
        ConsoleLine::new(*metadata.level())
    }
}

/// One formatted event on its way to the browser console.
///
/// The formatter writes an event in pieces. The pieces are collected here and
/// sent as one console message when the value is dropped.
#[cfg(target_arch = "wasm32")]
#[derive(Debug)]
pub struct ConsoleLine {
    level: Level,
    buffer: Vec<u8>,
}

#[cfg(target_arch = "wasm32")]
impl ConsoleLine {
    fn new(level: Level) -> Self {
        Self {
            level,
            buffer: Vec::new(),
        }
    }
}

#[cfg(target_arch = "wasm32")]
impl std::io::Write for ConsoleLine {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.buffer.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
impl Drop for ConsoleLine {
    // Send the whole event, without the formatter's trailing newline, through
    // the console method of its severity so the browser can filter by level.
    fn drop(&mut self) {
        let text = String::from_utf8_lossy(&self.buffer);
        let message = wasm_bindgen::JsValue::from_str(text.trim_end());
        match self.level {
            Level::ERROR => web_sys::console::error_1(&message),
            Level::WARN => web_sys::console::warn_1(&message),
            Level::INFO => web_sys::console::info_1(&message),
            Level::DEBUG | Level::TRACE => web_sys::console::debug_1(&message),
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns stdout as the terminal writer.
#[cfg(not(target_arch = "wasm32"))]
pub fn terminal_writer() -> TerminalWriter {
    std::io::stdout
}

/// Returns the browser console as the terminal writer.
#[cfg(target_arch = "wasm32")]
pub fn terminal_writer() -> TerminalWriter {
    ConsoleWriter
}

/// Opens the log file in `directory` and returns its writer and guard. Keep
/// the guard alive for as long as the writer is used.
///
/// Each day's file is named `<file_name>.<YYYY-MM-DD>`, so `file_name` is the
/// file name prefix, not the whole name.
///
/// # Errors
///
/// Returns the failure message when the directory or the file cannot be
/// created.
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
pub fn open_file_output(
    directory: &Path,
    file_name: &str,
) -> Result<(FileWriter, FileGuard), String> {
    spawn_file_thread(
        directory.to_path_buf(),
        file_name.to_string(),
        Arc::new(today_date),
    )
}

/// Opens the file writer, which targets without a writable filesystem lack.
///
/// # Errors
///
/// Always returns an error: the web and the device have no log file to write.
#[cfg(any(target_arch = "wasm32", target_os = "espidf"))]
pub fn open_file_output(
    directory: &Path,
    file_name: &str,
) -> Result<(FileWriter, FileGuard), String> {
    Err(format!(
        "cannot write log file `{file_name}` to `{}`: this target has no writable filesystem",
        directory.display()
    ))
}

/// Starts the thread that owns the daily log file, after opening today's file
/// so a directory or permission problem is reported to the caller.
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
fn spawn_file_thread(
    directory: PathBuf,
    file_name: String,
    today: Arc<dyn Fn() -> String + Send + Sync>,
) -> Result<(FileWriter, FileGuard), String> {
    // Step 1: Create the directory and open today's file eagerly, so a bad
    // path or a permission problem is an error at startup instead of a silent
    // log.
    std::fs::create_dir_all(&directory).map_err(|error| {
        format!(
            "cannot create the log directory `{}`: {error}",
            directory.display()
        )
    })?;
    let current_date = today();
    let file = open_daily_file(&directory, &file_name, &current_date).map_err(|error| {
        format!(
            "cannot open log file `{file_name}` in `{}`: {error}",
            directory.display()
        )
    })?;
    // Step 2: Start the thread that owns the file and receives the writes.
    let shutdown = Arc::new(AtomicBool::new(false));
    let file_thread_shutdown = Arc::clone(&shutdown);
    let (sender, receiver) = mpsc::sync_channel::<Vec<u8>>(PENDING_WRITE_CAPACITY);
    let mut file_thread = DailyFileThread {
        directory,
        file_name,
        today,
        current_date,
        file,
        last_date_check_at: Instant::now(),
    };
    let file_thread_handle = std::thread::Builder::new()
        .name("pill-log-file".to_string())
        .spawn(move || {
            // Step 1: Write every queued item until the guard asks to stop. The
            // receive times out so the shutdown flag is seen even while nothing
            // arrives.
            while !file_thread_shutdown.load(Ordering::Acquire) {
                match receiver.recv_timeout(WRITE_IDLE_POLL) {
                    Ok(bytes) => file_thread.write_line(&bytes),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            // Step 2: Drain what is still queued, then let the file close as
            // the thread's state is dropped.
            while let Ok(bytes) = receiver.try_recv() {
                file_thread.write_line(&bytes);
            }
            let _ = file_thread.file.flush();
        })
        .map_err(|error| format!("cannot start the log file thread: {error}"))?;
    Ok((
        DailyFileWriter { sender },
        DailyFileGuard {
            shutdown,
            file_thread_handle: Some(file_thread_handle),
        },
    ))
}

/// Opens (or creates) the file for one date and returns a buffered handle.
///
/// # Errors
///
/// Returns the I/O failure when the file cannot be created or opened: a
/// missing directory, a permission problem, or a full disk.
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
fn open_daily_file(
    directory: &Path,
    file_name: &str,
    date: &str,
) -> std::io::Result<BufWriter<File>> {
    let path = directory.join(format!("{file_name}.{date}"));
    let file = OpenOptions::new().create(true).append(true).open(&path)?;
    Ok(BufWriter::new(file))
}

/// Today's local date in the form the file name carries (`YYYY-MM-DD`).
#[cfg(not(any(target_arch = "wasm32", target_os = "espidf")))]
fn today_date() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(all(test, not(target_arch = "wasm32"), not(target_os = "espidf")))]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A fresh directory under the system temp folder, named after the test.
    fn temporary_directory(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "pill-log-output-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&directory).expect("the temporary directory must be creatable");
        directory
    }

    /// Lines queued before the guard is dropped are all in the file after it.
    #[test]
    fn dropping_the_guard_writes_the_queued_lines() {
        let directory = temporary_directory("flush");
        let (mut writer, file_guard) =
            open_file_output(&directory, "engine.log").expect("the log file must open");
        writer.write_all(b"one\n").expect("a line must queue");
        writer.write_all(b"two\n").expect("a line must queue");
        drop(file_guard);

        let path = directory.join(format!("engine.log.{}", today_date()));
        let written = std::fs::read_to_string(&path).expect("the log file must exist");
        assert_eq!(written, "one\ntwo\n");
        let _ = std::fs::remove_dir_all(&directory);
    }

    /// A line written after the date changed goes to the new day's file.
    #[test]
    fn a_new_date_starts_a_new_file() {
        let directory = temporary_directory("roll");
        let date = Arc::new(Mutex::new("2026-01-01".to_string()));
        let today = {
            let date = Arc::clone(&date);
            Arc::new(move || date.lock().expect("the date is not poisoned").clone())
        };
        let (mut writer, file_guard) =
            spawn_file_thread(directory.clone(), "engine.log".to_string(), today)
                .expect("the log file must open");
        writer.write_all(b"before\n").expect("a line must queue");
        // The thread re-reads the date at most once a second, so the change is
        // seen only after that interval.
        std::thread::sleep(DATE_CHECK_INTERVAL + Duration::from_millis(100));
        *date.lock().expect("the date is not poisoned") = "2026-01-02".to_string();
        writer.write_all(b"after\n").expect("a line must queue");
        drop(file_guard);

        let first_day_contents = std::fs::read_to_string(directory.join("engine.log.2026-01-01"))
            .expect("the first day's file must exist");
        let second_day_contents = std::fs::read_to_string(directory.join("engine.log.2026-01-02"))
            .expect("the second day's file must exist");
        assert_eq!(first_day_contents, "before\n");
        assert_eq!(second_day_contents, "after\n");
        let _ = std::fs::remove_dir_all(&directory);
    }

    /// A directory that cannot be created is reported instead of silently
    /// dropping the log.
    #[test]
    fn an_unusable_directory_is_an_error() {
        let directory = temporary_directory("missing");
        // A file where the directory should be: creating the directory can
        // only fail.
        let blocked = directory.join("engine.log");
        std::fs::write(&blocked, b"").expect("the placeholder file must be writable");
        let error = open_file_output(&blocked, "engine.log")
            .expect_err("opening a log under a plain file must fail");
        assert!(error.contains("cannot create the log directory"), "{error}");
        let _ = std::fs::remove_dir_all(&directory);
    }
}
