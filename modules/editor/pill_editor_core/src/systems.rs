//! The Systems tab's shared logic: the section and phase a system is listed
//! under, the row and button labels, and the editor command each control
//! queues.
//!
//! # Responsibilities
//!
//! - [`SystemSection`] and [`find_system_section`]: the two sections the tab
//!   draws, and which one a system's owner puts it in.
//! - [`collect_systems_by_phase`] and [`build_phase_heading`]: a section's
//!   systems in run order under their phase headings.
//! - [`build_system_row_key`] and [`collect_system_tags`]: the row's fold
//!   key and its tags, one of which says that another system has the same name.
//! - [`build_system_state_label`] and [`build_system_toggle`]: the `on`/`off`
//!   word for a system's state and the recorded `SetSystemEnabled` edit its
//!   switch queues, under the history label `system {system_index} on|off`.
//! - [`build_pause_button_label`] and [`build_pause_toggle_command`]: the
//!   Pause/Resume control. Its button, its shortcut and the scripted
//!   channel all read the engine's current pause state and queue the opposite.
//!
//! # Design
//!
//! The tab's widgets and the scripted channel call these same helpers. A
//! click on a system's switch and a scripted `edit system` therefore record the
//! same undo entry, under the same label. The pause control likewise changes
//! the same pause flag whichever entry point asked. The commands ride the
//! shared [`PendingEditorCommands`](crate::commands::PendingEditorCommands)
//! queue and apply at the frame boundary like every other editor edit.

// External crates
use pill_engine::{RunPhase, SystemOwner};

// Current crate
use crate::editor_state::{EditorCommand, SystemSummary};
use crate::icons::Icon;
use crate::tag::{Tag, TagLook};

// =============================================================================
// SystemSection
// =============================================================================

/// Which of the Systems tab's two sections a system is listed under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemSection {
    /// The project's own systems and its editor crate's.
    Project,
    /// The engine's own systems, the renderer's and every extension's.
    Engine,
}

impl SystemSection {
    /// Both sections, in the order the tab draws them.
    pub const ALL: [Self; 2] = [Self::Project, Self::Engine];

    /// The section's key in the fold session and the UI debugger:
    /// `systems.project` or `systems.engine`.
    pub fn key(self) -> &'static str {
        match self {
            Self::Project => "systems.project",
            Self::Engine => "systems.engine",
        }
    }

    /// The section's header title.
    pub fn title(self) -> &'static str {
        match self {
            Self::Project => "Project",
            Self::Engine => "Engine",
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The section a system is listed under: the project's and its editor crate's
/// in [`SystemSection::Project`], the engine's, the renderer's and every
/// extension's in [`SystemSection::Engine`].
pub fn find_system_section(system_owner: SystemOwner) -> SystemSection {
    if system_owner == SystemOwner::PROJECT || system_owner == SystemOwner::PROJECT_EDITOR {
        SystemSection::Project
    } else {
        SystemSection::Engine
    }
}

/// The systems of `section` in run order, split by phase: each entry is the
/// phase and the indices of its systems in `systems`. A phase with no system
/// in the section is left out.
///
/// The list is already in run order (the engine keeps its systems sorted by
/// `(phase, order)`), so the indices of one phase come out in the order they
/// run.
pub fn collect_systems_by_phase(
    systems: &[SystemSummary],
    section: SystemSection,
) -> Vec<(RunPhase, Vec<usize>)> {
    RunPhase::ALL
        .into_iter()
        .filter_map(|phase| {
            let system_indices: Vec<usize> = systems
                .iter()
                .enumerate()
                .filter(|(_, system)| {
                    system.phase == phase && find_system_section(system.system_owner) == section
                })
                .map(|(index, _)| index)
                .collect();
            if system_indices.is_empty() {
                None
            } else {
                Some((phase, system_indices))
            }
        })
        .collect()
}

/// The heading a phase gets in the Systems tab: `Pre-project`, `Project` or
/// `Post-project`.
pub fn build_phase_heading(phase: RunPhase) -> &'static str {
    match phase {
        RunPhase::PreProject => "Pre-project",
        RunPhase::Project => "Project",
        RunPhase::PostProject => "Post-project",
    }
}

/// The fold-session and UI-debugger key of one system's row:
/// `systems.system.{system_index}`.
pub fn build_system_row_key(system_index: usize) -> String {
    format!("systems.system.{system_index}")
}

/// The tooltip of the tag that marks a system which runs only in play mode.
pub const PLAY_ONLY_TOOLTIP: &str = "Running only in play mode";

/// The tags a system's row shows after its name: the play icon when it runs
/// only while the game plays, and `Ambiguous` when another system shares its name.
pub fn collect_system_tags(system: &SystemSummary) -> Vec<Tag<'static>> {
    let play_tag = (!system.run_in_edit_mode).then(|| {
        Tag::from_icon(Icon::Play, "Play")
            .with_look(TagLook::Play)
            .with_tooltip(PLAY_ONLY_TOOLTIP)
    });
    let ambiguous_tag = system
        .name_is_ambiguous
        .then(|| Tag::new("Ambiguous").with_look(TagLook::Warning));
    play_tag.into_iter().chain(ambiguous_tag).collect()
}

/// The word for a system's state in its undo label: `on` or `off`.
pub fn build_system_state_label(enabled: bool) -> &'static str {
    if enabled {
        "on"
    } else {
        "off"
    }
}

/// The recorded toggle a system's switch queues: a `SetSystemEnabled` edit
/// paired with the label its undo entry takes.
pub fn build_system_toggle(system_index: usize, enabled: bool) -> (EditorCommand, String) {
    (
        EditorCommand::SetSystemEnabled {
            index: system_index,
            enabled,
        },
        format!(
            "system {system_index} {}",
            build_system_state_label(enabled)
        ),
    )
}

/// The Pause/Resume button's text for the engine's current pause state.
pub fn build_pause_button_label(paused: bool) -> &'static str {
    if paused {
        "Resume"
    } else {
        "Pause"
    }
}

/// The pause toggle the Pause/Resume control queues: a `SetPaused` edit that
/// flips the engine's pause flag. It applies without being recorded, so
/// pausing never becomes an undo entry.
pub fn build_pause_toggle_command(paused: bool) -> EditorCommand {
    EditorCommand::SetPaused { paused: !paused }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn build_system_summary(
        index: usize,
        system_name: &str,
        system_owner: SystemOwner,
        phase: RunPhase,
    ) -> SystemSummary {
        SystemSummary {
            index,
            name: system_name.to_string(),
            owner_label: system_owner.to_string(),
            system_owner,
            enabled: true,
            phase,
            order: 0,
            run_in_edit_mode: true,
            uses_commands: false,
            component_reads: Arc::from(Vec::new()),
            component_writes: Arc::from(Vec::new()),
            resource_reads: Arc::from(Vec::new()),
            resource_writes: Arc::from(Vec::new()),
            hot_patchable: false,
            name_is_ambiguous: false,
        }
    }

    #[test]
    fn the_row_tags_name_play_only_and_ambiguous_systems() {
        assert_eq!(build_system_row_key(3), "systems.system.3");
        let plain_system = build_system_summary(0, "tick", SystemOwner::PROJECT, RunPhase::Project);
        let ambiguous_tag = Tag::new("Ambiguous").with_look(TagLook::Warning);
        assert!(!collect_system_tags(&plain_system).contains(&ambiguous_tag));
        let mut ambiguous_system =
            build_system_summary(0, "tick", SystemOwner::PROJECT_EDITOR, RunPhase::Project);
        ambiguous_system.name_is_ambiguous = true;
        ambiguous_system.run_in_edit_mode = true;
        assert_eq!(collect_system_tags(&ambiguous_system), [ambiguous_tag]);
        ambiguous_system.run_in_edit_mode = false;
        assert_eq!(collect_system_tags(&ambiguous_system).len(), 2);
    }

    #[test]
    fn the_owner_picks_the_section() {
        assert_eq!(
            find_system_section(SystemOwner::PROJECT),
            SystemSection::Project
        );
        assert_eq!(
            find_system_section(SystemOwner::PROJECT_EDITOR),
            SystemSection::Project
        );
        assert_eq!(
            find_system_section(SystemOwner::ENGINE),
            SystemSection::Engine
        );
        assert_eq!(
            find_system_section(SystemOwner::RENDERER),
            SystemSection::Engine
        );
        assert_eq!(
            find_system_section(SystemOwner::extension(2)),
            SystemSection::Engine
        );
    }

    #[test]
    fn the_systems_are_grouped_by_section_then_phase_in_run_order() {
        let systems = [
            build_system_summary(0, "engine_pre", SystemOwner::ENGINE, RunPhase::PreProject),
            build_system_summary(1, "project_frame", SystemOwner::PROJECT, RunPhase::Project),
            build_system_summary(
                2,
                "extension_frame",
                SystemOwner::extension(0),
                RunPhase::Project,
            ),
            build_system_summary(
                3,
                "project_editor_frame",
                SystemOwner::PROJECT_EDITOR,
                RunPhase::Project,
            ),
            build_system_summary(4, "engine_post", SystemOwner::ENGINE, RunPhase::PostProject),
        ];

        assert_eq!(
            collect_systems_by_phase(&systems, SystemSection::Project),
            vec![(RunPhase::Project, vec![1, 3])],
            "the project's section holds its own systems and its editor crate's"
        );
        assert_eq!(
            collect_systems_by_phase(&systems, SystemSection::Engine),
            vec![
                (RunPhase::PreProject, vec![0]),
                (RunPhase::Project, vec![2]),
                (RunPhase::PostProject, vec![4]),
            ],
            "the engine's section keeps run order and leaves out empty phases"
        );
        assert!(
            collect_systems_by_phase(&[], SystemSection::Project).is_empty(),
            "a section without systems has no phase headings"
        );
    }

    #[test]
    fn the_phase_headings_read_as_titles() {
        assert_eq!(build_phase_heading(RunPhase::PreProject), "Pre-project");
        assert_eq!(build_phase_heading(RunPhase::Project), "Project");
        assert_eq!(build_phase_heading(RunPhase::PostProject), "Post-project");
    }

    #[test]
    fn the_toggle_records_the_native_label() {
        let (command, label) = build_system_toggle(2, false);
        assert_eq!(
            command,
            EditorCommand::SetSystemEnabled {
                index: 2,
                enabled: false
            }
        );
        assert_eq!(label, "system 2 off");
        let (_, enable_label) = build_system_toggle(0, true);
        assert_eq!(enable_label, "system 0 on");
    }

    #[test]
    fn the_pause_control_flips_the_state_it_reads() {
        assert_eq!(
            build_pause_toggle_command(false),
            EditorCommand::SetPaused { paused: true }
        );
        assert_eq!(
            build_pause_toggle_command(true),
            EditorCommand::SetPaused { paused: false }
        );
        assert_eq!(build_pause_button_label(false), "Pause");
        assert_eq!(build_pause_button_label(true), "Resume");
    }
}
