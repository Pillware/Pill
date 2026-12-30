//! The Systems tab: the Project and Engine sections of registered systems.
//! Each system sits in run order under its phase heading with a switch that
//! queues a recorded, undoable change. Expanding the row lists what the
//! system touches.
//!
//! # Responsibilities
//!
//! - Draw [`systems_panel`]: the count of enabled systems, then the two
//!   sections of [`systems::SystemSection`], folded through the shared
//!   [`section`] header, with one row per system under the heading of the
//!   phase it runs in.
//! - Draw [`draw_system_row`]: one system's nested collapsible row - the name,
//!   the owning module, the tags of a play-only or ambiguously named system
//!   and the switch in the header's actions space.
//! - Draw [`draw_system_access`]: the components and resources an expanded row
//!   lists, each with a dim eye for a read or a dim pencil for a write, and
//!   whether the system uses commands.
//!
//! # Design
//!
//! A hot patch of this file replays its top-level `use` lines and adds the
//! crate's glob, so the two imports below are all it needs. `shell::prelude::*`
//! brings in the shared model's names (icons, systems, the snapshot types) and
//! `shell::*` the sibling modules. A body that names one of them by bare name
//! compiles as a patch only while both are here.

// External crates
use pill_engine::pill_hot_fn;

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

/// The muted line a section shows when no system of its owner is registered.
pub const SYSTEMS_SECTION_EMPTY_LABEL: &str = "No systems";

/// The line an expanded row shows when the system touches nothing at all.
pub const SYSTEMS_NO_ACCESS_LABEL: &str = "No access reported";

/// The line an expanded row shows when the system uses commands.
pub const SYSTEMS_COMMANDS_LABEL: &str = "Uses commands";

/// Draws the Systems tab: the count of enabled systems, then the Project and
/// Engine sections in run order. A click on a section header folds the section
/// through the shared header. Inside a section, the systems sit under the
/// heading of the phase they run in, one foldable row each. A section with no
/// system says so.
#[pill_hot_fn]
pub fn systems_panel(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    pending: &mut PendingEditorCommands,
    sections: &mut section::SectionSession,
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
    egui::ScrollArea::vertical().show(ui, |ui| {
        for system_section in systems::SystemSection::ALL {
            let systems_by_phase =
                systems::collect_systems_by_phase(&snapshot.systems, system_section);
            let note = build_section_note(&snapshot.systems, system_section);
            let is_collapsed = sections.is_section_collapsed(system_section.key());
            // The header is drawn here rather than through `draw_section`,
            // because the body's rows fold through the same session, and the
            // closure `draw_section` takes could not borrow it as well.
            let header = section::draw_section_header(
                ui,
                system_section.key(),
                system_section.title(),
                Some(note.as_str()),
                None,
                is_collapsed,
                0.0,
            );
            section::apply_section_click(&header, sections, system_section.key());
            if is_collapsed {
                continue;
            }
            if systems_by_phase.is_empty() {
                ui.label(egui::RichText::new(SYSTEMS_SECTION_EMPTY_LABEL).weak());
            } else {
                ui.indent(system_section.key(), |ui| {
                    for (phase, indices) in &systems_by_phase {
                        section::draw_section_heading(ui, systems::build_phase_heading(*phase));
                        for &index in indices {
                            draw_system_row(ui, &snapshot.systems[index], pending, sections);
                        }
                    }
                });
            }
            ui.add_space(style::editor_tokens().section.bottom_gap);
        }
    });
}

/// Builds the note a section's header carries. It says how many of the
/// section's systems are enabled, as `{enabled}/{total} enabled`.
pub fn build_section_note(
    systems: &[SystemSummary],
    system_section: systems::SystemSection,
) -> String {
    let mut enabled_system_count = 0;
    let mut total_system_count = 0;
    for system in systems {
        if systems::find_system_section(system.system_owner) == system_section {
            total_system_count += 1;
            enabled_system_count += usize::from(system.enabled);
        }
    }
    format!("{enabled_system_count}/{total_system_count} enabled")
}

/// Draws one system's row as a nested collapsible header. The header shows
/// the caret, the system's name, the owning module as the note, the tags
/// ([`systems::collect_system_tags`]) and the switch. The switch sits in the
/// space the header reserved at its right end.
///
/// An expanded row lists what the system touches (see [`draw_system_access`]).
/// A click on the header folds or opens the row.
pub fn draw_system_row(
    ui: &mut egui::Ui,
    system: &SystemSummary,
    pending: &mut PendingEditorCommands,
    sections: &mut section::SectionSession,
) {
    let row_key = systems::build_system_row_key(system.index);
    let is_collapsed = sections.is_row_collapsed(&row_key);
    let system_tags = systems::collect_system_tags(system);
    let actions_width = switch::measure_switch_size().x;
    let header = section::draw_nested_section_header(
        ui,
        &row_key,
        &system.name,
        Some(system.owner_label.as_str()),
        &system_tags,
        is_collapsed,
        actions_width,
    );
    if let Some(actions_rect) = header.actions_rect {
        draw_system_switch(ui, actions_rect, system, pending);
    }
    section::apply_row_click(&header, sections, &row_key);
    if !is_collapsed {
        draw_system_access(ui, system);
    }
}

/// Draws the system's switch in the space its row header reserved, and queues
/// the recorded, undoable change when a click flips it.
pub fn draw_system_switch(
    ui: &mut egui::Ui,
    actions_rect: egui::Rect,
    system: &SystemSummary,
    pending: &mut PendingEditorCommands,
) {
    // A child that allocates nothing in the parent, so the reserved space is
    // not counted twice in the row's layout.
    let mut switch_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(actions_rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    let mut enabled = system.enabled;
    let response = switch::add_switch(&mut switch_ui, &mut enabled);
    if response.changed() {
        let (command, label) = systems::build_system_toggle(system.index, enabled);
        pending.push_recorded(vec![command], label, None);
    }
}

/// Draws the access lists under an expanded system row, one indent step in:
/// the components and the resources, then the commands line when the system
/// uses commands. Each name sits beside a dim eye for a read or a dim pencil
/// for a write. A system that touches nothing says so.
pub fn draw_system_access(ui: &mut egui::Ui, system: &SystemSummary) {
    let has_components = !system.component_reads.is_empty() || !system.component_writes.is_empty();
    let has_resources = !system.resource_reads.is_empty() || !system.resource_writes.is_empty();
    ui.indent(
        format!("{}.access", systems::build_system_row_key(system.index)),
        |ui| {
            if !has_components && !has_resources && !system.uses_commands {
                ui.label(egui::RichText::new(SYSTEMS_NO_ACCESS_LABEL).weak());
                return;
            }
            if has_components {
                draw_access_line(
                    ui,
                    "Components",
                    &system.component_reads,
                    &system.component_writes,
                    inspector::format_component_label,
                );
            }
            if has_resources {
                draw_access_line(
                    ui,
                    "Resources",
                    &system.resource_reads,
                    &system.resource_writes,
                    inspector::shorten_type_name,
                );
            }
            if system.uses_commands {
                ui.label(egui::RichText::new(SYSTEMS_COMMANDS_LABEL).weak());
            }
        },
    );
}

/// Draws one access line: a muted heading, then each read name with a dim eye
/// and each written name with a dim pencil. `shorten_type_name` turns a stored
/// type name into the label the row shows.
pub fn draw_access_line(
    ui: &mut egui::Ui,
    access_line_heading: &str,
    read_names: &[String],
    write_names: &[String],
    shorten_type_name: fn(&str) -> &str,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new(access_line_heading).weak());
        for read_name in read_names {
            draw_access_name(ui, icons::Icon::Eye, read_name, shorten_type_name);
        }
        for write_name in write_names {
            draw_access_name(ui, icons::Icon::PencilSimple, write_name, shorten_type_name);
        }
    });
}

/// Draws one access name: a dim icon (the eye for a read, the pencil for a
/// write) and the shortened name after it.
pub fn draw_access_name(
    ui: &mut egui::Ui,
    icon: icons::Icon,
    type_name: &str,
    shorten_type_name: fn(&str) -> &str,
) {
    let icon_metrics = style::icon_metrics();
    let (icon_rect, _) = ui.allocate_exact_size(
        egui::vec2(icon_metrics.system_access, icon_metrics.system_access),
        egui::Sense::hover(),
    );
    icons::paint_duotone(ui.painter(), icon_rect, icon, style::text_muted());
    ui.label(shorten_type_name(type_name));
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;
    use pill_engine::{Engine, RunPhase, SystemOptions, SystemOwner};

    /// A component the scenario system reads, registered by name on the test
    /// world so the row can label it.
    struct ShellProbe;
    impl pill_engine::Component for ShellProbe {}

    /// The resource the scenario system writes.
    struct ShellBudget;
    impl pill_engine::Resource for ShellBudget {}

    /// Runs one pass of the Systems tab over the test screen and returns the
    /// texts it painted with their rectangles.
    fn draw_panel_pass(
        egui_context: &egui::Context,
        snapshot: &EditorSnapshot,
        pending: &mut PendingEditorCommands,
        sections: &mut section::SectionSession,
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Rect)> {
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            events,
            ..Default::default()
        };
        let mut frame_output = egui_context.run_ui(raw_input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                systems_panel(ui, snapshot, pending, sections);
            });
        });
        frame_output.textures_delta.clear();
        collect_painted_texts(&frame_output.shapes)
    }

    /// The height a text was painted at; a test fails with the painted texts
    /// when the text was not drawn.
    fn find_painted_y(painted_texts: &[(String, egui::Rect)], text: &str) -> f32 {
        find_painted_rect(painted_texts, text).center().y
    }

    /// The rectangle a text was painted in; a test fails with the painted
    /// texts when the text was not drawn.
    fn find_painted_rect(painted_texts: &[(String, egui::Rect)], text: &str) -> egui::Rect {
        painted_texts
            .iter()
            .find(|(painted, _)| painted == text)
            .unwrap_or_else(|| panic!("the pass painted no {text:?} text: {painted_texts:?}"))
            .1
    }

    /// How many times the line art glyph of `icon` was painted. A duotone
    /// icon paints its fill glyph at the codepoint and its line glyph one
    /// further, and the line one is what a reader sees.
    fn count_painted_icon(painted_texts: &[(String, egui::Rect)], icon: icons::Icon) -> usize {
        let glyph = char::from_u32(icon.codepoint() + 1).expect("the icon codepoint is a char");
        painted_texts
            .iter()
            .filter(|(text, _)| *text == glyph.to_string())
            .count()
    }

    /// Builds an engine with one system in the Project section whose access is
    /// a component read, a resource write and commands.
    fn engine_with_probe_system() -> Engine {
        let mut engine = Engine::new();
        engine.set_ecs_diagnostics_interval(None);
        engine.world_mut().register_component::<ShellProbe>();
        engine.world_mut().register_resource::<ShellBudget>();
        engine.register_system_with_options(
            "probe",
            SystemOptions::new(RunPhase::Project, 0),
            |_probe: pill_engine::Query<&ShellProbe>,
             _budget: pill_engine::ResMut<ShellBudget>,
             _commands: pill_engine::Commands| {},
        );
        engine
    }

    #[test]
    fn the_systems_rows_name_the_worlds_systems() {
        let mut engine = Engine::new();
        engine.set_ecs_diagnostics_interval(None);
        engine.register_system("tick", || {});
        engine.register_system("render", || {});
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let system_names: Vec<String> = snapshot
            .systems
            .iter()
            .map(|system| system.name.clone())
            .collect();
        assert!(
            system_names.iter().any(|row| row.contains("tick")),
            "{system_names:?}"
        );
        assert!(
            system_names.iter().any(|row| row.contains("render")),
            "{system_names:?}"
        );
    }

    /// The tab draws a section per owner, and inside a section the systems sit
    /// in run order under the headings of the phases they run in; a phase with
    /// no system draws no heading.
    #[test]
    fn the_sections_put_their_systems_under_phase_headings() {
        let mut engine = Engine::new();
        engine.set_ecs_diagnostics_interval(None);
        engine.register_system_with_options(
            "project_pre",
            SystemOptions::new(RunPhase::PreProject, 0),
            || {},
        );
        engine.begin_module_registration(SystemOwner::ENGINE);
        engine.register_system_with_options(
            "engine_post",
            SystemOptions::new(RunPhase::PostProject, 0),
            || {},
        );
        engine.end_module_registration();
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);

        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut pending = PendingEditorCommands::default();
        let mut sections = section::SectionSession::default();
        let painted_texts = draw_panel_pass(
            &egui_context,
            &snapshot,
            &mut pending,
            &mut sections,
            Vec::new(),
        );

        let project_title_y = find_painted_y(&painted_texts, "Project");
        let pre_project_heading_y = find_painted_y(&painted_texts, "PRE-PROJECT");
        let project_row_y = find_painted_y(&painted_texts, "Project Pre");
        let engine_title_y = find_painted_y(&painted_texts, "Engine");
        let post_project_heading_y = find_painted_y(&painted_texts, "POST-PROJECT");
        let engine_row_y = find_painted_y(&painted_texts, "Engine Post");
        assert!(project_title_y < pre_project_heading_y);
        assert!(pre_project_heading_y < project_row_y);
        assert!(
            project_row_y < engine_title_y,
            "the Project section comes first"
        );
        assert!(engine_title_y < post_project_heading_y);
        assert!(post_project_heading_y < engine_row_y);

        assert_eq!(
            painted_texts
                .iter()
                .filter(|(text, _)| text == "PROJECT")
                .count(),
            0,
            "the Project phase has no system, so it draws no heading of its own"
        );
        assert_eq!(
            painted_texts
                .iter()
                .filter(|(text, _)| text == "POST-PROJECT")
                .count(),
            1,
            "only the Engine section has a post-project system"
        );
    }

    /// Clicking a section's header folds its systems away, and a second click
    /// brings them back.
    #[test]
    fn a_click_on_a_section_header_folds_its_systems() {
        let mut engine = Engine::new();
        engine.set_ecs_diagnostics_interval(None);
        engine.register_system("project_only", || {});
        engine.begin_module_registration(SystemOwner::ENGINE);
        engine.register_system("engine_only", || {});
        engine.end_module_registration();
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);

        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut pending = PendingEditorCommands::default();
        let mut sections = section::SectionSession::default();
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        begin_pass(&debugger);
        draw_panel_pass(
            &egui_context,
            &snapshot,
            &mut pending,
            &mut sections,
            Vec::new(),
        );
        end_pass(&mut debugger);

        let project_header = debugger
            .containers
            .iter()
            .find(|recorded_container| {
                recorded_container.role == ElementRole::Section
                    && recorded_container.label.as_deref() == Some("systems.project")
            })
            .expect("the Project section records its header");
        assert!(
            debugger.containers.iter().any(|recorded_container| {
                recorded_container.role == ElementRole::Section
                    && recorded_container.label.as_deref() == Some("systems.engine")
            }),
            "the Engine section records its header"
        );

        // A click folds the section on the pass that receives it, so the
        // folded body shows on the pass after.
        let header_position = project_header.rect.center();
        draw_panel_pass(
            &egui_context,
            &snapshot,
            &mut pending,
            &mut sections,
            click_events_at(header_position),
        );
        let folded_painted_texts = draw_panel_pass(
            &egui_context,
            &snapshot,
            &mut pending,
            &mut sections,
            Vec::new(),
        );
        assert!(
            !folded_painted_texts
                .iter()
                .any(|(text, _)| text == "Project Only"),
            "a folded section hides its systems"
        );
        assert!(folded_painted_texts
            .iter()
            .any(|(text, _)| text == "Engine Only"));

        draw_panel_pass(
            &egui_context,
            &snapshot,
            &mut pending,
            &mut sections,
            click_events_at(header_position),
        );
        let opened_painted_texts = draw_panel_pass(
            &egui_context,
            &snapshot,
            &mut pending,
            &mut sections,
            Vec::new(),
        );
        assert!(
            opened_painted_texts
                .iter()
                .any(|(text, _)| text == "Project Only"),
            "a second click opens the section again"
        );
    }

    /// A system row starts folded: its access lists appear when its header is
    /// clicked, with a dim eye before a read, a dim pencil before a write and
    /// the commands line, and the play tag sits on a play-only system alone.
    #[test]
    fn a_system_row_opens_to_show_its_access() {
        let mut engine = engine_with_probe_system();
        engine.register_system_with_options(
            "editor_probe",
            SystemOptions::new(RunPhase::Project, 1).with_run_in_edit_mode(true),
            || {},
        );
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);

        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut pending = PendingEditorCommands::default();
        let mut sections = section::SectionSession::default();
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        begin_pass(&debugger);
        let folded_painted_texts = draw_panel_pass(
            &egui_context,
            &snapshot,
            &mut pending,
            &mut sections,
            Vec::new(),
        );
        end_pass(&mut debugger);

        assert!(folded_painted_texts.iter().any(|(text, _)| text == "Probe"));
        assert!(
            !folded_painted_texts
                .iter()
                .any(|(text, _)| text == "ShellProbe"),
            "a folded row lists none of its access: {folded_painted_texts:?}"
        );
        assert!(!folded_painted_texts
            .iter()
            .any(|(text, _)| text == SYSTEMS_COMMANDS_LABEL));
        assert_eq!(
            count_painted_icon(&folded_painted_texts, icons::Icon::Play),
            1,
            "only the system that runs only in play mode carries the play tag"
        );

        let probe_row = debugger
            .containers
            .iter()
            .find(|recorded_container| {
                recorded_container.role == ElementRole::Section
                    && recorded_container.label.as_deref() == Some("systems.system.0")
            })
            .expect("the system row records its header");
        let row_position = probe_row.rect.center();
        draw_panel_pass(
            &egui_context,
            &snapshot,
            &mut pending,
            &mut sections,
            click_events_at(row_position),
        );
        let opened_painted_texts = draw_panel_pass(
            &egui_context,
            &snapshot,
            &mut pending,
            &mut sections,
            Vec::new(),
        );

        let component_rect = find_painted_rect(&opened_painted_texts, "ShellProbe");
        let resource_rect = find_painted_rect(&opened_painted_texts, "ShellBudget");
        assert!(opened_painted_texts
            .iter()
            .any(|(text, _)| text == SYSTEMS_COMMANDS_LABEL));
        assert_eq!(
            count_painted_icon(&opened_painted_texts, icons::Icon::Eye),
            1,
            "the component read carries one eye"
        );
        assert_eq!(
            count_painted_icon(&opened_painted_texts, icons::Icon::PencilSimple),
            1,
            "the resource write carries one pencil"
        );
        let eye_glyph = char::from_u32(icons::Icon::Eye.codepoint() + 1)
            .expect("the eye codepoint is a char")
            .to_string();
        let pencil_glyph = char::from_u32(icons::Icon::PencilSimple.codepoint() + 1)
            .expect("the pencil codepoint is a char")
            .to_string();
        assert!(
            find_painted_rect(&opened_painted_texts, &eye_glyph).right() <= component_rect.left(),
            "the eye sits before the component name"
        );
        assert!(
            find_painted_rect(&opened_painted_texts, &pencil_glyph).right() <= resource_rect.left(),
            "the pencil sits before the resource name"
        );
    }

    /// A system that touches nothing lists neither a component nor a resource,
    /// and says so when expanded.
    #[test]
    fn an_expanded_row_with_no_access_says_so() {
        let mut engine = Engine::new();
        engine.set_ecs_diagnostics_interval(None);
        engine.register_system("idle", || {});
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);

        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut pending = PendingEditorCommands::default();
        let mut sections = section::SectionSession::default();
        sections.toggle_row(&systems::build_system_row_key(0));
        let painted_texts = draw_panel_pass(
            &egui_context,
            &snapshot,
            &mut pending,
            &mut sections,
            Vec::new(),
        );
        assert!(painted_texts
            .iter()
            .any(|(text, _)| text == SYSTEMS_NO_ACCESS_LABEL));
        assert!(!painted_texts
            .iter()
            .any(|(text, _)| text == SYSTEMS_COMMANDS_LABEL));
    }

    /// A section with no system shows its empty line and a `0/0 enabled` note.
    #[test]
    fn a_section_without_systems_says_so() {
        let mut engine = Engine::new();
        engine.set_ecs_diagnostics_interval(None);
        engine.register_system("project_only", || {});
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);

        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut pending = PendingEditorCommands::default();
        let mut sections = section::SectionSession::default();
        let painted_texts = draw_panel_pass(
            &egui_context,
            &snapshot,
            &mut pending,
            &mut sections,
            Vec::new(),
        );
        assert!(painted_texts
            .iter()
            .any(|(text, _)| text == SYSTEMS_SECTION_EMPTY_LABEL));
        assert!(painted_texts.iter().any(|(text, _)| text == "0/0 enabled"));
    }

    /// The Systems tab draws a system's state as a switch, and a click on it
    /// queues the recorded change. The click does not open the row it belongs
    /// to.
    #[test]
    fn the_systems_switch_queues_the_other_state() {
        let mut engine = Engine::new();
        engine.set_ecs_diagnostics_interval(None);
        engine.register_system("tick", || {});
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let system = snapshot
            .systems
            .first()
            .cloned()
            .expect("the registered system is listed");
        assert!(system.enabled, "a registered system starts enabled");

        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        let mut pending = PendingEditorCommands::default();
        let mut sections = section::SectionSession::default();
        begin_pass(&debugger);
        draw_panel_pass(
            &egui_context,
            &snapshot,
            &mut pending,
            &mut sections,
            Vec::new(),
        );
        end_pass(&mut debugger);

        let system_switch = debugger
            .elements
            .iter()
            .find(|recorded_element| recorded_element.role == ElementRole::Switch)
            .expect("the systems row records its switch");
        assert_eq!(
            system_switch.label.as_deref(),
            Some(systems::build_system_state_label(system.enabled)),
            "the switch records the label of the state it shows"
        );
        assert_eq!(
            system_switch.drawn_by.map(|origin| origin.name),
            Some("add_switch")
        );

        draw_panel_pass(
            &egui_context,
            &snapshot,
            &mut pending,
            &mut sections,
            click_events_at(system_switch.rect.center()),
        );
        assert_eq!(pending.batches.len(), 1, "the click queues one batch");
        assert_eq!(
            pending.batches[0].commands.as_slice(),
            &[EditorCommand::SetSystemEnabled {
                index: system.index,
                enabled: false,
            }]
        );
        assert_eq!(
            pending.batches[0].history_label,
            format!("system {} off", system.index)
        );
        let after_click_painted_texts = draw_panel_pass(
            &egui_context,
            &snapshot,
            &mut pending,
            &mut sections,
            Vec::new(),
        );
        assert!(
            !after_click_painted_texts
                .iter()
                .any(|(text, _)| text == SYSTEMS_NO_ACCESS_LABEL),
            "a click on the switch leaves the row folded"
        );
    }
}
