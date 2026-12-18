//! The span bridge: recorder span records to the unified capture writer.
//!
//! # Responsibilities
//!
//! - Tell the recorder whether any open capture sink wants the scopes channel.
//! - Send each call-site and thread table entry once as structured data.
//! - Send each scope's fixed-size span record to the capture writer, which
//!   formats its JSON line on the writer thread.
//! - Use the capture clock for span times so spans and frames share `t_ns`.
//!
//! # Design
//!
//! A scope closes on an arbitrary thread, so this module allocates and formats
//! nothing on that path: it stores the small [`SpanData`] record in the capture
//! queue. The old `PILL_SPAN_EXPORT` file format is gone; a capture's
//! `PILL_CAPTURE_EXPORT`, live socket and trace all receive the same v2 span
//! records beside their frame records.

// Standard library
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

// Current crate
use crate::capture::{CallSiteData, SpanData, ThreadData};
use crate::profiling::call_site::Lane;

static CALL_SITE_TABLES: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();
static THREAD_TABLES: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();
static SCOPE_NODES: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();

/// Whether any open capture sink wants scope span records.
pub fn is_installed() -> bool {
    crate::capture::wants_scopes()
}

/// Nanoseconds since the capture clock started.
pub fn now_ns() -> u64 {
    crate::capture::now_ns()
}

/// Sends the table line for one call site, the first time it is seen.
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
    drop(seen);
    crate::capture::send_call_site(CallSiteData {
        id: call_site,
        name: name.to_owned(),
        function: function.to_owned(),
        file: file.to_owned(),
        line,
        lane: lane.as_str().to_owned(),
    });
}

/// Sends the table line for one thread, the first time it is seen.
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
    drop(seen);
    let name = std::thread::current()
        .name()
        .unwrap_or("unnamed")
        .to_owned();
    crate::capture::send_thread(ThreadData {
        id: thread,
        name,
        frame_thread,
    });
}

/// Sends one scope's span record.
pub fn emit_span(span: u64, node: u32, parent: u64, thread: u32, begin_ns: u64, end_ns: u64) {
    if !is_installed() {
        return;
    }
    ensure_scope_node(node);
    crate::capture::send_span(SpanData {
        span,
        node,
        parent,
        thread,
        begin_ns,
        end_ns,
    });
}

fn ensure_scope_node(node: u32) {
    let seen = SCOPE_NODES.get_or_init(|| Mutex::new(HashSet::new()));
    let Ok(mut seen) = seen.lock() else {
        return;
    };
    if !seen.insert(node) {
        return;
    }
    drop(seen);
    if let Some((parent, call_site, _, _, _)) = crate::profiling::recorder::node_record(node) {
        crate::capture::send_scope_node(node, parent, call_site);
    }
}

/// Kept as a no-op because a v2 frame record closes the frame itself.
pub fn emit_frame_marker(_frame: u64, _end_ns: u64) {}
