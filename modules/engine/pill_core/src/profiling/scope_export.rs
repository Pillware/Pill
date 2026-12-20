//! Sends recorded scopes from the profiler recorder to the capture writer.
//!
//! # Responsibilities
//!
//! - Tell the recorder whether any open capture sink wants scope records.
//! - Send each call-site, thread and scope-node table entry once, as
//!   structured data.
//! - Collect finished scopes into one `scope_batch` per thread and frame and
//!   return the batches to the capture writer, which serializes them for its
//!   sinks.
//! - Use the capture clock for scope times so scopes and frames share `t_ns`.
//!
//! # Design
//!
//! Scopes finish on arbitrary threads, so this module only stores their
//! [`ScopeData`] records in a pending list and does not format JSON there. The
//! first scope for a node also sends that node's `scope_node` table entry.
//!
//! At each frame boundary the list is taken and split into one [`ScopeBatch`]
//! per thread and frame. The export file, live socket and trace all receive
//! version 3 `scope_batch` records beside their frame records when they select
//! the scopes channel.

// Standard library
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

// Current crate
use crate::capture::{CallSiteData, ScopeBatch, ScopeData, ThreadData};
use crate::profiling::call_site::Lane;
use crate::profiling::DEFAULT_SCOPE_COLOR;

// =============================================================================
// Constants
// =============================================================================

/// Maximum byte length of a scope's text before it is shortened.
const MAX_SCOPE_TEXT_BYTES: usize = 256;

/// Call-site ids whose table entry has been sent.
static SENT_CALL_SITE_IDS: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();
/// Thread ids whose table entry has been sent.
static SENT_THREAD_IDS: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();
/// Scope-node ids whose table entry has been sent.
static SENT_SCOPE_NODE_IDS: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();
/// Finished scopes waiting for the next frame boundary.
static PENDING_SCOPES: OnceLock<Mutex<Vec<PendingScope>>> = OnceLock::new();

// =============================================================================
// Types
// =============================================================================

/// One finished scope waiting to be included in its frame's batch.
struct PendingScope {
    frame: u64,
    scope: ScopeData,
}

// =============================================================================
// Free Functions
// =============================================================================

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

/// Sends the call-site table entry the first time the call site is seen.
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
    let sent_ids = SENT_CALL_SITE_IDS.get_or_init(|| Mutex::new(HashSet::new()));
    let Ok(mut sent_ids) = sent_ids.lock() else {
        return;
    };
    if !sent_ids.insert(call_site) {
        return;
    }
    drop(sent_ids);
    crate::capture::send_call_site(CallSiteData {
        id: call_site,
        name: name.to_owned(),
        function: function.to_owned(),
        file: file.to_owned(),
        line,
        lane: lane.as_str().to_owned(),
    });
}

/// Sends the thread table entry the first time the thread is seen.
pub fn ensure_thread(thread: u32, frame_thread: bool) {
    if !is_installed() {
        return;
    }
    let sent_ids = SENT_THREAD_IDS.get_or_init(|| Mutex::new(HashSet::new()));
    let Ok(mut sent_ids) = sent_ids.lock() else {
        return;
    };
    if !sent_ids.insert(thread) {
        return;
    }
    drop(sent_ids);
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
///
/// The first scope for a node also sends that node's table entry.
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
    let mut pending_scope_records = pending_scopes()
        .lock()
        .unwrap_or_else(|poison_error| poison_error.into_inner());
    pending_scope_records.push(PendingScope {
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

/// Takes the finished scopes and returns one batch per thread and frame.
///
/// Each batch uses its earliest begin time as `t0`; its begin and end times
/// are stored relative to that value.
pub fn take_scope_batches() -> Vec<ScopeBatch> {
    // Step 1: Take all finished scopes from the shared list.
    let pending_scope_records = {
        let mut pending_scope_records = pending_scopes()
            .lock()
            .unwrap_or_else(|poison_error| poison_error.into_inner());
        std::mem::take(&mut *pending_scope_records)
    };
    // Step 2: Group the scopes by frame and thread, in first-seen order.
    let mut scope_groups: Vec<(u64, u32, Vec<ScopeData>)> = Vec::new();
    for item in pending_scope_records {
        let thread = item.scope.thread;
        match scope_groups
            .iter_mut()
            .find(|(frame, group_thread_id, _)| *frame == item.frame && *group_thread_id == thread)
        {
            Some((_, _, scope_records)) => scope_records.push(item.scope),
            None => scope_groups.push((item.frame, thread, vec![item.scope])),
        }
    }
    // Step 3: Build one batch for each group.
    scope_groups
        .into_iter()
        .map(|(frame, thread, scope_records)| {
            let t0 = scope_records
                .iter()
                .map(|scope| scope.begin_ns)
                .min()
                .unwrap_or(0);
            let mut scope_batch = ScopeBatch {
                frame,
                thread,
                t0,
                ids: Vec::with_capacity(scope_records.len()),
                nodes: Vec::with_capacity(scope_records.len()),
                parents: Vec::with_capacity(scope_records.len()),
                begins: Vec::with_capacity(scope_records.len()),
                ends: Vec::with_capacity(scope_records.len()),
                texts: Vec::new(),
            };
            for (scope_index, scope) in scope_records.into_iter().enumerate() {
                scope_batch.ids.push(scope.scope);
                scope_batch.nodes.push(scope.node);
                scope_batch.parents.push(scope.parent);
                scope_batch.begins.push(scope.begin_ns.saturating_sub(t0));
                scope_batch.ends.push(scope.end_ns.saturating_sub(t0));
                if let Some(text) = scope.text {
                    scope_batch
                        .texts
                        .push((scope_index as u32, truncate_scope_text(text)));
                }
            }
            scope_batch
        })
        .collect()
}

/// Shortens scope text to at most [`MAX_SCOPE_TEXT_BYTES`] bytes without
/// splitting a UTF-8 character, and appends an ellipsis when it cuts.
fn truncate_scope_text(text: String) -> String {
    if text.len() <= MAX_SCOPE_TEXT_BYTES {
        return text;
    }
    let mut cut_index = MAX_SCOPE_TEXT_BYTES - '…'.len_utf8();
    while !text.is_char_boundary(cut_index) {
        cut_index -= 1;
    }
    let mut truncated_text = text;
    truncated_text.truncate(cut_index);
    truncated_text.push('…');
    truncated_text
}

/// Sends the table entry for a scope node the first time the node is seen.
fn ensure_scope_node(node: u32) {
    let sent_ids = SENT_SCOPE_NODE_IDS.get_or_init(|| Mutex::new(HashSet::new()));
    let Ok(mut sent_ids) = sent_ids.lock() else {
        return;
    };
    if !sent_ids.insert(node) {
        return;
    }
    drop(sent_ids);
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

/// Does nothing: a version 3 frame record closes the frame itself.
pub fn emit_frame_marker(_frame: u64, _end_ns: u64) {}
