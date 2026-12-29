//! The gizmo's shared controls: the tool and space rows, the snapping toggle
//! and the scene grid's switch, as the scene context menu, the View menu and
//! the Preferences tab draw them.
//!
//! # Responsibilities
//!
//! - Name the rows those surfaces share ([`GizmoControl`]: the three built-in
//!   tools, the space toggle, the snapping toggle and the scene grid's switch)
//!   and the lists they walk ([`TOOL_ROWS`], [`SPACE_ROWS`], [`SpaceRow`]).
//! - The vocabulary a row reads: the label it shows for the current state
//!   ([`GizmoControl::label`], [`GizmoControl::menu_label`]), its icon
//!   ([`GizmoControl::icon`]), whether it looks active
//!   ([`GizmoControl::active`]) and the command a click queues
//!   ([`GizmoControl::command`]).
//! - The edit builders for one tool and one space ([`mode_command`],
//!   [`space_command`]).
//!
//! # Design
//!
//! The file is plain data and pure functions over [`GizmoControlsState`]. A row
//! queues the same edit the shortcuts and the viewport toolbar queue:
//! `SetGizmoTool` for a tool, the space toggle and snapping,
//! `CycleGizmoSpace` for the space toggle and `SetPreferences` for the grid's
//! switch - which writes the grid colour's alpha. The component gizmos'
//! switch is the viewport toolbar's Visibility popup, which queues `SetGizmos`.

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
    pub gizmo: GizmoSettings,
    /// Whether the scene grid is on.
    pub grid: bool,
    /// The scene grid's line colour; the grid switch writes its alpha.
    pub grid_colour: [f32; 4],
    /// The name of the tool frame the gizmo is in, when the active tool offers
    /// one and the space row has reached it.
    pub frame: Option<&'a str>,
    /// The component tools the selection's entity is offered, in the order
    /// their rows stack. Empty means no row for any of them.
    pub component_tools: &'a [ComponentToolRow],
}

impl Default for GizmoControlsState<'_> {
    fn default() -> Self {
        Self {
            gizmo: GizmoSettings::default(),
            grid: false,
            grid_colour: crate::preferences::VIEWPORT_GRID_COLOUR_DEFAULT,
            frame: None,
            component_tools: &[],
        }
    }
}

impl GizmoControlsState<'_> {
    /// Whether an offered component tool is the active one.
    ///
    /// Exactly one tool is active at a time, so a component tool's row and the
    /// three built-in tool rows never both look active.
    pub fn component_tool_active(&self) -> bool {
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
    /// The space toggle's row: switches the gizmo between world and local
    /// space. The label names the space the gizmo is in.
    Space,
    /// The snapping toggle's row.
    Snap,
    /// The scene grid's switch row.
    Grid,
}

/// The three tools in the order the viewport menu and the Preferences tab
/// list them. Both surfaces draw their rows from this list, so a new tool is
/// one row here.
pub const TOOL_ROWS: [GizmoControl; 3] = [
    GizmoControl::Translate,
    GizmoControl::Rotate,
    GizmoControl::Scale,
];

/// One gizmo space as the viewport menu and the Preferences tab draw it: the
/// value it selects, the long label the menu shows, the short one the
/// Preferences row shows, and the icon both use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpaceRow {
    /// The space this row selects.
    pub space: GizmoSpace,
    /// The long label the viewport menu shows.
    pub menu: &'static str,
    /// The short label the Preferences tab shows.
    pub short: &'static str,
    /// The row's icon.
    pub icon: Icon,
}

/// Both spaces, in the order the viewport menu and the Preferences tab list
/// them.
pub const SPACE_ROWS: [SpaceRow; 2] = [
    SpaceRow {
        space: GizmoSpace::World,
        menu: "World Space",
        short: "World",
        icon: Icon::GlobeHemisphereWest,
    },
    SpaceRow {
        space: GizmoSpace::Local,
        menu: "Local Space",
        short: "Local",
        icon: Icon::MapPin,
    },
];

impl GizmoControl {
    /// Returns the row's icon: the tool's own mark, a globe or a map pin for
    /// the space the gizmo is in, a magnet for snapping and a grid for the
    /// scene grid's switch.
    pub fn icon(self, controls: &GizmoControlsState) -> Icon {
        match self {
            GizmoControl::Translate => Icon::ArrowsOutCardinal,
            GizmoControl::Rotate => Icon::ArrowsClockwise,
            GizmoControl::Scale => Icon::ArrowsOut,
            GizmoControl::Space => match controls.gizmo.space {
                GizmoSpace::World if controls.frame.is_none() => Icon::GlobeHemisphereWest,
                // A tool frame is the object's own space, so it takes the map
                // pin the local space uses.
                GizmoSpace::World | GizmoSpace::Local => Icon::MapPin,
            },
            GizmoControl::Snap => Icon::Magnet,
            GizmoControl::Grid => Icon::GridFour,
        }
    }

    /// Returns the label the row shows for the current controls: a fixed word for
    /// the tools and the switches, the space the gizmo is in for the space row
    /// - the tool frame's own name when the row has reached one.
    pub fn label<'a>(self, controls: &GizmoControlsState<'a>) -> &'a str {
        match self {
            GizmoControl::Translate => "Translate",
            GizmoControl::Rotate => "Rotate",
            GizmoControl::Scale => "Scale",
            GizmoControl::Space => match (controls.frame, controls.gizmo.space) {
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
    pub fn menu_label<'a>(self, controls: &GizmoControlsState<'a>) -> &'a str {
        match self {
            GizmoControl::Space => "Space",
            GizmoControl::Snap => "Snapping",
            other => other.label(controls),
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
    /// toggle in its non-default controls (local space or a tool frame, snapping
    /// on, grid on).
    ///
    /// Exactly one tool is active at a time, so while an offered component
    /// tool is the active one none of the three built-in tool rows looks
    /// active.
    pub fn active(self, controls: &GizmoControlsState) -> bool {
        match self {
            GizmoControl::Translate => {
                !controls.component_tool_active() && controls.gizmo.mode == GizmoMode::Translate
            }
            GizmoControl::Rotate => {
                !controls.component_tool_active() && controls.gizmo.mode == GizmoMode::Rotate
            }
            GizmoControl::Scale => {
                !controls.component_tool_active() && controls.gizmo.mode == GizmoMode::Scale
            }
            GizmoControl::Space => {
                controls.gizmo.space == GizmoSpace::Local || controls.frame.is_some()
            }
            GizmoControl::Snap => controls.gizmo.is_snapping(controls.gizmo.mode),
            GizmoControl::Grid => controls.grid,
        }
    }

    /// Returns the command a click queues: a tool row selects that tool, the
    /// space row cycles to the next space, and the toggles flip their switch.
    ///
    /// The space row queues the cycle rather than one space, so it can reach a
    /// frame the active tool offers; the menus and the Preferences tab still
    /// queue one named space through [`space_command`].
    pub fn command(self, controls: &GizmoControlsState) -> EditorCommand {
        match self {
            GizmoControl::Translate => mode_command(GizmoMode::Translate),
            GizmoControl::Rotate => mode_command(GizmoMode::Rotate),
            GizmoControl::Scale => mode_command(GizmoMode::Scale),
            GizmoControl::Space => EditorCommand::CycleGizmoSpace,
            // One snapping row serves the two flags, so it flips them together.
            GizmoControl::Snap => {
                let next_snap = !controls.gizmo.is_snapping(controls.gizmo.mode);
                EditorCommand::SetGizmoTool {
                    mode: None,
                    space: None,
                    snap_grid: Some(next_snap),
                    snap_angle: Some(next_snap),
                }
            }
            // The grid's switch is the alpha of its line colour: toggling it
            // writes the colour back with no alpha to hide the grid, or with
            // the default colour's alpha to show it, keeping the colour itself.
            // Hiding stores no alpha, so showing again starts from the default.
            GizmoControl::Grid => {
                let mut grid_colour = controls.grid_colour;
                grid_colour[3] = if controls.grid {
                    0.0
                } else {
                    crate::preferences::VIEWPORT_GRID_COLOUR_DEFAULT[3]
                };
                EditorCommand::SetPreferences {
                    values: vec![(
                        crate::preferences::VIEWPORT_GRID_COLOUR_KEY.to_string(),
                        crate::preferences::format_preference_color(&grid_colour),
                    )],
                }
            }
        }
    }
}

// =============================================================================
// Commands
// =============================================================================

/// Builds the edit that selects one tool: `SetGizmoTool` with the mode set and
/// the space and snapping left unchanged. The tool rows queue the same edit.
pub fn mode_command(mode: GizmoMode) -> EditorCommand {
    EditorCommand::SetGizmoTool {
        mode: Some(mode),
        space: None,
        snap_grid: None,
        snap_angle: None,
    }
}

/// Builds the edit that switches the gizmo to one space: `SetGizmoTool` with
/// the space set and the mode and snapping left unchanged.
pub fn space_command(space: GizmoSpace) -> EditorCommand {
    EditorCommand::SetGizmoTool {
        mode: None,
        space: Some(space),
        snap_grid: None,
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
        let mut controls = GizmoControlsState::default();
        assert_eq!(
            GizmoControl::Translate.icon(&controls),
            Icon::ArrowsOutCardinal
        );
        assert_eq!(GizmoControl::Rotate.icon(&controls), Icon::ArrowsClockwise);
        assert_eq!(GizmoControl::Scale.icon(&controls), Icon::ArrowsOut);
        assert_eq!(
            GizmoControl::Space.icon(&controls),
            Icon::GlobeHemisphereWest
        );
        controls.gizmo.space = GizmoSpace::Local;
        assert_eq!(GizmoControl::Space.icon(&controls), Icon::MapPin);
        assert_eq!(GizmoControl::Snap.icon(&controls), Icon::Magnet);
        assert_eq!(GizmoControl::Grid.icon(&controls), Icon::GridFour);
        // A tool frame wears the map pin too: it is the object's own space.
        let framed = GizmoControlsState {
            frame: Some("Fixture"),
            ..GizmoControlsState::default()
        };
        assert_eq!(GizmoControl::Space.icon(&framed), Icon::MapPin);
    }

    #[test]
    fn active_follows_the_settings() {
        let mut controls = GizmoControlsState {
            gizmo: GizmoSettings {
                mode: GizmoMode::Scale,
                space: GizmoSpace::Local,
                snap_grid: true,
                snap_angle: true,
                ..GizmoSettings::default()
            },
            grid: true,
            ..GizmoControlsState::default()
        };
        assert!(GizmoControl::Scale.active(&controls));
        assert!(GizmoControl::Space.active(&controls));
        assert!(GizmoControl::Snap.active(&controls));
        assert!(GizmoControl::Grid.active(&controls));
        assert!(!GizmoControl::Translate.active(&controls));
        // A tool frame reads as active even from the world space.
        let framed = GizmoControlsState {
            gizmo: GizmoSettings {
                mode: GizmoMode::Scale,
                ..GizmoSettings::default()
            },
            frame: Some("Fixture"),
            ..GizmoControlsState::default()
        };
        assert!(GizmoControl::Space.active(&framed));
        controls.grid = false;
        controls.gizmo = GizmoSettings::default();
        assert!(GizmoControl::Translate.active(&controls));
        assert!(!GizmoControl::Rotate.active(&controls));
        assert!(!GizmoControl::Space.active(&controls));
        assert!(!GizmoControl::Snap.active(&controls));
        assert!(!GizmoControl::Grid.active(&controls));
    }

    #[test]
    fn a_click_queues_the_edit_that_belongs_to_the_row() {
        let controls = GizmoControlsState::default();
        assert_eq!(
            GizmoControl::Rotate.command(&controls),
            EditorCommand::SetGizmoTool {
                mode: Some(GizmoMode::Rotate),
                space: None,
                snap_grid: None,
                snap_angle: None,
            }
        );
        assert_eq!(
            GizmoControl::Space.command(&controls),
            EditorCommand::CycleGizmoSpace,
            "the space row cycles the space, so it can reach a tool frame"
        );
        assert_eq!(
            GizmoControl::Snap.command(&controls),
            EditorCommand::SetGizmoTool {
                mode: None,
                space: None,
                snap_grid: Some(true),
                snap_angle: Some(true),
            }
        );
        let grid_on_colour = crate::preferences::VIEWPORT_GRID_COLOUR_DEFAULT;
        assert_eq!(
            GizmoControl::Grid.command(&controls),
            EditorCommand::SetPreferences {
                values: vec![(
                    crate::preferences::VIEWPORT_GRID_COLOUR_KEY.to_string(),
                    crate::preferences::format_preference_color(&grid_on_colour),
                )],
            }
        );
        // Each toggle queues the opposite of the controls it shows.
        let flipped = GizmoControlsState {
            gizmo: GizmoSettings {
                space: GizmoSpace::Local,
                snap_grid: true,
                snap_angle: true,
                ..controls.gizmo
            },
            grid: true,
            ..GizmoControlsState::default()
        };
        assert_eq!(
            GizmoControl::Space.command(&flipped),
            EditorCommand::CycleGizmoSpace,
            "the cycle leaves a tool frame for the world space"
        );
        assert_eq!(
            GizmoControl::Snap.command(&flipped),
            EditorCommand::SetGizmoTool {
                mode: None,
                space: None,
                snap_grid: Some(false),
                snap_angle: Some(false),
            }
        );
        let mut grid_off_colour = crate::preferences::VIEWPORT_GRID_COLOUR_DEFAULT;
        grid_off_colour[3] = 0.0;
        assert_eq!(
            GizmoControl::Grid.command(&flipped),
            EditorCommand::SetPreferences {
                values: vec![(
                    crate::preferences::VIEWPORT_GRID_COLOUR_KEY.to_string(),
                    crate::preferences::format_preference_color(&grid_off_colour),
                )],
            }
        );
    }

    /// The viewport menu and the Preferences tab draw the same tool rows, and
    /// the spaces they list are the ones the panel's space toggle names.
    #[test]
    fn the_menu_rows_are_the_shared_rows() {
        for control in TOOL_ROWS {
            assert!(!control
                .menu_label(&GizmoControlsState::default())
                .is_empty());
        }
        for row in SPACE_ROWS {
            let controls = GizmoControlsState {
                gizmo: GizmoSettings {
                    space: row.space,
                    ..GizmoSettings::default()
                },
                ..GizmoControlsState::default()
            };
            assert_eq!(GizmoControl::Space.label(&controls), row.short);
            assert_eq!(GizmoControl::Space.icon(&controls), row.icon);
            assert_eq!(
                space_command(row.space),
                EditorCommand::SetGizmoTool {
                    mode: None,
                    space: Some(row.space),
                    snap_grid: None,
                    snap_angle: None,
                }
            );
        }
        assert_eq!(
            mode_command(GizmoMode::Rotate),
            EditorCommand::SetGizmoTool {
                mode: Some(GizmoMode::Rotate),
                space: None,
                snap_grid: None,
                snap_angle: None,
            }
        );
    }
}
