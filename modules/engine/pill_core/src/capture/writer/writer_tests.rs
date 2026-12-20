//! Tests for the v3 capture writer's record shapes.
//!
//! # Responsibilities
//!
//! - Prove every record the checked-in sample capture holds is the exact line
//!   the writer serializes for the matching value.
//! - Prove a full writer queue reports its drops against the frame they came
//!   from.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::*;
use crate::capture::Unit;

const SAMPLE_CAPTURE: &str =
    include_str!("../../../../../../devops/benchmarks/pill-mark/sample_capture.jsonl");

#[test]
fn the_sample_capture_matches_the_writer_serialization() {
    let lines: Vec<&str> = SAMPLE_CAPTURE
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert!(lines.len() > 2);

    let sample_header: Value = serde_json::from_str(lines[0]).expect("sample header JSON");
    let mut expected_header: Value =
        serde_json::from_str(&header_line("export", None)).expect("writer header JSON");
    assert!(expected_header["pid"].is_u64());
    expected_header["pid"] = sample_header["pid"].clone();
    assert_eq!(expected_header, sample_header);

    let events = vec![
        TraceEvent::Channel(ChannelReport {
            name: "frame_time".into(),
            state: ChannelState::Gathered,
        }),
        TraceEvent::Channel(ChannelReport {
            name: "gpu_pass_times".into(),
            state: ChannelState::Gathered,
        }),
        TraceEvent::Channel(ChannelReport {
            name: "scopes".into(),
            state: ChannelState::Gathered,
        }),
        TraceEvent::Metric(MetricDefinition {
            id: 6,
            name: "engine.frame_time_ms".to_owned(),
            label: None,
            metric_type: MetricType::Histogram,
            unit: Unit::Milliseconds,
            channel: Some("frame_time".to_owned()),
            description: "Frontend frame time".to_owned(),
        }),
        TraceEvent::Metric(MetricDefinition {
            id: 1,
            name: "ecs.entities".to_owned(),
            label: None,
            metric_type: MetricType::Gauge,
            unit: Unit::Count,
            channel: Some("entity_count".to_owned()),
            description: "Entities in the world".to_owned(),
        }),
        TraceEvent::Metric(MetricDefinition {
            id: 5,
            name: "renderer.gpu_pass_ms".to_owned(),
            label: Some("pass".to_owned()),
            metric_type: MetricType::Histogram,
            unit: Unit::Milliseconds,
            channel: Some("gpu_pass_times".to_owned()),
            description: "GPU time per pass".to_owned(),
        }),
        TraceEvent::CallSite(CallSiteData {
            id: 2,
            name: "frame".to_owned(),
            function: "run".to_owned(),
            file: "src/lib.rs".to_owned(),
            line: 20,
            lane: "coarse".to_owned(),
        }),
        TraceEvent::CallSite(CallSiteData {
            id: 3,
            name: "step".to_owned(),
            function: "step".to_owned(),
            file: "src/physics.rs".to_owned(),
            line: 42,
            lane: "coarse".to_owned(),
        }),
        TraceEvent::Thread(ThreadData {
            id: 0,
            name: "main".to_owned(),
            frame_thread: true,
        }),
        TraceEvent::ScopeNode {
            node: 1,
            parent: 0,
            call_site: 2,
            name: None,
            color: None,
        },
        TraceEvent::ScopeNode {
            node: 2,
            parent: 1,
            call_site: 3,
            name: Some("physics".to_owned()),
            color: Some(16_711_680),
        },
        TraceEvent::ScopeBatch(ScopeBatch {
            frame: 12,
            thread: 0,
            t0: 100,
            ids: vec![1, 2],
            nodes: vec![1, 2],
            parents: vec![0, 1],
            begins: vec![0, 100],
            ends: vec![800, 500],
            texts: vec![(1, "bodies=64".to_owned())],
        }),
        TraceEvent::Frame(CapturedFrame {
            frame: 12,
            t_ns: 1000,
            values: vec![
                FrameValue {
                    metric_id: 6,
                    label: None,
                    value: 16.5,
                },
                FrameValue {
                    metric_id: 1,
                    label: None,
                    value: 256.0,
                },
                FrameValue {
                    metric_id: 5,
                    label: Some("opaque".to_owned()),
                    value: 0.35,
                },
            ],
            scope_totals: vec![
                ScopeTotalsRow {
                    node: 1,
                    inclusive_ms: 0.8,
                    self_ms: 0.4,
                    calls: 1,
                },
                ScopeTotalsRow {
                    node: 2,
                    inclusive_ms: 0.4,
                    self_ms: 0.4,
                    calls: 1,
                },
            ],
            late_values: BTreeMap::from([(
                10,
                vec![FrameValue {
                    metric_id: 5,
                    label: Some("shadow".to_owned()),
                    value: 0.42,
                }],
            )]),
            render_graphs: vec![RenderGraphData {
                frame: None,
                surface: 0,
                graph_json: "{\"schema_version\":1}".to_owned(),
            }],
        }),
        TraceEvent::Dropped {
            frame: 12,
            count: 4,
            total: 4,
        },
    ];
    let writer_lines: Vec<String> = events.iter().flat_map(serialize_trace_event).collect();
    let sample_body: Vec<String> = lines[1..lines.len() - 1]
        .iter()
        .map(|line| (*line).to_owned())
        .collect();
    assert_eq!(writer_lines, sample_body);

    let end: Value = serde_json::from_str(lines[lines.len() - 1]).expect("sample end JSON");
    assert_eq!(
        end,
        json!({"kind": "end", "frames": 12, "duration_ms": 200.5})
    );
}

#[test]
fn a_full_writer_queue_reports_drops_with_their_frame() {
    let _capture_lock = crate::capture::capture_test_lock();
    let path = std::env::temp_dir().join(format!(
        "pill_capture_drop_queue_test_{}.jsonl",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    WRITER_PAUSED.store(true, Ordering::Relaxed);
    assert!(install_environment_capture(
        Some(path.clone()),
        None,
        ChannelSelection::from_names(["scopes"])
    ));
    let mut dropped = 0;
    for index in 0..WRITER_QUEUE_CAPACITY + 8 {
        dropped += send_scope_batch(ScopeBatch {
            frame: 5,
            thread: 0,
            t0: 0,
            ids: vec![index as u64 + 1],
            nodes: vec![1],
            parents: vec![0],
            begins: vec![0],
            ends: vec![10],
            texts: Vec::new(),
        });
    }
    record_frame_drops(5, dropped);
    WRITER_PAUSED.store(false, Ordering::Relaxed);
    assert!(dropped > 0, "the paused writer queue did not fill");
    let deadline = crate::platform::Instant::now() + Duration::from_secs(5);
    while !pending_drops()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .is_empty()
        && crate::platform::Instant::now() < deadline
    {
        flush_pending_drops();
        std::thread::yield_now();
    }
    let deadline = crate::platform::Instant::now() + Duration::from_secs(5);
    loop {
        let (ack_sender, ack_receiver) = sync_channel(1);
        if send_command(WriterCommand::Flush(ack_sender))
            && ack_receiver.recv_timeout(Duration::from_secs(2)).is_ok()
        {
            break;
        }
        if crate::platform::Instant::now() >= deadline {
            break;
        }
        std::thread::yield_now();
    }
    reset_environment_capture_for_test();
    let text = std::fs::read_to_string(&path).expect("the export is readable");
    let _ = std::fs::remove_file(&path);

    let dropped_records: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("an export line is JSON"))
        .filter(|record: &Value| record["kind"] == "dropped")
        .collect();
    assert!(
        dropped_records.iter().any(|record| record["n"] == 5
            && record["count"].as_u64() == Some(dropped)
            && record["total"].as_u64() == Some(dropped)),
        "dropped {dropped}: {dropped_records:#?}"
    );
    let batch_scopes: u64 = text
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("an export line is JSON"))
        .filter(|record| record["kind"] == "scope_batch")
        .map(|record| record["s"].as_array().map_or(0, |ids| ids.len() as u64))
        .sum();
    assert_eq!(
        batch_scopes + dropped,
        WRITER_QUEUE_CAPACITY as u64 + 8,
        "every scope either queued or dropped"
    );
}
