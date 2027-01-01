//! The gizmo's shared controls: the tool and space rows, the snapping toggle
//! and the scene grid's switch, as the scene context menu, the viewport
//! toolbar and the Editor Settings tab draw them.
//!
//! # Responsibilities
//!
//! - Name the rows those surfaces share ([`GizmoControl`]: the three built-in
//!   tools, the space toggle, the snapping toggle and the scene grid's switch)
//!   and the lists they walk ([`TOOL_ROWS`], [`SPACE_ROWS`], [`SpaceRow`]).
//! - The vocabulary a row reads: the label it shows for the current state
//!   ([`GizmoControl::label`], [`GizmoControl::menu_label`]), its icon
//!   ([`GizmoControl::icon`]), whether it looks active
//!   ([`GizmoControl::is_active`]) and the command a click queues
//!   ([`GizmoControl::build_command`]).
//! - The edit builders for one tool and one space ([`build_mode_command`],
//!   [`build_space_command`]).
//!
//! # Design
//!
//! The file is plain data and pure functions over [`GizmoControlsState`]. A row
//! queues the same kinds of edit the shortcuts and the viewport toolbar queue:
//! `SetGizmoSettings` for a tool, one named space and snapping,
//! `CycleGizmoSpace` for the space toggle and `SetEditorSettings` for the grid's
//! switch - which writes the grid colour's alpha. The component gizmos'
//! switch is in the viewport toolbar's viewport popup, which queues
//! `SetGizmos`.

// Current crate
use crate::editor_state::{ComponentToolRow, EditorCommand};
use crate::gizmo::{GizmoMode, GizmoSettings, GizmoSpace};
use crate::icons::Icon;

// =============================================================================
// State
// =============================================================================

/// What the shared gizmo controls show: the gizmo's settings, the tool frame
/// it is in, the switches and the component tools the selection is offered. A
/// row reads this, and the command a click queues changes it for the next
/// frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GizmoControlsState<'a> {
    /// The gizmo's mode, space and snapping.
    pub gizmo_settings: GizmoSettings,
    /// Whether the scene grid is on.
    pub is_grid_visible: bool,
    /// The scene grid's line colour; the grid switch writes its alpha.
    pub grid_colour: [f32; 4],
    /// The name of the tool frame the gizmo is in, when the active tool offers
    /// one and the space row has reached it.
    pub tool_frame_name: Option<&'a str>,
    /// The component tools the selection's entity is offered, in the order
    /// their rows stack. Empty means no row for any of them.
    pub component_tools: &'a [ComponentToolRow],
}

impl Default for GizmoControlsState<'_> {
    fn default() -> Self {
        Self {
            gizmo_settings: GizmoSettings::default(),
            is_grid_visible: false,
            grid_colour: crate::editor_settings::VIEWPORT_GRID_COLOUR_DEFAULT,
            tool_frame_name: None,
            component_tools: &[],
        }
    }
}

impl GizmoControlsState<'_> {
    /// Whether an offered component tool is the active one.
    ///
    /// Exactly one tool is active at a time, so a component tool's row and the
    /// three built-in tool rows never both look active.
    pub fn is_component_tool_active(&self) -> bool {
        self.component_tools.iter().any(|row| row.active)
    }
}

/// One control the gizmo's surfaces share.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GizmoControl {
    /// The translate tool's row.
    Translate,
    /// The rotate tool's row.
    Rotate,
    /// The scale tool's row.
    Scale,
    /// The space toggle's row: moves the gizmo to the next space - world,
    /// local, then each frame the active tool offers. The label names the
    /// space the gizmo is in.
    Space,
    /// The snapping toggle's row.
    Snap,
    /// The scene grid's switch row.
    Grid,
}

/// The three tools in the order the viewport menu and the Editor Settings tab
/// list them. Both surfaces draw their rows from this list, so a tool added
/// here appears in both.
pub const TOOL_ROWS: [GizmoControl; 3] = [
    GizmoControl::Translate,
    GizmoControl::Rotate,
    GizmoControl::Scale,
];

/// One gizmo space as the viewport menu and the Editor Settings tab draw it: the
/// value it selects, the long label the menu shows, the short one the
/// Editor Settings row shows, and the icon both use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpaceRow {
    /// The space this row selects.
    pub space: GizmoSpace,
    /// The long label the viewport menu shows.
    pub menu_label: &'static str,
    /// The short label the Editor Settings tab shows.
    pub short_label: &'static str,
    /// The row's icon.
    pub icon: Icon,
}

/// Both spaces, in the order the viewport menu and the Editor Settings tab list
/// them.
pub const SPACE_ROWS: [SpaceRow; 2] = [
    SpaceRow {
        space: GizmoSpace::World,
        menu_label: "World Space",
        short_label: "World",
        icon: Icon::GlobeHemisphereWest,
    },
    SpaceRow {
        space: GizmoSpace::Local,
        menu_label: "Local Space",
        short_label: "Local",
        icon: Icon::MapPin,
    },
];

impl GizmoControl {
    /// Returns the row's icon: the tool's own mark, a globe or a map pin for
    /// the space the gizmo is in, a magnet for snapping and a grid for the
    /// scene grid's switch.
    pub fn icon(self, controls_state: &GizmoControlsState) -> Icon {
        match self {
            GizmoControl::Translate => Icon::ArrowsOutCardinal,
            GizmoControl::Rotate => Icon::ArrowsClockwise,
            GizmoControl::Scale => Icon::ArrowsOut,
            GizmoControl::Space => match controls_state.gizmo_settings.space {
                GizmoSpace::World if controls_state.tool_frame_name.is_none() => {
                    Icon::GlobeHemisphereWest
                }
                // A tool frame is the object's own space, so it takes the map
                // pin the local space uses.
                GizmoSpace::World | GizmoSpace::Local => Icon::MapPin,
            },
            GizmoControl::Snap => Icon::Magnet,
            GizmoControl::Grid => Icon::GridFour,
        }
    }

    /// Returns the label the row shows for the current state: a fixed word for
    /// the tools and the switches, and the space the gizmo is in for the space
    /// row, or the tool frame's own name when the row has reached one.
    pub fn label<'a>(self, controls_state: &GizmoControlsState<'a>) -> &'a str {
        match self {
            GizmoControl::Translate => "Translate",
            GizmoControl::Rotate => "Rotate",
            GizmoControl::Scale => "Scale",
            GizmoControl::Space => match (
                controls_state.tool_frame_name,
                controls_state.gizmo_settings.space,
            ) {
                (Some(frame), _) => frame,
                (None, GizmoSpace::World) => "World",
                (None, GizmoSpace::Local) => "Local",
            },
            GizmoControl::Snap => "Snap",
            GizmoControl::Grid => "Grid",
        }
    }

    /// Returns the label the scene viewport's menu shows: "Snapping" where the
    /// row says "Snap", and the row's word for the others. The menu lists the
    /// two spaces as rows of their own, so the space toggle only needs its own
    /// name here.
    pub fn menu_label<'a>(self, controls_state: &GizmoControlsState<'a>) -> &'a str {
        match self {
            GizmoControl::Space => "Space",
            GizmoControl::Snap => "Snapping",
            other => other.label(controls_state),
        }
    }

    /// Returns the id of the registered command that does what the row does,
    /// which is where a menu looks up the row's shortcut.
    pub fn command_id(self) -> &'static str {
        match self {
            GizmoControl::Translate => "editor.tool_translate",
            GizmoControl::Rotate => "editor.tool_rotate",
            GizmoControl::Scale => "editor.tool_scale",
            GizmoControl::Space => "editor.tool_space_toggle",
            GizmoControl::Snap => "editor.tool_snap_toggle",
            GizmoControl::Grid => "editor.grid_toggle",
        }
    }

    /// Returns whether the row looks active: the selected tool, and each
    /// toggle that is switched on (local space or a tool frame, snapping on for
    /// the current mode, grid on).
    ///
    /// Exactly one tool is active at a time, so while an offered component
    /// tool is the active one none of the three built-in tool rows looks
    /// active.
    pub fn is_active(self, controls_state: &GizmoControlsState) -> bool {
        match self {
            GizmoControl::Translate => {
                !controls_state.is_component_tool_active()
                    && controls_state.gizmo_settings.mode == GizmoMode::Translate
            }
            GizmoControl::Rotate => {
                !controls_state.is_component_tool_active()
                    && controls_state.gizmo_settings.mode == GizmoMode::Rotate
            }
            GizmoControl::Scale => {
                !controls_state.is_component_tool_active()
                    && controls_state.gizmo_settings.mode == GizmoMode::Scale
            }
            GizmoControl::Space => {
                controls_state.gizmo_settings.space == GizmoSpace::Local
                    || controls_state.tool_frame_name.is_some()
            }
            GizmoControl::Snap => controls_state
                .gizmo_settings
                .is_snapping(controls_state.gizmo_settings.mode),
            GizmoControl::Grid => controls_state.is_grid_visible,
        }
    }

    /// Returns the command a click queues: a tool row selects that tool, the
    /// space row cycles to the next space, and the toggles flip their switch.
    ///
    /// The space row queues the cycle rather than one space, so it can reach a
    /// frame the active tool offers. The viewport menu and the Editor Settings tab
    /// queue one named space through [`build_space_command`].
    pub fn build_command(self, controls_state: &GizmoControlsState) -> EditorCommand {
        match self {
            GizmoControl::Translate => build_mode_command(GizmoMode::Translate),
            GizmoControl::Rotate => build_mode_command(GizmoMode::Rotate),
            GizmoControl::Scale => build_mode_command(GizmoMode::Scale),
            GizmoControl::Space => EditorCommand::CycleGizmoSpace,
            // One snapping row serves the two flags, so it flips them together.
            GizmoControl::Snap => {
                let should_snap = !controls_state
                    .gizmo_settings
                    .is_snapping(controls_state.gizmo_settings.mode);
                EditorCommand::SetGizmoSettings {
                    mode: None,
                    space: None,
                    snap_translation_and_scale: Some(should_snap),
                    snap_angle: Some(should_snap),
                }
            }
            // The grid's switch is the alpha of its line colour: toggling it
            // writes the colour back with no alpha to hide the grid, or with
            // the default colour's alpha to show it, keeping the colour itself.
            // Hiding stores no alpha, so showing again starts from the default.
            GizmoControl::Grid => {
                let mut grid_colour = controls_state.grid_colour;
                grid_colour[3] = if controls_state.is_grid_visible {
                    0.0
                } else {
                    crate::editor_settings::VIEWPORT_GRID_COLOUR_DEFAULT[3]
                };
                EditorCommand::SetEditorSettings {
                    values: vec![(
                        crate::editor_settings::VIEWPORT_GRID_COLOUR_KEY.to_string(),
                        crate::editor_settings::format_setting_color(&grid_colour),
                    )],
                }
            }
        }
    }
}

// =============================================================================
// Commands
// =============================================================================

/// Builds the edit that selects one tool: `SetGizmoSettings` with the mode set
/// and the space and snapping left unchanged. The tool rows queue the same
/// edit.
pub fn build_mode_command(mode: GizmoMode) -> EditorCommand {
    EditorCommand::SetGizmoSettings {
        mode: Some(mode),
        space: None,
        snap_translation_and_scale: None,
        snap_angle: None,
    }
}

/// Builds the edit that switches the gizmo to one space: `SetGizmoSettings`
/// with the space set and the mode and snapping left unchanged.
pub fn build_space_command(space: GizmoSpace) -> EditorCommand {
    EditorCommand::SetGizmoSettings {
        mode: None,
        space: Some(space),
        snap_translation_and_scale: None,
        snap_angle: None,
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_belong_to_their_rows() {
        let mut controls_state = GizmoControlsState::default();
        assert_eq!(
            GizmoControl::Translate.icon(&controls_state),
            Icon::ArrowsOutCardinal
        );
        assert_eq!(
            GizmoControl::Rotate.icon(&controls_state),
            Icon::ArrowsClockwise
        );
        assert_eq!(GizmoControl::Scale.icon(&controls_state), Icon::ArrowsOut);
        assert_eq!(
            GizmoControl::Space.icon(&controls_state),
            Icon::GlobeHemisphereWest
        );
        controls_state.gizmo_settings.space = GizmoSpace::Local;
        assert_eq!(GizmoControl::Space.icon(&controls_state), Icon::MapPin);
        assert_eq!(GizmoControl::Snap.icon(&controls_state), Icon::Magnet);
        assert_eq!(GizmoControl::Grid.icon(&controls_state), Icon::GridFour);
        // A tool frame wears the map pin too: it is the object's own space.
        let framed_controls_state = GizmoControlsState {
            tool_frame_name: Some("Fixture"),
            ..GizmoControlsState::default()
        };
        assert_eq!(
            GizmoControl::Space.icon(&framed_controls_state),
            Icon::MapPin
        );
    }

    #[test]
    fn active_follows_the_settings() {
        let mut controls_state = GizmoControlsState {
            gizmo_settings: GizmoSettings {
                mode: GizmoMode::Scale,
                space: GizmoSpace::Local,
                snap_translation_and_scale: true,
                snap_angle: true,
                ..GizmoSettings::default()
            },
            is_grid_visible: true,
            ..GizmoControlsState::default()
        };
        assert!(GizmoControl::Scale.is_active(&controls_state));
        assert!(GizmoControl::Space.is_active(&controls_state));
        assert!(GizmoControl::Snap.is_active(&controls_state));
        assert!(GizmoControl::Grid.is_active(&controls_state));
        assert!(!GizmoControl::Translate.is_active(&controls_state));
        // A tool frame reads as active even from the world space.
        let framed_controls_state = GizmoControlsState {
            gizmo_settings: GizmoSettings {
                mode: GizmoMode::Scale,
                ..GizmoSettings::default()
            },
            tool_frame_name: Some("Fixture"),
            ..GizmoControlsState::default()
        };
        assert!(GizmoControl::Space.is_active(&framed_controls_state));
        controls_state.is_grid_visible = false;
        controls_state.gizmo_settings = GizmoSettings::default();
        assert!(GizmoControl::Translate.is_active(&controls_state));
        assert!(!GizmoControl::Rotate.is_active(&controls_state));
        assert!(!GizmoControl::Space.is_active(&controls_state));
        assert!(!GizmoControl::Snap.is_active(&controls_state));
        assert!(!GizmoControl::Grid.is_active(&controls_state));
    }

    #[test]
    fn a_click_queues_the_edit_that_belongs_to_the_row() {
        let controls_state = GizmoControlsState::default();
        assert_eq!(
            GizmoControl::Rotate.build_command(&controls_state),
            EditorCommand::SetGizmoSettings {
                mode: Some(GizmoMode::Rotate),
                space: None,
                snap_translation_and_scale: None,
                snap_angle: None,
            }
        );
        assert_eq!(
            GizmoControl::Space.build_command(&controls_state),
            EditorCommand::CycleGizmoSpace,
            "the space row cycles the space, so it can reach a tool frame"
        );
        assert_eq!(
            GizmoControl::Snap.build_command(&controls_state),
            EditorCommand::SetGizmoSettings {
                mode: None,
                space: None,
                snap_translation_and_scale: Some(true),
                snap_angle: Some(true),
            }
        );
        let grid_on_colour = crate::editor_settings::VIEWPORT_GRID_COLOUR_DEFAULT;
        assert_eq!(
            GizmoControl::Grid.build_command(&controls_state),
            EditorCommand::SetEditorSettings {
                values: vec![(
                    crate::editor_settings::VIEWPORT_GRID_COLOUR_KEY.to_string(),
                    crate::editor_settings::format_setting_color(&grid_on_colour),
                )],
            }
        );
        // The snapping and grid toggles queue the opposite of the state they
        // show.
        let flipped_controls_state = GizmoControlsState {
            gizmo_settings: GizmoSettings {
                space: GizmoSpace::Local,
                snap_translation_and_scale: true,
                snap_angle: true,
                ..controls_state.gizmo_settings
            },
            is_grid_visible: true,
            ..GizmoControlsState::default()
        };
        assert_eq!(
            GizmoControl::Space.build_command(&flipped_controls_state),
            EditorCommand::CycleGizmoSpace,
            "the cycle leaves a tool frame for the world space"
        );
        assert_eq!(
            GizmoControl::Snap.build_command(&flipped_controls_state),
            EditorCommand::SetGizmoSettings {
                mode: None,
                space: None,
                snap_translation_and_scale: Some(false),
                snap_angle: Some(false),
            }
        );
        let mut grid_off_colour = crate::editor_settings::VIEWPORT_GRID_COLOUR_DEFAULT;
        grid_off_colour[3] = 0.0;
        assert_eq!(
            GizmoControl::Grid.build_command(&flipped_controls_state),
            EditorCommand::SetEditorSettings {
                values: vec![(
                    crate::editor_settings::VIEWPORT_GRID_COLOUR_KEY.to_string(),
                    crate::editor_settings::format_setting_color(&grid_off_colour),
                )],
            }
        );
    }

    /// The viewport menu and the Editor Settings tab draw the same tool rows, and
    /// the spaces they list are the ones the space toggle names.
    #[test]
    fn the_menu_rows_are_the_shared_rows() {
        for control in TOOL_ROWS {
            assert!(!control
                .menu_label(&GizmoControlsState::default())
                .is_empty());
        }
        for space_row in SPACE_ROWS {
            let controls_state = GizmoControlsState {
                gizmo_settings: GizmoSettings {
                    space: space_row.space,
                    ..GizmoSettings::default()
                },
                ..GizmoControlsState::default()
            };
            assert_eq!(
                GizmoControl::Space.label(&controls_state),
                space_row.short_label
            );
            assert_eq!(GizmoControl::Space.icon(&controls_state), space_row.icon);
            assert_eq!(
                build_space_command(space_row.space),
                EditorCommand::SetGizmoSettings {
                    mode: None,
                    space: Some(space_row.space),
                    snap_translation_and_scale: None,
                    snap_angle: None,
                }
            );
        }
        assert_eq!(
            build_mode_command(GizmoMode::Rotate),
            EditorCommand::SetGizmoSettings {
                mode: Some(GizmoMode::Rotate),
                space: None,
                snap_translation_and_scale: None,
                snap_angle: None,
            }
        );
    }
}
