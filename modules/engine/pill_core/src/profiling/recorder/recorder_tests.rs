//! Tests of the scope recorder.
//!
//! # Responsibilities
//!
//! - Prove nesting, self time and call counts; that an out-of-order end closes
//!   the scopes above it; that a worker's root is tagged as another thread;
//!   that nothing records while the switch is off; and that a scope left open
//!   at the frame boundary carries over.

// Current crate
use super::*;
use crate::profiling::call_site::{CallSite, Lane};
use crate::profiling::guard::ScopeGuard;
use crate::profiling::level::{self, ScopeLevel, ScopeProfilingConfiguration};

static FINE_SITE: CallSite = CallSite::new(
    "recorder test fine",
    "tests",
    "tests.rs",
    13,
    1,
    0,
    Lane::Fine,
);

static FINE_LINES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn collect_fine_line(line: &str) {
    FINE_LINES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(line.to_owned());
}

static OUTER: CallSite = CallSite::new(
    "recorder test outer",
    "tests",
    "tests.rs",
    10,
    1,
    0,
    Lane::Coarse,
);
static INNER: CallSite = CallSite::new(
    "recorder test inner",
    "tests",
    "tests.rs",
    11,
    1,
    0,
    Lane::Coarse,
);
static WORKER: CallSite = CallSite::new(
    "recorder test worker",
    "tests",
    "tests.rs",
    12,
    1,
    0,
    Lane::Coarse,
);

fn begin(level: RecordingLevel) -> std::sync::MutexGuard<'static, ()> {
    let guard = test_lock();
    set_recording_level(RecordingLevel::Off);
    while took_frame().is_some() {}
    set_recording_level(level);
    begin_frame();
    guard
}

fn name(text: &str) -> ScopeName {
    ScopeName::intern(text)
}

/// The level names are `off`, `standard` and `detailed`, and each one spells
/// back what it parsed.
#[test]
fn the_levels_are_off_standard_and_detailed() {
    for level in [
        RecordingLevel::Off,
        RecordingLevel::Standard,
        RecordingLevel::Detailed,
    ] {
        assert_eq!(
            RecordingLevel::parse(level.as_str()),
            Some(level),
            "{} parses back to itself",
            level.as_str()
        );
    }
    assert_eq!(
        RecordingLevel::parse("  DETAILED "),
        Some(RecordingLevel::Detailed)
    );
    for former in ["coarse", "fine"] {
        assert_eq!(
            RecordingLevel::parse(former),
            None,
            "`{former}` is no longer a level name"
        );
    }
}

/// `standard` records the coarse lane and not the fine one; `detailed` records
/// both.
#[test]
fn the_levels_select_their_lanes() {
    let _lock = test_lock();
    set_recording_level(RecordingLevel::Standard);
    assert!(wants(Lane::Coarse));
    assert!(!wants(Lane::Fine));
    set_recording_level(RecordingLevel::Detailed);
    assert!(wants(Lane::Coarse));
    assert!(wants(Lane::Fine));
    set_recording_level(RecordingLevel::Off);
    assert!(!wants(Lane::Coarse));
    assert!(!wants(Lane::Fine));
}

#[test]
fn nesting_sets_self_time_and_calls() {
    let _lock = begin(RecordingLevel::Standard);
    let outer =
        enter(&OUTER, name("recorder test outer name"), Lane::Coarse).expect("outer records");
    let inner =
        enter(&INNER, name("recorder test inner name"), Lane::Coarse).expect("inner records");
    exit(inner);
    exit(outer);
    end_frame();

    let frame = took_frame().expect("one frame was recorded");
    assert!(frame.scopes >= 2, "both scopes closed");
    let inner_node = frame
        .nodes
        .iter()
        .find(|node| node.call_site == INNER.id())
        .expect("the inner node exists");
    let outer_node = frame
        .nodes
        .iter()
        .find(|node| node.call_site == OUTER.id())
        .expect("the outer node exists");
    assert_eq!(outer_node.calls, 1);
    assert_eq!(inner_node.calls, 1);
    assert!(outer_node.inclusive_ns >= inner_node.inclusive_ns);
    assert_eq!(
        outer_node.self_ns,
        outer_node
            .inclusive_ns
            .saturating_sub(inner_node.inclusive_ns)
    );
    assert!(inner_node.parent != 0, "the inner scope has a parent");
}

#[test]
fn an_out_of_order_end_closes_the_scopes_above_it() {
    let _lock = begin(RecordingLevel::Standard);
    let outer = enter(&OUTER, name("recorder test order outer"), Lane::Coarse).expect("outer");
    let _inner = enter(&INNER, name("recorder test order inner"), Lane::Coarse).expect("inner");
    // The managed path can end an earlier scope first; both must close.
    exit(outer);
    end_frame();

    let frame = took_frame().expect("one frame was recorded");
    assert!(frame.nodes.iter().any(|node| node.call_site == OUTER.id()));
    assert!(frame.nodes.iter().any(|node| node.call_site == INNER.id()));
}

#[test]
fn a_worker_root_is_tagged_as_another_thread() {
    let _lock = begin(RecordingLevel::Standard);
    std::thread::spawn(|| {
        let token = enter(&WORKER, name("recorder test worker name"), Lane::Coarse);
        if let Some(token) = token {
            exit(token);
        }
    })
    .join()
    .expect("the worker runs");
    let root = enter(&OUTER, name("recorder test frame root"), Lane::Coarse).expect("root");
    exit(root);
    end_frame();

    let frame = took_frame().expect("one frame was recorded");
    let worker = frame
        .nodes
        .iter()
        .find(|node| node.call_site == WORKER.id())
        .expect("the worker node exists");
    let frame_root = frame
        .nodes
        .iter()
        .find(|node| node.call_site == OUTER.id())
        .expect("the frame root exists");
    assert_eq!(worker.root, RootKind::Other);
    assert_eq!(worker.parent, 0);
    assert_eq!(frame_root.root, RootKind::Frame);
}

#[test]
fn nothing_records_while_the_switch_is_off() {
    let _lock = begin(RecordingLevel::Off);
    assert!(enter(&OUTER, name("recorder test off"), Lane::Coarse).is_none());
    end_frame();
    assert!(took_frame().is_none());
}

#[test]
fn a_scope_still_open_at_the_boundary_carries_over() {
    let _lock = begin(RecordingLevel::Standard);
    let token = enter(&OUTER, name("recorder test carried"), Lane::Coarse).expect("open");
    end_frame();
    let open_frame = took_frame().expect("the boundary still hands a frame over");
    assert!(!open_frame
        .nodes
        .iter()
        .any(|node| node.call_site == OUTER.id()));
    exit(token);
    end_frame();
    let closed_frame = took_frame().expect("the closing frame is handed over");
    assert!(closed_frame
        .nodes
        .iter()
        .any(|node| node.call_site == OUTER.id()));
}

/// Two call sites in different modules, one of them silenced by a target.
static SILENCED_SITE: CallSite = CallSite::new(
    "recorder test silenced",
    "recorder_test_silenced_module",
    "tests.rs",
    20,
    1,
    0,
    Lane::Coarse,
);
static RECORDED_SITE: CallSite = CallSite::new(
    "recorder test recorded",
    "recorder_test_recorded_module",
    "tests.rs",
    21,
    1,
    0,
    Lane::Coarse,
);

#[test]
fn a_call_site_set_to_off_records_nothing_while_another_records() {
    let _level_lock = level::test_lock();
    let _lock = begin(RecordingLevel::Standard);
    level::apply(ScopeProfilingConfiguration::new(
        ScopeLevel::Standard,
        vec![("recorder_test_silenced_module".to_string(), ScopeLevel::Off)],
    ));
    let recorded = ScopeGuard::enter(&RECORDED_SITE);
    let silenced = ScopeGuard::enter(&SILENCED_SITE);
    drop(silenced);
    drop(recorded);
    end_frame();
    let frame = took_frame().expect("the recorded scope hands a frame over");
    level::clear();

    assert!(
        frame
            .nodes
            .iter()
            .any(|node| node.call_site == RECORDED_SITE.id()),
        "the call site the target lets through records its node"
    );
    assert_eq!(
        SILENCED_SITE.id(),
        0,
        "a silenced call site is decided before it interns, so it never reaches a backend"
    );
}

/// A scope opened from an interned handle carries the name it was interned
/// under, which is what a managed runtime that kept the id relies on.
#[test]
fn a_named_dynamic_scope_carries_its_interned_name() {
    let _lock = begin(RecordingLevel::Standard);
    let interned = name("recorder test managed name");
    let scope = ScopeGuard::new_dynamic_named(interned);
    drop(scope);
    end_frame();

    let frame = took_frame().expect("the scope hands a frame over");
    let node = frame
        .nodes
        .iter()
        .find(|node| node.name == interned.id())
        .expect("the node carries the interned name id");
    assert_eq!(node.calls, 1);
    assert_eq!(
        crate::profiling::scope_name::text_by_id(node.name),
        "recorder test managed name"
    );
}

#[test]
fn fine_scopes_past_the_budget_are_dropped_and_counted() {
    let _capture_lock = crate::capture::capture_test_lock();
    crate::capture::reset_direct_sink_for_test();
    FINE_LINES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    assert!(crate::capture::install_direct_sink(
        crate::capture::ChannelSelection::from_names(["scopes"]),
        collect_fine_line
    ));
    let _lock = begin(RecordingLevel::Detailed);
    let total = FINE_SCOPE_BUDGET + 5;
    let fine_name = name("recorder test fine name");
    for _ in 0..total {
        let token = enter(&FINE_SITE, fine_name, Lane::Fine).expect("a fine scope records");
        exit(token);
    }
    end_frame();
    crate::capture::reset_direct_sink_for_test();
    let lines: Vec<String> = FINE_LINES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let mut recorded = 0u64;
    let mut dropped = 0u64;
    for line in &lines {
        let record: serde_json::Value = serde_json::from_str(line).expect("a sink line is JSON");
        if record["kind"] == "scope_batch" {
            recorded += record["s"].as_array().map_or(0, |ids| ids.len() as u64);
        } else if record["kind"] == "dropped" {
            dropped += record["count"].as_u64().unwrap_or(0);
        }
    }
    assert_eq!(recorded, FINE_SCOPE_BUDGET, "scopes recorded in the batch");
    assert_eq!(dropped, total - FINE_SCOPE_BUDGET, "dropped scopes");
    assert_eq!(recorded + dropped, total, "every fine scope accounted for");
}

#[test]
fn a_runtime_named_colored_scope_sends_its_name_color_and_text() {
    let _capture_lock = crate::capture::capture_test_lock();
    crate::capture::reset_direct_sink_for_test();
    FINE_LINES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    assert!(crate::capture::install_direct_sink(
        crate::capture::ChannelSelection::from_names(["scopes"]),
        collect_fine_line
    ));
    let _lock = begin(RecordingLevel::Standard);
    let runtime_name = name("recorder test runtime name");
    let colored = ScopeGuard::enter_named_colored(&OUTER, runtime_name, 0x33_66_99);
    colored.text(format_args!("bodies={}", 64));
    drop(colored);
    let long_text = "x".repeat(300);
    let truncated = ScopeGuard::enter(&INNER);
    truncated.text(format_args!("{long_text}"));
    drop(truncated);
    end_frame();
    crate::capture::reset_direct_sink_for_test();
    let lines: Vec<String> = FINE_LINES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let records: Vec<serde_json::Value> = lines
        .iter()
        .map(|line| serde_json::from_str(line).expect("a sink line is JSON"))
        .collect();
    let named_node = records
        .iter()
        .find(|record| {
            record["kind"] == "scope_node" && record["name"] == "recorder test runtime name"
        })
        .expect("the runtime-named node is sent with its name");
    assert_eq!(named_node["color"], 0x33_66_99, "{named_node}");
    let batch = records
        .iter()
        .find(|record| record["kind"] == "scope_batch")
        .expect("the scopes are sent in a batch");
    let texts = batch["text"]
        .as_array()
        .expect("the batch has a text column");
    assert!(
        texts.iter().any(|entry| entry[1] == "bodies=64"),
        "{texts:?}"
    );
    let cut = texts
        .iter()
        .map(|entry| entry[1].as_str().expect("text entries are strings"))
        .find(|text| text.ends_with('…'))
        .expect("the long text is cut with an ellipsis");
    assert_eq!(
        cut.len(),
        256,
        "cut text keeps 256 bytes including the ellipsis"
    );
}
