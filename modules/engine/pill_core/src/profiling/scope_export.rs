//! The scope bridge: recorder scope records to the unified capture writer.
//!
//! # Responsibilities
//!
//! - Tell the recorder whether any open capture sink wants the scopes channel.
//! - Send each call-site and thread table entry once as structured data.
//! - Collect each thread's finished scopes and send one `scope_batch` record
//!   per thread and frame to the capture writer, which formats its JSON line
//!   on the writer thread.
//! - Use the capture clock for scope times so scopes and frames share `t_ns`.
//!
//! # Design
//!
//! A scope closes on an arbitrary thread, so this module allocates and formats
//! nothing on that path: it stores the small [`ScopeData`] record in a pending
//! list. At each frame boundary the list is drained into one [`ScopeBatch`] per
//! thread and frame. A capture's `PILL_PROFILING_OUTPUT_FILE`, live socket and
//! trace all receive the same version 3 `scope_batch` records beside their
//! frame records.

// Standard library
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

// Current crate
use crate::capture::{CallSiteData, ScopeBatch, ScopeData, ThreadData};
use crate::profiling::call_site::Lane;
use crate::profiling::DEFAULT_SCOPE_COLOR;

const MAX_SCOPE_TEXT_BYTES: usize = 256;

static CALL_SITE_TABLES: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();
static THREAD_TABLES: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();
static SCOPE_NODES: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();

/// One finished scope waiting for the frame boundary that batches it.
struct PendingScope {
    frame: u64,
    scope: ScopeData,
}

static PENDING_SCOPES: OnceLock<Mutex<Vec<PendingScope>>> = OnceLock::new();

fn pending_scopes() -> &'static Mutex<Vec<PendingScope>> {
    PENDING_SCOPES.get_or_init(|| Mutex::new(Vec::new()))
}

/// Whether any open capture sink wants scope records.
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

/// Stores one finished scope until its frame boundary sends the batch.
pub fn emit_scope(
    scope: u64,
    node: u32,
    parent: u64,
    thread: u32,
    begin_ns: u64,
    end_ns: u64,
    text: Option<String>,
) {
    if !is_installed() {
        return;
    }
    ensure_scope_node(node);
    let frame = crate::capture::frame_index();
    let mut pending = pending_scopes()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    pending.push(PendingScope {
        frame,
        scope: ScopeData {
            scope,
            node,
            parent,
            thread,
            begin_ns,
            end_ns,
            text,
        },
    });
}

/// Drains the finished scopes into one batch per thread and frame, in the
/// order their first scope arrived.
pub fn take_scope_batches() -> Vec<ScopeBatch> {
    let pending = {
        let mut pending = pending_scopes()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::take(&mut *pending)
    };
    let mut groups: Vec<(u64, u32, Vec<ScopeData>)> = Vec::new();
    for item in pending {
        let thread = item.scope.thread;
        match groups
            .iter_mut()
            .find(|(frame, group_thread, _)| *frame == item.frame && *group_thread == thread)
        {
            Some((_, _, scopes)) => scopes.push(item.scope),
            None => groups.push((item.frame, thread, vec![item.scope])),
        }
    }
    groups
        .into_iter()
        .map(|(frame, thread, scopes)| {
            let t0 = scopes.iter().map(|scope| scope.begin_ns).min().unwrap_or(0);
            let mut batch = ScopeBatch {
                frame,
                thread,
                t0,
                ids: Vec::with_capacity(scopes.len()),
                nodes: Vec::with_capacity(scopes.len()),
                parents: Vec::with_capacity(scopes.len()),
                begins: Vec::with_capacity(scopes.len()),
                ends: Vec::with_capacity(scopes.len()),
                texts: Vec::new(),
            };
            for (index, scope) in scopes.into_iter().enumerate() {
                batch.ids.push(scope.scope);
                batch.nodes.push(scope.node);
                batch.parents.push(scope.parent);
                batch.begins.push(scope.begin_ns.saturating_sub(t0));
                batch.ends.push(scope.end_ns.saturating_sub(t0));
                if let Some(text) = scope.text {
                    batch.texts.push((index as u32, truncated_scope_text(text)));
                }
            }
            batch
        })
        .collect()
}

fn truncated_scope_text(text: String) -> String {
    if text.len() <= MAX_SCOPE_TEXT_BYTES {
        return text;
    }
    let mut cut = MAX_SCOPE_TEXT_BYTES - '…'.len_utf8();
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let mut truncated = text;
    truncated.truncate(cut);
    truncated.push('…');
    truncated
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
    if let Some((parent, call_site, name_id, _, _, color)) =
        crate::profiling::recorder::node_record(node)
    {
        let call_site_name = crate::profiling::recorder::call_site_record(call_site)
            .map_or("", |record| record.name);
        let node_name = crate::profiling::recorder::name_text(name_id);
        let name = (!node_name.is_empty() && node_name != call_site_name).then_some(node_name);
        let color = (color != DEFAULT_SCOPE_COLOR).then_some(color);
        crate::capture::send_scope_node(node, parent, call_site, name, color);
    }
}

/// Kept as a no-op because a version 3 frame record closes the frame itself.
pub fn emit_frame_marker(_frame: u64, _end_ns: u64) {}
