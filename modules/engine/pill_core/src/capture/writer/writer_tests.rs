//! Tests for the v2 capture writer's record shapes.
//!
//! # Responsibilities
//!
//! - Prove every record the checked-in sample capture holds is the exact line
//!   the writer serializes for the matching value.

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
            name: "physics".to_owned(),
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
        },
        TraceEvent::ScopeNode {
            node: 2,
            parent: 1,
            call_site: 3,
        },
        TraceEvent::Span(SpanData {
            span: 1,
            node: 1,
            parent: 0,
            thread: 0,
            begin_ns: 100,
            end_ns: 900,
        }),
        TraceEvent::Span(SpanData {
            span: 2,
            node: 2,
            parent: 1,
            thread: 0,
            begin_ns: 200,
            end_ns: 600,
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
            scopes: vec![
                ScopeSample {
                    node: 1,
                    inclusive_ms: 0.8,
                    self_ms: 0.4,
                    calls: 1,
                },
                ScopeSample {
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
        TraceEvent::Dropped { total: 4 },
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
