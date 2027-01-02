//! Streams a browser game's capture to PillMark over a WebSocket.
//!
//! # Responsibilities
//!
//! - Read `profiling_stream` and `profiling_channels` from the page's query string.
//! - Install the direct capture sink only when a stream URL is present.
//! - Send serialized capture lines over the page's WebSocket, keeping the
//!   format and table lines as a preamble for reconnects.
//! - Drop lines instead of queueing without bound when the browser send buffer
//!   is full, and reopen a closed connection after a delay.
//!
//! # Design
//!
//! The browser has one thread, so the sender lives in a thread-local cell and
//! the direct sink's function-pointer callback reaches it from the same thread
//! that finishes the frame. The sender owns the WebSocket callbacks; every
//! callback checks the connection generation it captured so a late event from a
//! replaced socket cannot touch the current one. A reconnect resends the saved
//! preamble because the server replays nothing.

// Standard library
use std::cell::RefCell;

// External crates
use pill_core::telemetry::telemetry_target;
use pill_core::{error, info, warn};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;
use web_sys::WebSocket;

/// How much unsent data the browser may hold before new lines are dropped.
const STREAM_BUFFER_LIMIT_BYTES: u32 = 256 * 1024;

/// How long to wait before reopening a closed capture WebSocket.
const RECONNECT_DELAY_MS: i32 = 1_000;

/// The line prefixes that hold the format and tables a late reader needs.
const PREAMBLE_PREFIXES: &[&str] = &[
    "{\"kind\":\"header\"",
    "{\"kind\":\"channel\"",
    "{\"kind\":\"metric\"",
    "{\"kind\":\"call_site\"",
    "{\"kind\":\"thread\"",
    "{\"kind\":\"scope_node\"",
];

thread_local! {
    static CAPTURE_SENDER: RefCell<Option<CaptureSender>> = const { RefCell::new(None) };
}

/// Installs browser capture streaming when the page query asks for it.
///
/// Without a `profiling_stream` parameter this does nothing, so a page that
/// does not ask for profiling behaves as before.
pub fn install_capture_stream() {
    let Some(window) = web_sys::window() else {
        return;
    };
    let Ok(search) = window.location().search() else {
        return;
    };
    let query = pill_core::capture::parse_capture_query(&search);
    let Some(stream_url) = query.stream_url().map(str::to_owned) else {
        return;
    };
    let selection = query.selection().clone();

    CAPTURE_SENDER.with(|slot| {
        *slot.borrow_mut() = Some(CaptureSender::new(stream_url));
    });
    with_capture_sender(CaptureSender::connect);
    pill_core::capture::install_direct_sink(selection, forward_capture_line);
}

/// Receives one serialized capture line from the direct sink.
fn forward_capture_line(line: &str) {
    with_capture_sender(|sender| sender.handle_line(line));
}

/// Runs `action` on the thread-local capture sender, if one is installed.
fn with_capture_sender(action: impl FnOnce(&mut CaptureSender)) {
    CAPTURE_SENDER.with(|slot| {
        if let Some(sender) = slot.borrow_mut().as_mut() {
            action(sender);
        }
    });
}

/// Whether `line` is part of the format and table preamble.
fn is_preamble_line(line: &str) -> bool {
    PREAMBLE_PREFIXES
        .iter()
        .any(|prefix| line.starts_with(prefix))
}

/// The WebSocket closures of one connection, kept alive while it is current.
struct SocketCallbacks {
    _on_open: Closure<dyn FnMut()>,
    _on_error: Closure<dyn FnMut()>,
    _on_close: Closure<dyn FnMut()>,
}

/// Owns the current WebSocket and the capture lines waiting to be sent.
struct CaptureSender {
    url: String,
    websocket: Option<WebSocket>,
    callbacks: Option<SocketCallbacks>,
    generation: u64,
    reconnect_scheduled: bool,
    preamble: Vec<String>,
    dropped_lines: u64,
}

impl CaptureSender {
    /// Creates a sender that has not opened a socket yet.
    fn new(url: String) -> Self {
        Self {
            url,
            websocket: None,
            callbacks: None,
            generation: 0,
            reconnect_scheduled: false,
            preamble: Vec::new(),
            dropped_lines: 0,
        }
    }

    /// Opens a fresh socket, replacing any previous one.
    fn connect(&mut self) {
        self.detach_socket();
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let socket = match WebSocket::new(&self.url) {
            Ok(socket) => socket,
            Err(_) => {
                error!(
                    target: telemetry_target::ENGINE,
                    url = %self.url,
                    "capture stream connection failed"
                );
                self.schedule_reconnect();
                return;
            }
        };

        let on_open = Closure::<dyn FnMut()>::new(move || {
            with_capture_sender(|sender| {
                if sender.generation != generation {
                    return;
                }
                sender.reconnect_scheduled = false;
                info!(
                    target: telemetry_target::ENGINE,
                    url = %sender.url,
                    dropped = sender.dropped_lines,
                    "capture stream open"
                );
                sender.send_preamble();
            });
        });
        let on_error = Closure::<dyn FnMut()>::new(move || {
            with_capture_sender(|sender| {
                if sender.generation != generation {
                    return;
                }
                warn!(
                    target: telemetry_target::ENGINE,
                    url = %sender.url,
                    "capture stream error"
                );
                sender.schedule_reconnect();
            });
        });
        let on_close = Closure::<dyn FnMut()>::new(move || {
            with_capture_sender(|sender| {
                if sender.generation != generation {
                    return;
                }
                info!(target: telemetry_target::ENGINE, "capture stream closed");
                sender.schedule_reconnect();
            });
        });

        socket.set_onopen(Some(on_open.as_ref().unchecked_ref()));
        socket.set_onerror(Some(on_error.as_ref().unchecked_ref()));
        socket.set_onclose(Some(on_close.as_ref().unchecked_ref()));
        self.websocket = Some(socket);
        self.callbacks = Some(SocketCallbacks {
            _on_open: on_open,
            _on_error: on_error,
            _on_close: on_close,
        });
    }

    /// Stops listening to the previous socket and closes it.
    fn detach_socket(&mut self) {
        if let Some(socket) = self.websocket.take() {
            socket.set_onopen(None);
            socket.set_onerror(None);
            socket.set_onclose(None);
            let _ = socket.close();
        }
        self.callbacks = None;
    }

    /// Handles one serialized line from the direct sink.
    fn handle_line(&mut self, line: &str) {
        let preamble = is_preamble_line(line);
        if preamble {
            self.preamble.push(line.to_owned());
        }
        let socket_open = self
            .websocket
            .as_ref()
            .is_some_and(|socket| socket.ready_state() == WebSocket::OPEN);
        if preamble {
            if socket_open {
                self.send_now(line);
            }
        } else {
            if !socket_open {
                self.note_dropped();
                return;
            }
            self.send_now(line);
        }
    }

    /// Resends the saved format and table lines after a connect.
    fn send_preamble(&mut self) {
        let preamble = self.preamble.clone();
        for line in &preamble {
            self.send_now(line);
        }
    }

    /// Sends `line` when the socket can take it, or counts it as dropped.
    fn send_now(&mut self, line: &str) {
        let sent = match self.websocket.as_ref() {
            Some(socket)
                if socket.ready_state() == WebSocket::OPEN
                    && socket.buffered_amount() < STREAM_BUFFER_LIMIT_BYTES =>
            {
                socket.send_with_str(line).is_ok()
            }
            _ => false,
        };
        if !sent {
            self.note_dropped();
        }
    }

    /// Counts one dropped line and reports at a coarse cadence.
    fn note_dropped(&mut self) {
        self.dropped_lines += 1;
        if self.dropped_lines == 1 || self.dropped_lines.is_multiple_of(100) {
            warn!(
                target: telemetry_target::ENGINE,
                dropped = self.dropped_lines,
                "capture stream dropped lines"
            );
        }
    }

    /// Schedules one reconnect attempt when none is pending.
    fn schedule_reconnect(&mut self) {
        if self.reconnect_scheduled {
            return;
        }
        let Some(window) = web_sys::window() else {
            return;
        };
        self.reconnect_scheduled = true;
        let generation = self.generation;
        let callback = Closure::once_into_js(move || {
            with_capture_sender(|sender| {
                if sender.generation == generation {
                    sender.reconnect_scheduled = false;
                    sender.connect();
                }
            });
        });
        if window
            .set_timeout_with_callback_and_timeout_and_arguments_0(
                callback.unchecked_ref::<js_sys::Function>(),
                RECONNECT_DELAY_MS,
            )
            .is_err()
        {
            self.reconnect_scheduled = false;
        }
    }
}
