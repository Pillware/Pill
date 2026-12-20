//! The scope recorder: a per-frame tree of scope timings, compiled into
//! `profiling` builds and switched by `engine.scope_profiling`.
//!
//! # Responsibilities
//!
//! - Keep a per-thread scope stack and per-thread node totals (inclusive time,
//!   self time and calls).
//! - Merge every thread's totals into one summary per frame, with roots
//!   grouped by the kind of thread they opened on.
//! - Measure what recording itself costs, and warn once about a coarse call
//!   site that runs more often than the frame budget.
//! - Answer whether a lane should be recorded at all, so nothing is paid for
//!   while the switch is off.
//!
//! # Design
//!
//! The state lives in `pill_core.dll`, the one copy every DLL shares. Each
//! thread owns a slot behind a mutex: only its own scopes write to it, so the
//! lock is uncontended until the end-of-frame step takes every slot once.
//! A node is `(parent node, call site, name)`; the first sight of one registers
//! it, and a per-thread child cache answers the hot lookups. Out-of-order ends
//! - what `end_unfinished_scopes` produces for managed scopes - close the scopes
//! above the one named, so the stack always unwinds.
//!
//! The end-of-frame step runs after the `frame` scope has closed. It hands one
//! summary to the sink; the capture producer reads that sink for the frame's
//! `scope_totals` rows and its dropped-scope count.

// Standard library
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

// Current crate
use crate::platform::Instant;
use crate::profiling::call_site::{CallSite, CallSiteRecord, Lane};
use crate::profiling::scope_name::ScopeName;
use crate::profiling::DEFAULT_SCOPE_COLOR;

// =============================================================================
// Level
// =============================================================================

/// How much of the profiling front the recorder measures.
///
/// The levels themselves live beside the configuration
/// ([`ScopeLevel`](crate::profiling::level::ScopeLevel)), because a call site
/// resolves one with or without a recorder compiled in; the recorder is one of
/// the two backends that obey it.
pub use crate::profiling::level::ScopeLevel as RecordingLevel;

const OFF: u8 = 0;
const STANDARD: u8 = 1;
const DETAILED: u8 = 2;

static LEVEL: AtomicU8 = AtomicU8::new(OFF);

/// Sets how much the recorder measures from now on.
///
/// Turning recording on measures the cost of a scope first, so every frame's
/// overhead can be reported. Turning it off drops any scope still open.
pub fn set_recording_level(level: RecordingLevel) {
    let encoded = match level {
        RecordingLevel::Off => OFF,
        RecordingLevel::Standard => STANDARD,
        RecordingLevel::Detailed => DETAILED,
    };
    LEVEL.store(encoded, Ordering::Release);
    if level == RecordingLevel::Off {
        reset_threads();
    } else if SCOPE_COST_NS.load(Ordering::Relaxed) == 0 {
        calibrate();
    }
}

/// The level the recorder is running at.
pub fn recording_level() -> RecordingLevel {
    match LEVEL.load(Ordering::Acquire) {
        STANDARD => RecordingLevel::Standard,
        DETAILED => RecordingLevel::Detailed,
        _ => RecordingLevel::Off,
    }
}

/// Whether a scope on `lane` should be recorded right now.
#[inline(never)]
pub fn wants(lane: Lane) -> bool {
    let level = LEVEL.load(Ordering::Acquire);
    match lane {
        Lane::Coarse => level >= STANDARD,
        Lane::Fine => level >= DETAILED,
    }
}

// =============================================================================
// Frame Summary
// =============================================================================

/// Which kind of thread a root scope opened on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootKind {
    /// The thread that runs the frame.
    Frame,
    /// Any other thread, such as a Rayon worker.
    Other,
}

/// One node's totals for one frame.
#[derive(Debug, Clone)]
pub struct NodeSummary {
    /// The node's id, stable for the run.
    pub node: u32,
    /// The enclosing node, or `0` for a root.
    pub parent: u32,
    /// The call site's interned id.
    pub call_site: u32,
    /// The scope name's interned id.
    pub name: u32,
    /// The lane the node belongs to.
    pub lane: Lane,
    /// Which kind of thread the node rooted on, when it is a root.
    pub root: RootKind,
    /// Time spent inside the node and everything it contains, in
    /// nanoseconds, summed across its calls.
    pub inclusive_ns: u64,
    /// Time spent in the node's own work, with its children removed.
    pub self_ns: u64,
    /// How many times the node was entered.
    pub calls: u64,
}

/// One frame's measured tree.
#[derive(Debug, Clone, Default)]
pub struct FrameSummary {
    /// How many scopes closed during the frame.
    pub scopes: u64,
    /// Fine-lane scopes not recorded into a capture because this frame's
    /// [`FINE_SCOPE_BUDGET`] was reached.
    pub dropped_scopes: u64,
    /// The cost of recording them: scopes times the measured cost of one scope.
    pub overhead_ns: u64,
    /// Every node that recorded something, in the order it was created.
    pub nodes: Vec<NodeSummary>,
}

/// Takes the oldest summary the recorder has not handed out yet.
pub fn took_frame() -> Option<FrameSummary> {
    frame_sink().lock().ok()?.pop_front()
}

const SINK_LIMIT: usize = 16;

static FRAMES: OnceLock<Mutex<VecDeque<FrameSummary>>> = OnceLock::new();

fn frame_sink() -> &'static Mutex<VecDeque<FrameSummary>> {
    FRAMES.get_or_init(|| Mutex::new(VecDeque::with_capacity(SINK_LIMIT)))
}

static SCOPE_COST_NS: AtomicU64 = AtomicU64::new(0);

/// The measured cost of one recorded scope, in nanoseconds.
pub fn scope_cost_ns() -> u64 {
    SCOPE_COST_NS.load(Ordering::Relaxed)
}

// =============================================================================
// The Clock
// =============================================================================

static PLATFORM_ORIGIN: OnceLock<Instant> = OnceLock::new();

/// Nanoseconds since the recorder's clock started.
///
/// The platform clock is the one kept: a cycle counter measured against it in
/// an A/B run changed no metric significantly, so the extra calibration and
/// the target-specific unsafe code earn nothing.
#[inline(never)]
fn now_ns() -> u64 {
    PLATFORM_ORIGIN
        .get_or_init(Instant::now)
        .elapsed()
        .as_nanos() as u64
}

fn calibrate() {
    const SAMPLES: u64 = 4096;
    let start = Instant::now();
    for _ in 0..SAMPLES {
        let _ = Instant::now();
    }
    let elapsed = start.elapsed().as_nanos() as u64;
    SCOPE_COST_NS.store(elapsed / SAMPLES, Ordering::Relaxed);
}

// =============================================================================
// Node Registry
// =============================================================================

#[derive(Debug, Clone)]
struct NodeRecord {
    parent: u32,
    call_site: u32,
    name: u32,
    lane: Lane,
    root: RootKind,
    color: u32,
}

#[derive(Default)]
struct NodeTable {
    nodes: Vec<NodeRecord>,
    by_key: HashMap<(u32, u32, u32, u8), u32>,
}

static NODES: OnceLock<Mutex<NodeTable>> = OnceLock::new();

fn nodes() -> MutexGuard<'static, NodeTable> {
    NODES
        .get_or_init(|| Mutex::new(NodeTable::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn intern_node(
    parent: u32,
    call_site: u32,
    name: u32,
    lane: Lane,
    root: RootKind,
    color: u32,
) -> u32 {
    let root_key = match root {
        RootKind::Frame => 0,
        RootKind::Other => 1,
    };
    let mut table = nodes();
    let key = (parent, call_site, name, root_key);
    if let Some(&node) = table.by_key.get(&key) {
        if color != DEFAULT_SCOPE_COLOR {
            set_node_color_locked(&mut table, node, color);
        }
        return node;
    }
    let node = table.nodes.len() as u32 + 1;
    table.nodes.push(NodeRecord {
        parent,
        call_site,
        name,
        lane,
        root,
        color,
    });
    table.by_key.insert(key, node);
    node
}

fn set_node_color_locked(table: &mut NodeTable, node: u32, color: u32) {
    if let Some(record) = table.nodes.get_mut(node as usize - 1) {
        if record.color == DEFAULT_SCOPE_COLOR {
            record.color = color;
        }
    }
}

/// Returns the record of one node id.
pub fn node_record(node: u32) -> Option<(u32, u32, u32, Lane, RootKind, u32)> {
    let table = nodes();
    let record = table.nodes.get(node as usize - 1)?;
    Some((
        record.parent,
        record.call_site,
        record.name,
        record.lane,
        record.root,
        record.color,
    ))
}

/// Returns the call-site record one interned id names.
pub(crate) fn call_site_record(call_site: u32) -> Option<&'static CallSiteRecord> {
    if call_site == 0 {
        return None;
    }
    Some(crate::profiling::call_site::record(call_site))
}

/// Returns the text of a name id a node summary carries.
pub(crate) fn name_text(name: u32) -> &'static str {
    crate::profiling::scope_name::text_by_id(name)
}

// =============================================================================
// Per-thread State
// =============================================================================

#[derive(Default)]
struct NodeTotals {
    inclusive_ns: u64,
    self_ns: u64,
    calls: u64,
}

#[derive(Default)]
struct ThreadTotals {
    totals: HashMap<u32, NodeTotals>,
    coarse_calls: HashMap<u32, u64>,
    fine_scopes: u64,
    fine_dropped: u64,
}

struct OpenScope {
    token: u64,
    node: u32,
    call_site: u32,
    start_ns: u64,
    begin_ns: u64,
    scope: u64,
    child_ns: u64,
    text: Option<String>,
}

struct ThreadState {
    totals: ThreadTotals,
    stack: Vec<OpenScope>,
    child_cache: HashMap<(u32, u32, u32, u8), u32>,
    next_token: u64,
    next_scope: u64,
    index: u32,
}

static NEXT_THREAD_INDEX: AtomicU64 = AtomicU64::new(0);

static THREADS: OnceLock<Mutex<Vec<Weak<Mutex<ThreadState>>>>> = OnceLock::new();

fn thread_registry() -> MutexGuard<'static, Vec<Weak<Mutex<ThreadState>>>> {
    THREADS
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Totals of threads that have exited since the last frame boundary.
///
/// A thread that ends hands its totals here, so a frame still reports the
/// scopes a short-lived worker closed.
static RETIRED: OnceLock<Mutex<ThreadTotals>> = OnceLock::new();

fn retired() -> MutexGuard<'static, ThreadTotals> {
    RETIRED
        .get_or_init(|| Mutex::new(ThreadTotals::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The thread-local handle, whose drop hands the thread's totals over.
struct ThreadHandle(RefCell<Option<Arc<Mutex<ThreadState>>>>);

impl Drop for ThreadHandle {
    fn drop(&mut self) {
        if let Some(state) = self.0.borrow_mut().take() {
            let mut thread = lock_thread(&state);
            merge_totals(&mut retired(), &mut thread.totals);
        }
    }
}

thread_local! {
    static THREAD: ThreadHandle = const { ThreadHandle(RefCell::new(None)) };
    static IS_FRAME_THREAD: Cell<bool> = const { Cell::new(false) };
}

fn merge_totals(into: &mut ThreadTotals, from: &mut ThreadTotals) {
    for (node, totals) in from.totals.drain() {
        let merged = into.totals.entry(node).or_default();
        merged.inclusive_ns += totals.inclusive_ns;
        merged.self_ns += totals.self_ns;
        merged.calls += totals.calls;
    }
    for (call_site, calls) in from.coarse_calls.drain() {
        *into.coarse_calls.entry(call_site).or_insert(0) += calls;
    }
    into.fine_scopes += from.fine_scopes;
    into.fine_dropped += from.fine_dropped;
    from.fine_scopes = 0;
    from.fine_dropped = 0;
}

fn thread_state() -> Arc<Mutex<ThreadState>> {
    THREAD.with(|slot| {
        if let Some(state) = slot.0.borrow().as_ref() {
            return Arc::clone(state);
        }
        let state = Arc::new(Mutex::new(ThreadState {
            totals: ThreadTotals::default(),
            stack: Vec::new(),
            child_cache: HashMap::new(),
            next_token: 1,
            next_scope: 1,
            index: NEXT_THREAD_INDEX.fetch_add(1, Ordering::Relaxed) as u32,
        }));
        thread_registry().push(Arc::downgrade(&state));
        *slot.0.borrow_mut() = Some(Arc::clone(&state));
        state
    })
}

fn lock_thread(state: &Arc<Mutex<ThreadState>>) -> MutexGuard<'_, ThreadState> {
    state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[inline(never)]
fn thread_node(
    thread: &mut ThreadState,
    parent: u32,
    call_site: u32,
    name: u32,
    lane: Lane,
    root: RootKind,
    color: u32,
) -> u32 {
    let root_key = match root {
        RootKind::Frame => 0,
        RootKind::Other => 1,
    };
    let key = (parent, call_site, name, root_key);
    if let Some(&node) = thread.child_cache.get(&key) {
        if color != DEFAULT_SCOPE_COLOR {
            let mut table = nodes();
            set_node_color_locked(&mut table, node, color);
        }
        return node;
    }
    let node = intern_node(parent, call_site, name, lane, root, color);
    thread.child_cache.insert(key, node);
    node
}

// =============================================================================
// Entering and Leaving one Scope
// =============================================================================

/// Enters a scope, returning the token that closes it.
#[inline(never)]
pub(crate) fn enter(call_site: &'static CallSite, name: ScopeName, lane: Lane) -> Option<u64> {
    enter_colored(call_site, name, lane, DEFAULT_SCOPE_COLOR)
}

/// Enters a scope drawn in `color` (`0xRRGGBB`, or `0` for the default).
#[inline(never)]
pub(crate) fn enter_colored(
    call_site: &'static CallSite,
    name: ScopeName,
    lane: Lane,
    color: u32,
) -> Option<u64> {
    if !wants(lane) {
        return None;
    }
    let resolved = call_site.resolve();
    let state = thread_state();
    let mut thread = lock_thread(&state);
    let parent = thread.stack.last().map_or(0, |scope| scope.node);
    let root = if parent == 0 {
        if IS_FRAME_THREAD.with(Cell::get) {
            RootKind::Frame
        } else {
            RootKind::Other
        }
    } else {
        RootKind::Other
    };
    let node = thread_node(&mut thread, parent, resolved, name.id(), lane, root, color);
    let token = thread.next_token;
    thread.next_token += 1;
    let capture_scopes = crate::profiling::scope_export::is_installed();
    let over_budget = if capture_scopes && lane == Lane::Fine {
        thread.totals.fine_scopes += 1;
        if thread.totals.fine_scopes > FINE_SCOPE_BUDGET {
            thread.totals.fine_dropped += 1;
            true
        } else {
            false
        }
    } else {
        false
    };
    let scope = if capture_scopes && !over_budget {
        let scope = thread.next_scope;
        thread.next_scope += 1;
        scope
    } else {
        0
    };
    let begin_ns = if scope != 0 {
        crate::profiling::scope_export::now_ns()
    } else {
        0
    };
    thread.stack.push(OpenScope {
        token,
        node,
        call_site: resolved,
        start_ns: now_ns(),
        begin_ns,
        scope,
        child_ns: 0,
        text: None,
    });
    Some(token)
}

/// Adds detail text to the scope a token names, one line per call.
pub(crate) fn set_scope_text(token: u64, text: String) {
    let state = thread_state();
    let mut thread = lock_thread(&state);
    if let Some(scope) = thread.stack.iter_mut().find(|scope| scope.token == token) {
        match &mut scope.text {
            Some(existing) => {
                existing.push('\n');
                existing.push_str(&text);
            }
            None => scope.text = Some(text),
        }
    }
}

/// Whether the scope a token names will send scope records to the capture.
pub(crate) fn scope_has_capture(token: u64) -> bool {
    if !crate::profiling::scope_export::is_installed() {
        return false;
    }
    let state = thread_state();
    let thread = lock_thread(&state);
    thread
        .stack
        .iter()
        .rev()
        .find(|scope| scope.token == token)
        .is_some_and(|scope| scope.scope != 0)
}

/// Closes the scope a token names, closing any scope opened after it first.
#[inline(never)]
pub(crate) fn exit(token: u64) {
    let state = thread_state();
    let mut thread = lock_thread(&state);
    close_through(&mut thread, token);
}

fn close_through(thread: &mut ThreadState, token: u64) {
    let Some(index) = thread.stack.iter().position(|scope| scope.token == token) else {
        return;
    };
    while thread.stack.len() > index {
        close_top(thread);
    }
}

fn close_top(thread: &mut ThreadState) {
    let Some(scope) = thread.stack.pop() else {
        return;
    };
    let inclusive_ns = now_ns().saturating_sub(scope.start_ns);
    let self_ns = inclusive_ns.saturating_sub(scope.child_ns);
    let totals = thread.totals.totals.entry(scope.node).or_default();
    totals.inclusive_ns += inclusive_ns;
    totals.self_ns += self_ns;
    totals.calls += 1;
    if let Some(parent) = thread.stack.last_mut() {
        parent.child_ns += inclusive_ns;
    }
    if let Some((_, _, _, lane, _, _)) = node_record_cached(scope.node) {
        if lane == Lane::Coarse {
            *thread
                .totals
                .coarse_calls
                .entry(scope.call_site)
                .or_insert(0) += 1;
        }
    }
    if scope.scope != 0 && crate::profiling::scope_export::is_installed() {
        let parent_scope = thread.stack.last().map_or(0, |parent| parent.scope);
        let thread_index = thread.index;
        if let Some(record) = call_site_record(scope.call_site) {
            crate::profiling::scope_export::ensure_call_site(
                scope.call_site,
                record.name,
                record.function,
                record.file,
                record.line(),
                record.lane,
            );
        }
        crate::profiling::scope_export::ensure_thread(
            thread_index,
            IS_FRAME_THREAD.with(Cell::get),
        );
        crate::profiling::scope_export::emit_scope(
            scope.scope,
            scope.node,
            parent_scope,
            thread_index,
            scope.begin_ns,
            crate::profiling::scope_export::now_ns(),
            scope.text,
        );
    }
}

fn node_record_cached(node: u32) -> Option<(u32, u32, u32, Lane, RootKind, u32)> {
    let table = nodes();
    let record = table.nodes.get(node as usize - 1)?;
    Some((
        record.parent,
        record.call_site,
        record.name,
        record.lane,
        record.root,
        record.color,
    ))
}

// =============================================================================
// The Frame Boundary
// =============================================================================

/// Marks the calling thread as the one that runs the frame.
pub fn begin_frame() {
    IS_FRAME_THREAD.with(|flag| flag.set(true));
}

/// How many times one coarse call site may run in one frame before the
/// recorder warns about it.
///
/// The coarse lane holds scopes that run a bounded number of times per frame;
/// the per-entity scopes live on the fine lane. The highest coarse call site
/// in a measured `pills_iteration` run reached 80 calls in one frame (the
/// query's worker groups); a per-entity scope reaches one call per entity, so
/// this budget sits well above every bounded site and far below the fine
/// lane.
const COARSE_CALL_BUDGET: u64 = 4_096;

/// The most fine-lane scopes one frame records into a capture.
///
/// Measured on the 100k-entity benchmark at `detailed` level on the development
/// host: a steady frame recorded 144 scopes (p95 144), and the entity-spawn
/// frame recorded 400,124 scopes (four per entity), at 34.9 fps and 0.84 MB/s
/// of scope records. This budget sits well above every steady frame and caps
/// the spawn burst; past it a fine scope still counts in the recorder's totals,
/// but is not sent to the capture and is counted in the frame's drop record.
pub(crate) const FINE_SCOPE_BUDGET: u64 = 20_000;

static WARNED_CALL_SITES: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();

/// Ends the frame: merges every thread's totals into one summary and hands it
/// to the sink.
///
/// It also closes the frame in the capture: the frame's index moves, and the
/// scope stream receives a marker naming it, so every later record says which
/// frame it came from.
pub fn end_frame() {
    if recording_level() != RecordingLevel::Off {
        record_frame_summary();
    }
    crate::capture::finish_frame();
}

fn record_frame_summary() {
    let mut summary = FrameSummary::default();
    let mut merged: HashMap<u32, NodeTotals> = HashMap::new();
    let mut coarse_calls: HashMap<u32, u64> = HashMap::new();
    let mut live_threads: Vec<Weak<Mutex<ThreadState>>> = Vec::new();

    let mut retired_totals = retired();
    for (node, totals) in retired_totals.totals.drain() {
        let merged_totals = merged.entry(node).or_default();
        merged_totals.inclusive_ns += totals.inclusive_ns;
        merged_totals.self_ns += totals.self_ns;
        merged_totals.calls += totals.calls;
    }
    for (call_site, calls) in retired_totals.coarse_calls.drain() {
        *coarse_calls.entry(call_site).or_insert(0) += calls;
    }
    summary.dropped_scopes += retired_totals.fine_dropped;
    retired_totals.fine_scopes = 0;
    retired_totals.fine_dropped = 0;
    drop(retired_totals);

    for thread in thread_registry().iter() {
        let Some(state) = thread.upgrade() else {
            continue;
        };
        live_threads.push(Arc::downgrade(&state));
        let mut thread = lock_thread(&state);
        for (node, totals) in thread.totals.totals.drain() {
            let merged_totals = merged.entry(node).or_default();
            merged_totals.inclusive_ns += totals.inclusive_ns;
            merged_totals.self_ns += totals.self_ns;
            merged_totals.calls += totals.calls;
        }
        for (call_site, calls) in thread.totals.coarse_calls.drain() {
            *coarse_calls.entry(call_site).or_insert(0) += calls;
        }
        summary.dropped_scopes += thread.totals.fine_dropped;
        thread.totals.fine_scopes = 0;
        thread.totals.fine_dropped = 0;
    }
    if let Ok(mut registry) = THREADS.get_or_init(|| Mutex::new(Vec::new())).lock() {
        *registry = live_threads;
    }

    let mut node_ids: Vec<u32> = merged.keys().copied().collect();
    node_ids.sort_unstable();
    for node in node_ids {
        let Some((parent, call_site, name, lane, root, _color)) = node_record_cached(node) else {
            continue;
        };
        let totals = &merged[&node];
        summary.scopes += totals.calls;
        summary.nodes.push(NodeSummary {
            node,
            parent,
            call_site,
            name,
            lane,
            root,
            inclusive_ns: totals.inclusive_ns,
            self_ns: totals.self_ns,
            calls: totals.calls,
        });
    }
    summary.overhead_ns = summary.scopes * scope_cost_ns();

    warn_over_budget(&coarse_calls);

    if let Ok(mut sink) = frame_sink().lock() {
        if sink.len() >= SINK_LIMIT {
            sink.pop_front();
        }
        sink.push_back(summary);
    }
}

fn warn_over_budget(coarse_calls: &HashMap<u32, u64>) {
    for (&call_site, &calls) in coarse_calls {
        if calls <= COARSE_CALL_BUDGET {
            continue;
        }
        let warned = WARNED_CALL_SITES.get_or_init(|| Mutex::new(HashSet::new()));
        let Ok(mut warned) = warned.lock() else {
            continue;
        };
        if !warned.insert(call_site) {
            continue;
        }
        let Some(record) = call_site_record(call_site) else {
            continue;
        };
        crate::warn!(
            target: "engine",
            "scope profiling | a coarse call site ran {} times in one frame, over the budget of {} | file={} line={}",
            calls,
            COARSE_CALL_BUDGET,
            record.file,
            record.line()
        );
    }
}

fn reset_threads() {
    for thread in thread_registry().iter() {
        if let Some(state) = thread.upgrade() {
            let mut state = lock_thread(&state);
            state.stack.clear();
            state.totals = ThreadTotals::default();
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

/// Serializes the tests that share the recorder's process-wide state.
#[cfg(test)]
pub(crate) fn test_lock() -> MutexGuard<'static, ()> {
    static TEST_LOCK: Mutex<()> = Mutex::new(());
    TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod recorder_tests;
