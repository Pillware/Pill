//! The dock panels: the shell's built-in panels and the two groups that keep
//! the Assets and Inspector panels beside their helpers.
//!
//! # Responsibilities
//!
//! - The built-in panels: Console, Entities, Problems, Statistics, Systems,
//!   Editor Settings, Project Settings and the Widgets Gallery.
//! - [`assets`]: the Assets panel and its tiles.
//! - [`inspector`]: the Inspector panel, its field rows, controls, asset
//!   settings and resource section.
//!
//! # Design
//!
//! Each panel module re-exports its items below its `pub mod` line. A patch
//! crate reaches them through the shell's glob, and the scanner names each
//! function by the file's module path.

// Current crate
// Unused in this build, but kept on purpose. A generated patch replays this
// file's opening `use` lines, and any shell sibling its body names resolves
// through this glob.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

/// The [`console_panel`] module: the Console panel's filters and rows.
pub mod console_panel;

pub use console_panel::draw_console_panel;

/// The [`entities_panel`] module: the Entities tab - the entity rows and their
/// menu.
pub mod entities_panel;

pub use entities_panel::draw_entity_row;
pub use entities_panel::draw_entity_row_icon;
pub use entities_panel::entities_panel;
pub use entities_panel::entity_menu_items;
pub use entities_panel::entity_row_icons;
pub use entities_panel::remember_entity_row_icons;
pub use entities_panel::remember_hierarchy_row_rect;
pub use entities_panel::DraggedEntity;
pub use entities_panel::EntitiesPanelSession;

/// The [`problems_panel`] module: one row per problem, grouped by the module
/// or function that reported it.
pub mod problems_panel;

pub use problems_panel::draw_problems_panel;

/// The [`statistics_panel`] module: frame, pass and per-panel timings.
pub mod statistics_panel;

pub use statistics_panel::draw_statistics_panel;

/// The [`systems_panel`] module: the Systems panel's enabled count, its Project
/// and Engine sections, each system's recorded toggle and its access lists.
pub mod systems_panel;

pub use systems_panel::systems_panel;

/// The [`editor_settings_panel`] module: the Editor Settings tab - the editor-wide
/// rows and the project's gizmo state.
pub mod editor_settings_panel;

pub use editor_settings_panel::draw_editor_settings_panel;
pub use editor_settings_panel::gizmo_mode_label;
pub use editor_settings_panel::gizmo_space_label;

/// The [`project_settings_panel`] module: the Project Settings tab - every
/// declared setting with its source.
pub mod project_settings_panel;

pub use project_settings_panel::draw_project_settings_panel;

/// The [`widgets_gallery_panel`] module: the Widgets Gallery tab - every
/// shared editor widget shown live and in its fixed states.
pub mod widgets_gallery_panel;

pub use widgets_gallery_panel::draw_widgets_gallery_panel;

/// The [`assets`] module: the Assets panel and its tiles.
pub mod assets;

pub use assets::*;

/// The [`inspector`] module: the Inspector panel and its helpers.
pub mod inspector;

pub use inspector::*;

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;
    use pill_engine::Engine;

    /// Draws `draw_tab` in a tab laid out the way the dock lays out a tab body:
    /// a vertical-only scroll area and a 4-point inner margin, in a tab that is
    /// `tab_width` points wide. It draws two passes and returns the content's
    /// right edge and the tab's right edge.
    #[cfg(test)]
    fn measure_narrow_tab_extent(
        egui_context: &egui::Context,
        tab_width: f32,
        draw_tab: &mut dyn FnMut(&mut egui::Ui),
    ) -> (f32, f32) {
        let mut tab_right = 0.0f32;
        let mut content_right = 0.0f32;
        for _ in 0..2 {
            run_pass(egui_context, &mut |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.allocate_ui(egui::vec2(tab_width, 700.0), |ui| {
                        tab_right = ui.max_rect().right();
                        egui::ScrollArea::new([false, true]).show(ui, |ui| {
                            egui::Frame::new()
                                .inner_margin(egui::Margin::same(4))
                                .show(ui, |ui| {
                                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                                    draw_tab(ui);
                                    content_right = ui.min_rect().right();
                                });
                        });
                    });
                });
            });
        }
        (content_right, tab_right)
    }

    /// Drawing every tab body is a smoke test: it checks that nothing panics, that
    /// no tab queues a command, and that the only overlay region the pass claims
    /// is the scene's frame counter. The name states the queuing check, not what
    /// the tabs draw.
    #[test]
    fn drawing_every_tab_body_queues_nothing() {
        let mut engine = Engine::new();
        engine
            .world_mut()
            .create_entity()
            .build()
            .expect("entity builds");
        engine.register_system("tick", || {});
        let editor_snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let mut editor_selection = EditorSelection::default();
        let mut asset_dialog: Option<AssetDialog> = None;
        let mut pending_editor_commands = PendingEditorCommands::default();
        let mut project_browser = ProjectBrowser::default();
        let mut drag_out_path: Option<String> = None;
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut overlay_regions = Vec::new();
        let mut inspector_session = InspectorSession::default();
        let mut preview_states = pill_editor_core::session::PreviewStates::default();
        run_pass(&egui_context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                entities_panel(
                    ui,
                    &editor_snapshot,
                    &mut editor_selection,
                    &mut pending_editor_commands,
                    &mut overlay_regions,
                    &mut EntitiesPanelSession {
                        inspector: &mut inspector_session,
                        reveal: &mut RevealSession::default(),
                    },
                    &mut PlacementHost {
                        commands: &[],
                        states: &pill_editor_core::placements::CommandStates::default(),
                        draws: &pill_editor_core::placements::CommandDraws::default(),
                        invocations: &mut Vec::new(),
                    },
                );
                systems_panel(
                    ui,
                    &editor_snapshot,
                    &mut pending_editor_commands,
                    &mut section::SectionSession::default(),
                );
                draw_inspector_panel(
                    ui,
                    &editor_snapshot,
                    &editor_selection,
                    &mut pending_editor_commands,
                    &mut overlay_regions,
                    &mut inspector_session,
                    &mut PlacementHost {
                        commands: &[],
                        states: &pill_editor_core::placements::CommandStates::default(),
                        draws: &pill_editor_core::placements::CommandDraws::default(),
                        invocations: &mut Vec::new(),
                    },
                );
                {
                    let mut asset_tile_writes = AssetTileWrites {
                        selection: &mut editor_selection,
                        dialog: &mut asset_dialog,
                        pending: &mut pending_editor_commands,
                        overlay_regions: &mut overlay_regions,
                        drag_out: &mut drag_out_path,
                        previews: &mut preview_states,
                        placements: &mut PlacementHost {
                            commands: &[],
                            states: &pill_editor_core::placements::CommandStates::default(),
                            draws: &pill_editor_core::placements::CommandDraws::default(),
                            invocations: &mut Vec::new(),
                        },
                    };
                    draw_assets_panel(
                        ui,
                        &editor_snapshot,
                        &mut project_browser,
                        &mut asset_tile_writes,
                        &mut RevealSession::default(),
                    );
                }
                draw_editor_settings_panel(
                    ui,
                    &editor_snapshot,
                    &mut pending_editor_commands,
                    &mut section::SectionSession::default(),
                );
                draw_scene_overlay(ui, 120.0, &mut overlay_regions);
            });
        });
        assert_eq!(
            overlay_regions.len(),
            1,
            "the frame counter is the UI's region"
        );
        assert!(
            pending_editor_commands.batches.is_empty(),
            "drawing every tab body queues no command"
        );
    }

    /// Every tab body drawn in a narrow tab stays inside it: the Entities,
    /// Systems, Assets and Editor Settings tabs squash or shorten what does not fit
    /// instead of reaching past the edge, where the dock would clip it.
    #[test]
    fn every_narrow_tab_body_stays_inside_the_tab() {
        const TAB_WIDTH: f32 = 215.0;
        let mut engine = Engine::new();
        engine
            .world_mut()
            .create_entity()
            .build()
            .expect("entity builds");
        engine.register_system("a_system_with_a_rather_long_name_for_its_row", || {});
        let editor_snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let mut editor_selection = EditorSelection::default();
        let mut asset_dialog: Option<AssetDialog> = None;
        let mut pending_editor_commands = PendingEditorCommands::default();
        let mut project_browser = ProjectBrowser::default();
        let mut drag_out_path: Option<String> = None;
        let mut overlay_regions = Vec::new();
        let mut inspector_session = InspectorSession::default();
        let mut preview_states = pill_editor_core::session::PreviewStates::default();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);

        let mut extents = Vec::new();
        extents.push((
            "entities",
            measure_narrow_tab_extent(&egui_context, TAB_WIDTH, &mut |ui| {
                entities_panel(
                    ui,
                    &editor_snapshot,
                    &mut editor_selection,
                    &mut pending_editor_commands,
                    &mut overlay_regions,
                    &mut EntitiesPanelSession {
                        inspector: &mut inspector_session,
                        reveal: &mut RevealSession::default(),
                    },
                    &mut PlacementHost {
                        commands: &[],
                        states: &pill_editor_core::placements::CommandStates::default(),
                        draws: &pill_editor_core::placements::CommandDraws::default(),
                        invocations: &mut Vec::new(),
                    },
                );
            }),
        ));
        extents.push((
            "systems",
            measure_narrow_tab_extent(&egui_context, TAB_WIDTH, &mut |ui| {
                systems_panel(
                    ui,
                    &editor_snapshot,
                    &mut pending_editor_commands,
                    &mut section::SectionSession::default(),
                );
            }),
        ));
        extents.push((
            "assets",
            measure_narrow_tab_extent(&egui_context, TAB_WIDTH, &mut |ui| {
                let mut asset_tile_writes = AssetTileWrites {
                    selection: &mut editor_selection,
                    dialog: &mut asset_dialog,
                    pending: &mut pending_editor_commands,
                    overlay_regions: &mut overlay_regions,
                    drag_out: &mut drag_out_path,
                    previews: &mut preview_states,
                    placements: &mut PlacementHost {
                        commands: &[],
                        states: &pill_editor_core::placements::CommandStates::default(),
                        draws: &pill_editor_core::placements::CommandDraws::default(),
                        invocations: &mut Vec::new(),
                    },
                };
                draw_assets_panel(
                    ui,
                    &editor_snapshot,
                    &mut project_browser,
                    &mut asset_tile_writes,
                    &mut RevealSession::default(),
                );
            }),
        ));
        extents.push((
            "editor_settings",
            measure_narrow_tab_extent(&egui_context, TAB_WIDTH, &mut |ui| {
                draw_editor_settings_panel(
                    ui,
                    &editor_snapshot,
                    &mut pending_editor_commands,
                    &mut section::SectionSession::default(),
                );
            }),
        ));
        for (tab, (content_right, tab_right)) in &extents {
            assert!(
                *content_right <= *tab_right + 0.5,
                "the {tab} tab's content ends at {content_right}, past the tab's edge at {tab_right}"
            );
        }
    }
}
