//! The Systems tab: the engine's pause and single-step controls, then one
//! row per registered system with its recorded, undoable toggle.
//!
//! # Responsibilities
//!
//! - Draw [`systems_panel`]: the header's Pause/Resume and Step buttons, then
//!   the systems' rows.
//!
//! # Design
//!
//! A patch of this file replays its top-level `use` lines and adds the crate's
//! glob, so the two imports below are the whole rule. `shell::prelude::*`
//! brings in the shared model's names (icons, systems, the snapshot types) and
//! `shell::*` the sibling modules. A body that names one of them by bare name
//! compiles as a patch only while both are here.

// External crates
use pill_engine::pill_hot_fn;

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

/// Draws the Systems tab: the Pause/Resume and Step buttons and the count of
/// enabled systems, then one row per registered system. A row shows the
/// system's name and the module that owns it, with an `off`/`on` toggle whose
/// clicked segment queues the recorded, undoable toggle of the picked state.
#[pill_hot_fn]
pub fn systems_panel(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    pending: &mut PendingEditorCommands,
) {
    ui.horizontal(|ui| {
        // Pause and Step live in the menu bar's play toolbar, above every
        // tab, so the tab only reports what the system list holds.
        let enabled_system_count = snapshot.systems.iter().filter(|row| row.enabled).count();
        ui.label(
            egui::RichText::new(format!(
                "{}/{} enabled",
                enabled_system_count,
                snapshot.systems.len()
            ))
            .weak(),
        );
    });
    ui.separator();
    egui::ScrollArea::vertical().show(ui, |ui| {
        for system in &snapshot.systems {
            // The row label is `name (owner)`, and the owner label can be
            // long. The label column cuts text that does not fit, so the full
            // label is passed as a tooltip too.
            let row_label = systems::system_row_label(system);
            row_in(
                ui,
                WIDE_ROW_LABEL_WIDTH,
                &row_label,
                Some(row_label.as_str()),
                &mut |ui| {
                    let mut enabled = system.enabled;
                    if toggle::add_toggle_button(
                        ui,
                        toggle::ToggleButton::new(
                            systems::system_state_label(false),
                            systems::system_state_label(true),
                            &mut enabled,
                        ),
                    )
                    .changed()
                    {
                        let (command, label) = systems::system_toggle(system.index, enabled);
                        pending.push_recorded(vec![command], label, None);
                    }
                },
            );
        }
    });
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;
    use pill_engine::Engine;

    #[test]
    fn the_systems_rows_name_the_worlds_systems() {
        let mut engine = Engine::new();
        engine.register_system("tick", || {});
        engine.register_system("render", || {});
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
        let rows: Vec<String> = snapshot
            .systems
            .iter()
            .map(systems::system_row_label)
            .collect();
        assert!(rows.iter().any(|row| row.contains("tick")), "{rows:?}");
        assert!(rows.iter().any(|row| row.contains("render")), "{rows:?}");
    }

    /// The Systems tab draws a system's state as a two-segment toggle: the
    /// segment of the current state is filled, clicking the other segment queues
    /// the recorded toggle for the picked state, and clicking the current segment
    /// queues nothing.
    #[test]
    fn the_systems_toggle_queues_the_picked_state() {
        let mut engine = Engine::new();
        engine.register_system("tick", || {});
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
        let system = snapshot
            .systems
            .first()
            .cloned()
            .expect("the registered system is listed");
        assert!(system.enabled, "a registered system starts enabled");

        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        let mut pending = PendingEditorCommands::default();
        begin_pass(&debugger);
        run_pass_with(&egui_context, Vec::new(), &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                systems_panel(ui, &snapshot, &mut pending);
            });
        });
        end_pass(&mut debugger);

        let toggle = debugger
            .elements
            .iter()
            .find(|recorded_element| recorded_element.role == ElementRole::ToggleButton)
            .expect("the systems row records its toggle");
        assert_eq!(
            toggle.label.as_deref(),
            Some(systems::system_state_label(system.enabled)),
            "the toggle records the label of the state it shows"
        );
        assert_eq!(
            toggle.drawn_by.map(|origin| origin.name),
            Some("add_toggle_button")
        );

        let off_position = egui::pos2(
            toggle.rect.left() + toggle.rect.width() * 0.25,
            toggle.rect.center().y,
        );
        run_pass_with(&egui_context, click_at(off_position), &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                systems_panel(ui, &snapshot, &mut pending);
            });
        });
        assert_eq!(pending.batches.len(), 1, "the click queues one batch");
        assert_eq!(
            pending.batches[0].commands.as_slice(),
            &[EditorCommand::SetSystemEnabled {
                index: system.index,
                enabled: false,
            }]
        );
        assert_eq!(
            pending.batches[0].label,
            format!("system {} off", system.index)
        );

        let on_position = egui::pos2(
            toggle.rect.left() + toggle.rect.width() * 0.75,
            toggle.rect.center().y,
        );
        run_pass_with(&egui_context, click_at(on_position), &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                systems_panel(ui, &snapshot, &mut pending);
            });
        });
        assert_eq!(
            pending.batches.len(),
            1,
            "clicking the segment that is already current queues nothing"
        );
    }
}
