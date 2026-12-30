"""The editor suite's log vocabulary: every token and pattern a wait reads.

One owner for the names `test_editor_egui.py`, `editor_steps_lifecycle.py` and
`editor_session.py` share. `test_log_contract.py` scans this module with the
rest of `devops/` and pins each `*_TOKEN` literal to the Rust line that prints
it, so a token cannot drift from the editor without the contract failing.

The tokens are the stable halves of the lines the suite asserts on; the
runtime halves (entity handles, counts, rectangles) stay in the suites, which
compose them onto these patterns at the wait.
"""

import re

from core import log_layout
from core.paths import executable_name

# The suite tokens: the stable halves of the lines this suite asserts on, so
# `test_log_contract.py` checks each against the Rust sources. Patterns that
# embed runtime values (frame counts, dock surfaces) compose them with their
# regex suffix at the wait.

# The lines every editor suite reads first: the window came up, the keymap was
# applied, a shortcut ran (or had no action yet), and a scripted line the editor
# refused.
EDITOR_WINDOW_CREATED_TOKEN = "window created"
EDITOR_INTERRUPTED_TOKEN = "interrupted from the terminal"
# The start-up and quit splash: drawn while the host builds and loads the
# project, and again while it releases the modules on the way out. The first
# line carries the posture (`loading` or `closing`) and the bar's section count.
SPLASH_SHOWN_TOKEN = "splash shown"
SPLASH_HIDDEN_TOKEN = "splash hidden"
# The system title bar went away with the first editor frame. `moved` and `resized`
# say whether the window's visible edges changed with it.
SYSTEM_FRAME_REMOVED_TOKEN = "system frame removed"
# Logged when closing the window ended the start instead of the splash.
START_CANCELLED_TOKEN = "start cancelled"
# The startup batch's crate plan: the total the host precalculated, and on the
# finish line how many crates cargo had reported.
STARTUP_BATCH_CRATES_TOKEN = "startup batch crates"
# The command registry's report after a keybindings file lands: the preset it
# activated, how many overrides it resolved, and one line per chord two
# commands answer to.
EDITOR_KEYBINDINGS_APPLIED_TOKEN = "keybindings applied"
# The editor settings and keybindings files were put aside; `files` counts them.
FACTORY_SETTINGS_RESTORED_TOKEN = "factory settings restored"
EDITOR_KEYBINDING_CONFLICT_TOKEN = "keybinding conflict"
# A chord the registry resolved, and the same chord when the command it named
# has no action in the executable yet.
EDITOR_SHORTCUT_RAN_TOKEN = "shortcut ran"
# The egui editor's one refusal line for a scripted line it cannot run: an
# unknown verb, an unknown target, or a missing or malformed argument. A suite
# typo raises `ScriptedCommandRejected` from the next wait instead of running
# out its timeout, and `test_log_contract.py` pins the literal against Rust.
EDITOR_SCRIPTED_REJECTED_TOKEN = "scripted command rejected"
REJECTION_PATTERN = re.compile(
    log_layout.message_then_fields_pattern(re.escape(EDITOR_SCRIPTED_REJECTED_TOKEN), r'\s+command="((?:[^"\\]|\\.)*)"\s+reason="((?:[^"\\]|\\.)*)"')
)

EGUI_EDITOR_BINARY = executable_name("pill_editor")
EDITOR_SHELL_LOADED_TOKEN = "pill_editor_shell loaded"
# Every shell generation clears the shared egui context's temporary data
# before its first draw, so nothing a previous generation created is read
# through an unloaded image.
SHELL_CONTEXT_CLAIMED_TOKEN = "shell context claimed"
EGUI_ROWS_TOKEN = "egui shell rows"
EGUI_DOCK_DUMP_TOKEN = "egui dock dump"
EGUI_PANEL_UNDOCKED_TOKEN = "panel undocked"
SCENE_SURFACE_TOKEN = "scene surface attached"
SCENE_VIEW_ADDED_TOKEN = "scene view added"
SCENE_VIEW_OPENED_TOKEN = "scene view opened"
SCENE_SURFACE_RESIZED_TOKEN = "scene surface resized"
SCENE_DEFAULT_PLACEMENT_TOKEN = "scene view placed at the default rectangle"
WINDOW_RESIZE_STARTED_TOKEN = "window resize drag started"
WINDOW_RESIZE_ENDED_TOKEN = "window resize drag ended"
FRAME_HEARTBEAT_TOKEN = "frame heartbeat"
FRAME_IDLE_TOKEN = "frame idle"
CURSOR_ICON_TOKEN = "cursor icon"
SCENE_BADGE_RECT_TOKEN = "scene badge rect"
SCENE_BADGE_TOKEN = "scene badge"
# The scene icons: the executable published them (how many surfaces and quads,
# and whether the sheet was built), the renderer drew them on a surface (both
# the depth-tested list and the one the scene's geometry covers, with the
# sheet's upload state), and the pointer's badge state changed - the hovered and
# pressed entity plus the brightness the style gives the mark under the pointer.
ICON_QUADS_TOKEN = "icon quads"
RENDER_ICON_QUADS_TOKEN = "icon quads"
BADGE_STATE_TOKEN = "badge state"
PREVIEW_REQUESTED_TOKEN = "preview requested"
PREVIEW_READY_TOKEN = "preview ready"
# What a preview drew: the editor crate names the asset kind it asked for, and
# the renderer names the shader pipeline it drew through. Both lines carry the
# request id, so a suite can compare two materials' tiles without reading
# pixels.
PREVIEW_DREW_TOKEN = "preview drew"
PROJECT_RELOAD_TOKEN = "hot reload complete"
EXTENSION_RELOAD_TOKEN = "extension reload processed"
SCENE_VIEW_RECT_TOKEN = "scene view rect"
SCENE_PICK_ENTITY_TOKEN = "scene pick entity"
SCENE_PICK_NOTHING_TOKEN = "scene pick nothing"
SELECTION_CHANGED_TOKEN = "selection changed"
OUTLINE_SET_TOKEN = "outline set"
OUTLINE_CLEARED_TOKEN = "outline cleared"
# The CPU handle test answered a scripted gizmo grab with a handle, so a suite
# knows the grab reached the geometry a click would reach.
SCENE_PICK_HANDLE_TOKEN = "scene pick handle"
GIZMO_ANCHOR_TOKEN = "gizmo anchor"
GIZMO_DRAG_LABEL_TOKEN = "gizmo drag label"
CAMERA_SMOOTHING_TOKEN = "camera smoothing"
CAMERA_SPEEDS_TOKEN = "camera speeds"
GIZMO_SCALE_TOKEN = "gizmo scale"
GIZMO_TOOL_TOKEN = "gizmo tool"
GIZMO_DRAG_PRESS_TOKEN = "gizmo drag press"
GIZMO_DRAG_STARTED_TOKEN = "gizmo drag started"
GIZMO_DRAG_ENDED_TOKEN = "gizmo drag ended"
GIZMO_DRAG_RELEASED_TOKEN = "gizmo drag ended without a move"
GIZMO_HOVER_TOKEN = "gizmo hover handle"
GIZMO_HOVER_NONE_TOKEN = "gizmo hover none"
GIZMO_GUIDES_TOKEN = "gizmo guides"
VIEWPORT_DUMP_TOKEN = "[test] viewport"
# The play session: the engine's two announcements, the editor's mode report,
# the toolbar's placement and the tab focus the shell reports.
PLAY_ENTERED_TOKEN = "[engine] play entered"
PLAY_EXITED_TOKEN = "[engine] play exited"
PLAY_REFUSED_TOKEN = "[engine] play refused"
PLAY_TOGGLED_TOKEN = "play toggled"
PLAY_TOOLBAR_RECT_TOKEN = "play toolbar rect"
PLAY_CONTROL_TOKEN = "play control"
PLAY_FOCUSED_GAME_PANEL_TOKEN = "play focused the game panel"
PLAY_RESTORED_PANEL_TOKEN = "play restored the panel"
PLAY_DUMP_TOKEN = "[test] play"

# The editor API: the module's registration, one line per event a callback
# received, the state a field callback read, the two verdicts and the commands
# a callback queued.
HOOK_REGISTERED_TOKEN = "[test] hook registered"
HOOK_EXECUTABLE_REGISTERED_TOKEN = "hook registered"
HOOK_REFUSED_TOKEN = "hook refused"
HOOK_FIELD_BEFORE_TOKEN = "[test] hook field-edit-before"
HOOK_FIELD_AFTER_TOKEN = "[test] hook field-edit-after"
HOOK_FOLLOW_UP_TOKEN = "[test] hook follow-up"
HOOK_COMPONENT_TOKEN = "[test] hook component-edit"
HOOK_ENTITY_TOKEN = "[test] hook entity-edit"
HOOK_ASSET_TOKEN = "[test] hook asset-edit"
HOOK_HISTORY_TOKEN = "[test] hook history-edit"
HOOK_SELECTION_TOKEN = "[test] hook selection-changed"
HOOK_SCENE_TOKEN = "[test] hook scene-edit"
HOOK_PLAY_TOKEN = "[test] hook play-edit"
HOOK_TOOL_TOKEN = "[test] hook tool-activated"
HOOK_ELEMENT_TOKEN = "[test] hook element-selection"
HOOK_COMMAND_ADD_COMPONENT_TOKEN = "[test] hook command add-component"
HOOK_COMMAND_SELECTION_TOKEN = "[test] hook command selection"

# Module commands: the set a module registered, the invocation the executable
# routed, and the module that took it with its target.
COMMAND_REGISTERED_TOKEN = "command registered"
COMMAND_OWNER_DROPPED_TOKEN = "command owner dropped"
COMMAND_INVOKED_TOKEN = "command invoked"
COMMAND_DRAW_REGISTERED_TOKEN = "command draw registered"
COMMAND_DRAW_DROPPED_TOKEN = "command draw dropped"
TEST_COMMAND_INVOKED_TOKEN = "[test] command invoked"

# A project's own editor crate: the lines its proving crate and the host print.
PROJECT_HOOK_REGISTERED_TOKEN = "[test] project hook registered"
PROJECT_HOOK_TOKEN = "[test] project hook field-edit-after"
PROJECT_EDITOR_LOADED_TOKEN = "the project's editor crate loaded"
PROJECT_EDITOR_FAILED_TOKEN = "the project's editor crate failed to load"
PROJECT_EDITOR_CASCADE_TOKEN = "queuing its editor crate's reload"
PROJECT_EDITOR_RELOADED_TOKEN = "project editor crate reload processed"

# The lifecycle probe the scene project seeds: one line per script lifecycle
# method, each carrying the cause it was called with and the entity it ran on.
PROBE_CREATE_TOKEN = "[probe] create"
PROBE_START_TOKEN = "[probe] start"
PROBE_UPDATE_TOKEN = "[probe] update"
PROBE_STOP_TOKEN = "[probe] stop"
PROBE_DESTROY_TOKEN = "[probe] destroy"
VIEWPORT_CAMERA_TOKEN = "[test] viewport camera"
MENU_BAR_RECT_TOKEN = "menu bar rect"
MENU_TITLE_RECT_TOKEN = "menu item rect"
MENU_ENTRY_RECT_TOKEN = "menu entry rect"
MENU_OPENED_TOKEN = "menu opened"
MENU_ACTION_TOKEN = "menu action"
PALETTE_QUERY_TOKEN = "palette query"
PALETTE_CLOSED_TOKEN = "palette closed"
COMMAND_NO_ACTION_TOKEN = "command has no action"
PALETTE_DISMISSED_TOKEN = "palette dismissed"
CONSOLE_DUMP_TOKEN = "[test] console"
PROBLEMS_DUMP_TOKEN = "[test] problems"
PROBLEM_ROW_TOKEN = "[test] problem row"
PROBLEM_OPENED_TOKEN = "problem opened"
STATS_DUMP_TOKEN = "[test] stats"
STATS_PANEL_TOKEN = "[test] stats panel"
CADENCE_DUMP_TOKEN = "[test] cadence"
REDRAW_ON_DEMAND_TOKEN = "redraw on demand"
NO_OVERLAY_TOKEN = "no overlay posture"
OVERLAY_POSTURE_TOKEN = "overlay posture"
PANELS_DUMP_TOKEN = "[test] panels"
PANEL_ROW_TOKEN = "[test] panel"
PANEL_REGISTERED_TOKEN = "panel registered"
PANEL_OVER_BUDGET_TOKEN = "module panel over budget"
PANEL_UNLOADED_TOKEN = "panel source unloaded"
PANEL_RESTORED_TOKEN = "panel source restored"
PANEL_WINDOW_OPENED_TOKEN = "panel window opened"
PANEL_WINDOW_REQUESTED_TOKEN = "panel window requested"
PANEL_MODAL_ANSWERED_TOKEN = "panel modal answered"
PANEL_LOG_TOKEN = "panel log"
PANEL_FIELD_QUEUED_TOKEN = "panel field queued"
SELECTION_DUMP_TOKEN = "[test] selection"
SELECTED_ENTITY_TOKEN = "[test] selected entity"
SELECTED_ELEMENT_TOKEN = "[test] selected element"
ELEMENT_SELECTION_TOKEN = "elements selected"
ELEMENT_SELECTION_QUEUED_TOKEN = "element selection queued"
# The element framework's own vocabulary: what the active tool reports, where
# each handle lands in the active view, the hover, the press, the click and its
# refusals, the renderer's pick answer, and the marquee's three states.
ELEMENT_HANDLES_TOKEN = "element handles"
ELEMENT_HANDLE_TOKEN = "element handle"
ELEMENT_HOVER_TOKEN = "element hover handle"
ELEMENT_HOVER_NONE_TOKEN = "element hover none"
ELEMENT_PRESS_TOKEN = "element press"
ELEMENT_PRESS_REFUSED_TOKEN = "element press refused: the handle belongs to no element"
ELEMENT_CLICKED_TOKEN = "element clicked"
ELEMENT_REFUSED_TOKEN = "element selection refused"
ELEMENT_MARQUEE_TOKEN = "element marquee"
# The element drag: the space row's cycle (which names the space or the tool's
# frame it reached), the write the tool takes for one drag move and the one
# recorded step a finished drag queues.
GIZMO_SPACE_TOKEN = "gizmo space"
ELEMENT_TRANSFORMS_WRITTEN_TOKEN = "element transforms written"
ELEMENT_DRAG_RECORDED_TOKEN = "element drag recorded"
# What a tool does beside reporting: the structural edits (insert and remove),
# its context-menu rows, and the overrides it answers a press or a key with.
ELEMENTS_INSERTED_TOKEN = "elements inserted"
ELEMENTS_REMOVED_TOKEN = "elements removed"
ELEMENT_MENU_QUEUED_TOKEN = "element menu queued"
ELEMENT_MENU_RAN_TOKEN = "element menu ran"
ELEMENT_MENU_REFUSED_TOKEN = "element menu refused"
ELEMENT_NUDGE_TOKEN = "element nudge queued"
ELEMENT_PRESS_TAKEN_TOKEN = "element press taken by the fixture"
ELEMENT_PRESS_CONSUMED_TOKEN = "element press consumed"
ELEMENT_PRESS_SELECTED_TOKEN = "element press selected"
ELEMENT_PRESS_COMMANDS_TOKEN = "element press commands queued"
ELEMENT_KEY_CONSUMED_TOKEN = "element key consumed"
ELEMENT_KEY_COMMANDS_TOKEN = "element key commands queued"
DELETE_ELEMENTS_QUEUED_TOKEN = "delete elements queued"
TOOL_SELECTION_CHANGED_TOKEN = "fixture selection changed"
ELEMENTS_DUMP_TOKEN = "[test] elements"
ELEMENT_DUMP_ROW_TOKEN = "[test] element"
ELEMENT_MENU_ROW_TOKEN = "[test] element menu"
TOOL_ACTIVATED_TOKEN = "tool activated"
TOOL_DUMP_TOKEN = "[test] tools"
TOOL_ROW_TOKEN = "[test] tool"
# The extension chain: the registration switch a suite flips, the one line a
# chord two extensions of a base both bind logs, and the dump row that names an
# extension's base, its place in the chain, what attaches it and whether it is
# attached to the selection right now.
TOOL_EXTENSIONS_TOKEN = "tool extensions"
TOOL_EXTENSION_KEY_CONFLICT_TOKEN = "tool extension key conflict"
TOOL_EXTENSION_ROW_TOKEN = "[test] tool extension"
MIXED_ROW_TOKEN = "inspector row kind=mixed"
SELECTION_EDIT_TOKEN = "selection field edit queued"
CLIPBOARD_WRITTEN_TOKEN = "clipboard written"
CLIPBOARD_PASTED_TOKEN = "clipboard pasted"
DROP_PREVIEW_TOKEN = "drop preview"
FILES_DROPPED_TOKEN = "files dropped"
DROP_REFUSED_FOLDER_TOKEN = "drop refused: folder"
DROP_REFUSED_PATH_TOKEN = "drop refused: "
DRAG_OUT_PREPARED_TOKEN = "drag out prepared"
# No pointer button is held during an automated run, so the drag has to end
# before OLE's loop: that refusal is the deterministic half of drag-out.
DRAG_OUT_NO_BUTTON_TOKEN = "drag out skipped: no button held"
RECOVERED_STATE_TOKEN = "recovered editor state after an unclean exit"
# The registered name the showcase component's payload carries: the
# paste's registry check compares full type names.
SHOWCASE_TYPE_NAME = "scene::ShowcaseComponent"
WINDOWS_DUMP_TOKEN = "[test] windows"
WINDOW_ROW_TOKEN = "[test] window"
SAFE_MODE_TOKEN = "safe mode"
SAFE_MODE_RETRY_TOKEN = "safe mode retry requested"
SAFE_MODE_RETRY_BUTTON_TOKEN = "safe mode retry button"
CONSOLE_FILTER_TOKEN = "console filter"
CONSOLE_LEVELS_TOKEN = "console levels"
CONSOLE_CHANNELS_TOKEN = "console channels"
CONSOLE_CLEAR_TOKEN = "console clear"
CONSOLE_SEARCH_TOKEN = "console search"

# One console dump: the filters in force, the counts and the first row the
# filters left - then the filter sets as lists, the size of the line selection
# and whether the rows wrap.
CONSOLE_DUMP_PATTERN = (
    log_layout.message_then_fields_pattern(re.escape(CONSOLE_DUMP_TOKEN), r'\s+level="(?P<level>\w+)"\s+channel="(?P<channel>\w+)"')
    + r'\s+search="(?P<search>(?:[^"\\]|\\.)*)"'
    + r"\s+total=(?P<total>\d+)\s+visible=(?P<visible>\d+)"
    + r"\s+engine=(?P<engine>\d+)\s+game=(?P<game>\d+)"
    + r'\s+first="(?P<first>(?:[^"\\]|\\.)*)"'
    + r'\s+levels="(?P<levels>[^"]*)"'
    + r'\s+channels="(?P<channels>[^"]*)"'
    + r"\s+selected=(?P<selected>\d+)"
    + r"\s+wrap=(?P<wrap>true|false)"
)
QUIT_REQUESTED_TOKEN = "quit requested"
SCENE_FILE_CHANGED_TOKEN = "scene file changed on disk"
SCENE_FILE_MISSING_TOKEN = "scene file missing"
SCENE_FILE_MOVED_TOKEN = "scene file moved"
SCENE_KEPT_TOKEN = "scene kept open"
SCENE_NEW_TOKEN = "scene new"
SCENE_OPENED_TOKEN = "scene opened"
SCENE_RECOVERED_TOKEN = "unsaved scene recovered"
SCENE_RECOVERY_DISCARDED_TOKEN = "scene recovery discarded"
SCENE_RECOVERY_OFFERED_TOKEN = "unsaved scene offered for recovery"
SCENE_RECOVERY_WRITTEN_TOKEN = "scene recovery copy written"
SCENE_SAVED_TOKEN = "scene saved"
SCENE_TITLE_TOKEN = "scene title"
LAYOUT_SAVED_TOKEN = "layout saved"
SYSTEM_FRAME_REMOVED_TOKEN = "system frame removed"
LAYOUT_LEAF_TOKEN = "egui dock leaf"
INSPECTOR_SECTION_TOKEN = "inspector section"
INSPECTOR_SECTION_RECT_TOKEN = "inspector section rect"
# A section of an asset's settings: its fold state after a click, and its
# header's rectangle. `section` is `<asset type>@<settings key>`, with no key for
# the asset's own values.
SETTINGS_SECTION_TOKEN = "inspector settings section"
SETTINGS_SECTION_RECT_TOKEN = "inspector settings section rect"
INSPECTOR_ADD_RECT_TOKEN = "inspector add rect"
INSPECTOR_ADD_OPENED_TOKEN = "inspector add opened"
INSPECTOR_ADD_ENTRY_TOKEN = "inspector add entry"
# The Inspector's top row: the circle icon and the entity's name, with the
# font size the theme's heading style gave the name.
INSPECTOR_HEADER_TOKEN = "inspector header"
INSPECTOR_ROW_TOKEN = "inspector row"
# The Inspector's one subject: the state it drew (`none`, `entity`, `asset`
# or `resource`) and the subject's name or entity handle (`none` when nothing).
INSPECTOR_STATE_TOKEN = "inspector state"
# The editor UI debugger: the state line every control that flips it logs
# (on, off, picking), the pin line with the element a click pinned, and the
# scripted dump's header and one row per parent container.
UI_DEBUGGER_STATE_TOKEN = "editor ui debugger"
UI_DEBUGGER_PINNED_TOKEN = "ui debugger pinned"
UI_DEBUGGER_DUMP_TOKEN = "[test] editor ui debugger"
UI_DEBUGGER_PARENT_TOKEN = "[test] ui debugger parent"
# The pin's fields in the order the shell logs them: the element's role and
# label, the shell file and line that drew it, its parent count and the helper
# that drew it.
UI_DEBUGGER_PINNED_PATTERN = log_layout.message_then_fields_pattern(
    re.escape(UI_DEBUGGER_PINNED_TOKEN),
    r'\s+role="?([a-z-]+)"?\s+label="([^"]*)"\s+file="([^"]*)"\s+line=(\d+)\s+parents=(\d+)\s+drawn_by="([a-z_]*)"',
)
# The dump's fields: whether it is on, whether it is picking, the pinned
# element and its rectangle, the selected entry, the parent count and the
# helper that drew the element.
UI_DEBUGGER_DUMP_PATTERN = log_layout.message_then_fields_pattern(
    re.escape(UI_DEBUGGER_DUMP_TOKEN),
    r'\s+enabled=(true|false)\s+picking=(true|false)\s+role="?([a-z-]+)"?\s+label="([^"]*)"\s+source="([^"]*)"\s+x=(-?[0-9.]+)\s+y=(-?[0-9.]+)\s+width=([0-9.]+)\s+height=([0-9.]+)\s+selected=(\d+)\s+parents=(\d+)\s+drawn_by="([a-z_]*)"',
)
# One dumped parent container of the pinned element: its index, role, name,
# source line, rectangle and the helper that drew it.
UI_DEBUGGER_PARENT_PATTERN = log_layout.message_then_fields_pattern(
    re.escape(UI_DEBUGGER_PARENT_TOKEN),
    r'\s+index=(\d+)\s+role="?([a-z-]+)"?\s+name="([^"]*)"\s+source="([^"]*)"\s+x=(-?[0-9.]+)\s+y=(-?[0-9.]+)\s+width=([0-9.]+)\s+height=([0-9.]+)\s+drawn_by="([a-z_]*)"',
)
ACTIVE_VIEWPORT_TOKEN = "active viewport"
CAMERA_GESTURE_TOKEN = "camera gesture applied"
CAMERA_ZOOM_TOKEN = "camera zoom"
FIELD_TOKEN = "[test] field"
ASSET_LISTING_TOKEN = "asset listing refreshed"
ASSET_SELECTED_TOKEN = "asset selected"
ASSET_DIALOG_OPENED_TOKEN = "asset dialog opened"
ASSET_DIALOG_CLOSED_TOKEN = "asset dialog closed"
ASSET_CREATE_QUEUED_TOKEN = "asset create queued"
ASSET_RENAME_QUEUED_TOKEN = "asset rename queued"
ASSET_DELETE_QUEUED_TOKEN = "asset delete queued"
ASSET_META_QUEUED_TOKEN = "asset meta queued"
ENGINE_COMMANDS_APPLIED_TOKEN = "engine commands applied"
HISTORY_PUSH_TOKEN = "history push"
HISTORY_UNDO_TOKEN = "history undo"
# An asset reference row and what it names: the Inspector logs each
# distinct row once, the applied pick or drop once, and the drop's two ends'
# rectangles once per placement.
REFERENCE_ROW_TOKEN = "inspector row kind=asset"
REFERENCE_SET_TOKEN = "asset reference set"
REFERENCE_TILE_RECT_TOKEN = "assets tile rect"
REFERENCE_ROW_RECT_TOKEN = "inspector asset row rect"
# The visible part of the Inspector's body, logged once per placement: its
# bottom edge is the splitter between the Inspector and the panel below it.
INSPECTOR_BODY_RECT_TOKEN = "inspector body rect"
# An entity reference row and what it names: the row logs each
# distinct reference once, the applied edit once, and the scene-pick arming
# once per request.
ENTITY_REFERENCE_ROW_TOKEN = "inspector row kind=entity"
ENTITY_REFERENCE_SET_TOKEN = "entity reference set"
ENTITY_REFERENCE_ROW_RECT_TOKEN = "inspector entity row rect"
HIERARCHY_ROW_RECT_TOKEN = "hierarchy row rect"
RESOURCES_DUMP_TOKEN = "[test] resources"
RESOURCE_FIELD_TOKEN = "[test] resource field"
RESOURCE_SELECTED_TOKEN = "resource selected"
SELECTION_RESTORED_TOKEN = "selection restored"
ENTITIES_DUMP_TOKEN = "[test] entities"
ENTITY_ROW_TOKEN = "[test] entity"
SHOWCASE_COMPONENT = "ShowcaseComponent"
RESOURCE_EDIT_TOKEN = "resource edit queued"
GIZMO_RESOURCE_NAME = "pill_editor_core::GizmoState"
HISTORY_REDO_TOKEN = "history redo"
ASSETS_DUMP_TOKEN = "[test] assets"
BROWSER_FOLDER_TOKEN = "browser folder"
BROWSER_DUMP_TOKEN = "[test] browser"
BROWSER_ITEM_TOKEN = "[test] browser item"
# A module's resources are listed and inspected, never written: the section
# says so once per selected asset, and a delete is refused instead of queued.
ASSET_READ_ONLY_ROW_TOKEN = "inspector row kind=asset-read-only"
ASSET_DELETE_REFUSED_TOKEN = "delete refused: a module's resources are read-only"
STANDALONE_TYPE_TOKEN = "[test] standalone type"
SYSTEMS_DUMP_TOKEN = "[test] systems"
SYSTEM_ROW_TOKEN = "[test] system"
# The icons the loaded editor modules declared, one line per declaration, and
# the icon a type resolves to. `dump icons <type>` prints the resolved line, so
# a suite proves a declared icon is the one a surface would draw.
ICONS_DUMP_TOKEN = "[test] icons"
ICON_DECLARED_TOKEN = "[test] icon declared"
ICON_RESOLVED_TOKEN = "[test] icon resolved"
# One Entities row's icon strip: the icons of every component the entity
# carries, in the order its archetype holds them.
ENTITY_ROW_ICONS_TOKEN = "entity row icons"
PAUSE_TOGGLED_TOKEN = "pause toggled"
# The game viewport holding the keyboard and mouse during a session, and the
# release that hands them back to the editor. The capture line carries how it
# started (`via=click` or `via=script`), the release line why it ended.
GAME_INPUT_CAPTURED_TOKEN = "game input captured"
GAME_INPUT_RELEASED_TOKEN = "game input released"
# The cursor the editor applied to the game view's window: its mode and whether
# it is drawn, logged when the applied cursor changes.
GAME_CURSOR_TOKEN = "game cursor"
STEP_QUEUED_TOKEN = "step queued"
SYSTEM_EDIT_QUEUED_TOKEN = "system edit queued"
CONTEXT_MENU_TOKEN = "context menu"
NEW_ENTITY_TOKEN = "new entity queued"
DELETE_ENTITY_TOKEN = "delete entity queued"
SELECTION_FOLLOWED_TOKEN = "selection followed the move"
SELECTION_FOLLOWED_CREATE_TOKEN = "selection followed the create"
SELECTION_CLEARED_TOKEN = "selection cleared with the delete"
COMMAND_FAILED_TOKEN = "command failed"
EDITOR_SETTINGS_DUMP_TOKEN = "[test] editor settings"
EDITOR_SETTINGS_APPLIED_TOKEN = "editor settings applied"
EDITOR_SETTINGS_SAVED_TOKEN = "editor settings saved"
EDITOR_SETTING_EDIT_QUEUED_TOKEN = "editor setting edit queued"
# The Editor Settings tab's live preview: the scripted line queued one, the
# executable logged the preview when it changed, and the flight tokens the
# scene viewport's RMB free-fly gesture reports.
EDITOR_SETTING_PREVIEW_QUEUED_TOKEN = "editor setting preview queued"
EDITOR_SETTING_PREVIEW_TOKEN = "editor setting preview"
CAMERA_FLIGHT_PRESS_TOKEN = "camera flight press"
CAMERA_FLIGHT_STARTED_TOKEN = "camera flight started"
CAMERA_FLIGHT_ENDED_TOKEN = "camera flight ended"
CAMERA_FLIGHT_SPEED_TOKEN = "camera flight speed"
CAMERA_FLIGHT_SPEED_SAVED_TOKEN = "camera flight speed saved"
# The editor's theme: the executable logs each
# resolution, the shell logs each install, the dump reports what the shell
# would install, and a refused or legacy layer says so. The refusal token
# stops where a `layer=` value starts inside the message, so the patterns
# that use it append that value directly; it is message text, not a formatter
# field, and is not built through `log_layout`.
EDITOR_THEME_RESOLVED_TOKEN = "theme resolved"
EDITOR_THEME_APPLIED_TOKEN = "theme applied"
EDITOR_THEME_DUMP_TOKEN = "[test] theme"
# The editor section's tokens `dump theme` reports after the theme line.
EDITOR_TOKENS_DUMP_TOKEN = "[test] editor tokens"
EDITOR_THEME_REFUSED_TOKEN = "theme refused layer="
EDITOR_THEME_LEGACY_TOKEN = "theme name"
# The fonts a theme file names: an install, a refusal.
EDITOR_FONTS_INSTALLED_TOKEN = "fonts installed"
EDITOR_FONT_REFUSED_TOKEN = "font refused"
GIZMO_SETTINGS_WRITTEN_TOKEN = "gizmo settings written"
HISTORY_TRIMMED_TOKEN = "history trimmed"
GAME_VIEW_RECT_TOKEN = "game view rect"
PANEL_ACTIVATED_TOKEN = "panel activated"
# A panel the dock did not hold yet joins the focused leaf: the scripted `panel
# <name>` command and the Window menu put a tab such as the Widgets Gallery
# there, and report this line instead of the activation one.
PANEL_DOCKED_TOKEN = "panel docked"
POPOUT_MOVED_TOKEN = "popout moved"
POPOUT_OPENED_TOKEN = "popout opened"
POPOUT_CLOSED_TOKEN = "popout closed"
POPOUT_PRESENTED_TOKEN = "popout presented"
DOCK_POPOUT_TOKEN = "egui dock popout"
SCENE_VIEW_REBOUND_TOKEN = "scene view rebound"
VIEWPORT_TOOLBAR_RECT_TOKEN = "viewport toolbar rect"
VIEWPORT_TOOLBAR_ITEM_TOKEN = "viewport toolbar item"
VIEWPORT_TOOLBAR_CLICK_TOKEN = "viewport toolbar click"
POINTER_DRAG_TOKEN = "pointer drag injected"
SCENE_GRID_TOKEN = "[test] scene grid"
RENDER_GRAPH_TOKEN = "[test] render graph"
SCENE_GRID_STATE_TOKEN = "scene grid"
GIZMOS_TOKEN = "[test] gizmos"
GIZMO_TOKEN = "[test] gizmo"
GIZMO_OVERRIDE_TOKEN = "[test] gizmo override"
# The navigation gizmo: its rectangle once per placement, one line per part, the
# request a press queued, and the camera state `dump cameras` reports.
NAVIGATION_GIZMO_TOKEN = "navigation gizmo"
NAVIGATION_ITEM_TOKEN = "navigation item"
NAVIGATION_CLICK_TOKEN = "navigation click"
NAVIGATION_SNAP_STARTED_TOKEN = "navigation snap started"
NAVIGATION_SNAP_FINISHED_TOKEN = "navigation snap finished"
NAVIGATION_PROJECTION_TOKEN = "navigation projection"
NAVIGATION_ZOOM_TOKEN = "navigation zoom"
NAVIGATION_PAN_TOKEN = "navigation pan"
CAMERAS_TOKEN = "[test] cameras"
CAMERA_TOKEN = "[test] camera"
GIZMOS_STATE_TOKEN = "gizmos"
GIZMO_TYPE_STATE_TOKEN = "gizmo type"
GIZMO_VISIBILITY_WRITTEN_TOKEN = "gizmo visibility written"
GIZMO_SELECTION_TOKEN = "gizmo selection"
HOT_PATCH_TOKEN = "[hot]"
KEY_INJECTED_TOKEN = "key injected"
TOAST_TOKEN = "toast"

# One toast line as the shell logs it, cut after the opening quote of the
# title: the level (success, info, warning or failure, a quoted string
# field), the notice id and the title the executable produced, whose own
# pattern each check appends inside the quotes. The smaller detail text is
# the line's last field, after the card's rectangle.
TOAST_PREAMBLE = log_layout.message_then_fields_pattern(re.escape(TOAST_TOKEN), r'\s+level="{}"\s+seq=\d+\s+text="')

# A whole toast line, rectangle included: the level, the id, the title and
# where the card landed, so a check can click the toast itself.
TOAST_LINE_PATTERN = (
    log_layout.message_then_fields_pattern(re.escape(TOAST_TOKEN), r'\s+level="(\w+)"\s+seq=\d+\s+text="((?:[^"\\]|\\.)*)"')
    + r"\s+x=(-?[0-9.]+)\s+y=(-?[0-9.]+)\s+width=([0-9.]+)\s+height=([0-9.]+)"
)

# The transform the gizmo drags edit; the field dump resolves the short
# name, like the native suite's dumps do.
TRANSFORM_COMPONENT = "TransformComponent"

# One live patch of a named shell function: the host's line names the
# function it replaced, the milliseconds it took and the route it took. The
# names are package-qualified, so the pattern only pins the module and the
# function and leaves the crate prefix free. This matches a block body line,
# not a prefix line, so its spaces belong to the message and it is not built
# through `log_layout`.
HOT_PATCH_LIVE_PATTERN = (
    # The shell is split into folders, so a body's path carries its module
    # chain: `...::shell::panels::entities_panel::entities_panel`.
    re.escape(HOT_PATCH_TOKEN) + r" \S*::shell::(?:\w+::)*{} LIVE \d+ ms"
)

# The rows heartbeat's runtime values, in the field order the shell logs them.
ROWS_PATTERN = (
    log_layout.message_then_fields_pattern(re.escape(EGUI_ROWS_TOKEN), r"\s+frames=(\d+)\s+entities=(\d+)\s+systems=(\d+)")
)
DOCK_DUMP_PATTERN = log_layout.message_then_fields_pattern(re.escape(EGUI_DOCK_DUMP_TOKEN), r"\s+surfaces=(\d+)")
# One leaf of the dock dump: the surface and node that hold it, the tab in
# front and every tab it holds, in draw order. A panel name can carry
# underscores (`editor_ui_debugger`, `project_settings`).
DOCK_LEAF_PATTERN = (
    log_layout.message_then_fields_pattern(re.escape(LAYOUT_LEAF_TOKEN), r"\s+surface=(\d+)\s+node=(\d+)\s+active=([a-z0-9_]*)\s+panels=([a-z0-9_,]*)")
)
# The scene view rect's runtime values, in the field order the frontend logs
# them: view, x, y, width, height, visible.
SCENE_RECT_PATTERN = (
    log_layout.message_then_fields_pattern(re.escape(SCENE_VIEW_RECT_TOKEN), r"\s+view=(\d+)\s+x=(-?\d+)\s+y=(-?\d+)\s+width=(\d+)\s+height=(\d+)")
    + r"\s+visible=(true|false)"
)
# The game view rect's runtime values, in the field order the frontend logs
# them: x, y, width, height, visible. The game window has no view index - one
# primary surface, one window.
GAME_RECT_PATTERN = (
    log_layout.message_then_fields_pattern(re.escape(GAME_VIEW_RECT_TOKEN), r"\s+x=(-?\d+)\s+y=(-?\d+)\s+width=(\d+)\s+height=(\d+)")
    + r"\s+visible=(true|false)"
)
# The viewport toolbar's runtime values, in the field order the shell logs
# them: one group's rectangle (named by its side), and one cell's - both in
# logical points, which are the physical pixels of the click injections while
# the suite runs at a scale factor of 1.
VIEWPORT_TOOLBAR_RECT_PATTERN = (
    log_layout.message_then_fields_pattern(
        re.escape(VIEWPORT_TOOLBAR_RECT_TOKEN),
        r'\s+view=(\d+)\s+group="([^"]+)"\s+x=(-?[0-9.]+)\s+y=(-?[0-9.]+)',
    )
    + r"\s+width=([0-9.]+)\s+height=([0-9.]+)"
)
VIEWPORT_TOOLBAR_ITEM_PATTERN = (
    log_layout.message_then_fields_pattern(
        re.escape(VIEWPORT_TOOLBAR_ITEM_TOKEN),
        r'\s+view=(\d+)\s+item="([^"]+)"\s+x=(-?[0-9.]+)\s+y=(-?[0-9.]+)',
    )
    + r"\s+width=([0-9.]+)\s+height=([0-9.]+)"
)
# The menu bar's runtime values, in the field order the shell logs them: the
# strip's rectangle, each title's, and each open menu entry's - all in logical
# points, the physical pixels of the click injections while the suite runs at a
# scale factor of 1. A submenu's rows name the menus that lead to them
# (`menu="file/help"`).
MENU_BAR_RECT_PATTERN = (
    log_layout.message_then_fields_pattern(re.escape(MENU_BAR_RECT_TOKEN), r"\s+x=(-?[0-9.]+)\s+y=(-?[0-9.]+)\s+width=([0-9.]+)\s+height=([0-9.]+)")
)
MENU_TITLE_RECT_PATTERN = (
    log_layout.message_then_fields_pattern(re.escape(MENU_TITLE_RECT_TOKEN), r'\s+name="([a-z]+)"\s+x=(-?[0-9.]+)\s+y=(-?[0-9.]+)')
    + r"\s+width=([0-9.]+)\s+height=([0-9.]+)"
)
MENU_ENTRY_RECT_PATTERN = (
    log_layout.message_then_fields_pattern(re.escape(MENU_ENTRY_RECT_TOKEN), r'\s+menu="([a-z/]+)"\s+label="([^"]+)"\s+x=(-?[0-9.]+)\s+y=(-?[0-9.]+)')
    + r"\s+width=([0-9.]+)\s+height=([0-9.]+)"
)
# The Inspector's runtime values: a section header's rectangle (keyed by the
# registered component type), the Add Component button's, and an addable
# entry's - all in logical points like the rest of the shell's geometry.
INSPECTOR_SECTION_RECT_PATTERN = (
    log_layout.message_then_fields_pattern(re.escape(INSPECTOR_SECTION_RECT_TOKEN), r'\s+component="([^"]+)"\s+x=(-?[0-9.]+)\s+y=(-?[0-9.]+)')
    + r"\s+width=([0-9.]+)\s+height=([0-9.]+)"
)
INSPECTOR_ADD_RECT_PATTERN = (
    log_layout.message_then_fields_pattern(re.escape(INSPECTOR_ADD_RECT_TOKEN), r"\s+x=(-?[0-9.]+)\s+y=(-?[0-9.]+)\s+width=([0-9.]+)\s+height=([0-9.]+)")
)
INSPECTOR_ADD_ENTRY_PATTERN = (
    log_layout.message_then_fields_pattern(re.escape(INSPECTOR_ADD_ENTRY_TOKEN), r'\s+component="([^"]+)"\s+x=(-?[0-9.]+)\s+y=(-?[0-9.]+)')
    + r"\s+width=([0-9.]+)\s+height=([0-9.]+)"
)
# One drawn Inspector row, in the field order the shell logs it: the row's
# kind, the component it belongs to, then whatever that kind carries (a
# field's name, widget and tooltip, a header's text, a gap's height). The
# kind logs unquoted because the shell passes it as a literal, and it sits
# inside the message before the separator; the component is the first field.
INSPECTOR_ROW_PATTERN = log_layout.message_then_fields_pattern(
    re.escape(INSPECTOR_ROW_TOKEN) + r' kind="?([a-z-]+)"?',
    r'\s+component="([^"]+)"([^\n]*)',
)
# One Inspector state line, logged once per change of subject: the state and
# the subject's name or handle.
INSPECTOR_STATE_PATTERN = log_layout.message_then_fields_pattern(
    re.escape(INSPECTOR_STATE_TOKEN),
    r'\s+state="(none|entity|asset|resource)"\s+subject="([^"]*)"',
)
# The scene grid's state, in the field order the frontend logs it: the
# switch, the cell size, and the surfaces the renderer draws it on (empty
# while it is off).
SCENE_GRID_PATTERN = (
    log_layout.message_then_fields_pattern(re.escape(SCENE_GRID_TOKEN), r"\s+enabled=(true|false)\s+cell=([0-9.]+)\s+surfaces=(\S*)")
)
# A `dump gizmos` summary: how many gizmos are registered, how many types an
# editor hides, whether the pass draws, and the surfaces that show its drawing
# (the frame's editor views, never the game's surface).
GIZMOS_PATTERN = log_layout.message_then_fields_pattern(
    re.escape(GIZMOS_TOKEN),
    r"\s+count=(\d+)\s+hidden=(\d+)\s+enabled=(true|false)\s+surfaces=(\S*)",
)
# One registered gizmo: its type, the package that declared it, when it draws,
# whether an editor hid it, how many entities it drew last frame, and which of
# its drawings is the one on screen - the declaration, an override, or both.
GIZMO_PATTERN = log_layout.message_then_fields_pattern(
    re.escape(GIZMO_TOKEN),
    r'\s+gizmo_type="?([^"\s]+)"?\s+owner="?([^"\s]+)"?\s+when=(\w+)\s+visible=(true|false)\s+drew=(\d+)\s+source="?(\w+)"?\s+source_owner="?([^"\s]*)"?',
)
# One override an editor crate registered: the type it draws for, its owner,
# whether it replaces or adds to the declared drawing, when it draws, whether
# an editor hid the type, how many entities it drew last frame, and whether an
# artifact declares that type at all. An override for an undeclared type draws
# all the same, which is why the lines stand beside the declared rows.
GIZMO_OVERRIDE_PATTERN = log_layout.message_then_fields_pattern(
    re.escape(GIZMO_OVERRIDE_TOKEN),
    r'\s+gizmo_type="?([^"\s]+)"?\s+owner="?([^"\s]+)"?\s+mode="?(replace|add)"?\s+when=(\w+)\s+visible=(true|false)\s+drew=(\d+)\s+declared=(true|false)',
)
# One navigation-gizmo part: the view it belongs to, the axis or row it is, and
# the rectangle the shell placed it in.
NAVIGATION_ITEM_PATTERN = log_layout.message_then_fields_pattern(
    re.escape(NAVIGATION_ITEM_TOKEN),
    r'\s+view=(\d+)\s+item="([^"]*)"\s+x=(-?[0-9.]+)\s+y=(-?[0-9.]+)\s+width=([0-9.]+)\s+height=([0-9.]+)',
)
# What a press on the figure queued, as the executable logs it.
NAVIGATION_CLICK_PATTERN = log_layout.message_then_fields_pattern(
    re.escape(NAVIGATION_CLICK_TOKEN), r'\s+view=(\d+)\s+request="([^"]*)"'
)
# One widgets gallery cell, in the field order the shell logs it: the widget
# and the state the cell shows, then the cell's rectangle in logical points.
WIDGETS_GALLERY_CELL_TOKEN = "widgets gallery cell"
WIDGETS_GALLERY_CELL_PATTERN = (
    log_layout.message_then_fields_pattern(
        re.escape(WIDGETS_GALLERY_CELL_TOKEN),
        r'\s+widget="([^"]+)"\s+state="([^"]+)"\s+x=(-?[0-9.]+)\s+y=(-?[0-9.]+)',
    )
    + r"\s+width=([0-9.]+)\s+height=([0-9.]+)"
)
# One scene view's camera as `dump cameras` reports it.
CAMERA_PATTERN = log_layout.message_then_fields_pattern(
    re.escape(CAMERA_TOKEN),
    r'\s+view=(\d+)\s+yaw=(-?[0-9.eE+]+)\s+pitch=(-?[0-9.eE+]+)\s+distance=(-?[0-9.eE+]+)\s+orthographic=(true|false)\s+height=(-?[0-9.eE+]+)\s+pivot_x=(-?[0-9.eE+]+)\s+pivot_y=(-?[0-9.eE+]+)\s+pivot_z=(-?[0-9.eE+]+)\s+settled=(true|false)',
)
# The passes an owner appended after a surface's rendering chain, by the surface the
# renderer drew them on: an editor's own view, or the game's surface. The list
# is empty when nothing was appended for that surface.
APPEND_PASSES_TOKEN = "append passes"
APPEND_PASSES_PATTERN = log_layout.message_then_fields_pattern(
    re.escape(APPEND_PASSES_TOKEN),
    r'\s+surface=(\d+)\s+passes="([^"]*)"',
)
# The two answers a scripted scene click can produce, as full patterns.
PICK_ENTITY_PATTERN = log_layout.message_then_fields_pattern(re.escape(SCENE_PICK_ENTITY_TOKEN), r"\s+entity=(\S+)")
PICK_NOTHING_PATTERN = re.escape(SCENE_PICK_NOTHING_TOKEN)
# How long one probe click waits for either answer. An answer arrives within a
# frame or two, so the only way to wait this long is a click the shell took
# itself - a badge, a chip or the viewport toolbar - which is a reason to try the next
# point, not to fail the step.
PICK_PROBE_TIMEOUT = 15
# The points above the scene's bottom edge the splitter hover tries, nearest
# first. The dock's grab band reaches eight points either side of the line,
# but the bottom row's tab bar takes the lower part of it, and how much depends
# on the tabs the default layout docks there.
SPLITTER_PROBE_OFFSETS = (4, 6, 8, 10, 12, 14, 16)
# How long one splitter hover waits for the resize cursor. The cursor is logged
# on the frame after the hover, so a point that stays silent this long got some
# other cursor and the next point is tried.
SPLITTER_PROBE_TIMEOUT = 3
# One row of a `dump systems`: index, name, owner, state, then the markers.
SYSTEM_ROW_PATTERN = (
    log_layout.message_then_fields_pattern(re.escape(SYSTEM_ROW_TOKEN), r'\s+index=(\d+)\s+name="([^"]+)"\s+owner="([^"]+)"\s+enabled=(true|false)')
    + r"\s+hot_patchable=(?:true|false)\s+ambiguous=(?:true|false)"
)
