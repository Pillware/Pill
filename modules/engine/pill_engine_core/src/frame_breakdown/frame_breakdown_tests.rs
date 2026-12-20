//! Tests for the frame breakdown the capture frames build and the block it
//! formats.
//!
//! # Responsibilities
//!
//! - Show that the captured frame metrics fill the window's steps, sections,
//!   engine total and system rows, and that an empty window has no lines.
//! - Show that a section recorded twice under one name becomes one row.
//! - Show that a system that did not run is counted rather than listed.
//! - Show the block's exact text for a fixed window: every row, slowest
//!   first, the `other` row, the parallel-batch note, and the note printed
//!   when the named work cannot fit the frame.
//!
//! # Design
//!
//! The tests build synthetic [`CapturedFrame`] values from the metric names the
//! engine records, so no clock or global capture decides an assertion. The text
//! tests compare whole lines, so a misplaced column or a changed label fails
//! here rather than in a console a person has to read.

// Standard library
use std::collections::BTreeMap;

// External crates
use pill_core::capture::{CapturedFrame, FrameValue, LabelledMetric, Metric};

// Current crate
use crate::frame_breakdown::{
    phase_rows_overlap, FrameBreakdown, FrameBreakdownState, FrameSectionTiming, FrameStep,
    FrameSystemRegistration,
};
use crate::scheduler::RunPhase;

// The metric names the engine records; declaring them here resolves the same
// metric ids the engine's own statics resolve to.
static FRAME_TIME: Metric = Metric::histogram("ecs.frame_time_ms");
static STEP_TIME: LabelledMetric = Metric::histogram("engine.frame_step_ms").label("step");
static SYSTEM_TIME: LabelledMetric = Metric::histogram("ecs.system_time_ms").label("system");
static SECTION_TIME: LabelledMetric = Metric::histogram("engine.frame_section_ms").label("section");
static SUBSECTION_TIME: LabelledMetric =
    Metric::histogram("engine.frame_subsection_ms").label("subsection");

// =============================================================================
// Fixtures
// =============================================================================

/// One captured frame holding `values`.
fn captured_frame(frame: u64, values: Vec<FrameValue>) -> CapturedFrame {
    CapturedFrame {
        frame,
        t_ns: frame * 1_000_000,
        values,
        scope_totals: Vec::new(),
        late_values: BTreeMap::new(),
        render_graphs: Vec::new(),
    }
}

/// One unlabelled frame-time sample, in milliseconds.
fn frame_time_ms(milliseconds: f64) -> FrameValue {
    FrameValue {
        metric_id: FRAME_TIME.id(),
        label: None,
        value: milliseconds,
    }
}

/// One labelled metric sample, in milliseconds.
fn labelled(metric: &LabelledMetric, label: &str, milliseconds: f64) -> FrameValue {
    FrameValue {
        metric_id: metric.definition().expect("metric registered").id,
        label: Some(label.to_string()),
        value: milliseconds,
    }
}

fn step_value(step: FrameStep, milliseconds: f64) -> FrameValue {
    labelled(&STEP_TIME, step.metric_label(), milliseconds)
}

fn system_value(name: &str, milliseconds: f64) -> FrameValue {
    labelled(&SYSTEM_TIME, name, milliseconds)
}

fn section_value(name: &str, milliseconds: f64) -> FrameValue {
    labelled(&SECTION_TIME, name, milliseconds)
}

fn subsection_value(parent: &str, name: &str, milliseconds: f64) -> FrameValue {
    labelled(&SUBSECTION_TIME, &format!("{parent}::{name}"), milliseconds)
}

/// The system registrations the sample window's frames belong to.
fn sample_systems() -> Vec<FrameSystemRegistration> {
    vec![
        FrameSystemRegistration {
            name: "render_scene".to_string(),
            system_owner: "project".to_string(),
            phase: RunPhase::PostProject,
        },
        FrameSystemRegistration {
            name: "move_entities".to_string(),
            system_owner: "project".to_string(),
            phase: RunPhase::Project,
        },
        FrameSystemRegistration {
            name: "idle_system".to_string(),
            system_owner: "project".to_string(),
            phase: RunPhase::Project,
        },
    ]
}

/// A window of two frames built from captured metric samples.
///
/// The two frames hold 160 ms of engine frame, so the block reports 80 ms per
/// frame. There are two frontend sections, two systems that ran and one
/// registered system that did not. The parallel note sits on the post-project
/// step, which took the most time.
fn sample_window() -> FrameBreakdown {
    let frames = vec![
        captured_frame(
            0,
            vec![
                frame_time_ms(80.0),
                step_value(FrameStep::PreProject, 20.0),
                step_value(FrameStep::Project, 40.0),
                step_value(FrameStep::Scripts, 4.0),
                step_value(FrameStep::PostProject, 96.0),
                section_value("display draw", 100.0),
                section_value("display hand-over", 20.0),
                system_value("render_scene", 48.0),
                system_value("move_entities", 20.0),
            ],
        ),
        captured_frame(
            1,
            vec![
                frame_time_ms(80.0),
                system_value("render_scene", 48.0),
                system_value("move_entities", 20.0),
            ],
        ),
    ];
    let mut breakdown = FrameBreakdown::from_capture(&frames, &sample_systems());
    breakdown.mark_phase_batches_overlapping(RunPhase::PostProject);
    breakdown
}

// =============================================================================
// Building the window from capture
// =============================================================================

#[test]
fn captured_frames_fill_steps_sections_systems_and_the_engine_total() {
    let window = sample_window();
    assert_eq!(window.frame_count(), 2);
    assert_eq!(window.engine_total_nanos(), 160_000_000);
    assert_eq!(
        window.steps()[FrameStep::PreProject.index()].total_nanos,
        20_000_000
    );
    assert_eq!(
        window.steps()[FrameStep::Project.index()].total_nanos,
        40_000_000
    );
    assert_eq!(window.systems().len(), 2);
    assert_eq!(window.systems()[0].name, "render_scene");
    assert_eq!(window.systems()[0].run_count, 2);
    assert_eq!(window.systems()[0].phase, RunPhase::PostProject);
    assert_eq!(window.systems()[1].name, "move_entities");
    assert_eq!(window.systems()[1].phase, RunPhase::Project);
    assert_eq!(
        window.idle_system_count(),
        1,
        "a system that did not run is counted, not listed"
    );
    assert_eq!(window.sections().len(), 2);
}

#[test]
fn a_window_without_frames_has_no_lines() {
    let empty = FrameBreakdown::from_capture(&[], &sample_systems());
    assert!(empty.is_empty());
    assert!(empty.lines(0).is_empty());
}

#[test]
fn a_section_recorded_twice_under_one_name_becomes_one_row() {
    let frames = vec![captured_frame(
        0,
        vec![
            frame_time_ms(10.0),
            section_value("display draw", 1.0),
            section_value("display hand-over", 0.5),
            section_value("display draw", 2.0),
            step_value(FrameStep::Project, 4.0),
        ],
    )];
    let window = FrameBreakdown::from_capture(&frames, &[]);
    assert_eq!(
        window.sections(),
        [
            FrameSectionTiming {
                name: "display draw".to_string(),
                total_nanos: 3_000_000,
                parent: None,
            },
            FrameSectionTiming {
                name: "display hand-over".to_string(),
                total_nanos: 500_000,
                parent: None,
            },
        ]
    );
}

#[test]
fn the_breakdown_switch_reads_no_clock_while_it_is_off() {
    let mut breakdown_state = FrameBreakdownState::new();
    assert!(!breakdown_state.is_enabled());
    assert!(
        breakdown_state.step_started_at().is_none(),
        "a step reads no clock while the breakdown is off"
    );
    breakdown_state.set_enabled(true);
    assert!(breakdown_state.is_enabled());
    assert!(breakdown_state.step_started_at().is_some());
}

// =============================================================================
// The block's text
// =============================================================================

#[test]
fn the_block_lists_every_row_slowest_first_with_the_time_nothing_named() {
    let window = sample_window();
    let frame_period_nanos = 200_000_000;

    let expected_block = concat!(
        "├─ engine frame            80.0 ms  40.0%\n",
        "│  ├─ pre-project phase       10.0 ms   5.0%\n",
        "│  ├─ first command flush      0.0 ms   0.0%\n",
        "│  ├─ project phase           20.0 ms  10.0%\n",
        "│  ├─ scripts                  2.0 ms   1.0%\n",
        "│  ├─ second command flush     0.0 ms   0.0%\n",
        "│  └─ post-project phase      48.0 ms  24.0%  (parallel batches: these rows add up to more than the phase)\n",
        "├─ display draw            50.0 ms  25.0%\n",
        "├─ display hand-over       10.0 ms   5.0%\n",
        "├─ other                   60.0 ms  30.0%\n",
        "└─ systems: 2 ran, 1 did not run, slowest first\n",
        "   ├─ render_scene               48.0 ms  24.0%  2 runs  project, post_project\n",
        "   └─ move_entities              20.0 ms  10.0%  2 runs  project, project",
    );

    assert_eq!(window.lines(frame_period_nanos).join("\n"), expected_block);
}

#[test]
fn the_block_says_when_the_named_work_cannot_fit_the_frame() {
    let window = sample_window();

    // A frame period the sections and the engine frame already exceed.
    let lines = window.lines(100_000_000);
    let other_line = lines
        .iter()
        .find(|line| line.contains("other"))
        .expect("the block always names what nothing else covers");
    assert!(
        other_line.ends_with("0.0 ms   0.0%"),
        "an oversubscribed window reports no remainder: {other_line}"
    );
    let last_line = lines.last().expect("the block has a last line");
    assert_eq!(
        last_line,
        "   the named work adds up to 140.0 ms per frame, more than the frame's 100.0 ms"
    );
}

#[test]
fn a_section_split_into_parts_prints_them_under_it_and_counts_them_once() {
    let frames = vec![captured_frame(
        0,
        vec![
            frame_time_ms(20.0),
            section_value("display draw", 60.0),
            subsection_value("display draw", "display scene", 50.0),
            subsection_value("display draw", "display clear", 10.0),
        ],
    )];
    let lines = FrameBreakdown::from_capture(&frames, &[]).lines(100_000_000);
    let parent = lines
        .iter()
        .position(|line| line.contains("display draw"))
        .expect("the section the parts belong to is a row of its own");
    assert!(
        lines[parent + 1].starts_with("│  ├─ display scene"),
        "the parts follow their section, slowest first: {}",
        lines[parent + 1]
    );
    assert!(
        lines[parent + 2].starts_with("│  └─ display clear"),
        "the last part closes the branch: {}",
        lines[parent + 2]
    );
    // A part is inside its parent already, so the frame is not oversubscribed
    // and what nothing named is the frame's own 20 ms.
    assert!(
        !lines.iter().any(|line| line.contains("adds up to")),
        "a part must not be counted a second time"
    );
    let other = lines
        .iter()
        .find(|line| line.contains("other"))
        .expect("the block names what nothing else covers");
    assert!(
        other.trim_end().ends_with("20.0 ms  20.0%"),
        "the remainder is the frame minus the split section: {other}"
    );
}

#[test]
fn a_part_whose_section_was_never_recorded_is_a_row_of_its_own() {
    let frames = vec![captured_frame(
        0,
        vec![
            frame_time_ms(20.0),
            subsection_value("display draw", "display scene", 5.0),
        ],
    )];
    let lines = FrameBreakdown::from_capture(&frames, &[]).lines(100_000_000);
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("├─ display scene")),
        "a part with no parent row is shown, not hidden: {lines:?}"
    );
}

#[test]
fn rows_overlap_only_with_a_multi_system_batch_and_a_second_thread() {
    let two_in_one_batch = [vec![0, 1]];
    assert!(phase_rows_overlap(&two_in_one_batch, 4));
    assert!(
        !phase_rows_overlap(&two_in_one_batch, 1),
        "one core runs the batch's tasks one after another"
    );
    assert!(!phase_rows_overlap(&[vec![0], vec![1]], 4));
}

#[test]
fn a_block_under_a_millisecond_per_frame_reports_microseconds() {
    let frames = vec![
        captured_frame(
            0,
            vec![frame_time_ms(0.02), step_value(FrameStep::Project, 0.008)],
        ),
        captured_frame(1, vec![frame_time_ms(0.02)]),
    ];
    let lines = FrameBreakdown::from_capture(&frames, &[]).lines(40_000);
    assert_eq!(
        lines[0], "├─ engine frame            20.0 µs  50.0%",
        "a loop faster than a millisecond still reads as more than zeros"
    );
    assert_eq!(lines[1], "│  ├─ pre-project phase        0.0 µs   0.0%");
}
