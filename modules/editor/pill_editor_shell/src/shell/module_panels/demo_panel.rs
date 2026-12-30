//! The shell module's own editor panel: the example a module's panel is
//! written against, and the body the panel budget is tested with.
//!
//! # Responsibilities
//!
//! - [`draw_demo_panel`]: draws the docked tab and, when the shell asks for
//!   it, the confirmation window. It reads only [`PanelContext`] and draws
//!   with egui, so it keeps nothing of this crate past the frame that drew it.
//! - The slow body: when `PILL_TEST_PANEL_SLOW` is set, the panel spends
//!   several times [`PANEL_BUDGET_MICROSECONDS`] spinning on purpose. The egui suite
//!   uses that to check the tab's badge and the budget toast.
//!
//! # Design
//!
//! This crate's `register` queues the panel through [`PanelRegistrations`]. The
//! executable then ties the request to a marker it owns, so the panel goes dead
//! when this module's image unloads. The panel keeps no state of its own: a
//! value that must survive a reload goes in a world resource, and never into
//! egui's context (see the reload-safety contract in `pill_editor_core`).

// Current crate
// The shell's shared names from the prelude and its sibling modules from this
// glob. A generated patch copies this file's top-level `use` lines, so a
// sibling the body names resolves in the patch crate too.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

/// The environment variable that switches the panel to its deliberately slow
/// body.
pub const PANEL_SLOW_ENV: &str = "PILL_TEST_PANEL_SLOW";

/// The multiple of [`PANEL_BUDGET_MICROSECONDS`] the slow body spends spinning.
const SLOW_BODY_BUDGET_MULTIPLE: f32 = 3.0;

/// The demo panel's confirmation window id.
pub const DEMO_CONFIRM_WINDOW_ID: &str = "demo.confirm";

/// The demo panel: the docked tab and the confirmation window it opens.
///
/// Public because the function inventory names it by path, and that inventory
/// is included at this crate's root, which cannot name a private function.
pub fn draw_demo_panel(ui: &mut egui::Ui, panel_context: &mut PanelContext<'_>) {
    // The confirmation window draws this body. The shell draws the window's
    // buttons and reads Enter and Escape, and the answer reaches the panel on
    // the next draw.
    if panel_context.window_id == Some(DEMO_CONFIRM_WINDOW_ID) {
        ui.label("Confirm the demo action?");
        ui.monospace("Enter applies it, Escape dismisses.");
        return;
    }
    ui.vertical(|ui| {
        ui.heading("Demo Panel");
        ui.label("Registered by the egui shell module itself.");
        ui.separator();
        ui.label(format!(
            "frame rate: {:.1}",
            panel_context.frames_per_second
        ));
        match panel_context.selected_entity {
            Some(entity) => ui.label(format!("selected entity: {entity}")),
            None => ui.label("selected entity: none"),
        };
        ui.separator();
        ui.label(
            "A module panel draws with egui and reads only plain data: the \
             dock keeps its tab, and a module that unloads reads ",
        );
        ui.monospace("module not loaded");
        ui.separator();
        if widgets::record_response(
            ElementRole::Button,
            Some("Confirm..."),
            ui.button("Confirm..."),
        )
        .clicked()
            || panel_context.requested_window_id == Some(DEMO_CONFIRM_WINDOW_ID)
        {
            panel_context
                .commands
                .push(PanelCommand::OpenWindow(demo_confirm_window()));
        }
        if let Some(answer) = panel_context.window_answer {
            if answer.window_id == DEMO_CONFIRM_WINDOW_ID && answer.accepted {
                panel_context
                    .commands
                    .push(PanelCommand::Log("demo confirmed".to_string()));
            }
        }
    });
    if slow_body_requested() {
        burn_wall_clock_microseconds(PANEL_BUDGET_MICROSECONDS * SLOW_BODY_BUDGET_MULTIPLE);
    }
}

/// Returns the confirmation window the demo panel asks for: a modal window.
pub fn demo_confirm_window() -> PanelWindowRequest {
    PanelWindowRequest {
        id: DEMO_CONFIRM_WINDOW_ID.to_string(),
        title: "Demo confirmation".to_string(),
        width: 320.0,
        height: 120.0,
        modal: true,
    }
}

/// Returns whether `PILL_TEST_PANEL_SLOW` asks for the over-budget body. Any
/// value other than an empty string or `0` counts as on.
///
/// Public because the function inventory names it by path.
pub fn slow_body_requested() -> bool {
    std::env::var(PANEL_SLOW_ENV)
        .map(|environment_value| !environment_value.is_empty() && environment_value != "0")
        .unwrap_or(false)
}

/// Spins on the wall clock for `duration_microseconds` microseconds without
/// doing any work, which is how the slow body spends more than its frame
/// budget.
///
/// Public because the function inventory names it by path.
pub fn burn_wall_clock_microseconds(duration_microseconds: f32) {
    let started_at = pill_core::platform::Instant::now();
    let budget = std::time::Duration::from_micros(duration_microseconds as u64);
    while started_at.elapsed() < budget {
        std::hint::spin_loop();
    }
}
