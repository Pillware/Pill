//! The Editor Settings tab's shared vocabulary: the editor settings file's editable
//! keys, the rules that turn row text into JSON, and the helpers that read and
//! write the document.
//!
//! # Responsibilities
//!
//! - [`EDITOR_SETTING_FIELDS`]: the editable rows the Editor Settings tab draws, in row
//!   order. Each row names its key in the file, the label it shows, and the
//!   text a file without that key shows.
//! - [`EditorSettingsView`]: the file's values as display strings, plus the parsed
//!   icon size and the project's remembered gizmo entry. The tab seeds its
//!   buffers from this view.
//! - [`parse_editor_setting_value`], [`set_key`], [`read_document`],
//!   [`write_document`]: the text-to-JSON rule and the dotted-key document
//!   access the `SetEditorSettings` command applies.
//! - [`read_keymap_preset`]: the navigation preset the file selects, or Pill
//!   when the file says nothing usable.
//! - [`NumberSetting`]: the one parse-clamp rule for numeric settings,
//!   and the readers that apply it: [`read_gizmo_scale`],
//!   [`read_gizmo_hit_radius`], [`read_gizmo_icon_size`], [`read_fly_speed`],
//!   [`read_camera_speeds`] and [`read_camera_smoothing`].
//! - [`read_focus_game_on_play`]: whether Play brings the Game tab forward.
//! - [`read_assets_list_view`]: whether the Assets tab lists a folder in rows
//!   instead of tiles.
//! - [`StartupSettings`], [`read_startup_settings`]: the three switches
//!   the editor reads once, before its first window: continuous redraw, the
//!   UI overlay and detached view windows.
//! - [`adopt_former_file`]: carries over a settings file saved under its former
//!   name.
//! - [`reset_state_files`]: puts the settings and keybindings files aside, so
//!   the defaults apply.
//! - [`update_document`]: reads, edits and writes the document in one step, for
//!   a caller that updates only the keys it owns.
//! - [`parse_setting_color`] and [`format_setting_color`]: the
//!   `#rrggbbaa` text a colour setting stores, in lowercase, over the value
//!   field's own conversion.
//!
//! # Design
//!
//! The editor settings file is a YAML mapping with more than one writer. The
//! `SetEditorSettings` command writes the editor-wide rows, and the executable
//! writes the `gizmo` entry: the tool's choices, per project too, and the
//! hidden gizmo types. Every write therefore reads the document first and
//! changes only its own keys, so a key another writer left behind survives the
//! save.
//!
//! A row writes the text of its value. [`parse_editor_setting_value`] tries that
//! text as bare JSON first, so a number or a boolean round-trips, and stores it
//! as a string otherwise. Blank text removes the key ([`remove_key`]), which is
//! what a row's reset sends, so the key's reader goes back to its own
//! default.

// Standard library
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

// External crates
use pill_core::telemetry::telemetry_target;
use serde_json::{Map, Value};

// Current crate
use crate::camera::CameraSpeeds;
use crate::camera_smoothing::CameraSmoothing;
use crate::commands::{
    KeymapPreset, StoredProjectGizmoSettings, EDITOR_SETTINGS_FILE, KEYBINDINGS_FILE,
};
use crate::value_field::{NumberShape, ValueKind};

// =============================================================================
// Constants
// =============================================================================

/// The name [`EDITOR_SETTINGS_FILE`] had before the editor settings were called
/// that. Only [`adopt_former_file`] looks for it.
const FORMER_EDITOR_SETTINGS_FILE: &str = "preferences.yaml";

/// What [`reset_state_files`] adds to the name of a file it puts aside.
const BACKUP_FILE_SUFFIX: &str = ".bak";

/// The setting key the editor's user theme layer is named under.
///
/// The value is a `.theme`, `.yaml` or `.yml` file, either absolute or
/// relative to the editor's state directory.
pub const THEME_KEY: &str = "theme";

/// The setting key the keymap preset lives under.
pub const KEYMAP_PRESET_KEY: &str = "keymap_preset";

/// The setting key the gizmo's hit radius lives under.
pub const GIZMO_HIT_RADIUS_KEY: &str = "editor.gizmo_hit_radius";

/// The setting key the transform gizmo's scale lives under.
pub const GIZMO_SCALE_KEY: &str = "editor.gizmo_scale";

/// The gizmo scale used when the file says nothing. It draws the handles at
/// four fifths of the camera-distance fraction the executable sizes them by,
/// so they cover less of the scene.
pub const GIZMO_SCALE_DEFAULT: f32 = 0.8;

/// The range a file's gizmo scale is clamped into: a multiplier on the handle
/// length, small enough to stay grabbable with the shared hit padding and
/// large enough that the handles never cover the view.
pub const GIZMO_SCALE_RANGE: (f32, f32) = (0.5, 2.5);

/// The setting key the hidden component gizmo types live under.
///
/// The value is an array of registered component type names. A type named here
/// draws no gizmo, which is the per-type switch the Editor Settings tab offers.
pub const GIZMO_HIDDEN_TYPES_KEY: &str = "gizmo.hidden_types";

/// The hit radius used when the file says nothing: about the width the overlay
/// draws a gizmo line with.
pub const GIZMO_HIT_RADIUS_DEFAULT: f32 = 0.07;

/// The range a file's hit radius is clamped into, as a multiplier on the
/// handle length: tight enough to still mean a handle, wide enough to grab
/// from.
pub const GIZMO_HIT_RADIUS_RANGE: (f32, f32) = (0.01, 0.35);

/// The setting key the scene badges' icon size lives under.
pub const GIZMO_ICON_SIZE_KEY: &str = "editor.gizmo_icon_size";

/// The setting key that makes the editor draw every frame, instead of only
/// the frames something asks for. A profile or a suite that measures the
/// frame loop turns it on.
pub const CONTINUOUS_REDRAW_KEY: &str = "editor.continuous_redraw";

/// The setting key that decides whether the UI is drawn on an overlay
/// above the scene views. `false` draws it on the window's own surface, for a
/// machine whose compositor refuses the overlay.
pub const UI_OVERLAY_KEY: &str = "editor.ui_overlay";

/// The setting key that decides whether Play brings the Game tab forward.
pub const FOCUS_GAME_ON_PLAY_KEY: &str = "editor.focus_game_on_play";

/// The setting key that decides whether the Assets tab shows the open folder as
/// a list of rows instead of a grid of tiles. The button beside the tile size
/// slider writes it.
pub const ASSETS_LIST_VIEW_KEY: &str = "editor.assets_list_view";

/// The setting key that opens every scene and game view in a top-level
/// window of its own instead of a child window inside the dock.
pub const DETACHED_VIEWS_KEY: &str = "editor.detached_views";

/// The icon size used when the file says nothing, in points.
///
/// It matches the Editor Settings row's fallback text, so a file without the key
/// shows the size the badges are drawn with.
pub const GIZMO_ICON_SIZE_DEFAULT: f32 = 29.0;

/// The range a file's icon size is clamped into, in points: small enough to
/// stay a mark over the scene, large enough to keep it clickable.
pub const GIZMO_ICON_SIZE_RANGE: (f32, f32) = (8.0, 64.0);

/// The keymap presets the keymap row offers, in the order its dropdown lists
/// them. [`read_keymap_preset`] reads the same names.
pub const KEYMAP_PRESET_NAMES: &[&str] = &["pill", "blender", "unity", "godot", "unreal"];

/// The setting key the scene viewport's camera field of view lives under, in
/// degrees.
pub const VIEWPORT_FOV_KEY: &str = "viewport.fov";

/// The setting key the scene viewport's background colour lives under, as
/// `#rrggbbaa` text.
pub const VIEWPORT_BACKGROUND_KEY: &str = "viewport.background";

/// The setting key the scene grid's line colour lives under, as `#rrggbbaa`
/// text. An alpha of zero hides the grid.
pub const VIEWPORT_GRID_COLOUR_KEY: &str = "viewport.grid_colour";

/// The setting key the scene grid's line width lives under, in pixels.
pub const VIEWPORT_GRID_LINE_WIDTH_KEY: &str = "viewport.grid_line_width";

/// The field of view the scene camera uses when the file says nothing: the
/// camera component's own default, in degrees.
pub const VIEWPORT_FOV_DEFAULT: f32 = 60.0;

/// The range a file's viewport field of view is clamped into, in degrees.
pub const VIEWPORT_FOV_RANGE: (f32, f32) = (10.0, 120.0);

/// The background colour the scene viewport clears to when the file says
/// nothing, in linear channels: the grey `#636363ff`. A game's own background is
/// separate, so it does not follow this value.
pub const VIEWPORT_BACKGROUND_DEFAULT: [f32; 4] = [0.124_771_82, 0.124_771_82, 0.124_771_82, 1.0];

/// The grid colour the scene grid draws with when the file says nothing: the
/// renderer contract's default grid line colour.
pub const VIEWPORT_GRID_COLOUR_DEFAULT: [f32; 4] = pill_renderer_api::editor::DEFAULT_GRID_COLOUR;

/// The line width the scene grid draws with when the file says nothing: the
/// renderer contract's default, in pixels.
pub const VIEWPORT_GRID_LINE_WIDTH_DEFAULT: f32 =
    pill_renderer_api::editor::DEFAULT_GRID_LINE_WIDTH;

/// The range a file's grid line width is clamped into, in pixels: the range
/// the renderer contract draws.
pub const VIEWPORT_GRID_LINE_WIDTH_RANGE: (f32, f32) =
    pill_renderer_api::editor::GRID_LINE_WIDTH_RANGE;

/// The setting key the viewport camera's free-fly speed multiplier lives
/// under.
pub const FLY_SPEED_KEY: &str = "editor.fly_speed";

/// The fly-speed multiplier used when the file says nothing: three orbit
/// distances per second along the camera's own axes.
pub const FLY_SPEED_DEFAULT: f32 = 3.0;

/// The range a file's fly-speed multiplier is clamped into: slow enough to
/// place something precisely up close, fast enough to cross a large scene.
pub const FLY_SPEED_RANGE: (f32, f32) = (0.1, 10.0);

/// The setting key the speed multiplier of a pan lives under.
pub const PAN_SPEED_KEY: &str = "editor.pan_speed";

/// The setting key the speed multiplier of an orbit or a free-fly look lives under.
pub const ROTATION_SPEED_KEY: &str = "editor.rotate_speed";

/// The setting key the speed multiplier of a zoom or a dolly lives under.
pub const ZOOM_SPEED_KEY: &str = "editor.zoom_speed";

/// The speed multiplier of a pan when the file says nothing.
pub const PAN_SPEED_DEFAULT: f32 = 0.9;

/// The speed multiplier of an orbit or a free-fly look when the file says nothing.
pub const ROTATION_SPEED_DEFAULT: f32 = 0.7;

/// The speed multiplier of a zoom or a dolly when the file says nothing.
pub const ZOOM_SPEED_DEFAULT: f32 = 0.6;

/// The range a file's pan, turn and zoom multipliers are clamped into. It stays
/// above zero, so no value makes a gesture do nothing.
pub const GESTURE_SPEED_RANGE: (f32, f32) = (0.1, 5.0);

/// A gesture's speed multiplier, edited with a slider.
const GESTURE_SPEED: NumberShape = NumberShape::FRACTIONAL
    .with_slider(GESTURE_SPEED_RANGE.0 as f64, GESTURE_SPEED_RANGE.1 as f64)
    .with_max_decimals(2);

/// The setting key that switches the scene viewports' camera smoothing.
/// `false` makes every camera motion immediate, whatever its own time says.
pub const CAMERA_SMOOTHING_KEY: &str = "editor.camera_smoothing";

/// The setting key the smoothing time of a pan lives under, in
/// milliseconds.
pub const PAN_SMOOTHING_KEY: &str = "editor.pan_smoothing_milliseconds";

/// The setting key the smoothing time of a free-fly movement lives under, in
/// milliseconds.
pub const FLIGHT_SMOOTHING_KEY: &str = "editor.fly_smoothing_milliseconds";

/// The setting key the smoothing time of an orbit or a free-fly look lives under, in
/// milliseconds.
pub const ROTATION_SMOOTHING_KEY: &str = "editor.rotate_smoothing_milliseconds";

/// The setting key the smoothing time of a zoom or a dolly lives under, in
/// milliseconds.
pub const ZOOM_SMOOTHING_KEY: &str = "editor.zoom_smoothing_milliseconds";

/// The smoothing time of a pan when the file says nothing, in
/// milliseconds: [`crate::camera_smoothing::DEFAULT_PAN_SMOOTHING_SECONDS`].
pub const PAN_SMOOTHING_MILLISECONDS_DEFAULT: f32 = 24.0;

/// The smoothing time of a free-fly movement when the file says nothing, in
/// milliseconds: [`crate::camera_smoothing::DEFAULT_FLIGHT_SMOOTHING_SECONDS`].
pub const FLIGHT_SMOOTHING_MILLISECONDS_DEFAULT: f32 = 64.0;

/// The smoothing time of an orbit or a free-fly look when the file says nothing, in
/// milliseconds: [`crate::camera_smoothing::DEFAULT_ROTATION_SMOOTHING_SECONDS`].
pub const ROTATION_SMOOTHING_MILLISECONDS_DEFAULT: f32 = 20.0;

/// The smoothing time of a zoom or a dolly when the file says nothing, in
/// milliseconds: [`crate::camera_smoothing::DEFAULT_ZOOM_SMOOTHING_SECONDS`].
pub const ZOOM_SMOOTHING_MILLISECONDS_DEFAULT: f32 = 32.0;

/// The range a file's smoothing times are clamped into, in milliseconds. Zero
/// makes that motion immediate, and at the upper end a motion takes about a
/// second to come to rest.
pub const CAMERA_SMOOTHING_MILLISECONDS_RANGE: (f32, f32) = (0.0, 300.0);

/// A smoothing time, edited with a slider in whole milliseconds.
const SMOOTHING_MILLISECONDS: NumberShape = NumberShape::WHOLE.with_slider(
    CAMERA_SMOOTHING_MILLISECONDS_RANGE.0 as f64,
    CAMERA_SMOOTHING_MILLISECONDS_RANGE.1 as f64,
);

/// A number that cannot go below zero, edited with fractional steps.
const NON_NEGATIVE_FRACTIONAL: NumberShape = NumberShape::FRACTIONAL.with_bounds(Some(0.0), None);

/// A whole number of at least one.
const POSITIVE_WHOLE: NumberShape = NumberShape::WHOLE.with_bounds(Some(1.0), None);

/// The editable rows, in the order the tab draws them.
pub const EDITOR_SETTING_FIELDS: [EditorSettingField; 26] = [
    EditorSettingField {
        key: KEYMAP_PRESET_KEY,
        label: "keymap preset",
        needs_restart: false,
        fallback: "pill",
        kind: ValueKind::Choice(KEYMAP_PRESET_NAMES),
    },
    EditorSettingField {
        key: crate::previews::RENDER_PREVIEWS_KEY,
        label: "render asset previews",
        needs_restart: false,
        fallback: "true",
        kind: ValueKind::Bool,
    },
    EditorSettingField {
        key: FOCUS_GAME_ON_PLAY_KEY,
        label: "focus game on play",
        needs_restart: false,
        fallback: "true",
        kind: ValueKind::Bool,
    },
    EditorSettingField {
        key: ASSETS_LIST_VIEW_KEY,
        label: "show assets as list",
        needs_restart: false,
        fallback: "false",
        kind: ValueKind::Bool,
    },
    EditorSettingField {
        key: GIZMO_HIT_RADIUS_KEY,
        label: "gizmo hit radius",
        needs_restart: false,
        fallback: "0.07",
        kind: ValueKind::Number(
            NumberShape::FRACTIONAL
                .with_slider(
                    GIZMO_HIT_RADIUS_RANGE.0 as f64,
                    GIZMO_HIT_RADIUS_RANGE.1 as f64,
                )
                .with_max_decimals(2),
        ),
    },
    EditorSettingField {
        key: GIZMO_SCALE_KEY,
        label: "gizmo scale",
        needs_restart: false,
        fallback: "0.8",
        kind: ValueKind::Number(
            NumberShape::FRACTIONAL
                .with_slider(GIZMO_SCALE_RANGE.0 as f64, GIZMO_SCALE_RANGE.1 as f64)
                .with_max_decimals(2),
        ),
    },
    EditorSettingField {
        key: GIZMO_ICON_SIZE_KEY,
        label: "gizmo icon size",
        needs_restart: false,
        // The fallback repeats `GIZMO_ICON_SIZE_DEFAULT`, so a file without the
        // key shows the size the badges are drawn with.
        fallback: "29",
        kind: ValueKind::Number(NumberShape::WHOLE.with_slider(
            GIZMO_ICON_SIZE_RANGE.0 as f64,
            GIZMO_ICON_SIZE_RANGE.1 as f64,
        )),
    },
    EditorSettingField {
        key: FLY_SPEED_KEY,
        label: "fly speed",
        needs_restart: false,
        // The fallback repeats `FLY_SPEED_DEFAULT`, so a file without the key
        // shows the multiplier the flight starts with.
        fallback: "3",
        kind: ValueKind::Number(
            NumberShape::FRACTIONAL
                .with_slider(FLY_SPEED_RANGE.0 as f64, FLY_SPEED_RANGE.1 as f64)
                .with_max_decimals(2),
        ),
    },
    EditorSettingField {
        key: PAN_SPEED_KEY,
        label: "pan speed",
        needs_restart: false,
        fallback: "0.9",
        kind: ValueKind::Number(GESTURE_SPEED),
    },
    EditorSettingField {
        key: ROTATION_SPEED_KEY,
        label: "rotate speed",
        needs_restart: false,
        fallback: "0.7",
        kind: ValueKind::Number(GESTURE_SPEED),
    },
    EditorSettingField {
        key: ZOOM_SPEED_KEY,
        label: "zoom speed",
        needs_restart: false,
        fallback: "0.6",
        kind: ValueKind::Number(GESTURE_SPEED),
    },
    EditorSettingField {
        key: CAMERA_SMOOTHING_KEY,
        label: "camera smoothing",
        needs_restart: false,
        fallback: "true",
        kind: ValueKind::Bool,
    },
    EditorSettingField {
        key: PAN_SMOOTHING_KEY,
        label: "pan smoothing ms",
        needs_restart: false,
        fallback: "24",
        kind: ValueKind::Number(SMOOTHING_MILLISECONDS),
    },
    EditorSettingField {
        key: FLIGHT_SMOOTHING_KEY,
        label: "fly smoothing ms",
        needs_restart: false,
        fallback: "64",
        kind: ValueKind::Number(SMOOTHING_MILLISECONDS),
    },
    EditorSettingField {
        key: ROTATION_SMOOTHING_KEY,
        label: "rotate smoothing ms",
        needs_restart: false,
        fallback: "20",
        kind: ValueKind::Number(SMOOTHING_MILLISECONDS),
    },
    EditorSettingField {
        key: ZOOM_SMOOTHING_KEY,
        label: "zoom smoothing ms",
        needs_restart: false,
        fallback: "32",
        kind: ValueKind::Number(SMOOTHING_MILLISECONDS),
    },
    EditorSettingField {
        key: "code_editor_command",
        label: "code editor command",
        needs_restart: false,
        fallback: "",
        kind: ValueKind::Text,
    },
    EditorSettingField {
        key: "snapping_steps.translation",
        label: "snap translate step",
        needs_restart: false,
        fallback: "0.5",
        kind: ValueKind::Number(NON_NEGATIVE_FRACTIONAL),
    },
    EditorSettingField {
        key: "snapping_steps.rotation_degrees",
        label: "snap rotate degrees",
        needs_restart: false,
        fallback: "15",
        kind: ValueKind::Number(NumberShape::FRACTIONAL.with_bounds(Some(0.0), Some(360.0))),
    },
    EditorSettingField {
        key: "snapping_steps.scale",
        label: "snap scale step",
        needs_restart: false,
        fallback: "0.1",
        kind: ValueKind::Number(NON_NEGATIVE_FRACTIONAL),
    },
    EditorSettingField {
        key: "history_step_cap",
        label: "undo step cap",
        needs_restart: false,
        // The history's own defaults, so a file without the key shows the
        // limit in force.
        fallback: "500",
        kind: ValueKind::Number(POSITIVE_WHOLE),
    },
    EditorSettingField {
        key: "history_memory_budget_mb",
        label: "undo memory MB",
        needs_restart: false,
        fallback: "256",
        kind: ValueKind::Number(POSITIVE_WHOLE),
    },
    EditorSettingField {
        key: THEME_KEY,
        label: "theme file",
        needs_restart: false,
        fallback: "",
        kind: ValueKind::Text,
    },
    // The three switches below are read once, before the first window, so a
    // change takes effect at the next start.
    EditorSettingField {
        key: CONTINUOUS_REDRAW_KEY,
        label: "continuous redraw",
        needs_restart: true,
        fallback: "false",
        kind: ValueKind::Bool,
    },
    EditorSettingField {
        key: UI_OVERLAY_KEY,
        label: "UI overlay",
        needs_restart: true,
        fallback: "true",
        kind: ValueKind::Bool,
    },
    EditorSettingField {
        key: DETACHED_VIEWS_KEY,
        label: "detached views",
        needs_restart: true,
        fallback: "false",
        kind: ValueKind::Bool,
    },
];

// =============================================================================
// Types
// =============================================================================

/// One clamped numeric setting: its key, the default a missing key keeps,
/// and the range a file's value is clamped into.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NumberSetting {
    /// The editor setting's dotted key.
    pub key: &'static str,
    /// The value a missing or unusable key keeps.
    pub default: f32,
    /// The inclusive range a file's value is clamped into.
    pub range: (f32, f32),
}

impl NumberSetting {
    /// Reads the key as a finite number, falling back to the default and
    /// clamping the result into the range.
    pub fn read(&self, document: &Map<String, Value>) -> f32 {
        let parsed_number = match lookup(document, self.key) {
            Some(Value::Number(number)) => number.as_f64().map(|number| number as f32),
            Some(Value::String(text)) => text.trim().parse::<f32>().ok(),
            _ => None,
        };
        parsed_number
            .filter(|number| number.is_finite())
            .unwrap_or(self.default)
            .clamp(self.range.0, self.range.1)
    }
}

/// The gizmo hit radius setting.
pub const GIZMO_HIT_RADIUS_EDITOR_SETTING: NumberSetting = NumberSetting {
    key: GIZMO_HIT_RADIUS_KEY,
    default: GIZMO_HIT_RADIUS_DEFAULT,
    range: GIZMO_HIT_RADIUS_RANGE,
};

/// The gizmo scale setting.
pub const GIZMO_SCALE_EDITOR_SETTING: NumberSetting = NumberSetting {
    key: GIZMO_SCALE_KEY,
    default: GIZMO_SCALE_DEFAULT,
    range: GIZMO_SCALE_RANGE,
};

/// The scene badge icon size setting.
pub const GIZMO_ICON_SIZE_EDITOR_SETTING: NumberSetting = NumberSetting {
    key: GIZMO_ICON_SIZE_KEY,
    default: GIZMO_ICON_SIZE_DEFAULT,
    range: GIZMO_ICON_SIZE_RANGE,
};

/// The viewport camera's free-fly speed setting.
pub const FLY_SPEED_EDITOR_SETTING: NumberSetting = NumberSetting {
    key: FLY_SPEED_KEY,
    default: FLY_SPEED_DEFAULT,
    range: FLY_SPEED_RANGE,
};

/// The speed setting of a pan.
pub const PAN_SPEED_EDITOR_SETTING: NumberSetting = NumberSetting {
    key: PAN_SPEED_KEY,
    default: PAN_SPEED_DEFAULT,
    range: GESTURE_SPEED_RANGE,
};

/// The speed setting of an orbit or a free-fly look.
pub const ROTATION_SPEED_EDITOR_SETTING: NumberSetting = NumberSetting {
    key: ROTATION_SPEED_KEY,
    default: ROTATION_SPEED_DEFAULT,
    range: GESTURE_SPEED_RANGE,
};

/// The speed setting of a zoom or a dolly.
pub const ZOOM_SPEED_EDITOR_SETTING: NumberSetting = NumberSetting {
    key: ZOOM_SPEED_KEY,
    default: ZOOM_SPEED_DEFAULT,
    range: GESTURE_SPEED_RANGE,
};

/// The smoothing time setting of a pan.
pub const PAN_SMOOTHING_EDITOR_SETTING: NumberSetting = NumberSetting {
    key: PAN_SMOOTHING_KEY,
    default: PAN_SMOOTHING_MILLISECONDS_DEFAULT,
    range: CAMERA_SMOOTHING_MILLISECONDS_RANGE,
};

/// The smoothing time setting of a free-fly movement.
pub const FLIGHT_SMOOTHING_EDITOR_SETTING: NumberSetting = NumberSetting {
    key: FLIGHT_SMOOTHING_KEY,
    default: FLIGHT_SMOOTHING_MILLISECONDS_DEFAULT,
    range: CAMERA_SMOOTHING_MILLISECONDS_RANGE,
};

/// The smoothing time setting of an orbit or a free-fly look.
pub const ROTATION_SMOOTHING_EDITOR_SETTING: NumberSetting = NumberSetting {
    key: ROTATION_SMOOTHING_KEY,
    default: ROTATION_SMOOTHING_MILLISECONDS_DEFAULT,
    range: CAMERA_SMOOTHING_MILLISECONDS_RANGE,
};

/// The smoothing time setting of a zoom or a dolly.
pub const ZOOM_SMOOTHING_EDITOR_SETTING: NumberSetting = NumberSetting {
    key: ZOOM_SMOOTHING_KEY,
    default: ZOOM_SMOOTHING_MILLISECONDS_DEFAULT,
    range: CAMERA_SMOOTHING_MILLISECONDS_RANGE,
};

/// One editable setting: the document key, the row's label, the text a
/// file without the key shows and the kind of value it holds.
pub struct EditorSettingField {
    /// The file's key; a dot nests into an object.
    pub key: &'static str,
    /// The label the row shows.
    pub label: &'static str,
    /// Whether a change takes effect only at the editor's next start; the row
    /// then carries a `Restart` tag.
    pub needs_restart: bool,
    /// The text the row shows when the file has no value for the key, which is
    /// the value the key's reader falls back to.
    pub fallback: &'static str,
    /// The kind of value the key holds, which picks the row's control.
    pub kind: ValueKind,
}

/// The file's values as the tab shows them.
///
/// It holds one display string per editable key, the parsed icon size the
/// badges are drawn with, and the project's remembered gizmo entry.
#[derive(Clone, Debug, PartialEq)]
pub struct EditorSettingsView {
    /// One display string per editable field, keyed like the fields. It is
    /// the file's value, without any live preview.
    pub row_text_by_key: BTreeMap<String, String>,
    /// The editable keys the file holds a value for. A key outside it shows
    /// its field's fallback, and its row has nothing to reset.
    pub stored_keys: BTreeSet<String>,
    /// The scene badges' icon size, in points. The shell draws with the number
    /// rather than with the row's text, and the number follows a live preview.
    pub gizmo_icon_size: f32,
    /// Whether the Assets tab shows the open folder as a list of rows instead
    /// of a grid of tiles.
    pub assets_list_view: bool,
    /// The project key the per-project entry is remembered under.
    pub project_name: Option<String>,
    /// The project's remembered gizmo entry, as the file holds it. A file with
    /// no entry for this project leaves it at the defaults.
    pub project_gizmo_settings: StoredProjectGizmoSettings,
    /// Whether the file carries the project's entry at all.
    pub project_remembered: bool,
}

impl Default for EditorSettingsView {
    fn default() -> Self {
        Self {
            row_text_by_key: BTreeMap::new(),
            stored_keys: BTreeSet::new(),
            gizmo_icon_size: GIZMO_ICON_SIZE_DEFAULT,
            assets_list_view: false,
            project_name: None,
            project_gizmo_settings: StoredProjectGizmoSettings::default(),
            project_remembered: false,
        }
    }
}

impl EditorSettingsView {
    /// Builds the view from one parsed document.
    ///
    /// `project_name` names the per-project entry to read from
    /// `gizmo.projects`. A name the file does not hold leaves
    /// `project_gizmo_settings` at its defaults and `project_remembered`
    /// false.
    pub fn from_document(document: &Map<String, Value>, project_name: Option<&str>) -> Self {
        // Step 1: read the editable rows' texts and which keys are stored.
        let row_text_by_key = collect_row_texts(document);
        let stored_keys = collect_stored_keys(document);
        // Step 2: the project's own entry, when the file holds one.
        let project_entry = project_name.and_then(|name| {
            let projects = lookup(document, "gizmo.projects")?.as_object()?;
            projects.get(name)
        });
        let project_gizmo_settings = project_entry
            .and_then(|entry| serde_json::from_value(entry.clone()).ok())
            .unwrap_or_default();
        Self {
            row_text_by_key,
            stored_keys,
            gizmo_icon_size: read_gizmo_icon_size(document),
            assets_list_view: read_assets_list_view(document),
            project_name: project_name.map(str::to_string),
            project_gizmo_settings,
            project_remembered: project_entry.is_some(),
        }
    }

    /// Builds the view from the effective document (the file document with
    /// any live preview over it) and the file's own document.
    ///
    /// The row texts and `stored_keys` come from the file's own document. A
    /// row draws its own running edit over the stored text and writes only a
    /// text that differs from it, so a preview reported as the stored text
    /// would make the release of a drag write nothing.
    pub fn from_effective_and_stored_documents(
        effective_document: &Map<String, Value>,
        stored_document: &Map<String, Value>,
        project_name: Option<&str>,
    ) -> Self {
        let mut view = Self::from_document(effective_document, project_name);
        view.row_text_by_key = collect_row_texts(stored_document);
        view.stored_keys = collect_stored_keys(stored_document);
        view
    }
}

/// Returns one display text per editable row: the value `document` holds, or
/// the row's fallback when it holds none.
fn collect_row_texts(document: &Map<String, Value>) -> BTreeMap<String, String> {
    EDITOR_SETTING_FIELDS
        .iter()
        .map(|field| {
            let row_text = lookup(document, field.key)
                .map(format_json_value)
                .unwrap_or_else(|| field.fallback.to_string());
            (field.key.to_string(), row_text)
        })
        .collect()
}

/// Returns the editable keys `document` holds a value for.
fn collect_stored_keys(document: &Map<String, Value>) -> BTreeSet<String> {
    EDITOR_SETTING_FIELDS
        .iter()
        .filter(|field| lookup(document, field.key).is_some())
        .map(|field| field.key.to_string())
        .collect()
}

impl EditorSettingsView {
    /// Returns whether the file holds a value for `key`.
    pub fn is_stored(&self, key: &str) -> bool {
        self.stored_keys.contains(key)
    }

    /// Returns one row's display text, or an empty string when the table has
    /// no such row.
    pub fn find_row_text(&self, key: &str) -> &str {
        self.row_text_by_key
            .get(key)
            .map(String::as_str)
            .unwrap_or("")
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the keymap preset the file selects.
///
/// A key that is absent, blank or unknown selects the default, Pill. The
/// viewport navigation chords are resolved from the result.
pub fn read_keymap_preset(document: &Map<String, Value>) -> KeymapPreset {
    let Some(Value::String(preset_name)) = lookup(document, KEYMAP_PRESET_KEY) else {
        return KeymapPreset::default();
    };
    match preset_name.trim().to_ascii_lowercase().as_str() {
        "pill" => KeymapPreset::Pill,
        "blender" => KeymapPreset::Blender,
        "unity" => KeymapPreset::Unity,
        "godot" => KeymapPreset::Godot,
        "unreal" => KeymapPreset::Unreal,
        _ => KeymapPreset::default(),
    }
}

/// Returns the transform gizmo's scale the file asks for, as a multiplier on
/// the handle length.
///
/// The handles the renderer draws, the grab point a press projects and the
/// hover test's radius all follow this one number. A missing, blank or
/// unparsable value keeps the default, and a value outside
/// [`GIZMO_SCALE_RANGE`] is clamped: a zero or negative scale would draw
/// nothing to grab.
pub fn read_gizmo_scale(document: &Map<String, Value>) -> f32 {
    GIZMO_SCALE_EDITOR_SETTING.read(document)
}

/// Returns the gizmo handle's hit radius the file asks for, as a multiplier on
/// the handle length.
///
/// The hover test and the press both read this one number, so a handle that
/// highlights under the pointer is a handle a press grabs. A missing, blank or
/// unparsable value keeps the default, and a value outside
/// [`GIZMO_HIT_RADIUS_RANGE`] is clamped: a zero radius would make the gizmo
/// ungrabbable.
pub fn read_gizmo_hit_radius(document: &Map<String, Value>) -> f32 {
    GIZMO_HIT_RADIUS_EDITOR_SETTING.read(document)
}

/// Returns the component gizmo types the file hides.
///
/// The value under [`GIZMO_HIDDEN_TYPES_KEY`] is an array of registered
/// component type names. Entries that are not strings are skipped, and a key
/// holding something other than an array hides nothing: a file the editor
/// cannot read that way leaves every gizmo drawing.
pub fn read_hidden_gizmo_types(document: &Map<String, Value>) -> Vec<String> {
    let Some(Value::Array(hidden_type_entries)) = lookup(document, GIZMO_HIDDEN_TYPES_KEY) else {
        return Vec::new();
    };
    hidden_type_entries
        .iter()
        .filter_map(|entry| entry.as_str())
        .map(str::to_string)
        .collect()
}

/// Returns the scene badges' icon size the file asks for, in points.
///
/// The mark and the rectangle that picks it both scale with this one number.
/// A missing, blank or unparsable value keeps the default, and a value outside
/// [`GIZMO_ICON_SIZE_RANGE`] is clamped: a zero or negative size would draw
/// nothing to click on.
pub fn read_gizmo_icon_size(document: &Map<String, Value>) -> f32 {
    GIZMO_ICON_SIZE_EDITOR_SETTING.read(document)
}

/// Returns the viewport camera's free-fly speed multiplier the file asks for.
///
/// A missing, blank or unparsable value keeps the default, and a value outside
/// [`FLY_SPEED_RANGE`] is clamped.
pub fn read_fly_speed(document: &Map<String, Value>) -> f32 {
    FLY_SPEED_EDITOR_SETTING.read(document)
}

/// Returns the speed multipliers of a pan, a turn and a zoom the file asks for.
///
/// A missing, blank or unparsable value keeps the default, and a value outside
/// [`GESTURE_SPEED_RANGE`] is clamped.
pub fn read_camera_speeds(document: &Map<String, Value>) -> CameraSpeeds {
    CameraSpeeds {
        pan_speed: PAN_SPEED_EDITOR_SETTING.read(document),
        rotation_speed: ROTATION_SPEED_EDITOR_SETTING.read(document),
        zoom_speed: ZOOM_SPEED_EDITOR_SETTING.read(document),
    }
}

/// Returns whether Play brings the Game tab forward. A missing value, or one
/// that is not a flag, reads as `true`.
pub fn read_focus_game_on_play(document: &Map<String, Value>) -> bool {
    read_boolean(document, FOCUS_GAME_ON_PLAY_KEY).unwrap_or(true)
}

/// Returns whether the Assets tab lists the open folder in rows. A missing
/// value, or one that is not a flag, reads as `false`: the grid of tiles.
pub fn read_assets_list_view(document: &Map<String, Value>) -> bool {
    read_boolean(document, ASSETS_LIST_VIEW_KEY).unwrap_or(false)
}

/// Returns how long each kind of camera motion eases for.
///
/// A file that switches [`CAMERA_SMOOTHING_KEY`] off gives
/// [`CameraSmoothing::OFF`]. Otherwise each time comes from its own key: a
/// missing or unusable value keeps the default, and a value outside
/// [`CAMERA_SMOOTHING_MILLISECONDS_RANGE`] is clamped.
pub fn read_camera_smoothing(document: &Map<String, Value>) -> CameraSmoothing {
    if !read_boolean(document, CAMERA_SMOOTHING_KEY).unwrap_or(true) {
        return CameraSmoothing::OFF;
    }
    let read_seconds = |editor_setting: NumberSetting| editor_setting.read(document) / 1000.0;
    CameraSmoothing {
        pan_seconds: read_seconds(PAN_SMOOTHING_EDITOR_SETTING),
        flight_seconds: read_seconds(FLIGHT_SMOOTHING_EDITOR_SETTING),
        rotation_seconds: read_seconds(ROTATION_SMOOTHING_EDITOR_SETTING),
        zoom_seconds: read_seconds(ZOOM_SMOOTHING_EDITOR_SETTING),
    }
}

/// Formats a fly-speed multiplier as the text the editor settings file stores:
/// rounded to the row's two decimals, without a trailing `.0`.
pub fn format_fly_speed(fly_speed: f32) -> String {
    format!("{}", (fly_speed * 100.0).round() / 100.0)
}

/// The switches the editor reads once, before its first window.
///
/// Each one decides how a window is built or how the frame loop runs, so
/// a change to the file takes effect at the next start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartupSettings {
    /// Whether every frame is drawn ([`CONTINUOUS_REDRAW_KEY`]).
    pub is_continuous_redraw_enabled: bool,
    /// Whether the UI is drawn on an overlay above the scene views
    /// ([`UI_OVERLAY_KEY`]).
    pub is_ui_overlay_enabled: bool,
    /// Whether every view opens in a top-level window of its own
    /// ([`DETACHED_VIEWS_KEY`]).
    pub should_detach_views: bool,
}

impl Default for StartupSettings {
    fn default() -> Self {
        Self {
            is_continuous_redraw_enabled: false,
            is_ui_overlay_enabled: true,
            should_detach_views: false,
        }
    }
}

impl StartupSettings {
    /// Reads the three switches from one parsed document. A missing key, or
    /// one that is not a flag, keeps its default.
    pub fn from_document(document: &Map<String, Value>) -> Self {
        let defaults = Self::default();
        Self {
            is_continuous_redraw_enabled: read_boolean(document, CONTINUOUS_REDRAW_KEY)
                .unwrap_or(defaults.is_continuous_redraw_enabled),
            is_ui_overlay_enabled: read_boolean(document, UI_OVERLAY_KEY)
                .unwrap_or(defaults.is_ui_overlay_enabled),
            should_detach_views: read_boolean(document, DETACHED_VIEWS_KEY)
                .unwrap_or(defaults.should_detach_views),
        }
    }
}

/// Renames a settings file left under its former name to [`EDITOR_SETTINGS_FILE`],
/// so an editor from before the rename hands its values on.
///
/// Does nothing when there is no such file, or when the current file exists:
/// the current one always wins. Call it once, before the first read. A rename
/// that fails is logged and leaves the former file as it was, and the editor
/// starts with the defaults.
pub fn adopt_former_file(layout_directory: &Path) {
    let former_file_path = layout_directory.join(FORMER_EDITOR_SETTINGS_FILE);
    let editor_settings_path = layout_directory.join(EDITOR_SETTINGS_FILE);
    if editor_settings_path.exists() || !former_file_path.is_file() {
        return;
    }
    match std::fs::rename(&former_file_path, &editor_settings_path) {
        Ok(()) => pill_core::debug!(
            target: telemetry_target::EDITOR,
            from = %former_file_path.display(),
            to = %editor_settings_path.display(),
            "editor settings file renamed"
        ),
        Err(error) => pill_core::warn!(
            target: telemetry_target::EDITOR,
            path = %former_file_path.display(),
            error = %error,
            "editor settings file rename failed"
        ),
    }
}

/// Puts the editor settings file and the keybindings file aside, so every
/// setting and shortcut is at its default. Returns how many files it moved.
///
/// Each file is renamed with [`BACKUP_FILE_SUFFIX`] added to its name, which
/// replaces the copy an earlier reset left. A file that does not exist is
/// skipped. A settings file still under its former name goes too, or
/// [`adopt_former_file`] would bring its values back at the next start.
///
/// # Errors
///
/// Returns a message naming the file when a rename fails. The files before it
/// have been moved by then.
pub fn reset_state_files(layout_directory: &Path) -> Result<usize, String> {
    let mut moved_file_count = 0;
    for file_name in [
        EDITOR_SETTINGS_FILE,
        KEYBINDINGS_FILE,
        FORMER_EDITOR_SETTINGS_FILE,
    ] {
        let file_path = layout_directory.join(file_name);
        let backup_file_path = layout_directory.join(format!("{file_name}{BACKUP_FILE_SUFFIX}"));
        match std::fs::rename(&file_path, &backup_file_path) {
            Ok(()) => moved_file_count += 1,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("cannot put {file_name} aside: {error}")),
        }
    }
    Ok(moved_file_count)
}

/// Reads the switches the editor starts with from the editor settings file in
/// `layout_directory`.
///
/// A missing file gives the defaults. So does one that does not read, which
/// the editor reports once its settings watch reads the same file.
pub fn read_startup_settings(layout_directory: &Path) -> StartupSettings {
    read_document(layout_directory)
        .map(|document| StartupSettings::from_document(&document))
        .unwrap_or_default()
}

/// Reads `key` as a flag: a boolean, the number `1` or `0`, or one of the
/// texts `true`, `false`, `1` and `0` (letter case and surrounding spaces are
/// ignored). Returns `None` for a missing key or any other value.
fn read_boolean(document: &Map<String, Value>, key: &str) -> Option<bool> {
    match lookup(document, key)? {
        Value::Bool(enabled) => Some(*enabled),
        Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        },
        Value::Number(number) => match number.as_i64()? {
            1 => Some(true),
            0 => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// Follows a dotted key through the document.
///
/// Returns `None` when a segment is absent, or when a segment before the last
/// one holds something other than a JSON object.
pub fn lookup<'a>(document: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    let mut segments = key.split('.').peekable();
    let mut current_object = document;
    while let Some(segment) = segments.next() {
        let segment_value = current_object.get(segment)?;
        if segments.peek().is_none() {
            return Some(segment_value);
        }
        current_object = segment_value.as_object()?;
    }
    None
}

/// Returns one JSON value as the tab's text: a string verbatim, and anything
/// else as compact JSON.
fn format_json_value(json_value: &Value) -> String {
    match json_value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Parses one row's text into JSON.
///
/// The trimmed text is tried as bare JSON first, so a number, a boolean or an
/// array round-trips. When that fails, the text is quoted and parsed as a JSON
/// string. Text that still does not parse (it holds an unescaped quote, for
/// example) is returned as plain text.
pub fn parse_editor_setting_value(text: &str) -> Value {
    let trimmed = text.trim();
    serde_json::from_str::<Value>(trimmed)
        .or_else(|_| serde_json::from_str::<Value>(&format!("\"{trimmed}\"")))
        .unwrap_or_else(|_| Value::String(trimmed.to_string()))
}

/// Sets one dotted key, creating intermediate objects on the way.
///
/// # Errors
///
/// Returns a message when the key is empty, or when a segment on the way is
/// present and holds something other than an object.
pub fn set_key(
    document: &mut Map<String, Value>,
    key: &str,
    json_value: Value,
) -> Result<(), String> {
    // Step 1: refuse a key with nothing in it.
    if key.is_empty() {
        return Err(format!("`{key}` is empty"));
    }
    let segments: Vec<&str> = key.split('.').collect();
    let Some((last_segment, parent_segments)) = segments.split_last() else {
        return Err(format!("`{key}` is empty"));
    };
    // Step 2: follow the parent segments, creating each object that is missing.
    let mut current_object = document;
    for segment in parent_segments {
        let intermediate_object = current_object
            .entry(segment.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        current_object = intermediate_object
            .as_object_mut()
            .ok_or_else(|| format!("`{segment}` in `{key}` is not an object"))?;
    }
    // Step 3: write the value under the last segment.
    current_object.insert(last_segment.to_string(), json_value);
    Ok(())
}

/// Parses the `#rrggbbaa` text a colour setting stores into linear colour
/// channels. The code may start with `#` and may use either case; anything
/// that is not eight hex digits gives `None`.
pub fn parse_setting_color(text: &str) -> Option<[f32; 4]> {
    let digits = text.trim().trim_start_matches('#');
    if digits.len() != 8 {
        return None;
    }
    crate::value_field::read_color_hex_digits(digits, &[0.0; 4])
}

/// Formats linear colour channels as the `#rrggbbaa` text a colour setting
/// stores, in lowercase, through the colour field's own formatter.
pub fn format_setting_color(channels: &[f32; 4]) -> String {
    format!(
        "#{}",
        crate::value_field::format_color_hex(channels, 4).to_ascii_lowercase()
    )
}

/// Removes one dotted key, and then every parent object the removal left
/// empty. A key that is not there leaves the document as it was.
pub fn remove_key(document: &mut Map<String, Value>, key: &str) {
    match key.split_once('.') {
        None => {
            document.remove(key);
        }
        Some((parent, rest)) => {
            let Some(Value::Object(parent_object)) = document.get_mut(parent) else {
                return;
            };
            remove_key(parent_object, rest);
            if parent_object.is_empty() {
                document.remove(parent);
            }
        }
    }
}

/// Returns a copy of `file_document` with the preview `(key, text)` pairs
/// applied the way a save applies them.
///
/// Blank text removes the key, any other text is parsed as a value and written
/// at its dotted key, and the file document itself is left untouched. A pair
/// whose key cannot be written is skipped, so one bad preview cannot drop the
/// file's values.
pub fn merge_editor_setting_previews(
    file_document: &Map<String, Value>,
    previews: &BTreeMap<String, String>,
) -> Map<String, Value> {
    let mut overlaid_document = file_document.clone();
    for (key, text) in previews {
        if text.trim().is_empty() {
            remove_key(&mut overlaid_document, key);
            continue;
        }
        let _ = set_key(
            &mut overlaid_document,
            key,
            parse_editor_setting_value(text),
        );
    }
    overlaid_document
}

/// Reads the editor settings document a write will modify.
///
/// A missing file is an empty document, so the first save creates it. A file
/// that exists and cannot be read or parsed is an error instead. Reading it as
/// empty would let the next save write a file holding only the keys it set,
/// erasing every unrelated setting.
///
/// # Errors
///
/// Returns a message naming the file when it cannot be read, is not YAML, or is
/// not a YAML mapping.
pub fn read_document(layout_directory: &Path) -> Result<Map<String, Value>, String> {
    let editor_settings_path = layout_directory.join(EDITOR_SETTINGS_FILE);
    match crate::editor_files::read_yaml::<Value>(&editor_settings_path) {
        Ok(Some(Value::Object(document))) => Ok(document),
        Ok(Some(_)) => Err(format!("{EDITOR_SETTINGS_FILE} is not a YAML mapping")),
        Ok(None) => Ok(Map::new()),
        Err(error) => Err(error.message()),
    }
}

/// Parses an editor settings file's text into its document.
///
/// # Errors
///
/// Returns a message naming the file when the text is not YAML or is not a YAML
/// mapping.
pub fn parse_document(text: &str) -> Result<Map<String, Value>, String> {
    let parsed_document: Value = crate::editor_files::parse_yaml(text.as_bytes())
        .map_err(|message| format!("{EDITOR_SETTINGS_FILE} is {message}"))?;
    match parsed_document {
        Value::Object(document) => Ok(document),
        _ => Err(format!("{EDITOR_SETTINGS_FILE} is not a YAML mapping")),
    }
}

/// Writes the document the way the editor writes its state files. The text
/// goes into a temporary file beside the target, and a rename replaces the
/// target with it. A missing directory is created first.
///
/// # Errors
///
/// Returns a message when the document cannot be serialized or the file cannot
/// be written.
pub fn write_document(
    layout_directory: &Path,
    document: &Map<String, Value>,
) -> Result<(), String> {
    let editor_settings_path = layout_directory.join(EDITOR_SETTINGS_FILE);
    crate::editor_files::write_yaml(&editor_settings_path, &Value::Object(document.clone()))
        .map_err(|error| error.message())
}

/// Reads the editor settings document, applies the edit and writes it back.
///
/// Use this when a caller updates only the keys it owns. The rest of the
/// document is left alone. A document that cannot be read stops the edit
/// instead of being replaced by one holding only the caller's keys.
///
/// # Errors
///
/// Returns the read's or the write's message, or the edit's own error when it
/// refuses.
pub fn update_document(
    layout_directory: &Path,
    edit: impl FnOnce(&mut Map<String, Value>) -> Result<(), String>,
) -> Result<(), String> {
    let mut document = read_document(layout_directory)?;
    edit(&mut document)?;
    write_document(layout_directory, &document)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Creates a scratch directory of this test's own under the system temp
    /// directory, named so parallel runs do not collide.
    fn create_scratch_directory(label: &str) -> std::path::PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "ecs-editor-settings-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    /// The reset leaves no settings or keybindings behind, keeps the newest of
    /// each as a backup, and has nothing to do the second time.
    #[test]
    fn a_reset_puts_the_state_files_aside() {
        let directory = create_scratch_directory("factory-reset");
        let settings_backup_path = directory.join("editor_settings.yaml.bak");
        std::fs::write(&settings_backup_path, "an older backup").unwrap();
        std::fs::write(
            directory.join(EDITOR_SETTINGS_FILE),
            "editor:\n  fly_speed: 2.5\n",
        )
        .unwrap();
        std::fs::write(directory.join(KEYBINDINGS_FILE), "preset: blender\n").unwrap();
        std::fs::write(
            directory.join(FORMER_EDITOR_SETTINGS_FILE),
            "editor:\n  fly_speed: 9\n",
        )
        .unwrap();

        assert_eq!(reset_state_files(&directory), Ok(3));

        adopt_former_file(&directory);
        assert!(!directory.join(EDITOR_SETTINGS_FILE).exists());
        assert!(!directory.join(KEYBINDINGS_FILE).exists());
        assert_eq!(
            std::fs::read_to_string(&settings_backup_path).unwrap(),
            "editor:\n  fly_speed: 2.5\n"
        );
        assert_eq!(
            std::fs::read_to_string(directory.join("keybindings.yaml.bak")).unwrap(),
            "preset: blender\n"
        );
        assert_eq!(reset_state_files(&directory), Ok(0));
        std::fs::remove_dir_all(&directory).ok();
    }

    /// Every editable row's key is one the document helpers can write and read
    /// back. The table, the dotted-key path and the reader therefore agree, so
    /// a duplicated or malformed key fails here instead of becoming a row whose
    /// saved value nothing reads.
    #[test]
    fn a_file_under_the_former_name_is_carried_over_once() {
        let directory = create_scratch_directory("former-name");
        let former_file_path = directory.join(FORMER_EDITOR_SETTINGS_FILE);
        std::fs::write(&former_file_path, "editor:\n  fly_speed: 2.5\n").unwrap();

        adopt_former_file(&directory);

        assert!(
            !former_file_path.exists(),
            "the former file was left behind"
        );
        let document = read_document(&directory).expect("the carried document reads");
        assert_eq!(read_fly_speed(&document), 2.5);

        // A second file under the former name must not replace the current one.
        std::fs::write(&former_file_path, "editor:\n  fly_speed: 9\n").unwrap();
        adopt_former_file(&directory);
        let kept_document = read_document(&directory).expect("the current document reads");
        assert_eq!(read_fly_speed(&kept_document), 2.5);
        assert!(
            former_file_path.exists(),
            "a file that was not used is kept"
        );
        std::fs::remove_dir_all(&directory).ok();
    }

    #[test]
    fn every_editor_setting_field_round_trips_through_its_key() {
        for field in &EDITOR_SETTING_FIELDS {
            let mut document = Map::new();
            set_key(&mut document, field.key, serde_json::json!("probe"))
                .unwrap_or_else(|error| panic!("{} cannot be written: {error}", field.key));
            assert_eq!(
                lookup(&document, field.key),
                Some(&serde_json::json!("probe")),
                "{} did not read back what the table wrote",
                field.key
            );
            let view = EditorSettingsView::from_document(&document, None);
            assert_eq!(
                view.find_row_text(field.key),
                "probe",
                "{} has no row",
                field.key
            );
        }
    }

    /// The startup switches keep their defaults in an empty document, and read
    /// booleans, text and numbers.
    #[test]
    fn the_startup_switches_read_flags_and_keep_their_defaults() {
        let mut document = Map::new();
        assert_eq!(
            StartupSettings::from_document(&document),
            StartupSettings::default()
        );
        set_key(&mut document, CONTINUOUS_REDRAW_KEY, Value::Bool(true)).unwrap();
        set_key(&mut document, UI_OVERLAY_KEY, Value::String("false".into())).unwrap();
        set_key(&mut document, DETACHED_VIEWS_KEY, serde_json::json!(1)).unwrap();
        assert_eq!(
            StartupSettings::from_document(&document),
            StartupSettings {
                is_continuous_redraw_enabled: true,
                is_ui_overlay_enabled: false,
                should_detach_views: true,
            }
        );
        set_key(
            &mut document,
            UI_OVERLAY_KEY,
            Value::String("sometimes".into()),
        )
        .unwrap();
        assert!(StartupSettings::from_document(&document).is_ui_overlay_enabled);
    }

    #[test]
    fn a_setting_colour_round_trips_and_refuses_unusable_text() {
        let grid_colour = [0.42, 0.43, 0.46, 1.0];
        let formatted = format_setting_color(&grid_colour);
        assert!(formatted.starts_with('#'), "{formatted}");
        assert_eq!(formatted.len(), 9, "{formatted}");
        let parsed = parse_setting_color(&formatted).expect("the formatted colour parses");
        for (channel, expected) in parsed.iter().zip(grid_colour) {
            assert!((channel - expected).abs() < 0.01, "{parsed:?}");
        }
        // The alpha scales linearly and the code may be written either way up
        // and with or without the hash.
        let half_alpha = parse_setting_color("80000080").expect("no hash parses");
        assert_eq!(half_alpha[3], 128.0 / 255.0);
        assert_eq!(
            parse_setting_color("#00000000").map(|channels| channels[3]),
            Some(0.0)
        );
        assert_eq!(parse_setting_color("#fff"), None);
        assert_eq!(parse_setting_color("#gggggggg"), None);
        assert_eq!(parse_setting_color(""), None);
    }

    #[test]
    fn the_viewport_colour_defaults_store_as_their_hex_codes() {
        for (default_channels, expected_text) in [
            (VIEWPORT_BACKGROUND_DEFAULT, "#636363ff"),
            (VIEWPORT_GRID_COLOUR_DEFAULT, "#c9c9c98d"),
        ] {
            assert_eq!(format_setting_color(&default_channels), expected_text);
            let parsed_channels = parse_setting_color(expected_text).unwrap();
            for (default_channel, parsed_channel) in default_channels.iter().zip(parsed_channels) {
                assert!(
                    (default_channel - parsed_channel).abs() < 1e-6,
                    "{expected_text}: {default_channels:?} is not {parsed_channels:?}"
                );
            }
        }
    }

    #[test]
    fn the_viewport_defaults_match_the_renderer_contract() {
        assert_eq!(
            VIEWPORT_FOV_DEFAULT,
            pill_renderer_api::CameraComponent::default().vertical_fov,
            "the fallback field of view is the camera component's own default"
        );
        assert_eq!(
            VIEWPORT_GRID_COLOUR_DEFAULT,
            pill_renderer_api::editor::DEFAULT_GRID_COLOUR
        );
        assert_eq!(
            VIEWPORT_GRID_LINE_WIDTH_DEFAULT,
            pill_renderer_api::editor::DEFAULT_GRID_LINE_WIDTH
        );
    }

    #[test]
    fn text_parses_as_bare_json_first_then_a_string() {
        assert_eq!(parse_editor_setting_value("0.3"), serde_json::json!(0.3));
        assert_eq!(parse_editor_setting_value("42"), serde_json::json!(42));
        assert_eq!(parse_editor_setting_value("true"), serde_json::json!(true));
        assert_eq!(
            parse_editor_setting_value("code ."),
            serde_json::json!("code .")
        );
        assert_eq!(parse_editor_setting_value(""), serde_json::json!(""));
    }

    #[test]
    fn the_gizmo_scale_defaults_and_clamps() {
        let mut document = Map::new();
        // With no key, the default scale is used.
        assert_eq!(read_gizmo_scale(&document), GIZMO_SCALE_DEFAULT);
        // Both a number and a numeric string are read.
        set_key(&mut document, GIZMO_SCALE_KEY, serde_json::json!(2)).unwrap();
        assert_eq!(read_gizmo_scale(&document), 2.0);
        set_key(&mut document, GIZMO_SCALE_KEY, serde_json::json!("1.5")).unwrap();
        assert_eq!(read_gizmo_scale(&document), 1.5);
        // A value outside the range is clamped, and text that is not a number
        // keeps the default.
        set_key(&mut document, GIZMO_SCALE_KEY, serde_json::json!(0)).unwrap();
        assert_eq!(read_gizmo_scale(&document), GIZMO_SCALE_RANGE.0);
        set_key(&mut document, GIZMO_SCALE_KEY, serde_json::json!(9)).unwrap();
        assert_eq!(read_gizmo_scale(&document), GIZMO_SCALE_RANGE.1);
        set_key(&mut document, GIZMO_SCALE_KEY, serde_json::json!("huge")).unwrap();
        assert_eq!(read_gizmo_scale(&document), GIZMO_SCALE_DEFAULT);
        // The Editor Settings tab offers the row, and its fallback text shows the
        // size the default draws.
        let row = EDITOR_SETTING_FIELDS
            .iter()
            .find(|field| field.key == GIZMO_SCALE_KEY)
            .expect("the tab carries a gizmo scale row");
        assert_eq!(row.label, "gizmo scale");
        assert_eq!(row.fallback, "0.8");
        assert_eq!(row.fallback.parse::<f32>(), Ok(GIZMO_SCALE_DEFAULT));
    }

    #[test]
    fn the_gizmo_hit_radius_reads_numbers_strings_and_clamps() {
        let mut document = Map::new();
        // With no key, the default is used.
        assert_eq!(read_gizmo_hit_radius(&document), GIZMO_HIT_RADIUS_DEFAULT);
        // Both a number and a numeric string are read.
        set_key(&mut document, GIZMO_HIT_RADIUS_KEY, serde_json::json!(0.12)).unwrap();
        assert_eq!(read_gizmo_hit_radius(&document), 0.12);
        set_key(
            &mut document,
            GIZMO_HIT_RADIUS_KEY,
            serde_json::json!("0.2"),
        )
        .unwrap();
        assert_eq!(read_gizmo_hit_radius(&document), 0.2);
        // A value outside the range is clamped, and text that is not a number
        // keeps the default.
        set_key(&mut document, GIZMO_HIT_RADIUS_KEY, serde_json::json!(40.0)).unwrap();
        assert_eq!(read_gizmo_hit_radius(&document), GIZMO_HIT_RADIUS_RANGE.1);
        set_key(
            &mut document,
            GIZMO_HIT_RADIUS_KEY,
            serde_json::json!("wide"),
        )
        .unwrap();
        assert_eq!(read_gizmo_hit_radius(&document), GIZMO_HIT_RADIUS_DEFAULT);
    }

    #[test]
    fn the_gizmo_icon_size_defaults_and_clamps() {
        let mut document = Map::new();
        // With no key, the default is used.
        assert_eq!(read_gizmo_icon_size(&document), GIZMO_ICON_SIZE_DEFAULT);
        // Both a number and a numeric string are read.
        set_key(&mut document, GIZMO_ICON_SIZE_KEY, serde_json::json!(28)).unwrap();
        assert_eq!(read_gizmo_icon_size(&document), 28.0);
        set_key(&mut document, GIZMO_ICON_SIZE_KEY, serde_json::json!("36")).unwrap();
        assert_eq!(read_gizmo_icon_size(&document), 36.0);
        // A value outside the range is clamped, and text that is not a number
        // keeps the default.
        set_key(&mut document, GIZMO_ICON_SIZE_KEY, serde_json::json!(0)).unwrap();
        assert_eq!(read_gizmo_icon_size(&document), GIZMO_ICON_SIZE_RANGE.0);
        set_key(&mut document, GIZMO_ICON_SIZE_KEY, serde_json::json!(900)).unwrap();
        assert_eq!(read_gizmo_icon_size(&document), GIZMO_ICON_SIZE_RANGE.1);
        set_key(&mut document, GIZMO_ICON_SIZE_KEY, serde_json::json!("big")).unwrap();
        assert_eq!(read_gizmo_icon_size(&document), GIZMO_ICON_SIZE_DEFAULT);
        // The view carries the parsed size beside the row's text.
        set_key(&mut document, GIZMO_ICON_SIZE_KEY, serde_json::json!(24)).unwrap();
        let view = EditorSettingsView::from_document(&document, None);
        assert_eq!(view.find_row_text(GIZMO_ICON_SIZE_KEY), "24");
        assert_eq!(view.gizmo_icon_size, 24.0);
        assert_eq!(
            EditorSettingsView::default().gizmo_icon_size,
            GIZMO_ICON_SIZE_DEFAULT
        );
        // A file with no icon size shows the fallback the badges draw at.
        assert_eq!(
            EditorSettingsView::from_document(&Map::new(), None).find_row_text(GIZMO_ICON_SIZE_KEY),
            "29"
        );
    }

    #[test]
    fn the_fly_speed_defaults_and_clamps() {
        let mut document = Map::new();
        assert_eq!(read_fly_speed(&document), FLY_SPEED_DEFAULT);
        assert_eq!(
            EditorSettingsView::from_document(&document, None).find_row_text(FLY_SPEED_KEY),
            "3"
        );
        set_key(&mut document, FLY_SPEED_KEY, serde_json::json!(2.5)).unwrap();
        assert_eq!(read_fly_speed(&document), 2.5);
        set_key(&mut document, FLY_SPEED_KEY, serde_json::json!("3")).unwrap();
        assert_eq!(read_fly_speed(&document), 3.0);
        set_key(&mut document, FLY_SPEED_KEY, serde_json::json!(0.0)).unwrap();
        assert_eq!(read_fly_speed(&document), FLY_SPEED_RANGE.0);
        set_key(&mut document, FLY_SPEED_KEY, serde_json::json!(500.0)).unwrap();
        assert_eq!(read_fly_speed(&document), FLY_SPEED_RANGE.1);
        set_key(&mut document, FLY_SPEED_KEY, serde_json::json!("fast")).unwrap();
        assert_eq!(read_fly_speed(&document), FLY_SPEED_DEFAULT);
        assert_eq!(format_fly_speed(1.234), "1.23");
        assert_eq!(format_fly_speed(2.0), "2");
    }

    #[test]
    fn the_camera_speeds_read_each_key_and_clamp() {
        let mut document = Map::new();
        assert_eq!(read_camera_speeds(&document), CameraSpeeds::default());
        for (key, speed) in [
            (PAN_SPEED_KEY, 2.0),
            (ROTATION_SPEED_KEY, 0.5),
            (ZOOM_SPEED_KEY, 90.0),
        ] {
            set_key(&mut document, key, serde_json::json!(speed)).unwrap();
        }
        assert_eq!(
            read_camera_speeds(&document),
            CameraSpeeds {
                pan_speed: 2.0,
                rotation_speed: 0.5,
                zoom_speed: GESTURE_SPEED_RANGE.1,
            }
        );
    }

    #[test]
    fn play_focuses_the_game_tab_until_the_setting_turns_it_off() {
        let mut document = Map::new();
        assert!(read_focus_game_on_play(&document));
        set_key(&mut document, FOCUS_GAME_ON_PLAY_KEY, Value::Bool(false)).unwrap();
        assert!(!read_focus_game_on_play(&document));
    }

    /// Every name the row offers reads back as the preset of that name, and a
    /// file that says nothing gives the one the row shows.
    #[test]
    fn the_keymap_row_names_the_presets_the_reader_knows() {
        let mut document = Map::new();
        assert_eq!(
            read_keymap_preset(&document).to_string(),
            KEYMAP_PRESET_NAMES[0]
        );
        for preset_name in KEYMAP_PRESET_NAMES {
            set_key(
                &mut document,
                KEYMAP_PRESET_KEY,
                serde_json::json!(preset_name),
            )
            .unwrap();
            assert_eq!(read_keymap_preset(&document).to_string(), *preset_name);
        }
    }

    #[test]
    fn the_assets_tab_shows_tiles_until_the_setting_asks_for_a_list() {
        let mut document = Map::new();
        assert!(!EditorSettingsView::from_document(&document, None).assets_list_view);
        set_key(&mut document, ASSETS_LIST_VIEW_KEY, Value::Bool(true)).unwrap();
        assert!(EditorSettingsView::from_document(&document, None).assets_list_view);
    }

    #[test]
    fn the_camera_smoothing_reads_each_time_and_the_switch() {
        let mut document = Map::new();
        assert_eq!(read_camera_smoothing(&document), CameraSmoothing::default());
        for (key, milliseconds) in [
            (PAN_SMOOTHING_KEY, 0),
            (FLIGHT_SMOOTHING_KEY, 100),
            (ROTATION_SMOOTHING_KEY, 200),
            (ZOOM_SMOOTHING_KEY, 900),
        ] {
            set_key(&mut document, key, serde_json::json!(milliseconds)).unwrap();
        }
        assert_eq!(
            read_camera_smoothing(&document),
            CameraSmoothing {
                pan_seconds: 0.0,
                flight_seconds: 0.1,
                rotation_seconds: 0.2,
                zoom_seconds: 0.3,
            }
        );
        set_key(&mut document, CAMERA_SMOOTHING_KEY, Value::Bool(false)).unwrap();
        assert_eq!(read_camera_smoothing(&document), CameraSmoothing::OFF);
    }

    #[test]
    fn every_number_setting_reads_the_default_clamps_and_rejects_non_finite_text() {
        for editor_setting in [
            GIZMO_HIT_RADIUS_EDITOR_SETTING,
            GIZMO_SCALE_EDITOR_SETTING,
            GIZMO_ICON_SIZE_EDITOR_SETTING,
            FLY_SPEED_EDITOR_SETTING,
            PAN_SPEED_EDITOR_SETTING,
            ROTATION_SPEED_EDITOR_SETTING,
            ZOOM_SPEED_EDITOR_SETTING,
            PAN_SMOOTHING_EDITOR_SETTING,
            FLIGHT_SMOOTHING_EDITOR_SETTING,
            ROTATION_SMOOTHING_EDITOR_SETTING,
            ZOOM_SMOOTHING_EDITOR_SETTING,
        ] {
            let mut document = Map::new();
            assert_eq!(
                editor_setting.read(&document),
                editor_setting.default,
                "{} without a value",
                editor_setting.key
            );
            set_key(
                &mut document,
                editor_setting.key,
                serde_json::json!(editor_setting.range.0 as f64 - 1000.0),
            )
            .unwrap();
            assert_eq!(
                editor_setting.read(&document),
                editor_setting.range.0,
                "{} below its range",
                editor_setting.key
            );
            set_key(
                &mut document,
                editor_setting.key,
                serde_json::json!(editor_setting.range.1 as f64 + 1000.0),
            )
            .unwrap();
            assert_eq!(
                editor_setting.read(&document),
                editor_setting.range.1,
                "{} above its range",
                editor_setting.key
            );
            for unusable_text in ["NaN", "inf", "1e40"] {
                set_key(
                    &mut document,
                    editor_setting.key,
                    Value::String(unusable_text.to_string()),
                )
                .unwrap();
                assert_eq!(
                    editor_setting.read(&document),
                    editor_setting.default,
                    "{} accepted `{unusable_text}`",
                    editor_setting.key
                );
            }
        }
    }

    #[test]
    fn every_numeric_row_falls_back_to_the_default_its_reader_uses() {
        let gizmo_settings = crate::gizmo::GizmoSettings::default();
        let defaults = [
            (GIZMO_HIT_RADIUS_KEY, GIZMO_HIT_RADIUS_DEFAULT),
            (GIZMO_SCALE_KEY, GIZMO_SCALE_DEFAULT),
            (GIZMO_ICON_SIZE_KEY, GIZMO_ICON_SIZE_DEFAULT),
            (FLY_SPEED_KEY, FLY_SPEED_DEFAULT),
            (PAN_SPEED_KEY, PAN_SPEED_DEFAULT),
            (ROTATION_SPEED_KEY, ROTATION_SPEED_DEFAULT),
            (ZOOM_SPEED_KEY, ZOOM_SPEED_DEFAULT),
            (PAN_SMOOTHING_KEY, PAN_SMOOTHING_MILLISECONDS_DEFAULT),
            (FLIGHT_SMOOTHING_KEY, FLIGHT_SMOOTHING_MILLISECONDS_DEFAULT),
            (
                ROTATION_SMOOTHING_KEY,
                ROTATION_SMOOTHING_MILLISECONDS_DEFAULT,
            ),
            (ZOOM_SMOOTHING_KEY, ZOOM_SMOOTHING_MILLISECONDS_DEFAULT),
            ("snapping_steps.translation", gizmo_settings.translate_step),
            (
                "snapping_steps.rotation_degrees",
                gizmo_settings.rotate_step_degrees,
            ),
            ("snapping_steps.scale", gizmo_settings.scale_step),
            (
                "history_step_cap",
                crate::history::CommandHistory::DEFAULT_STEP_CAP as f32,
            ),
            (
                "history_memory_budget_mb",
                (crate::history::CommandHistory::DEFAULT_MEMORY_BUDGET_BYTES / (1024 * 1024))
                    as f32,
            ),
        ];
        for field in &EDITOR_SETTING_FIELDS {
            if !matches!(field.kind, ValueKind::Number(_)) {
                continue;
            }
            let expected_default = defaults
                .iter()
                .find(|(key, _)| *key == field.key)
                .map(|(_, default)| *default)
                .unwrap_or_else(|| panic!("no default recorded for numeric row {}", field.key));
            assert_eq!(
                field.fallback.parse::<f32>(),
                Ok(expected_default),
                "the fallback text of {} drifted from its reader's default",
                field.key
            );
        }
    }

    #[test]
    fn a_preview_overlays_the_file_without_changing_it() {
        let mut file_document = Map::new();
        set_key(&mut file_document, GIZMO_SCALE_KEY, serde_json::json!(0.5)).unwrap();
        set_key(
            &mut file_document,
            KEYMAP_PRESET_KEY,
            serde_json::json!("unity"),
        )
        .unwrap();
        let mut previews = BTreeMap::new();
        previews.insert(GIZMO_SCALE_KEY.to_string(), "2".to_string());
        previews.insert(FLY_SPEED_KEY.to_string(), "3.5".to_string());
        let overlaid_document = merge_editor_setting_previews(&file_document, &previews);
        assert_eq!(
            lookup(&overlaid_document, GIZMO_SCALE_KEY),
            Some(&serde_json::json!(2))
        );
        assert_eq!(
            lookup(&overlaid_document, FLY_SPEED_KEY),
            Some(&serde_json::json!(3.5))
        );
        assert_eq!(
            lookup(&overlaid_document, KEYMAP_PRESET_KEY),
            Some(&serde_json::json!("unity"))
        );
        assert_eq!(
            lookup(&file_document, GIZMO_SCALE_KEY),
            Some(&serde_json::json!(0.5))
        );
        assert!(lookup(&file_document, FLY_SPEED_KEY).is_none());
        let view = EditorSettingsView::from_effective_and_stored_documents(
            &overlaid_document,
            &file_document,
            None,
        );
        assert!(view.is_stored(GIZMO_SCALE_KEY));
        assert!(!view.is_stored(FLY_SPEED_KEY));
        // A running preview is not the stored text, or releasing the drag
        // that previews it would find nothing left to write.
        assert_eq!(view.find_row_text(GIZMO_SCALE_KEY), "0.5");
        assert_eq!(
            view.find_row_text(FLY_SPEED_KEY),
            EditorSettingsView::from_document(&Map::new(), None).find_row_text(FLY_SPEED_KEY),
        );
    }

    #[test]
    fn a_blank_preview_removes_the_files_key() {
        let mut file_document = Map::new();
        set_key(
            &mut file_document,
            KEYMAP_PRESET_KEY,
            serde_json::json!("unity"),
        )
        .unwrap();
        let mut previews = BTreeMap::new();
        previews.insert(KEYMAP_PRESET_KEY.to_string(), String::new());
        let overlaid_document = merge_editor_setting_previews(&file_document, &previews);
        assert!(lookup(&overlaid_document, KEYMAP_PRESET_KEY).is_none());
    }

    #[test]
    fn a_nested_preview_writes_its_dotted_key() {
        let file_document = Map::new();
        let mut previews = BTreeMap::new();
        previews.insert("snapping_steps.translation".to_string(), "0.3".to_string());
        let overlaid_document = merge_editor_setting_previews(&file_document, &previews);
        assert_eq!(
            lookup(&overlaid_document, "snapping_steps.translation"),
            Some(&serde_json::json!(0.3))
        );
    }

    /// A removal takes the key and every parent it leaves empty, keeps a parent
    /// that still holds another key, and ignores a key that is not there.
    #[test]
    fn remove_key_takes_the_key_and_the_parents_it_empties() {
        let mut document = Map::new();
        set_key(
            &mut document,
            "snapping_steps.scale",
            serde_json::json!(0.1),
        )
        .unwrap();
        set_key(&mut document, "editor.gizmo_scale", serde_json::json!(1.5)).unwrap();
        set_key(&mut document, "editor.ui_overlay", serde_json::json!(false)).unwrap();

        remove_key(&mut document, "snapping_steps.scale");
        assert!(
            !document.contains_key("snapping_steps"),
            "an emptied parent goes too"
        );
        remove_key(&mut document, "editor.gizmo_scale");
        assert_eq!(
            lookup(&document, "editor.ui_overlay"),
            Some(&serde_json::json!(false)),
            "a parent with another key stays"
        );
        remove_key(&mut document, "history_step_cap");
        remove_key(&mut document, "editor.ui_overlay.deeper");
        assert_eq!(document.len(), 1, "a missing key changes nothing");
    }

    #[test]
    fn set_key_creates_nested_objects_and_refuses_scalar_hops() {
        let mut document = Map::new();
        set_key(&mut document, "history_step_cap", serde_json::json!(42)).unwrap();
        set_key(
            &mut document,
            "snapping_steps.translation",
            serde_json::json!(0.25),
        )
        .unwrap();
        assert_eq!(document["history_step_cap"], serde_json::json!(42));
        assert_eq!(
            document["snapping_steps"]["translation"],
            serde_json::json!(0.25)
        );
        assert_eq!(
            set_key(
                &mut document,
                "history_step_cap.deeper",
                serde_json::json!(1)
            ),
            Err("`history_step_cap` in `history_step_cap.deeper` is not an object".to_string())
        );
        assert_eq!(
            set_key(&mut document, "", serde_json::json!(1)),
            Err("`` is empty".to_string())
        );
    }

    #[test]
    fn the_view_reads_values_fallbacks_and_the_project_entry() {
        let mut document = Map::new();
        set_key(&mut document, "keymap_preset", serde_json::json!("preset")).unwrap();
        set_key(
            &mut document,
            "snapping_steps.translation",
            serde_json::json!(0.25),
        )
        .unwrap();
        set_key(
            &mut document,
            "gizmo.projects.italian_brainrot.mode",
            serde_json::json!("rotate"),
        )
        .unwrap();
        let view = EditorSettingsView::from_document(&document, Some("italian_brainrot"));
        assert_eq!(view.find_row_text("keymap_preset"), "preset");
        assert_eq!(view.find_row_text("snapping_steps.translation"), "0.25");
        // Keys the file does not have show the row's fallback text.
        assert_eq!(view.find_row_text("snapping_steps.rotation_degrees"), "15");
        assert_eq!(view.find_row_text("history_step_cap"), "500");
        assert_eq!(view.find_row_text("code_editor_command"), "");
        // Only the keys the file holds have something to reset.
        assert!(view.is_stored("keymap_preset"));
        assert!(!view.is_stored("history_step_cap"));
        assert!(view.project_remembered);
        assert_eq!(
            view.project_gizmo_settings.mode,
            Some(crate::gizmo::GizmoMode::Rotate)
        );
        // A project the file never saw reads as unremembered defaults.
        let other_project_view = EditorSettingsView::from_document(&document, Some("project_rs"));
        assert!(!other_project_view.project_remembered);
        assert_eq!(other_project_view.project_gizmo_settings.mode, None);
        assert_eq!(
            other_project_view.project_name.as_deref(),
            Some("project_rs")
        );
    }

    #[test]
    fn the_document_round_trips_through_the_file() {
        let directory = create_scratch_directory("round-trip");
        let mut document = read_document(&directory).unwrap();
        assert!(document.is_empty());
        set_key(&mut document, "theme", serde_json::json!("dark")).unwrap();
        set_key(
            &mut document,
            "snapping_steps.scale",
            serde_json::json!(0.2),
        )
        .unwrap();
        write_document(&directory, &document).unwrap();

        let read_back = read_document(&directory).unwrap();
        assert_eq!(read_back["theme"], serde_json::json!("dark"));
        assert_eq!(read_back["snapping_steps"]["scale"], serde_json::json!(0.2));
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_corrupt_document_is_refused_rather_than_read_as_empty() {
        // Reading "not YAML" as an empty document would let the next save erase
        // every key the file held, including the ones this write never touched.
        let directory = create_scratch_directory("corrupt");
        std::fs::create_dir_all(&directory).unwrap();
        let editor_settings_path = directory.join(EDITOR_SETTINGS_FILE);
        let corrupt_text = "theme: [dark\n";
        std::fs::write(&editor_settings_path, corrupt_text).unwrap();

        let error = read_document(&directory).expect_err("an open sequence is not a document");
        assert!(
            error.contains("not valid YAML"),
            "unexpected message: {error}"
        );
        assert_eq!(
            std::fs::read_to_string(&editor_settings_path).unwrap(),
            corrupt_text,
            "the file is left exactly as it was"
        );

        // A missing file is still an empty document, so the first save creates
        // it.
        std::fs::remove_file(&editor_settings_path).unwrap();
        assert!(read_document(&directory)
            .expect("missing reads empty")
            .is_empty());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_document_that_is_not_an_object_is_refused() {
        // A file holding `- 1` parses as YAML but is not a document, so a save
        // that modified it would have nowhere to put a key.
        let error = parse_document("- 1\n- 2\n").expect_err("a list is not a document");
        assert!(
            error.contains("not a YAML mapping"),
            "unexpected message: {error}"
        );
        assert!(parse_document("theme: mine.theme\n")
            .expect("a mapping is a document")
            .contains_key("theme"));
    }

    /// Two saves in a row land: the second document replaces the first.
    #[test]
    fn a_second_save_replaces_the_first_document() {
        let directory = create_scratch_directory("second-save");
        let mut first_document = Map::new();
        first_document.insert("theme".to_owned(), Value::String("dark".to_owned()));
        write_document(&directory, &first_document).expect("the first save");
        let mut second_document = Map::new();
        second_document.insert("theme".to_owned(), Value::String("light".to_owned()));
        write_document(&directory, &second_document).expect("the second save");
        let stored_document = read_document(&directory).expect("the read");
        assert_eq!(
            lookup(&stored_document, THEME_KEY),
            second_document.get("theme")
        );
        assert!(!directory
            .join(EDITOR_SETTINGS_FILE)
            .with_extension("tmp")
            .exists());
        let _ = std::fs::remove_dir_all(&directory);
    }

    /// An update writes its own key and leaves every other key alone.
    #[test]
    fn an_update_keeps_the_keys_it_does_not_own() {
        let directory = create_scratch_directory("update");
        std::fs::write(
            directory.join(EDITOR_SETTINGS_FILE),
            "theme: mine.theme\neditor.history_step_cap: 42\n",
        )
        .expect("the seeded document");
        update_document(&directory, |document| {
            document.insert("gizmo".to_owned(), Value::String("written".to_owned()));
            Ok(())
        })
        .expect("the update");
        let stored_document = read_document(&directory).expect("the read");
        assert!(stored_document.contains_key("gizmo"));
        assert!(
            stored_document.contains_key("theme"),
            "the update erased `theme`"
        );
        assert!(stored_document.contains_key("editor.history_step_cap"));
        let _ = std::fs::remove_dir_all(&directory);
    }

    /// A document that cannot be parsed stops the update. The file still holds
    /// the caller's own text, and no partial document replaces it.
    #[test]
    fn an_update_refuses_a_document_it_cannot_read() {
        let directory = create_scratch_directory("update-corrupt");
        let editor_settings_path = directory.join(EDITOR_SETTINGS_FILE);
        let broken_text = "theme: [dark\n";
        std::fs::write(&editor_settings_path, broken_text).expect("the broken document");
        let error = update_document(&directory, |document| {
            document.insert("gizmo".to_owned(), Value::String("written".to_owned()));
            Ok(())
        })
        .expect_err("a broken document stops the update");
        assert!(
            error.contains("is not valid YAML"),
            "unexpected message: {error}"
        );
        assert_eq!(
            std::fs::read_to_string(&editor_settings_path).expect("the document"),
            broken_text,
            "the failed update rewrote the document"
        );
        let _ = std::fs::remove_dir_all(&directory);
    }
}
