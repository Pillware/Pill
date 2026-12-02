//! Tests of the scope recorder.
//!
//! # Responsibilities
//!
//! - Prove nesting, self time and call counts; that an out-of-order end closes
//!   the zones above it; that a worker's root is tagged as another thread;
//!   that nothing records while the switch is off; and that a zone left open
//!   at the frame boundary carries over.

// Current crate
use super::*;
use crate::profiling::call_site::{CallSite, Lane};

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

#[test]
fn nesting_sets_self_time_and_calls() {
    let _lock = begin(RecordingLevel::Coarse);
    let outer =
        enter(&OUTER, name("recorder test outer name"), Lane::Coarse).expect("outer records");
    let inner =
        enter(&INNER, name("recorder test inner name"), Lane::Coarse).expect("inner records");
    exit(inner);
    exit(outer);
    end_frame();

    let frame = took_frame().expect("one frame was recorded");
    assert!(frame.zones >= 2, "both zones closed");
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
    assert!(inner_node.parent != 0, "the inner zone has a parent");
}

#[test]
fn an_out_of_order_end_closes_the_zones_above_it() {
    let _lock = begin(RecordingLevel::Coarse);
    let outer = enter(&OUTER, name("recorder test order outer"), Lane::Coarse).expect("outer");
    let _inner = enter(&INNER, name("recorder test order inner"), Lane::Coarse).expect("inner");
    // The managed path can end an earlier zone first; both must close.
    exit(outer);
    end_frame();

    let frame = took_frame().expect("one frame was recorded");
    assert!(frame.nodes.iter().any(|node| node.call_site == OUTER.id()));
    assert!(frame.nodes.iter().any(|node| node.call_site == INNER.id()));
}

#[test]
fn a_worker_root_is_tagged_as_another_thread() {
    let _lock = begin(RecordingLevel::Coarse);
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
fn a_zone_still_open_at_the_boundary_carries_over() {
    let _lock = begin(RecordingLevel::Coarse);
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
