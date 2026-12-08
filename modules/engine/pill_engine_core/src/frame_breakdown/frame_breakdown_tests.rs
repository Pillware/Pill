//! Tests for the frame-breakdown accumulator and the block it formats.
//!
//! # Responsibilities
//!
//! - Show that steps, frames and sections accumulate over a window and reset
//!   when the window is taken, and that nothing is recorded while the
//!   breakdown is off.
//! - Show that a section recorded twice under one name becomes one row.
//! - Show that the engine's own frames fill the system rows, and that a system
//!   that did not run is counted rather than listed.
//! - Show the block's exact text for a fixed window: every row, slowest
//!   first, the `other` row, the parallel-batch note, and the note printed
//!   when the named work cannot fit the frame.
//!
//! # Design
//!
//! The accumulator tests call the recording methods with nanosecond totals, so
//! no clock decides an assertion. The text tests build the window row by row
//! through the public API and compare whole lines, so a misplaced column or a
//! changed label fails here rather than in a console a person has to read.

// Standard library
use std::time::Duration;

// Current crate
use crate::engine::Engine;
use crate::frame_breakdown::{
    phase_rows_overlap, FrameBreakdown, FrameBreakdownState, FrameSectionTiming, FrameStep,
    SystemTiming,
};
use crate::scheduler::RunPhase;

// =============================================================================
// Fixtures
// =============================================================================

/// A window of two frames, filled through the public API.
///
/// The two frames hold 160 ms of engine frame, so the block reports 80 ms per
/// frame. There are two frontend sections, two systems that ran and one
/// registered system that did not. The parallel note sits on the post-project
/// step, which took the most time.
fn sample_window() -> FrameBreakdown {
    let mut breakdown_state = FrameBreakdownState::new();
    breakdown_state.set_enabled(true);
    breakdown_state.record_step(FrameStep::PreProject, 20_000_000);
    breakdown_state.record_step(FrameStep::Project, 40_000_000);
    breakdown_state.record_step(FrameStep::Scripts, 4_000_000);
    breakdown_state.record_step(FrameStep::PostProject, 96_000_000);
    breakdown_state.record_frame(100_000_000);
    breakdown_state.record_frame(60_000_000);
    breakdown_state.record_section("display draw", 100_000_000);
    breakdown_state.record_section("display hand-over", 20_000_000);

    let mut breakdown = breakdown_state.take();
    breakdown.mark_phase_batches_overlapping(RunPhase::PostProject);
    breakdown.push_system(SystemTiming {
        name: "render_scene".to_string(),
        system_owner: "project".to_string(),
        phase: RunPhase::PostProject,
        run_count: 2,
        total_nanos: 96_000_000,
    });
    breakdown.push_system(SystemTiming {
        name: "move_entities".to_string(),
        system_owner: "project".to_string(),
        phase: RunPhase::Project,
        run_count: 2,
        total_nanos: 40_000_000,
    });
    breakdown.set_registered_system_count(3);
    breakdown
}

// =============================================================================
// Accumulation
// =============================================================================

#[test]
fn a_window_accumulates_frames_steps_and_sections_and_starts_again_when_taken() {
    let mut breakdown_state = FrameBreakdownState::new();
    assert!(!breakdown_state.is_enabled());
    assert!(
        breakdown_state.step_started_at().is_none(),
        "a step reads no clock while the breakdown is off"
    );

    // Nothing is recorded while the breakdown is off.
    breakdown_state.record_step(FrameStep::Project, 5);
    breakdown_state.record_frame(10);
    breakdown_state.record_section("display draw", 20);
    assert!(breakdown_state.take().is_empty());

    breakdown_state.set_enabled(true);
    breakdown_state.record_step(FrameStep::PreProject, 2_000_000);
    breakdown_state.record_step(FrameStep::PreProject, 4_000_000);
    breakdown_state.record_frame(10_000_000);
    breakdown_state.record_frame(20_000_000);
    breakdown_state.record_section("display draw", 3_000_000);

    let window = breakdown_state.take();
    assert_eq!(window.frame_count(), 2);
    assert_eq!(window.engine_total_nanos(), 30_000_000);
    assert_eq!(
        window.steps()[FrameStep::PreProject.index()].total_nanos,
        6_000_000
    );
    assert_eq!(window.sections().len(), 1);

    assert!(
        breakdown_state.take().is_empty(),
        "a taken window leaves an empty one behind"
    );
}

#[test]
fn a_section_recorded_twice_under_one_name_becomes_one_row() {
    let mut breakdown_state = FrameBreakdownState::new();
    breakdown_state.set_enabled(true);
    breakdown_state.record_section("display draw", 1_000_000);
    breakdown_state.record_section("display hand-over", 500_000);
    breakdown_state.record_section("display draw", 2_000_000);
    breakdown_state.record_frame(10_000_000);

    let window = breakdown_state.take();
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
fn turning_the_breakdown_off_discards_the_window_in_progress() {
    let mut breakdown_state = FrameBreakdownState::new();
    breakdown_state.set_enabled(true);
    breakdown_state.record_frame(10_000_000);
    breakdown_state.record_section("display draw", 1_000_000);

    breakdown_state.set_enabled(false);
    breakdown_state.set_enabled(true);

    assert!(
        breakdown_state.take().is_empty(),
        "a window that straddles the switch never reports half of itself"
    );
}

// =============================================================================
// The engine's own window
// =============================================================================

#[test]
fn the_engine_counts_the_runs_and_the_idle_systems_of_a_window() {
    let mut engine = Engine::new();
    engine.set_frame_breakdown(true);
    engine.register_system("counting_system", || {});
    engine.register_system("idle_system", || {});
    assert!(engine.set_system_enabled("idle_system", false));
    for _ in 0..3 {
        engine.process_frame().expect("the frame runs no command");
    }
    engine.record_frame_section("frontend draw", Duration::from_millis(2));

    let window = engine.take_frame_breakdown();
    assert_eq!(window.frame_count(), 3);
    assert_eq!(window.systems().len(), 1);
    assert_eq!(window.systems()[0].name, "counting_system");
    assert_eq!(window.systems()[0].run_count, 3);
    assert_eq!(window.systems()[0].phase, RunPhase::Project);
    assert_eq!(
        window.idle_system_count(),
        1,
        "a system that did not run is counted, not listed"
    );
    assert!(window.engine_total_nanos() > 0);
    assert_eq!(window.sections().len(), 1);

    let next_window = engine.take_frame_breakdown();
    assert!(next_window.is_empty());
    assert_eq!(next_window.systems().len(), 0);
}

#[test]
fn the_engine_records_nothing_while_the_breakdown_is_off() {
    let mut engine = Engine::new();
    engine.register_system("counting_system", || {});
    engine.process_frame().expect("the frame runs no command");
    engine.record_frame_section("frontend draw", Duration::from_millis(2));

    let window = engine.take_frame_breakdown();
    assert!(window.is_empty());
    assert_eq!(window.sections().len(), 0);
    assert_eq!(window.systems().len(), 0);
    assert_eq!(window.engine_total_nanos(), 0);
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
    let mut breakdown_state = FrameBreakdownState::new();
    breakdown_state.set_enabled(true);
    breakdown_state.record_frame(20_000_000);
    breakdown_state.record_section("display draw", 60_000_000);
    breakdown_state.record_subsection("display draw", "display scene", 50_000_000);
    breakdown_state.record_subsection("display draw", "display clear", 10_000_000);

    let lines = breakdown_state.take().lines(100_000_000);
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
    let mut breakdown_state = FrameBreakdownState::new();
    breakdown_state.set_enabled(true);
    breakdown_state.record_frame(20_000_000);
    breakdown_state.record_subsection("display draw", "display scene", 5_000_000);

    let lines = breakdown_state.take().lines(100_000_000);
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
fn a_window_without_frames_has_no_lines() {
    let mut breakdown_state = FrameBreakdownState::new();
    breakdown_state.set_enabled(true);
    breakdown_state.record_section("display draw", 1_000_000);

    assert!(breakdown_state.take().lines(0).is_empty());
}

#[test]
fn a_block_under_a_millisecond_per_frame_reports_microseconds() {
    let mut breakdown_state = FrameBreakdownState::new();
    breakdown_state.set_enabled(true);
    breakdown_state.record_step(FrameStep::Project, 8_000);
    breakdown_state.record_frame(20_000);
    breakdown_state.record_frame(20_000);

    let lines = breakdown_state.take().lines(40_000);
    assert_eq!(
        lines[0], "├─ engine frame            20.0 µs  50.0%",
        "a loop faster than a millisecond still reads as more than zeros"
    );
    assert_eq!(lines[1], "│  ├─ pre-project phase        0.0 µs   0.0%");
}
