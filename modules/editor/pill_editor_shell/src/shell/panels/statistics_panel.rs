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
//! The times are measured before the tab draws: `run_frame` times the whole
//! pass, and `TabViewer::ui` times each tab body. The frame rate comes from
//! the editor through the shell input, and the counts come from the frame's
//! snapshot. This tab only formats these numbers; it records nothing.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

/// The section key of the Statistics tab's frame timings and counts.
pub const STATISTICS_FRAME_SECTION: &str = "statistics.frame";

/// The section key of the Statistics tab's per-panel body times.
pub const STATISTICS_PANELS_SECTION: &str = "statistics.panels";

/// The Statistics tab: the frame's timings and the editor's counts, then one
/// row per drawn tab, as two collapsible sections whose fold state `sections`
/// keeps.
///
/// `frames_per_second` is the editor's smoothed frame rate, and the frame time
/// row is computed from it. `stats` holds what the shell recorded: the whole
/// pass's time, and one timing per tab drawn so far.
pub fn statistics_panel(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    stats: &StatisticsSession,
    frames_per_second: f32,
    sections: &mut section::SectionSession,
) {
    let frame_micros = if frames_per_second > 0.0 {
        1_000_000.0 / frames_per_second as f64
    } else {
        0.0
    };
    section::draw_section(
        ui,
        sections,
        STATISTICS_FRAME_SECTION,
        "Frame",
        None,
        &mut |ui| {
            value_row(ui, "frames per second", &format!("{frames_per_second:.1}"));
            value_row(ui, "frame time", &format!("{frame_micros:.0} us"));
            value_row(
                ui,
                "shell pass",
                &format!(
                    "{:.0} us ({} passes)",
                    stats.shell_micros, stats.shell_passes
                ),
            );
            value_row(ui, "entities", &snapshot.entities.len().to_string());
            value_row(ui, "systems", &snapshot.systems.len().to_string());
            value_row(ui, "console lines", &snapshot.console.total.to_string());
            value_row(ui, "problems", &snapshot.problems.len().to_string());
        },
    );
    section::draw_section(
        ui,
        sections,
        STATISTICS_PANELS_SECTION,
        "Panel time",
        None,
        &mut |ui| {
            if stats.panels.is_empty() {
                ui.weak("No panel measured yet");
                return;
            }
            for panel_timing in &stats.panels {
                row(ui, &panel_timing.panel.title(), None, &mut |ui| {
                    ui.monospace(format!("{:.0} us", panel_timing.micros));
                    ui.weak(format!("{} passes", panel_timing.passes));
                });
            }
        },
    );
}
