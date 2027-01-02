//! The editor's tabs and the default dock layout.
//!
//! # Responsibilities
//!
//! - [`EditorPanel`]: the editor's built-in tabs - the scene views' and the
//!   game viewport's placeholders, entities, systems, inspector, assets,
//!   console, problems, statistics, editor settings, project settings, the editor
//!   UI debugger and the widgets gallery - with their titles and wire names.
//! - [`EditorDock`]: the `egui_dock` state with the default layout (the
//!   scene and game views in the center, the entity column on the left, the
//!   inspector above the system column on the right, the assets row below),
//!   the schema version its documents carry, and
//!   [`EditorDock::with_finite_geometry`], which replaces the placeholder
//!   rectangles of a layout that has not been drawn yet with finite ones.
//! - [`activate_panel`]: bringing a tab to the front of its group, for the
//!   Window menu and the scripted `tab` command.
//!
//! # Design
//!
//! The dock state is the shell's long-lived state, so it lives in the shared
//! core crate rather than the reloadable shell module. A reload of the shell
//! then finds the layout exactly where the user left it, and persistence
//! carries it across restarts.

// External crates
use egui::Rect;
use egui_dock::{DockState, Node, NodeIndex};
use pill_core::telemetry::telemetry_target;
use serde::{Deserialize, Serialize};

// =============================================================================
// Constants
// =============================================================================

/// The fraction of the window's width one side column takes in the default
/// layout.
pub const SIDE_COLUMN_FRACTION: f32 = 0.22;

/// The fraction of the window's height the bottom row takes in the default
/// layout.
pub const BOTTOM_ROW_FRACTION: f32 = 0.3;

/// The fraction of the right column's height the Inspector takes in the
/// default layout. The remaining height holds the Systems, Editor Settings and
/// Project Settings tabs.
pub const INSPECTOR_HEIGHT_FRACTION: f32 = 0.4;

// =============================================================================
// Types
// =============================================================================

/// One tab of the egui editor.
///
/// The enum is serialized into the saved layout, so adding a tab is a
/// schema change (`LAYOUT_SCHEMA_VERSION`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub enum EditorPanel {
    /// A scene view's placeholder: the shell measures this tab's body and
    /// draws nothing, so that view's child window shows through. The payload
    /// is the view's index, which is what pairs the tab with a child window,
    /// a renderer surface and a camera.
    Scene(u8),
    /// The game viewport's placeholder: like the scene tabs, but its child
    /// window carries the primary surface, so it shows the project through
    /// the project's own camera.
    Game,
    /// The world's entities: id, name, click to select.
    Entities,
    /// The world's systems: name, stage, enabled.
    Systems,
    /// The selected entity's detail: its components and their field values.
    Inspector,
    /// The project's assets: the folder tree, the tile grid and the toolbar.
    Assets,
    /// The engine's and the project's recent log lines.
    Console,
    /// Build errors and warnings, grouped by module.
    Problems,
    /// Frame, pass and per-tab timings.
    Statistics,
    /// The editor settings file's editor-wide rows and the current project's
    /// remembered gizmo choices.
    EditorSettings,
    /// Every setting the project and its modules declare, with where each
    /// value comes from and an edit that writes it back.
    ProjectSettings,
    /// The editor UI debugger: the element picked from the editor's own UI,
    /// with its layout and the source line that drew it.
    EditorUiDebugger,
    /// The widgets gallery: every shared editor widget shown live and in its
    /// fixed states, for a restyle to be read from one tab.
    WidgetsGallery,
    /// A panel a module registered: the payload is the panel's slot in the
    /// registry, which stays the same across that module's reload. The tab's
    /// title comes from the registry, which adds a note once the panel's
    /// module has unloaded.
    Module(u16),
}

impl EditorPanel {
    /// Every built-in tab, in the order the Window menu lists them.
    pub const ALL: [EditorPanel; 14] = [
        EditorPanel::Scene(0),
        EditorPanel::Scene(1),
        EditorPanel::Game,
        EditorPanel::Entities,
        EditorPanel::Systems,
        EditorPanel::Inspector,
        EditorPanel::Assets,
        EditorPanel::Console,
        EditorPanel::Problems,
        EditorPanel::Statistics,
        EditorPanel::EditorSettings,
        EditorPanel::ProjectSettings,
        EditorPanel::EditorUiDebugger,
        EditorPanel::WidgetsGallery,
    ];

    /// The view index, when this is a scene view's tab.
    pub fn scene_view_index(self) -> Option<u8> {
        match self {
            EditorPanel::Scene(index) => Some(index),
            _ => None,
        }
    }

    /// The tab's display title.
    ///
    /// Returns a `String` rather than a `&'static str` because the second and
    /// later scene views have their number in the title.
    pub fn title(self) -> String {
        match self {
            EditorPanel::Scene(0) => "Scene".to_string(),
            EditorPanel::Scene(index) => format!("Scene {}", index as u16 + 1),
            EditorPanel::Game => "Game".to_string(),
            EditorPanel::Entities => "Entities".to_string(),
            EditorPanel::Systems => "Systems".to_string(),
            EditorPanel::Inspector => "Inspector".to_string(),
            EditorPanel::Assets => "Assets".to_string(),
            EditorPanel::Console => "Console".to_string(),
            EditorPanel::Problems => "Problems".to_string(),
            EditorPanel::Statistics => "Statistics".to_string(),
            EditorPanel::EditorSettings => "Editor Settings".to_string(),
            EditorPanel::ProjectSettings => "Project Settings".to_string(),
            EditorPanel::EditorUiDebugger => "Editor UI Debugger".to_string(),
            EditorPanel::WidgetsGallery => "Widgets Gallery".to_string(),
            // A module panel's title belongs to the registry, not here: the
            // shell asks the registry, because the title changes when the
            // module unloads.
            EditorPanel::Module(_) => "Module".to_string(),
        }
    }

    /// The wire name the logs and the scripted channel use: `scene`, then
    /// `scene2` for the second view and on.
    pub fn wire_name(self) -> String {
        match self {
            EditorPanel::Scene(0) => "scene".to_string(),
            EditorPanel::Scene(index) => format!("scene{}", index as u16 + 1),
            EditorPanel::Game => "game".to_string(),
            EditorPanel::Entities => "entities".to_string(),
            EditorPanel::Systems => "systems".to_string(),
            EditorPanel::Inspector => "inspector".to_string(),
            EditorPanel::Assets => "assets".to_string(),
            EditorPanel::Console => "console".to_string(),
            EditorPanel::Problems => "problems".to_string(),
            EditorPanel::Statistics => "statistics".to_string(),
            EditorPanel::EditorSettings => "editor_settings".to_string(),
            EditorPanel::ProjectSettings => "project_settings".to_string(),
            EditorPanel::EditorUiDebugger => "editor_ui_debugger".to_string(),
            EditorPanel::WidgetsGallery => "widgets_gallery".to_string(),
            EditorPanel::Module(_) => "module".to_string(),
        }
    }

    /// The panel slot, when this is a module panel's tab.
    pub fn module_slot(self) -> Option<u16> {
        match self {
            EditorPanel::Module(slot) => Some(slot),
            _ => None,
        }
    }

    /// The tab a wire name names: the inverse of [`EditorPanel::wire_name`].
    ///
    /// The scripted channel and the frontend's popout windows share this
    /// parser, so a name that parses in one place parses in the other. A
    /// module panel's tab carries its slot (`module:3`), because the bare
    /// word cannot identify one. A scene view is `scene`, `scene2`,
    /// `scene3`: the printed number is one more than the view's index,
    /// because a person counts views from one. Returns `None` for a name no
    /// tab answers to.
    pub fn from_wire_name(wire_name: &str) -> Option<EditorPanel> {
        if let Some(slot_text) = wire_name.strip_prefix("module:") {
            return slot_text.parse().ok().map(EditorPanel::Module);
        }
        if let Some(view_number_text) = wire_name.strip_prefix("scene") {
            if view_number_text.is_empty() {
                return Some(EditorPanel::Scene(0));
            }
            return view_number_text
                .parse::<u16>()
                .ok()
                .and_then(|view_number| view_number.checked_sub(1))
                .and_then(|view_index| u8::try_from(view_index).ok())
                .map(EditorPanel::Scene);
        }
        EditorPanel::ALL
            .into_iter()
            .find(|tab| tab.wire_name() == wire_name)
    }
}

impl<'de> Deserialize<'de> for EditorPanel {
    /// Reads a tab from the saved layout: either the form this build writes
    /// (`{Scene: 2}`, `Game`) or a bare name an older document holds
    /// (`Scene`, `SecondScene`). A bare name reads as a tab without an
    /// index, so an older document keeps its layout.
    ///
    /// The value is read into a `serde_json::Value` first, whatever the
    /// document's format is, so the same code reads the YAML file and the JSON
    /// the tests use.
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::Error as _;
        let serialized_panel = serde_json::Value::deserialize(deserializer)?;
        if let Some(name) = serialized_panel.as_str() {
            return match name {
                // The two scene viewports an older document names without an
                // index.
                "Scene" => Ok(EditorPanel::Scene(0)),
                "SecondScene" => Ok(EditorPanel::Scene(1)),
                "Game" => Ok(EditorPanel::Game),
                "Entities" => Ok(EditorPanel::Entities),
                "Systems" => Ok(EditorPanel::Systems),
                "Inspector" => Ok(EditorPanel::Inspector),
                "Assets" => Ok(EditorPanel::Assets),
                "Console" => Ok(EditorPanel::Console),
                "Problems" => Ok(EditorPanel::Problems),
                "Statistics" => Ok(EditorPanel::Statistics),
                // `Preferences` is the tab's name in a document from before
                // schema 17.
                "EditorSettings" | "Preferences" => Ok(EditorPanel::EditorSettings),
                "ProjectSettings" => Ok(EditorPanel::ProjectSettings),
                "EditorUiDebugger" => Ok(EditorPanel::EditorUiDebugger),
                "WidgetsGallery" => Ok(EditorPanel::WidgetsGallery),
                other => Err(D::Error::custom(format!("unknown editor tab {other}"))),
            };
        }
        let Some((variant_name, index)) = serialized_panel
            .as_object()
            .and_then(|object| object.iter().next())
            .and_then(|(name, index)| Some((name.as_str(), index.as_u64()?)))
        else {
            return Err(D::Error::custom(
                "an editor tab is a name, or a name with an index",
            ));
        };
        let index = u16::try_from(index)
            .map_err(|_| D::Error::custom(format!("editor tab {variant_name} is out of range")))?;
        match variant_name {
            "Scene" => Ok(EditorPanel::Scene(index as u8)),
            "Module" => Ok(EditorPanel::Module(index)),
            other => Err(D::Error::custom(format!(
                "editor tab {other} takes no index"
            ))),
        }
    }
}

/// The editor's dock: an `egui_dock` state with the editor's default
/// layout.
///
/// The shell keeps one of these in its session resource, so a reload of the
/// shell module finds the dock exactly where the user left it. Persistence
/// carries it across restarts.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EditorDock {
    /// The schema this document was written with.
    schema_version: u32,
    /// The panel id that each module tab's slot meant when the document was
    /// written. A slot number means nothing to the next run, but the id does,
    /// so a panel that registers again finds its tab.
    #[serde(default)]
    panel_ids: Vec<String>,
    /// The tabs popped out into their own OS windows. A popped-out tab is
    /// *not* in the dock tree; redocking puts it back in the focused leaf.
    #[serde(default)]
    popouts: Vec<EditorPanel>,
    /// The dock's tabs and splits.
    state: DockState<EditorPanel>,
}

impl EditorDock {
    /// A dock with the default layout: one scene viewport and the game
    /// viewport tabbed together in the center (Window > New Scene View adds
    /// more scene views), the entity list as the left column, the
    /// inspector above the system list on the right, and the assets, console
    /// and problems tabs as a bottom row across the window. The statistics,
    /// editor UI debugger and widgets gallery tabs open from the Window menu.
    pub fn new() -> Self {
        let mut dock_state = DockState::new(vec![EditorPanel::Scene(0), EditorPanel::Game]);
        let tree = dock_state.main_surface_mut();
        // Step 1: split the bottom row off the root first, because it spans
        // the full window width. The node that was there keeps the space
        // above it.
        let [upper_node, _assets] = tree.split_below(
            NodeIndex::root(),
            1.0 - BOTTOM_ROW_FRACTION,
            vec![
                EditorPanel::Assets,
                EditorPanel::Console,
                EditorPanel::Problems,
            ],
        );
        // Step 2: split the entity column off the upper node. For
        // `split_below` and `split_right` the fraction is the share the node
        // already there keeps; `split_left` instead gives the fraction-sized
        // slot on the left to the new node, so this fraction is the column's
        // own share.
        let [middle_node, _entities] = tree.split_left(
            upper_node,
            SIDE_COLUMN_FRACTION,
            vec![EditorPanel::Entities],
        );
        // Step 3: split the right column off the middle node at the share of
        // what is left that makes it as wide as the entity column.
        let center_fraction = 1.0 - SIDE_COLUMN_FRACTION / (1.0 - SIDE_COLUMN_FRACTION);
        let [_center, right_column] =
            tree.split_right(middle_node, center_fraction, vec![EditorPanel::Inspector]);
        // Step 4: stack the inspector above the systems list in the right
        // column. `split_below`'s fraction goes to the node already there,
        // so the inspector keeps it. The systems list takes what is left, with
        // the editor settings and the project settings tabbed beside it.
        let [_inspector, _systems] = tree.split_below(
            right_column,
            INSPECTOR_HEIGHT_FRACTION,
            vec![
                EditorPanel::Systems,
                EditorPanel::EditorSettings,
                EditorPanel::ProjectSettings,
            ],
        );
        Self {
            schema_version: super::LAYOUT_SCHEMA_VERSION,
            panel_ids: Vec::new(),
            popouts: Vec::new(),
            state: dock_state,
        }
    }

    /// The dock state, for reading. `egui_dock` edits the tree while it
    /// draws, so the shell goes through [`EditorDock::state_mut`] instead and
    /// this handle is for queries.
    pub fn state(&self) -> &DockState<EditorPanel> {
        &self.state
    }

    /// The dock state, mutably: the shell runs the tabs through this, and
    /// `egui_dock` applies drags and closes to it directly.
    pub fn state_mut(&mut self) -> &mut DockState<EditorPanel> {
        &mut self.state
    }

    /// The schema version the document carries.
    pub fn schema_version(&self) -> u32 {
        self.schema_version
    }

    /// Marks the document as written with `schema_version`. A migration does
    /// this before the document is written back.
    pub fn set_schema_version(&mut self, schema_version: u32) {
        self.schema_version = schema_version;
    }

    /// Whether `tab` is docked somewhere: the main surface or a window.
    pub fn contains(&self, tab: EditorPanel) -> bool {
        // `DockState::find_tab` reports the surface and node holding the tab.
        self.state.find_tab(&tab).is_some()
    }

    /// The tab a new scene view takes: one past the highest view index the
    /// dock holds today.
    ///
    /// Highest plus one, rather than the number of views, so a view the user
    /// closed in the middle never hands its index to a second tab. The
    /// frontend keeps one window, surface and camera per view index for the
    /// whole session, so a new tab on a reused index would take over the
    /// closed view's window and camera.
    pub fn next_scene_view(&self) -> EditorPanel {
        let highest_view_index = self
            .state
            .iter_all_tabs()
            .filter_map(|(_path, tab)| tab.scene_view_index())
            .chain(self.popouts.iter().filter_map(|tab| tab.scene_view_index()))
            .max();
        EditorPanel::Scene(highest_view_index.map_or(0, |index| index.saturating_add(1)))
    }

    /// How many scene view slots the dock needs: one past its highest view
    /// index. The frontend holds one window, surface and camera per slot, so
    /// the count has to reach the highest index in use, not the number of
    /// views.
    ///
    /// A popped-out view counts too: it is still a view, with its child
    /// window replaced by a window of its own, and it reports its rectangle
    /// through that slot.
    pub fn scene_view_count(&self) -> usize {
        self.state
            .iter_all_tabs()
            .filter_map(|(_path, tab)| tab.scene_view_index())
            .chain(self.popouts.iter().filter_map(|tab| tab.scene_view_index()))
            .max()
            .map_or(0, |index| index as usize + 1)
    }

    /// Whether one more scene view fits. Each view is a child window and a
    /// renderer surface, so the frontend's limit is the dock's too.
    pub fn can_open_scene_view(&self) -> bool {
        self.scene_view_count() < crate::boundary::SCENE_VIEWS_MAX
    }

    /// Whether the document was written by this build's schema.
    pub(crate) fn is_current(&self) -> bool {
        self.schema_version == super::LAYOUT_SCHEMA_VERSION
    }

    /// Record the registry's panel ids, so the module tabs a save writes can be
    /// found again by id on the next run.
    pub fn set_panel_ids(&mut self, panel_ids: Vec<String>) {
        self.panel_ids = panel_ids;
    }

    /// The panel ids the document carried.
    pub fn panel_ids(&self) -> &[String] {
        &self.panel_ids
    }

    /// The tabs popped out into their own OS windows.
    pub fn popouts(&self) -> &[EditorPanel] {
        &self.popouts
    }

    /// Whether `tab` is currently popped out.
    pub fn is_popped_out(&self, tab: EditorPanel) -> bool {
        self.popouts.contains(&tab)
    }

    /// Pops `tab` out into its own window: it leaves the dock tree, so the
    /// dock stops drawing it, and joins `popouts` so the next save remembers
    /// it. Reports whether the tab was docked and moved.
    pub fn pop_out(&mut self, tab: EditorPanel) -> bool {
        if self.popouts.contains(&tab) {
            return false;
        }
        // The last tab is never popped out: an empty dock has no focused leaf
        // for a redock to return to.
        if self.state.iter_all_tabs().count() <= 1 {
            return false;
        }
        let Some(tab_path) = self.state.find_tab(&tab) else {
            return false;
        };
        if self.state.remove_tab(tab_path).is_none() {
            return false;
        }
        self.popouts.push(tab);
        true
    }

    /// Puts a popped-out `tab` back into the focused leaf and reports whether
    /// it was popped out.
    pub fn redock(&mut self, tab: EditorPanel) -> bool {
        let Some(popout_index) = self.popouts.iter().position(|popped| *popped == tab) else {
            return false;
        };
        self.popouts.remove(popout_index);
        self.state.push_to_focused_leaf(tab);
        true
    }

    /// Closes `tab` if the dock holds it: the tab leaves its group, and a
    /// group left empty goes with it. Reports whether a docked tab was
    /// removed.
    ///
    /// A tab that is popped out is not in the dock tree, so closing it is
    /// refused: its own window carries the button that brings it back.
    pub fn close_tab(&mut self, tab: EditorPanel) -> bool {
        let Some(tab_path) = self.state.find_tab(&tab) else {
            return false;
        };
        self.state.remove_tab(tab_path).is_some()
    }

    /// Puts the default layout back: every built-in tab returns to its default
    /// group, and floating windows, popped-out tabs and extra scene views
    /// close.
    ///
    /// The open tabs of modules stay open, docked beside the Systems tab,
    /// because no menu row could open them again.
    pub fn reset_to_default(&mut self) {
        // Step 1: note the module tabs, docked or popped out.
        let module_tabs: Vec<EditorPanel> = self
            .state
            .iter_all_tabs()
            .map(|(_path, tab)| *tab)
            .chain(self.popouts.iter().copied())
            .filter(|tab| tab.module_slot().is_some())
            .collect();
        // Step 2: rebuild the dock. The panel ids stay, because they name the
        // slots of the module tabs.
        *self = Self {
            panel_ids: std::mem::take(&mut self.panel_ids),
            ..Self::new()
        };
        // Step 3: dock the module tabs. Appending a tab brings it to the
        // front, so the group's own first tab is activated again after them.
        let settings_group = self
            .state
            .find_tab(&EditorPanel::Systems)
            .map(|tab_path| tab_path.node_path());
        if let Some(leaf) = settings_group.and_then(|path| self.state.leaf_mut(path).ok()) {
            for tab in &module_tabs {
                leaf.append_tab(*tab);
            }
        }
        activate_panel(&mut self.state, EditorPanel::Systems);
        activate_panel(&mut self.state, EditorPanel::Scene(0));
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            module_tabs = module_tabs.len(),
            "default layout restored"
        );
    }

    /// Rewrite every module tab's slot from the ids the document carried to
    /// the slots the registry assigns today.
    ///
    /// A tab whose panel is not registered today points past the registry
    /// (`u16::MAX`): the tab is the user's and stays, and the shell titles it
    /// `Module panel` and draws its body as not loaded.
    pub fn remap_panel_slots(&mut self, panel_ids: &[String]) {
        let recorded_panel_ids = std::mem::take(&mut self.panel_ids);
        for (_path, tab) in self.state.iter_all_tabs_mut() {
            let Some(recorded_slot) = tab.module_slot() else {
                continue;
            };
            let resolved_slot = recorded_panel_ids
                .get(recorded_slot as usize)
                .and_then(|id| panel_ids.iter().position(|known| known == id))
                .map_or(u16::MAX, |index| index as u16);
            *tab = EditorPanel::Module(resolved_slot);
        }
        self.set_panel_ids(panel_ids.to_vec());
    }

    /// Returns a copy with placeholder geometry replaced by finite values.
    ///
    /// A fresh dock's nodes start with `Rect::NOTHING` (`±INF`) until the
    /// first `DockArea::show` lays them out, and a non-finite coordinate is
    /// not a value a saved document reads back. The values are recomputed on
    /// the next show, so a zero placeholder is safe.
    pub(crate) fn with_finite_geometry(&self) -> Self {
        let mut dock = self.clone();
        for (_surface, node) in dock.state.iter_all_nodes_mut() {
            match node {
                Node::Leaf(leaf) => {
                    leaf.rect = replace_non_finite_rect(leaf.rect);
                    leaf.viewport = replace_non_finite_rect(leaf.viewport);
                }
                Node::Vertical(split) | Node::Horizontal(split) => {
                    split.rect = replace_non_finite_rect(split.rect);
                }
                // An empty node has no rectangle to make finite.
                Node::Empty => {}
            }
        }
        dock
    }
}

impl Default for EditorDock {
    fn default() -> Self {
        Self::new()
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns `rect`, or a zero rect when it still holds the placeholder
/// infinities.
fn replace_non_finite_rect(rect: Rect) -> Rect {
    let is_finite = |coordinate: f32| coordinate.is_finite();
    if is_finite(rect.min.x)
        && is_finite(rect.min.y)
        && is_finite(rect.max.x)
        && is_finite(rect.max.y)
    {
        rect
    } else {
        Rect::ZERO
    }
}

/// Brings `tab` to the front of its group and reports whether the dock held
/// it.
///
/// The Window menu and the scripted `tab` command share this path.
/// `set_active_tab` takes the tab's index inside its leaf; focusing the node
/// needs the tab's whole path, because a node index only addresses the
/// surface whose tree holds it - a floating surface's tree is separate.
pub fn activate_panel(dock_state: &mut DockState<EditorPanel>, tab: EditorPanel) -> bool {
    let Some(tab_path) = dock_state.find_tab(&tab) else {
        return false;
    };
    // A path the dock no longer holds is a no-op, not an error to report.
    if dock_state.set_active_tab(tab_path).is_err() {
        return false;
    }
    dock_state.set_focused_node_and_surface(tab_path.node_path());
    true
}

/// Gives the focus to the first group when no group has it, as after the
/// focused group closed, and returns the tab in front of every other group.
///
/// These are the tabs the dock draws dimmed: the one bright tab marks the
/// group that the next opened tab joins.
pub fn ensure_focus_and_collect_unfocused_front_tabs(
    dock_state: &mut DockState<EditorPanel>,
) -> Vec<EditorPanel> {
    if dock_state.focused_leaf().is_none() {
        let first_group_path = dock_state.iter_leaves().next().map(|(path, _)| path);
        if let Some(first_group_path) = first_group_path {
            dock_state.set_focused_node_and_surface(first_group_path);
        }
    }
    let focused_group_path = dock_state.focused_leaf();
    dock_state
        .iter_leaves()
        .filter(|(path, _)| Some(*path) != focused_group_path)
        .filter_map(|(_, leaf)| leaf.tabs.get(leaf.active.0).copied())
        .collect()
}

/// The panels the default layout leaves to the Window menu.
#[cfg(test)]
pub(super) const PANELS_OUTSIDE_DEFAULT_LAYOUT: [EditorPanel; 3] = [
    EditorPanel::Statistics,
    EditorPanel::EditorUiDebugger,
    EditorPanel::WidgetsGallery,
];

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use egui_dock::SurfaceIndex;

    #[test]
    fn the_default_layout_holds_every_tab() {
        let dock = EditorDock::new();
        // The default layout holds one scene view; Window > New Scene View adds
        // the others, so only the first is expected here.
        for tab in EditorPanel::ALL
            .into_iter()
            .filter(|tab| tab.scene_view_index().unwrap_or(0) == 0)
            .filter(|tab| !PANELS_OUTSIDE_DEFAULT_LAYOUT.contains(tab))
        {
            assert!(
                dock.contains(tab),
                "{tab:?} is missing from the default layout"
            );
        }
    }

    /// The developer panels are Window menu tabs only: the default layout docks
    /// none of them, and the Window menu's name reaches each.
    #[test]
    fn the_developer_panels_are_outside_the_default_layout() {
        let dock = EditorDock::new();
        for tab in PANELS_OUTSIDE_DEFAULT_LAYOUT {
            assert!(!dock.contains(tab), "{tab:?} is in the default layout");
            assert_eq!(EditorPanel::from_wire_name(&tab.wire_name()), Some(tab));
            assert!(EditorPanel::ALL.contains(&tab));
        }
    }

    #[test]
    fn the_default_layout_centers_scene_with_columns_and_a_bottom_row() {
        let dock = EditorDock::new();
        let dock_state = dock.state();
        let main_surface_index = SurfaceIndex::main();
        let collect_tabs_at = |index: NodeIndex| -> Vec<EditorPanel> {
            dock_state[main_surface_index][index]
                .get_leaf()
                .expect("the layout index points at a leaf")
                .tabs
                .clone()
        };
        // A split's fraction is the share its top or left child keeps;
        // each `split_*` call decides which node that is.
        let read_split_fraction = |index: NodeIndex| -> f32 {
            match &dock_state[main_surface_index][index] {
                Node::Vertical(split) | Node::Horizontal(split) => split.fraction,
                _ => panic!("the layout index points at a split"),
            }
        };
        // The root is a vertical split: the assets row sits below everything
        // else.
        let root = NodeIndex::root();
        assert!(
            dock_state[main_surface_index][root].is_vertical(),
            "the assets row is not a bottom split"
        );
        assert_eq!(
            collect_tabs_at(root.right()),
            vec![
                EditorPanel::Assets,
                EditorPanel::Console,
                EditorPanel::Problems
            ]
        );
        // The node above splits into the entity column and the rest.
        let upper_node = root.left();
        assert!(
            dock_state[main_surface_index][upper_node].is_horizontal(),
            "the entity column is not a side split"
        );
        assert_eq!(
            collect_tabs_at(upper_node.left()),
            vec![EditorPanel::Entities]
        );
        // The rest splits into the scene center and the system column. The
        // scene viewport and the game view share the center group.
        let center_and_right_node = upper_node.right();
        assert!(
            dock_state[main_surface_index][center_and_right_node].is_horizontal(),
            "the system column is not a side split"
        );
        assert_eq!(
            collect_tabs_at(center_and_right_node.left()),
            vec![EditorPanel::Scene(0), EditorPanel::Game]
        );
        // The right column stacks the inspector above the systems list,
        // with the editor settings form and the project settings tabbed beside
        // the list.
        let right_column = center_and_right_node.right();
        assert!(
            dock_state[main_surface_index][right_column].is_vertical(),
            "the inspector is not stacked above the systems list"
        );
        assert_eq!(
            collect_tabs_at(right_column.left()),
            vec![EditorPanel::Inspector]
        );
        assert_eq!(
            collect_tabs_at(right_column.right()),
            vec![
                EditorPanel::Systems,
                EditorPanel::EditorSettings,
                EditorPanel::ProjectSettings
            ]
        );
        // Each side column ends up one `SIDE_COLUMN_FRACTION` of the window's
        // width: the entity split gives its column that share directly, and
        // the right column takes a larger share of a node that is one side
        // column narrower. The bottom row is one `BOTTOM_ROW_FRACTION` of the
        // window, the inspector one `INSPECTOR_HEIGHT_FRACTION` of its
        // column, and the scene keeps the rest.
        assert!((read_split_fraction(root) - (1.0 - BOTTOM_ROW_FRACTION)).abs() < f32::EPSILON);
        assert!((read_split_fraction(upper_node) - SIDE_COLUMN_FRACTION).abs() < f32::EPSILON);
        let center_fraction = 1.0 - SIDE_COLUMN_FRACTION / (1.0 - SIDE_COLUMN_FRACTION);
        assert!(
            (read_split_fraction(center_and_right_node) - center_fraction).abs() < f32::EPSILON
        );
        assert!(
            (read_split_fraction(right_column) - INSPECTOR_HEIGHT_FRACTION).abs() < f32::EPSILON
        );
    }

    #[test]
    fn a_layout_round_trips_through_serde() {
        let dock = EditorDock::new();
        // The save path replaces the placeholder rects first; a fresh dock is
        // the worst case and must round-trip.
        let dock_json =
            serde_json::to_string(&dock.with_finite_geometry()).expect("serialize the dock");
        let restored_dock: EditorDock =
            serde_json::from_str(&dock_json).expect("deserialize the dock");
        // The default layout holds one scene view and no developer panel;
        // Window > New Scene View adds the other views, so only the first is
        // expected here.
        for tab in EditorPanel::ALL
            .into_iter()
            .filter(|tab| tab.scene_view_index().unwrap_or(0) == 0)
            .filter(|tab| !PANELS_OUTSIDE_DEFAULT_LAYOUT.contains(tab))
        {
            assert!(restored_dock.contains(tab));
        }
        assert_eq!(restored_dock.schema_version(), dock.schema_version());
    }

    #[test]
    fn popping_a_tab_out_removes_it_from_the_tree_and_remembers_it() {
        let mut dock = EditorDock::new();
        assert!(dock.pop_out(EditorPanel::Inspector));
        assert!(
            !dock.contains(EditorPanel::Inspector),
            "the tab is still docked"
        );
        assert_eq!(dock.popouts(), [EditorPanel::Inspector]);
        // Popping the same tab out twice changes nothing: it is already in
        // `popouts`, so the second call returns false straight away.
        assert!(!dock.pop_out(EditorPanel::Inspector));
    }

    /// Without a focused group the first one takes the focus, and the front
    /// tab of every other group is reported.
    #[test]
    fn every_front_tab_but_the_focused_groups_is_reported() {
        let mut dock = EditorDock::new();
        let group_count = dock.state().iter_leaves().count();
        assert!(group_count > 1, "the default layout has one group only");
        let unfocused_front_tabs = ensure_focus_and_collect_unfocused_front_tabs(dock.state_mut());
        assert!(dock.state().focused_leaf().is_some());
        assert_eq!(unfocused_front_tabs.len(), group_count - 1);
        assert!(activate_panel(dock.state_mut(), EditorPanel::Inspector));
        let tabs_beside_inspector = ensure_focus_and_collect_unfocused_front_tabs(dock.state_mut());
        assert_eq!(tabs_beside_inspector.len(), group_count - 1);
        assert!(!tabs_beside_inspector.contains(&EditorPanel::Inspector));
    }

    /// A reset gives the default groups back whatever the user did to them,
    /// and keeps the module tabs with the ids that name them.
    #[test]
    fn a_reset_restores_the_default_groups_and_keeps_module_tabs() {
        let list_groups = |dock: &EditorDock| -> Vec<Vec<EditorPanel>> {
            dock.state()
                .iter_leaves()
                .map(|(_path, leaf)| leaf.tabs().to_vec())
                .collect()
        };
        let mut dock = EditorDock::new();
        let default_groups = list_groups(&dock);
        let panel_ids = vec!["first".to_string(), "second".to_string()];
        dock.set_panel_ids(panel_ids.clone());
        assert!(dock.pop_out(EditorPanel::Inspector));
        assert!(dock.close_tab(EditorPanel::Console));
        dock.state_mut()
            .push_to_focused_leaf(EditorPanel::Statistics);
        let entities_path = dock
            .state()
            .find_tab(&EditorPanel::Entities)
            .expect("the entity list is docked");
        dock.state_mut().detach_tab(entities_path, Rect::ZERO);

        dock.reset_to_default();
        assert_eq!(list_groups(&dock), default_groups);
        assert_eq!(dock.state().surfaces_count(), 1);
        assert!(dock.popouts().is_empty());

        // One module tab docked and one popped out: both come back docked.
        for slot in [0, 1] {
            dock.state_mut()
                .push_to_focused_leaf(EditorPanel::Module(slot));
        }
        assert!(dock.pop_out(EditorPanel::Module(1)));
        dock.reset_to_default();
        let mut expected_groups = default_groups;
        expected_groups
            .iter_mut()
            .find(|group| group.contains(&EditorPanel::Systems))
            .expect("the systems tab has a group")
            .extend([EditorPanel::Module(0), EditorPanel::Module(1)]);
        assert_eq!(list_groups(&dock), expected_groups);
        assert_eq!(dock.panel_ids(), panel_ids);
    }

    #[test]
    fn a_popped_out_tab_redocks_into_the_focused_leaf() {
        let mut dock = EditorDock::new();
        assert!(dock.pop_out(EditorPanel::Inspector));
        assert!(dock.redock(EditorPanel::Inspector));
        assert!(
            dock.contains(EditorPanel::Inspector),
            "the tab did not come back"
        );
        assert!(dock.popouts().is_empty(), "the dock still lists a pop-out");
        // A tab that was never popped out has nothing to redock.
        assert!(!dock.redock(EditorPanel::Console));
    }

    #[test]
    fn closing_a_tab_removes_it_and_its_empty_group() {
        let mut dock = EditorDock::new();
        assert!(dock.close_tab(EditorPanel::Console));
        assert!(!dock.contains(EditorPanel::Console));
        // A tab the dock no longer holds, and one popped out into its own
        // window, are refused.
        assert!(!dock.close_tab(EditorPanel::Console));
        assert!(dock.pop_out(EditorPanel::Inspector));
        assert!(!dock.close_tab(EditorPanel::Inspector));
        assert_eq!(dock.popouts(), [EditorPanel::Inspector]);
        // Entities sits alone in its group: closing it takes the group too.
        let leaf_count_before = dock.state().iter_leaves().count();
        assert!(dock.close_tab(EditorPanel::Entities));
        assert_eq!(dock.state().iter_leaves().count(), leaf_count_before - 1);
        assert!(!dock.contains(EditorPanel::Entities));
    }

    #[test]
    fn the_last_docked_tab_is_never_popped_out() {
        let mut dock = EditorDock::new();
        for tab in [
            EditorPanel::Scene(0),
            EditorPanel::Game,
            EditorPanel::Entities,
            EditorPanel::Systems,
            EditorPanel::EditorSettings,
            EditorPanel::Inspector,
            EditorPanel::Console,
            EditorPanel::Problems,
            EditorPanel::ProjectSettings,
        ] {
            assert!(dock.pop_out(tab), "{tab:?} could not be popped out");
        }
        assert_eq!(dock.state().iter_all_tabs().count(), 1);
        assert!(
            !dock.pop_out(EditorPanel::Assets),
            "the last docked tab left the dock without a leaf to return to"
        );
    }

    #[test]
    fn a_popped_out_scene_view_keeps_its_slot() {
        let mut dock = EditorDock::new();
        // The default layout opens one view, with index 0. Adding index 2
        // makes three slots, although only two views are open.
        dock.state_mut().push_to_focused_leaf(EditorPanel::Scene(2));
        assert_eq!(dock.scene_view_count(), 3);
        assert!(dock.pop_out(EditorPanel::Scene(2)));
        // The view left the tree but its slot stays, so the frontend keeps
        // its window and the next view does not take its index.
        assert_eq!(dock.scene_view_count(), 3);
        assert_eq!(dock.next_scene_view(), EditorPanel::Scene(3));
    }

    #[test]
    fn activating_a_tab_brings_it_to_its_leaf_s_front() {
        let mut dock = EditorDock::new();
        assert!(activate_panel(dock.state_mut(), EditorPanel::Systems));
        let tab_path = dock
            .state()
            .find_tab(&EditorPanel::Systems)
            .expect("the systems tab is in the default dock");
        let leaf = dock.state()[tab_path.surface][tab_path.node]
            .get_leaf()
            .expect("the tab sits in a leaf");
        let active_tab = leaf.tabs[leaf.active.0];
        assert_eq!(active_tab, EditorPanel::Systems);
    }

    #[test]
    fn activating_a_tab_the_dock_lacks_reports_it() {
        let mut dock_state = DockState::new(vec![EditorPanel::Scene(0)]);
        assert!(!activate_panel(&mut dock_state, EditorPanel::Systems));
        assert!(activate_panel(&mut dock_state, EditorPanel::Scene(0)));
    }

    #[test]
    fn a_new_scene_view_takes_the_next_index() {
        let mut dock = EditorDock::new();
        assert_eq!(
            dock.scene_view_count(),
            1,
            "the default layout has one scene view"
        );
        assert_eq!(dock.next_scene_view(), EditorPanel::Scene(1));
        dock.state_mut().push_to_focused_leaf(EditorPanel::Scene(1));
        assert_eq!(dock.next_scene_view(), EditorPanel::Scene(2));
        assert_eq!(dock.scene_view_count(), 2);
    }

    #[test]
    fn a_second_view_survives_as_its_own_tab_and_title() {
        let mut dock = EditorDock::new();
        assert!(dock.contains(EditorPanel::Scene(0)));
        assert!(!dock.contains(EditorPanel::Scene(1)));
        let second_view = dock.next_scene_view();
        dock.state_mut().push_to_focused_leaf(second_view);
        assert!(dock.contains(EditorPanel::Scene(1)));
        assert_eq!(EditorPanel::Scene(0).title(), "Scene");
        assert_eq!(EditorPanel::Scene(1).title(), "Scene 2");
        assert_eq!(EditorPanel::Scene(2).title(), "Scene 3");
        assert_eq!(EditorPanel::Scene(0).wire_name(), "scene");
        assert_eq!(EditorPanel::Scene(1).wire_name(), "scene2");
        assert_eq!(EditorPanel::Scene(2).wire_name(), "scene3");
    }

    #[test]
    fn an_older_document_reads_its_unit_named_tabs() {
        // The unit-name form a stored document may hold: a bare variant
        // name, read as a tab rather than dropped, so the layout survives.
        let tab: EditorPanel = serde_json::from_str("\"Scene\"").expect("the legacy scene tab");
        assert_eq!(tab, EditorPanel::Scene(0));
        let tab: EditorPanel =
            serde_json::from_str("\"SecondScene\"").expect("the legacy second tab");
        assert_eq!(tab, EditorPanel::Scene(1));
        let tab: EditorPanel = serde_json::from_str("\"Systems\"").expect("a legacy unit tab");
        assert_eq!(tab, EditorPanel::Systems);
        let tab: EditorPanel = serde_json::from_str("{\"Scene\":3}").expect("an indexed scene tab");
        assert_eq!(tab, EditorPanel::Scene(3));
        let tab: EditorPanel =
            serde_json::from_str("{\"Module\":2}").expect("an indexed panel tab");
        assert_eq!(tab, EditorPanel::Module(2));
        // An unknown name is a refusal, not a silently dropped tab.
        assert!(serde_json::from_str::<EditorPanel>("\"Nonsense\"").is_err());
        assert!(serde_json::from_str::<EditorPanel>("{\"Game\":1}").is_err());
    }

    #[test]
    fn every_tab_parses_back_from_the_name_it_logs() {
        // The parser and the writer are one contract: a name in a log line, a
        // scripted command or a window title has to reach its tab again.
        for tab in EditorPanel::ALL {
            let wire_name = tab.wire_name();
            assert_eq!(
                EditorPanel::from_wire_name(&wire_name),
                Some(tab),
                "{wire_name}"
            );
        }
        // A module panel's tab carries its slot, because the bare word names
        // none of them.
        assert_eq!(
            EditorPanel::from_wire_name("module:3"),
            Some(EditorPanel::Module(3))
        );
        assert_eq!(
            EditorPanel::from_wire_name("module:0"),
            Some(EditorPanel::Module(0))
        );
        // Scene views count from one: `scene` is the first, `scene4` the
        // fourth.
        assert_eq!(
            EditorPanel::from_wire_name("scene"),
            Some(EditorPanel::Scene(0))
        );
        assert_eq!(
            EditorPanel::from_wire_name("scene4"),
            Some(EditorPanel::Scene(3))
        );
        // A name no tab answers to is a refusal, not a guess.
        assert_eq!(EditorPanel::from_wire_name("module"), None);
        assert_eq!(EditorPanel::from_wire_name("scene0"), None);
        assert_eq!(EditorPanel::from_wire_name("nonsense"), None);
    }
}
