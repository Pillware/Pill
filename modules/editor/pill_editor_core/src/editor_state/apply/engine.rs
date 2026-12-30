//! Applies the editor's engine commands: pause and step, the gizmo's tool,
//! space and snapping, the space cycle, the G-buffer debug view, the component
//! gizmos' switches, play start and stop, and a system's on/off flag.
//!
//! # Responsibilities
//!
//! - Apply those controls, and answer a system toggle with the inverse that
//!   switches the system back.
//! - Remember the space each tool was last on, so selecting a tool again puts
//!   the gizmo back on it.
//!
//! # Design
//!
//! One `match` over this family's commands, called from
//! [`EditorCommand::apply_one`](super::EditorCommand). Each arm answers a
//! [`CommandOutcome`]: only a system toggle carries an inverse for the undo
//! history, and every other arm answers `plain()`. A command from another
//! family never arrives here; it hits `unreachable!`.

// External crates
use pill_core::telemetry::telemetry_target;
use pill_engine::Engine;
use pill_renderer_api::gizmos::GizmoRegistry;

// Current crate
use super::CommandOutcome;
use super::*;
use crate::tools::BuiltinTool;

// =============================================================================
// Free Functions
// =============================================================================

/// Applies one engine command.
///
/// # Errors
///
/// Returns a message when:
///
/// - a system toggle names a registration index that has no system;
/// - the gizmo state cannot be read back after this function created it;
/// - the surface cameras cannot be read back after this function created
///   them;
/// - `SetTool` names a tool the registry does not hold;
/// - `RunElementMenu` arrives here, instead of the frame boundary expanding
///   it into the tool's own commands;
/// - the engine refuses to start a play session.
///
/// Each message names the command and the reason, except the play refusal,
/// which is the engine's own text.
///
/// # Panics
///
/// Panics when `command` belongs to another family; `EditorCommand::apply_one`
/// routes only engine commands here.
pub(super) fn apply(
    engine: &mut Engine,
    command: &EditorCommand,
) -> Result<CommandOutcome, String> {
    match command {
        EditorCommand::SetSystemEnabled { index, enabled } => {
            let was_enabled = engine
                .system_snapshots()
                .get(*index)
                .map(|system| system.enabled)
                .ok_or_else(|| format!("{command:?}: no system at registration index {index}"))?;
            if engine.set_system_enabled_at(*index, *enabled) {
                Ok(CommandOutcome::with_inverse(
                    EditorCommand::SetSystemEnabled {
                        index: *index,
                        enabled: was_enabled,
                    },
                ))
            } else {
                Err(format!(
                    "{command:?}: no system at registration index {index}"
                ))
            }
        }

        EditorCommand::SetPaused { paused } => {
            engine.set_systems_paused(*paused);
            Ok(CommandOutcome::plain())
        }

        EditorCommand::SetGizmoSettings {
            mode,
            space,
            snap_grid,
            snap_angle,
        } => {
            let world = engine.world_mut();
            crate::commands::ensure_resource::<crate::gizmo::GizmoState>(world);
            // Step 1: write the settings this row names. A field the command
            // leaves as `None` keeps its current value, so a row that changes
            // one setting leaves the others alone.
            let mut chosen_space_and_frame = None;
            if let Some(gizmo_state) = world.get_resource_mut::<crate::gizmo::GizmoState>() {
                if let Some(mode) = mode {
                    gizmo_state.settings.mode = *mode;
                }
                if let Some(space) = space {
                    gizmo_state.settings.space = *space;
                    // A row that names World or Local asks for that space, so
                    // it clears any tool frame the cycle had reached.
                    gizmo_state.tool_frame = None;
                }
                if let Some(snap_grid) = snap_grid {
                    gizmo_state.settings.snap_grid = *snap_grid;
                }
                if let Some(snap_angle) = snap_angle {
                    gizmo_state.settings.snap_angle = *snap_angle;
                }
            } else {
                return Err(format!("{command:?}: the gizmo state could not be claimed"));
            }
            // Step 2: a built-in tool's row *is* a gizmo mode, so the
            // registry's active tool follows the mode the row set. Selecting
            // a tool that has a remembered space also puts the gizmo back on
            // it. `None` (a space or snapping row) says nothing about the tool
            // and leaves it alone.
            if let Some(mode) = mode {
                let tool_name = BuiltinTool::from(*mode).name();
                let _ = crate::tools::activate_tool(world, Some(tool_name));
            }
            // Step 3: the choice is stored under the tool that is active now,
            // so choosing another tool and coming back restores it.
            if let Some(gizmo_state) = world.get_resource::<crate::gizmo::GizmoState>() {
                chosen_space_and_frame = Some((gizmo_state.settings.space, gizmo_state.tool_frame));
            }
            if let Some((chosen_space, chosen_frame)) = chosen_space_and_frame {
                if space.is_some() || mode.is_some() {
                    remember_active_space(world, chosen_space, chosen_frame);
                }
            }
            Ok(CommandOutcome::plain())
        }

        EditorCommand::CycleGizmoSpace => {
            let world = engine.world_mut();
            crate::commands::ensure_resource::<crate::gizmo::GizmoState>(world);
            // Step 1: Ask the active tool which frames it offers for the
            // selected entity.
            let selection_frames = crate::tools::collect_selection_frames(world);
            // Step 2: Advance the cycle by one step and write the new space
            // and tool frame.
            let Some(gizmo_state) = world.get_resource_mut::<crate::gizmo::GizmoState>() else {
                return Err(format!("{command:?}: the gizmo state could not be claimed"));
            };
            let (space, tool_frame) = crate::gizmo::next_space(
                gizmo_state.settings.space,
                gizmo_state.tool_frame,
                selection_frames.len(),
            );
            let changed =
                gizmo_state.settings.space != space || gizmo_state.tool_frame != tool_frame;
            gizmo_state.settings.space = space;
            gizmo_state.tool_frame = tool_frame;
            let frame_name = tool_frame
                .and_then(|index| selection_frames.get(index as usize))
                .map(|frame| frame.name.clone());
            // Step 3: Log only when the space or frame actually changed.
            // Pressing the row again after a reload has rebuilt the frames
            // gives the same result and stays quiet.
            if changed {
                let space_label = frame_name.as_deref().unwrap_or(match space {
                    crate::gizmo::GizmoSpace::World => "world",
                    crate::gizmo::GizmoSpace::Local => "local",
                });
                pill_core::debug!(
                    target: telemetry_target::EDITOR,
                    space = space_label,
                    "gizmo space"
                );
            }
            remember_active_space(world, space, tool_frame);
            Ok(CommandOutcome::plain())
        }

        EditorCommand::SetGBufferDebugView { view } => {
            let world = engine.world_mut();
            crate::commands::ensure_resource::<pill_renderer_api::SurfaceCameras>(world);
            let Some(surface_cameras) =
                world.get_resource_mut::<pill_renderer_api::SurfaceCameras>()
            else {
                return Err(format!(
                    "{command:?}: the surface cameras could not be claimed"
                ));
            };
            if surface_cameras.gbuffer_debug_view != *view {
                surface_cameras.gbuffer_debug_view = *view;
                pill_core::debug!(
                    target: telemetry_target::EDITOR,
                    view = view.map(|view| view.name()).unwrap_or("off"),
                    "gbuffer debug view"
                );
            }
            Ok(CommandOutcome::plain())
        }

        EditorCommand::SetGizmos { enabled } => {
            let world = engine.world_mut();
            let Some(gizmo_registry) = world.get_resource_mut::<GizmoRegistry>() else {
                // The registry is a host resource; a world without one has
                // nothing to switch and nothing to report.
                return Ok(CommandOutcome::plain());
            };
            // Log only a real change, so sending the current state again adds
            // no line.
            if gizmo_registry.is_enabled() != *enabled {
                gizmo_registry.set_enabled(*enabled);
                pill_core::debug!(
                    target: telemetry_target::EDITOR,
                    enabled = *enabled,
                    "gizmos"
                );
            }
            Ok(CommandOutcome::plain())
        }

        EditorCommand::SetTool { tool } => {
            // One call makes the tool active and puts the gizmo on the space
            // that tool was last on.
            crate::tools::activate_tool(engine.world_mut(), tool.as_deref())
                .map_err(|reason| format!("{command:?}: {reason}"))?;
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                tool = tool.as_deref().unwrap_or("none"),
                "tool activated"
            );
            Ok(CommandOutcome::plain())
        }

        EditorCommand::SetGizmoTypeVisible { type_name, visible } => {
            let world = engine.world_mut();
            let Some(gizmo_registry) = world.get_resource_mut::<GizmoRegistry>() else {
                return Ok(CommandOutcome::plain());
            };
            if gizmo_registry.is_type_visible(type_name) != *visible {
                gizmo_registry.set_type_visible(type_name, *visible);
                pill_core::debug!(
                    target: telemetry_target::EDITOR,
                    gizmo_type = type_name.as_str(),
                    visible = *visible,
                    "gizmo type"
                );
            }
            Ok(CommandOutcome::plain())
        }

        EditorCommand::RunElementMenu { item } => {
            // The frame boundary asks the tool what the row means and applies
            // those commands in this batch's place
            // (`drain::expand_element_menu`), because only the tool knows.
            // Reaching this arm means the command was applied straight
            // through, so the row would run nothing.
            Err(format!(
                "{command:?}: '{item}' runs its tool's commands at the frame boundary, not here"
            ))
        }

        EditorCommand::StepOnce => {
            engine.request_single_step();
            Ok(CommandOutcome::plain())
        }

        EditorCommand::EnterPlay => {
            if engine.run_mode() == pill_engine::RunMode::Playing {
                return Ok(CommandOutcome::plain());
            }
            // Step 1: Take the document's own state aside before the world is
            // copied, so the copy a game runs against cannot hold it.
            crate::play_session::EditorPlaySession::save(engine.world_mut());
            // Step 2: Copy the world. A refusal changes nothing, so the state
            // taken above is put straight back.
            match engine.enter_play() {
                Ok(()) => {
                    pill_core::info!(
                        target: telemetry_target::EDITOR,
                        mode = "playing",
                        "play toggled"
                    );
                    Ok(CommandOutcome::plain())
                }
                Err(refusal) => {
                    crate::play_session::EditorPlaySession::restore(engine.world_mut());
                    let reason = refusal.to_string();
                    pill_core::warn!(
                        target: telemetry_target::EDITOR,
                        mode = "editing",
                        reason = %reason,
                        "play toggled"
                    );
                    push_play_refusal_notice(engine.world_mut(), &reason);
                    Err(reason)
                }
            }
        }

        EditorCommand::ExitPlay => {
            if !engine.exit_play() {
                return Ok(CommandOutcome::plain());
            }
            // The engine put the world back; the editor puts its own document
            // state back in the same command, so the next frame sees one state.
            crate::play_session::EditorPlaySession::restore(engine.world_mut());
            pill_core::info!(
                target: telemetry_target::EDITOR,
                mode = "editing",
                "play toggled"
            );
            Ok(CommandOutcome::plain())
        }

        other => unreachable!("{:?} is not a engine command", other.family()),
    }
}

/// Adds one failure notification for a refused Play, its reason as the detail
/// line, so the person sees it as a popup instead of only in the Console.
fn push_play_refusal_notice(world: &mut pill_engine::World, reason: &str) {
    use crate::notices::{EditorNotices, Notification};
    crate::commands::ensure_resource::<EditorNotices>(world);
    let Some(notices) = world.get_resource_mut::<EditorNotices>() else {
        return;
    };
    notices.push(Notification::failure("Play refused").with_detail(reason));
}

/// Records the gizmo's space under the name of the active tool.
///
/// The space row, the menu rows and the space chord all reach this function
/// through the commands they queue, so the tool that was active when the space
/// was chosen is the one that keeps it.
fn remember_active_space(
    world: &mut pill_engine::World,
    space: crate::gizmo::GizmoSpace,
    tool_frame: Option<u8>,
) {
    let active_tool_name = crate::tools::tool_registry_mut(world)
        .active_tool_name()
        .map(str::to_string);
    let Some(tool) = active_tool_name else {
        return;
    };
    crate::commands::ensure_resource::<crate::tools::ToolSpaceChoices>(world);
    if let Some(choices) = world.get_resource_mut::<crate::tools::ToolSpaceChoices>() {
        choices.remember(&tool, space, tool_frame);
    }
}
