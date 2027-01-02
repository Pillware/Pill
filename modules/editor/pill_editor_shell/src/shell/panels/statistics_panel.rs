//! The Statistics tab: what one frame costs, and what each tab costs.
//!
//! # Responsibilities
//!
//! - Draw the Frame section: frame rate, frame time, the shell pass's time
//!   and pass count, and the counts of entities, systems, console lines and
//!   problems.
//! - Draw the Panel time section: one row per tab drawn since the session
//!   began, with that tab's smoothed body time and its pass count.
//!
//! # Design
//!
//! The times are measured outside this tab: `run_frame` times the whole pass,
//! and `panel_body` (called by `TabViewer::ui`) times each tab body. The frame
//! rate comes from the editor through the shell input, and the counts come
//! from the frame's snapshot. This tab only formats these numbers. It measures
//! nothing.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

/// The section key of the Statistics tab's frame timings and counts.
pub const STATISTICS_FRAME_SECTION: &str = "statistics.frame";

/// The section key of the Statistics tab's per-panel body times.
pub const STATISTICS_PANELS_SECTION: &str = "statistics.panels";

/// The Statistics tab: the frame's timings and the editor's counts, then one
/// row per drawn tab, as two collapsible sections whose fold state
/// `section_session` keeps.
///
/// `frames_per_second` is the editor's smoothed frame rate, and the frame time
/// row is computed from it. `statistics_session` holds what the shell
/// recorded: the whole pass's time, and one timing per tab drawn so far.
pub fn draw_statistics_panel(
    ui: &mut egui::Ui,
    editor_snapshot: &EditorSnapshot,
    statistics_session: &StatisticsSession,
    frames_per_second: f32,
    section_session: &mut section::SectionSession,
) {
    let frame_microseconds = if frames_per_second > 0.0 {
        1_000_000.0 / frames_per_second as f64
    } else {
        0.0
    };
    section::draw_section(
        ui,
        section_session,
        STATISTICS_FRAME_SECTION,
        "Frame",
        None,
        &mut |ui| {
            draw_value_row(ui, "frames per second", &format!("{frames_per_second:.1}"));
            draw_value_row(ui, "frame time", &format!("{frame_microseconds:.0} us"));
            draw_value_row(
                ui,
                "shell pass",
                &format!(
                    "{:.0} us ({} passes)",
                    statistics_session.shell_mean_microseconds, statistics_session.shell_pass_count
                ),
            );
            draw_value_row(ui, "entities", &editor_snapshot.entities.len().to_string());
            draw_value_row(ui, "systems", &editor_snapshot.systems.len().to_string());
            draw_value_row(
                ui,
                "console lines",
                &editor_snapshot.console.total_line_count.to_string(),
            );
            draw_value_row(ui, "problems", &editor_snapshot.problems.len().to_string());
        },
    );
    section::draw_section(
        ui,
        section_session,
        STATISTICS_PANELS_SECTION,
        "Panel time",
        None,
        &mut |ui| {
            if statistics_session.panel_timings.is_empty() {
                ui.weak("No panel measured yet");
                return;
            }
            for panel_timing in &statistics_session.panel_timings {
                draw_row(ui, &panel_timing.panel.title(), None, &mut |ui| {
                    ui.monospace(format!("{:.0} us", panel_timing.mean_microseconds));
                    ui.weak(format!("{} passes", panel_timing.pass_count));
                });
            }
        },
    );
}
