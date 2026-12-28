//! The Preferences tab's shared vocabulary: the preferences file's editable
//! keys, the rules that turn row text into JSON, and the helpers that read and
//! write the document.
//!
//! # Responsibilities
//!
//! - [`PREFERENCE_FIELDS`]: the editable rows the Preferences tab draws, in row
//!   order. Each row names its key in the file, the label it shows, and the
//!   text a file without that key shows.
//! - [`PreferencesView`]: the file's values as display strings, plus the parsed
//!   icon size and the project's remembered gizmo entry. The tab seeds its
//!   buffers from this view.
//! - [`parse_value`], [`set_key`], [`read_document`], [`write_document`]: the
//!   text-to-JSON rule and the dotted-key document access the `SetPreferences`
//!   command applies.
//! - [`keymap_preset`]: the navigation preset the file selects, or Blender
//!   when the file says nothing usable.
//! - [`gizmo_scale`], [`gizmo_hit_radius`], [`gizmo_icon_size`]: one clamped
//!   number each, with the default a missing key falls back to.
//! - [`StartupPreferences`], [`read_startup_preferences`]: the three switches
//!   the editor reads once, before its first window: continuous redraw, the
//!   UI overlay and detached view windows.
//! - [`update`]: reads, edits and writes the document in one step, for a caller
//!   that updates only the keys it owns.
//!
//! # Design
//!
//! The preferences file is a YAML mapping, and the editor does not own it
//! alone. The tab's save writes the editor-wide rows, and the executable
//! writes the per-project gizmo entry. Every write therefore reads the
//! document first and changes only the keys its owner owns, so a key the other
//! writer left behind survives the save.
//!
//! A row writes the text of its value. [`parse_value`] tries that text as
//! bare JSON first, so a number or a boolean round-trips, and stores it as a
//! string otherwise. Blank text removes the key ([`remove_key`]), which is
//! what a row's reset sends, so the key's reader goes back to its own
//! default.

// Standard library
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

// External crates
use serde_json::{Map, Value};

// Current crate
use crate::commands::{GizmoProjectPreferences, KeymapPreset, PREFERENCES_FILE};
use crate::value_field::{NumberShape, ValueKind};

// =============================================================================
// Constants
// =============================================================================

/// The preference key the editor's user theme layer is named under.
///
/// The value is a `.theme`, `.yaml` or `.yml` file, either absolute or
/// relative to the editor's state directory.
pub const THEME_PREFERENCE_KEY: &str = "theme";

/// The preference key the keymap preset lives under.
pub const KEYMAP_PRESET_KEY: &str = "keymap_preset";

/// The preference key the gizmo's hit radius lives under.
pub const GIZMO_HIT_RADIUS_KEY: &str = "editor.gizmo_hit_radius";

/// The preference key the transform gizmo's scale lives under.
pub const GIZMO_SCALE_KEY: &str = "editor.gizmo_scale";

/// The gizmo scale used when the file says nothing. It draws the handles at
/// four fifths of the camera-distance fraction the executable sizes them by,
/// so they cover less of the scene.
pub const GIZMO_SCALE_DEFAULT: f32 = 0.8;

/// The range a file's gizmo scale is clamped into: a multiplier on the handle
/// length, small enough to stay grabbable with the shared hit padding and
/// large enough that the handles never cover the view.
pub const GIZMO_SCALE_RANGE: (f32, f32) = (0.5, 2.5);

/// The preference key the hidden component gizmo types live under.
///
/// The value is an array of registered component type names. A type named here
/// draws no gizmo, which is the per-type switch the Preferences tab offers.
pub const GIZMO_HIDDEN_TYPES_KEY: &str = "gizmo.hidden_types";

/// The hit radius used when the file says nothing: about the width the overlay
/// draws a gizmo line with.
pub const GIZMO_HIT_RADIUS_DEFAULT: f32 = 0.07;

/// The range a file's hit radius is clamped into, as a multiplier on the
/// handle length: tight enough to still mean a handle, wide enough to grab
/// from.
pub const GIZMO_HIT_RADIUS_RANGE: (f32, f32) = (0.01, 0.35);

/// The preference key the scene badges' icon size lives under.
pub const GIZMO_ICON_SIZE_KEY: &str = "editor.gizmo_icon_size";

/// The preference key that makes the editor draw every frame, instead of only
/// the frames something asks for. A profile or a suite that measures the
/// frame loop turns it on.
pub const CONTINUOUS_REDRAW_KEY: &str = "editor.continuous_redraw";

/// The preference key that decides whether the UI is drawn on an overlay
/// above the scene views. `false` draws it on the window's own surface, the
/// posture for a machine whose compositor refuses the overlay.
pub const UI_OVERLAY_KEY: &str = "editor.ui_overlay";

/// The preference key that opens every scene and game view in a top-level
/// window of its own instead of a child window inside the dock.
pub const DETACHED_VIEWS_KEY: &str = "editor.detached_views";

/// The icon size used when the file says nothing, in points.
///
/// It matches the Preferences row's fallback text, so a file without the key
/// shows the size the badges are drawn with.
pub const GIZMO_ICON_SIZE_DEFAULT: f32 = 20.0;

/// The range a file's icon size is clamped into, in points: small enough to
/// stay a mark over the scene, large enough to keep it clickable.
pub const GIZMO_ICON_SIZE_RANGE: (f32, f32) = (8.0, 64.0);

/// The keymap presets the keymap row offers, in the order its dropdown lists
/// them. [`keymap_preset`] reads the same names.
pub const KEYMAP_PRESET_NAMES: &[&str] = &["blender", "unity", "godot", "unreal"];

/// The preference key the scene viewport's camera field of view lives under, in
/// degrees.
pub const VIEWPORT_FOV_KEY: &str = "viewport.fov";

/// The preference key the scene viewport's background colour lives under, as
/// `#rrggbbaa` text.
pub const VIEWPORT_BACKGROUND_KEY: &str = "viewport.background";

/// The preference key the scene grid's line colour lives under, as `#rrggbbaa`
/// text. An alpha of zero hides the grid.
pub const VIEWPORT_GRID_COLOUR_KEY: &str = "viewport.grid_colour";

/// The preference key the scene grid's line width lives under, in pixels.
pub const VIEWPORT_GRID_LINE_WIDTH_KEY: &str = "viewport.grid_line_width";

/// The field of view the scene camera uses when the file says nothing: the
/// camera component's own default, in degrees.
pub const VIEWPORT_FOV_DEFAULT: f32 = 60.0;

/// The range a file's viewport field of view is clamped into, in degrees.
pub const VIEWPORT_FOV_RANGE: (f32, f32) = (10.0, 120.0);

/// The background colour the scene viewport clears to when the file says
/// nothing: the engine's default background.
pub const VIEWPORT_BACKGROUND_DEFAULT: [f32; 4] = pill_renderer_api::DEFAULT_BACKGROUND;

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

/// A number that cannot go below zero, edited with fractional steps.
const NON_NEGATIVE_FRACTIONAL: NumberShape = NumberShape::FRACTIONAL.with_bounds(Some(0.0), None);

/// A whole number of at least one.
const POSITIVE_WHOLE: NumberShape = NumberShape::WHOLE.with_bounds(Some(1.0), None);

/// The editable rows, in the order the tab draws them.
pub const PREFERENCE_FIELDS: [PreferenceField; 16] = [
    PreferenceField {
        key: KEYMAP_PRESET_KEY,
        label: "keymap preset",
        fallback: "blender",
        kind: ValueKind::Choice(KEYMAP_PRESET_NAMES),
    },
    PreferenceField {
        key: crate::previews::RENDER_PREVIEWS_KEY,
        label: "render asset previews",
        fallback: "true",
        kind: ValueKind::Bool,
    },
    PreferenceField {
        key: GIZMO_HIT_RADIUS_KEY,
        label: "gizmo hit radius",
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
    PreferenceField {
        key: GIZMO_SCALE_KEY,
        label: "gizmo scale",
        fallback: "0.8",
        kind: ValueKind::Number(
            NumberShape::FRACTIONAL
                .with_slider(GIZMO_SCALE_RANGE.0 as f64, GIZMO_SCALE_RANGE.1 as f64)
                .with_max_decimals(2),
        ),
    },
    PreferenceField {
        key: GIZMO_ICON_SIZE_KEY,
        label: "gizmo icon size",
        // The fallback repeats `GIZMO_ICON_SIZE_DEFAULT`, so a file without the
        // key shows the size the badges are drawn with.
        fallback: "20",
        kind: ValueKind::Number(NumberShape::WHOLE.with_slider(
            GIZMO_ICON_SIZE_RANGE.0 as f64,
            GIZMO_ICON_SIZE_RANGE.1 as f64,
        )),
    },
    PreferenceField {
        key: "code_editor_command",
        label: "code editor command",
        fallback: "",
        kind: ValueKind::Text,
    },
    PreferenceField {
        key: "autosave_interval_seconds",
        label: "autosave seconds",
        fallback: "",
        kind: ValueKind::Number(NON_NEGATIVE_FRACTIONAL),
    },
    PreferenceField {
        key: "snapping_steps.translation",
        label: "snap translate step",
        fallback: "0.5",
        kind: ValueKind::Number(NON_NEGATIVE_FRACTIONAL),
    },
    PreferenceField {
        key: "snapping_steps.rotation_degrees",
        label: "snap rotate degrees",
        fallback: "15",
        kind: ValueKind::Number(NumberShape::FRACTIONAL.with_bounds(Some(0.0), Some(360.0))),
    },
    PreferenceField {
        key: "snapping_steps.scale",
        label: "snap scale step",
        fallback: "0.1",
        kind: ValueKind::Number(NON_NEGATIVE_FRACTIONAL),
    },
    PreferenceField {
        key: "history_step_cap",
        label: "undo step cap",
        // The history's own defaults, so a file without the key shows the
        // limit in force.
        fallback: "500",
        kind: ValueKind::Number(POSITIVE_WHOLE),
    },
    PreferenceField {
        key: "history_memory_budget_mb",
        label: "undo memory MB",
        fallback: "256",
        kind: ValueKind::Number(POSITIVE_WHOLE),
    },
    PreferenceField {
        key: THEME_PREFERENCE_KEY,
        label: "theme file",
        fallback: "",
        kind: ValueKind::Text,
    },
    // The three switches below are read once, before the first window, so a
    // change takes effect at the next start.
    PreferenceField {
        key: CONTINUOUS_REDRAW_KEY,
        label: "continuous redraw (restart)",
        fallback: "false",
        kind: ValueKind::Bool,
    },
    PreferenceField {
        key: UI_OVERLAY_KEY,
        label: "UI overlay (restart)",
        fallback: "true",
        kind: ValueKind::Bool,
    },
    PreferenceField {
        key: DETACHED_VIEWS_KEY,
        label: "detached views (restart)",
        fallback: "false",
        kind: ValueKind::Bool,
    },
];

// =============================================================================
// Types
// =============================================================================

/// One editable preference: the document key, the row's label, the text a
/// file without the key shows and the kind of value it holds.
pub struct PreferenceField {
    /// The file's key; a dot nests into an object.
    pub key: &'static str,
    /// The label the row shows.
    pub label: &'static str,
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
pub struct PreferencesView {
    /// One display string per editable field, keyed like the fields.
    pub values: BTreeMap<String, String>,
    /// The editable keys the file holds a value for. A key outside it shows
    /// its field's fallback, and its row has nothing to reset.
    pub stored_keys: BTreeSet<String>,
    /// The scene badges' icon size, in points. The shell draws with the number
    /// rather than with the row's text, so the view parses it from the same
    /// document the rows come from.
    pub gizmo_icon_size: f32,
    /// The project key the per-project entry is remembered under.
    pub project: Option<String>,
    /// The project's remembered gizmo entry, as the file holds it. A file with
    /// no entry for this project leaves it at the defaults.
    pub project_gizmo: GizmoProjectPreferences,
    /// Whether the file carries the project's entry at all.
    pub project_remembered: bool,
}

impl Default for PreferencesView {
    fn default() -> Self {
        Self {
            values: BTreeMap::new(),
            stored_keys: BTreeSet::new(),
            gizmo_icon_size: GIZMO_ICON_SIZE_DEFAULT,
            project: None,
            project_gizmo: GizmoProjectPreferences::default(),
            project_remembered: false,
        }
    }
}

impl PreferencesView {
    /// Builds the view from one parsed document.
    ///
    /// `project` names the per-project entry to read from `gizmo.projects`. A
    /// name the file does not hold leaves `project_gizmo` at its defaults and
    /// `project_remembered` false.
    pub fn from_document(document: &Map<String, Value>, project: Option<&str>) -> Self {
        // Step 1: build one display text per editable row, or use the row's
        // fallback.
        let row_text_by_key = PREFERENCE_FIELDS
            .iter()
            .map(|field| {
                let text = lookup(document, field.key)
                    .map(display_value)
                    .unwrap_or_else(|| field.fallback.to_string());
                (field.key.to_string(), text)
            })
            .collect();
        let stored_keys = PREFERENCE_FIELDS
            .iter()
            .filter(|field| lookup(document, field.key).is_some())
            .map(|field| field.key.to_string())
            .collect();
        // Step 2: the project's own entry, when the file holds one.
        let project_entry = project.and_then(|name| {
            let projects = lookup(document, "gizmo.projects")?.as_object()?;
            projects.get(name)
        });
        let project_gizmo = project_entry
            .and_then(|entry| serde_json::from_value(entry.clone()).ok())
            .unwrap_or_default();
        Self {
            values: row_text_by_key,
            stored_keys,
            gizmo_icon_size: gizmo_icon_size(document),
            project: project.map(str::to_string),
            project_gizmo,
            project_remembered: project_entry.is_some(),
        }
    }

    /// Returns whether the file holds a value for `key`.
    pub fn is_stored(&self, key: &str) -> bool {
        self.stored_keys.contains(key)
    }

    /// Returns one row's display text, or an empty string when the table has
    /// no such row.
    pub fn text(&self, key: &str) -> &str {
        self.values.get(key).map(String::as_str).unwrap_or("")
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the keymap preset the file selects.
///
/// A key that is absent, blank or unknown selects the default, Blender. The
/// viewport navigation chords are resolved from the result.
pub fn keymap_preset(document: &Map<String, Value>) -> KeymapPreset {
    let Some(Value::String(name)) = lookup(document, KEYMAP_PRESET_KEY) else {
        return KeymapPreset::default();
    };
    match name.trim().to_ascii_lowercase().as_str() {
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
pub fn gizmo_scale(document: &Map<String, Value>) -> f32 {
    let parsed_scale = match lookup(document, GIZMO_SCALE_KEY) {
        Some(Value::Number(number)) => number.as_f64().map(|number| number as f32),
        Some(Value::String(text)) => text.trim().parse::<f32>().ok(),
        _ => None,
    };
    parsed_scale
        .filter(|scale| scale.is_finite())
        .unwrap_or(GIZMO_SCALE_DEFAULT)
        .clamp(GIZMO_SCALE_RANGE.0, GIZMO_SCALE_RANGE.1)
}

/// Returns the gizmo handle's hit radius the file asks for, as a multiplier on
/// the handle length.
///
/// The hover test and the press both read this one number, so a handle that
/// highlights under the pointer is a handle a press grabs. A missing, blank or
/// unparsable value keeps the default, and a value outside
/// [`GIZMO_HIT_RADIUS_RANGE`] is clamped: a zero radius would make the gizmo
/// ungrabbable.
pub fn gizmo_hit_radius(document: &Map<String, Value>) -> f32 {
    let parsed_radius = match lookup(document, GIZMO_HIT_RADIUS_KEY) {
        Some(Value::Number(number)) => number.as_f64().map(|number| number as f32),
        Some(Value::String(text)) => text.trim().parse::<f32>().ok(),
        _ => None,
    };
    parsed_radius
        .filter(|radius| radius.is_finite())
        .unwrap_or(GIZMO_HIT_RADIUS_DEFAULT)
        .clamp(GIZMO_HIT_RADIUS_RANGE.0, GIZMO_HIT_RADIUS_RANGE.1)
}

/// Returns the component gizmo types the file hides.
///
/// The value under [`GIZMO_HIDDEN_TYPES_KEY`] is an array of registered
/// component type names. Entries that are not strings are skipped, and a key
/// holding something other than an array hides nothing: a file the editor
/// cannot read that way leaves every gizmo drawing.
pub fn hidden_gizmo_types(document: &Map<String, Value>) -> Vec<String> {
    let Some(Value::Array(entries)) = lookup(document, GIZMO_HIDDEN_TYPES_KEY) else {
        return Vec::new();
    };
    entries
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
pub fn gizmo_icon_size(document: &Map<String, Value>) -> f32 {
    let parsed_size = match lookup(document, GIZMO_ICON_SIZE_KEY) {
        Some(Value::Number(number)) => number.as_f64().map(|number| number as f32),
        Some(Value::String(text)) => text.trim().parse::<f32>().ok(),
        _ => None,
    };
    parsed_size
        .filter(|size| size.is_finite())
        .unwrap_or(GIZMO_ICON_SIZE_DEFAULT)
        .clamp(GIZMO_ICON_SIZE_RANGE.0, GIZMO_ICON_SIZE_RANGE.1)
}

/// The switches the editor reads once, before its first window.
///
/// Each one decides how a window is built or how the frame loop runs, so
/// a change to the file takes effect at the next start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartupPreferences {
    /// Whether every frame is drawn ([`CONTINUOUS_REDRAW_KEY`]).
    pub continuous_redraw: bool,
    /// Whether the UI is drawn on an overlay above the scene views
    /// ([`UI_OVERLAY_KEY`]).
    pub ui_overlay: bool,
    /// Whether every view opens in a top-level window of its own
    /// ([`DETACHED_VIEWS_KEY`]).
    pub detached_views: bool,
}

impl Default for StartupPreferences {
    fn default() -> Self {
        Self {
            continuous_redraw: false,
            ui_overlay: true,
            detached_views: false,
        }
    }
}

impl StartupPreferences {
    /// Reads the three switches from one parsed document. A missing key, or
    /// one that is not a flag, keeps its default.
    pub fn from_document(document: &Map<String, Value>) -> Self {
        let defaults = Self::default();
        Self {
            continuous_redraw: flag(document, CONTINUOUS_REDRAW_KEY)
                .unwrap_or(defaults.continuous_redraw),
            ui_overlay: flag(document, UI_OVERLAY_KEY).unwrap_or(defaults.ui_overlay),
            detached_views: flag(document, DETACHED_VIEWS_KEY).unwrap_or(defaults.detached_views),
        }
    }
}

/// Reads the switches the editor starts with from the preferences file in
/// `directory`.
///
/// A missing file gives the defaults. So does one that does not read, which
/// the editor reports once its preferences watch reads the same file.
pub fn read_startup_preferences(directory: &Path) -> StartupPreferences {
    read_document(directory)
        .map(|document| StartupPreferences::from_document(&document))
        .unwrap_or_default()
}

/// Reads `key` as a flag: a boolean, the text `true` or `false`, or the
/// number `1` or `0`. Returns `None` for a missing key or any other value.
fn flag(document: &Map<String, Value>, key: &str) -> Option<bool> {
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
fn display_value(json_value: &Value) -> String {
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
pub fn parse_value(text: &str) -> Value {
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
pub fn set_key(document: &mut Map<String, Value>, key: &str, value: Value) -> Result<(), String> {
    // Step 1: refuse a key with nothing in it.
    if key.is_empty() {
        return Err(format!("`{key}` is empty"));
    }
    let segments: Vec<&str> = key.split('.').collect();
    let Some((last, parents)) = segments.split_last() else {
        return Err(format!("`{key}` is empty"));
    };
    // Step 2: walk the parent segments, creating each object that is missing.
    let mut current = document;
    for segment in parents {
        let intermediate_object = current
            .entry(segment.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        current = intermediate_object
            .as_object_mut()
            .ok_or_else(|| format!("`{segment}` in `{key}` is not an object"))?;
    }
    // Step 3: write the value under the last segment.
    current.insert(last.to_string(), value);
    Ok(())
}

/// Parses the `#rrggbbaa` text a colour preference stores into linear colour
/// channels. The code may start with `#` and may use either case; anything
/// that is not eight hex digits gives `None`.
pub fn parse_preference_color(text: &str) -> Option<[f32; 4]> {
    let digits = text.trim().trim_start_matches('#');
    if digits.len() != 8 || !digits.chars().all(|digit| digit.is_ascii_hexdigit()) {
        return None;
    }
    let byte_at = |position: usize| u8::from_str_radix(&digits[position..position + 2], 16).ok();
    Some([
        egui::ecolor::linear_f32_from_gamma_u8(byte_at(0)?),
        egui::ecolor::linear_f32_from_gamma_u8(byte_at(2)?),
        egui::ecolor::linear_f32_from_gamma_u8(byte_at(4)?),
        f32::from(byte_at(6)?) / 255.0,
    ])
}

/// Formats linear colour channels as the `#rrggbbaa` text a colour preference
/// stores, in lowercase.
pub fn format_preference_color(channels: &[f32; 4]) -> String {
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
            let Some(Value::Object(child)) = document.get_mut(parent) else {
                return;
            };
            remove_key(child, rest);
            if child.is_empty() {
                document.remove(parent);
            }
        }
    }
}

/// Reads the preferences document a write will modify.
///
/// A missing file is an empty document, so the first save creates it. A file
/// that exists and cannot be read or parsed is an error instead. Reading it as
/// empty would let the next save write a file holding only the keys it set,
/// erasing every unrelated preference.
///
/// # Errors
///
/// Returns a message naming the file when it cannot be read, is not YAML, or is
/// not a YAML mapping.
pub fn read_document(directory: &Path) -> Result<Map<String, Value>, String> {
    let path = directory.join(PREFERENCES_FILE);
    match crate::editor_files::read_yaml::<Value>(&path) {
        Ok(Some(Value::Object(document))) => Ok(document),
        Ok(Some(_)) => Err(format!("{PREFERENCES_FILE} is not a YAML mapping")),
        Ok(None) => Ok(Map::new()),
        Err(error) => Err(error.message()),
    }
}

/// Parses a preferences file's text into its document.
///
/// # Errors
///
/// Returns a message naming the file when the text is not YAML or is not a YAML
/// mapping.
pub fn parse_document(text: &str) -> Result<Map<String, Value>, String> {
    let value: Value = crate::editor_files::parse_yaml(text.as_bytes())
        .map_err(|message| format!("{PREFERENCES_FILE} is {message}"))?;
    match value {
        Value::Object(document) => Ok(document),
        _ => Err(format!("{PREFERENCES_FILE} is not a YAML mapping")),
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
pub fn write_document(directory: &Path, document: &Map<String, Value>) -> Result<(), String> {
    let path = directory.join(PREFERENCES_FILE);
    crate::editor_files::write_yaml(&path, &Value::Object(document.clone()))
        .map_err(|error| error.message())
}

/// Reads the preferences document, applies the edit and writes it back.
///
/// Use this when a caller updates only the keys it owns. The rest of the
/// document is left alone. A document that cannot be read stops the edit
/// instead of being replaced by one holding only the caller's keys.
///
/// # Errors
///
/// Returns the read's or the write's message, or the edit's own error when it
/// refuses.
pub fn update(
    directory: &Path,
    edit: impl FnOnce(&mut Map<String, Value>) -> Result<(), String>,
) -> Result<(), String> {
    let mut document = read_document(directory)?;
    edit(&mut document)?;
    write_document(directory, &document)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Creates a scratch directory of this test's own under the system temp
    /// directory, named so parallel runs do not collide.
    fn scratch_directory(label: &str) -> std::path::PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "ecs-preferences-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    /// Every editable row's key is one the document helpers can write and read
    /// back. The table, the dotted-key path and the reader therefore agree, so
    /// a duplicated or malformed key fails here instead of becoming a row whose
    /// saved value nothing reads.
    #[test]
    fn every_preference_field_round_trips_through_its_key() {
        for field in &PREFERENCE_FIELDS {
            let mut document = Map::new();
            set_key(&mut document, field.key, serde_json::json!("probe"))
                .unwrap_or_else(|error| panic!("{} cannot be written: {error}", field.key));
            assert_eq!(
                lookup(&document, field.key),
                Some(&serde_json::json!("probe")),
                "{} did not read back what the table wrote",
                field.key
            );
            let view = PreferencesView::from_document(&document, None);
            assert_eq!(view.text(field.key), "probe", "{} has no row", field.key);
        }
    }

    /// The startup switches keep their defaults in an empty document, and read
    /// booleans, text and numbers.
    #[test]
    fn the_startup_switches_read_flags_and_keep_their_defaults() {
        let mut document = Map::new();
        assert_eq!(
            StartupPreferences::from_document(&document),
            StartupPreferences::default()
        );
        set_key(&mut document, CONTINUOUS_REDRAW_KEY, Value::Bool(true)).unwrap();
        set_key(&mut document, UI_OVERLAY_KEY, Value::String("false".into())).unwrap();
        set_key(&mut document, DETACHED_VIEWS_KEY, serde_json::json!(1)).unwrap();
        assert_eq!(
            StartupPreferences::from_document(&document),
            StartupPreferences {
                continuous_redraw: true,
                ui_overlay: false,
                detached_views: true,
            }
        );
        set_key(
            &mut document,
            UI_OVERLAY_KEY,
            Value::String("sometimes".into()),
        )
        .unwrap();
        assert!(StartupPreferences::from_document(&document).ui_overlay);
    }

    #[test]
    fn a_preference_colour_round_trips_and_refuses_unusable_text() {
        let grid_colour = [0.42, 0.43, 0.46, 1.0];
        let formatted = format_preference_color(&grid_colour);
        assert!(formatted.starts_with('#'), "{formatted}");
        assert_eq!(formatted.len(), 9, "{formatted}");
        let parsed = parse_preference_color(&formatted).expect("the formatted colour parses");
        for (channel, expected) in parsed.iter().zip(grid_colour) {
            assert!((channel - expected).abs() < 0.01, "{parsed:?}");
        }
        // The alpha scales linearly and the code may be written either way up
        // and with or without the hash.
        let half_alpha = parse_preference_color("80000080").expect("no hash parses");
        assert_eq!(half_alpha[3], 128.0 / 255.0);
        assert_eq!(
            parse_preference_color("#00000000").map(|channels| channels[3]),
            Some(0.0)
        );
        assert_eq!(parse_preference_color("#fff"), None);
        assert_eq!(parse_preference_color("#gggggggg"), None);
        assert_eq!(parse_preference_color(""), None);
    }

    #[test]
    fn the_viewport_defaults_match_the_renderer_contract() {
        assert_eq!(
            VIEWPORT_FOV_DEFAULT,
            pill_renderer_api::CameraComponent::default().vertical_fov,
            "the fallback field of view is the camera component's own default"
        );
        assert_eq!(
            VIEWPORT_BACKGROUND_DEFAULT,
            pill_renderer_api::DEFAULT_BACKGROUND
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
        assert_eq!(parse_value("0.3"), serde_json::json!(0.3));
        assert_eq!(parse_value("42"), serde_json::json!(42));
        assert_eq!(parse_value("true"), serde_json::json!(true));
        assert_eq!(parse_value("code ."), serde_json::json!("code ."));
        assert_eq!(parse_value(""), serde_json::json!(""));
    }

    #[test]
    fn the_gizmo_scale_defaults_and_clamps() {
        let mut document = Map::new();
        // With no key, the default scale is used.
        assert_eq!(gizmo_scale(&document), GIZMO_SCALE_DEFAULT);
        // Both a number and a numeric string are read.
        set_key(&mut document, GIZMO_SCALE_KEY, serde_json::json!(2)).unwrap();
        assert_eq!(gizmo_scale(&document), 2.0);
        set_key(&mut document, GIZMO_SCALE_KEY, serde_json::json!("1.5")).unwrap();
        assert_eq!(gizmo_scale(&document), 1.5);
        // A value outside the range is clamped, and text that is not a number
        // keeps the default.
        set_key(&mut document, GIZMO_SCALE_KEY, serde_json::json!(0)).unwrap();
        assert_eq!(gizmo_scale(&document), GIZMO_SCALE_RANGE.0);
        set_key(&mut document, GIZMO_SCALE_KEY, serde_json::json!(9)).unwrap();
        assert_eq!(gizmo_scale(&document), GIZMO_SCALE_RANGE.1);
        set_key(&mut document, GIZMO_SCALE_KEY, serde_json::json!("huge")).unwrap();
        assert_eq!(gizmo_scale(&document), GIZMO_SCALE_DEFAULT);
        // The Preferences tab offers the row, and its fallback text shows the
        // size the default draws.
        let row = PREFERENCE_FIELDS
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
        assert_eq!(gizmo_hit_radius(&document), GIZMO_HIT_RADIUS_DEFAULT);
        // Both a number and a numeric string are read.
        set_key(&mut document, GIZMO_HIT_RADIUS_KEY, serde_json::json!(0.12)).unwrap();
        assert_eq!(gizmo_hit_radius(&document), 0.12);
        set_key(
            &mut document,
            GIZMO_HIT_RADIUS_KEY,
            serde_json::json!("0.2"),
        )
        .unwrap();
        assert_eq!(gizmo_hit_radius(&document), 0.2);
        // A value outside the range is clamped, and text that is not a number
        // keeps the default.
        set_key(&mut document, GIZMO_HIT_RADIUS_KEY, serde_json::json!(40.0)).unwrap();
        assert_eq!(gizmo_hit_radius(&document), GIZMO_HIT_RADIUS_RANGE.1);
        set_key(
            &mut document,
            GIZMO_HIT_RADIUS_KEY,
            serde_json::json!("wide"),
        )
        .unwrap();
        assert_eq!(gizmo_hit_radius(&document), GIZMO_HIT_RADIUS_DEFAULT);
    }

    #[test]
    fn the_gizmo_icon_size_defaults_and_clamps() {
        let mut document = Map::new();
        // With no key, the default is used.
        assert_eq!(gizmo_icon_size(&document), GIZMO_ICON_SIZE_DEFAULT);
        // Both a number and a numeric string are read.
        set_key(&mut document, GIZMO_ICON_SIZE_KEY, serde_json::json!(28)).unwrap();
        assert_eq!(gizmo_icon_size(&document), 28.0);
        set_key(&mut document, GIZMO_ICON_SIZE_KEY, serde_json::json!("36")).unwrap();
        assert_eq!(gizmo_icon_size(&document), 36.0);
        // A value outside the range is clamped, and text that is not a number
        // keeps the default.
        set_key(&mut document, GIZMO_ICON_SIZE_KEY, serde_json::json!(0)).unwrap();
        assert_eq!(gizmo_icon_size(&document), GIZMO_ICON_SIZE_RANGE.0);
        set_key(&mut document, GIZMO_ICON_SIZE_KEY, serde_json::json!(900)).unwrap();
        assert_eq!(gizmo_icon_size(&document), GIZMO_ICON_SIZE_RANGE.1);
        set_key(&mut document, GIZMO_ICON_SIZE_KEY, serde_json::json!("big")).unwrap();
        assert_eq!(gizmo_icon_size(&document), GIZMO_ICON_SIZE_DEFAULT);
        // The view carries the parsed size beside the row's text.
        set_key(&mut document, GIZMO_ICON_SIZE_KEY, serde_json::json!(24)).unwrap();
        let view = PreferencesView::from_document(&document, None);
        assert_eq!(view.text(GIZMO_ICON_SIZE_KEY), "24");
        assert_eq!(view.gizmo_icon_size, 24.0);
        assert_eq!(
            PreferencesView::default().gizmo_icon_size,
            GIZMO_ICON_SIZE_DEFAULT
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
        let view = PreferencesView::from_document(&document, Some("italian_brainrot"));
        assert_eq!(view.text("keymap_preset"), "preset");
        assert_eq!(view.text("snapping_steps.translation"), "0.25");
        // Keys the file does not have show the row's fallback text.
        assert_eq!(view.text("snapping_steps.rotation_degrees"), "15");
        assert_eq!(view.text("history_step_cap"), "500");
        assert_eq!(view.text("code_editor_command"), "");
        // Only the keys the file holds have something to reset.
        assert!(view.is_stored("keymap_preset"));
        assert!(!view.is_stored("history_step_cap"));
        assert!(view.project_remembered);
        assert_eq!(
            view.project_gizmo.mode,
            Some(crate::gizmo::GizmoMode::Rotate)
        );
        // A project the file never saw reads as unremembered defaults.
        let other_project_view = PreferencesView::from_document(&document, Some("project_rs"));
        assert!(!other_project_view.project_remembered);
        assert_eq!(other_project_view.project_gizmo.mode, None);
        assert_eq!(other_project_view.project.as_deref(), Some("project_rs"));
    }

    #[test]
    fn the_document_round_trips_through_the_file() {
        let directory = scratch_directory("round-trip");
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
        let directory = scratch_directory("corrupt");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join(PREFERENCES_FILE);
        let corrupt_text = "theme: [dark\n";
        std::fs::write(&path, corrupt_text).unwrap();

        let error = read_document(&directory).expect_err("an open sequence is not a document");
        assert!(
            error.contains("not valid YAML"),
            "unexpected message: {error}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            corrupt_text,
            "the file is left exactly as it was"
        );

        // A missing file is still an empty document, so the first save creates
        // it.
        std::fs::remove_file(&path).unwrap();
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
        assert!(parse_document("theme: dark\n")
            .expect("a mapping is a document")
            .contains_key("theme"));
    }

    /// Two saves in a row land: the second document replaces the first.
    #[test]
    fn a_second_save_replaces_the_first_document() {
        let directory = scratch_directory("second-save");
        let mut first_document = Map::new();
        first_document.insert("theme".to_owned(), Value::String("dark".to_owned()));
        write_document(&directory, &first_document).expect("the first save");
        let mut second_document = Map::new();
        second_document.insert("theme".to_owned(), Value::String("light".to_owned()));
        write_document(&directory, &second_document).expect("the second save");
        let stored_document = read_document(&directory).expect("the read");
        assert_eq!(
            lookup(&stored_document, THEME_PREFERENCE_KEY),
            second_document.get("theme")
        );
        assert!(!directory
            .join(PREFERENCES_FILE)
            .with_extension("tmp")
            .exists());
        let _ = std::fs::remove_dir_all(&directory);
    }

    /// An update writes its own key and leaves every other key alone.
    #[test]
    fn an_update_keeps_the_keys_it_does_not_own() {
        let directory = scratch_directory("update");
        std::fs::write(
            directory.join(PREFERENCES_FILE),
            "theme: dark\neditor.history_step_cap: 42\n",
        )
        .expect("the seeded document");
        update(&directory, |document| {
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
        let directory = scratch_directory("update-corrupt");
        let path = directory.join(PREFERENCES_FILE);
        let broken_text = "theme: [dark\n";
        std::fs::write(&path, broken_text).expect("the broken document");
        let error = update(&directory, |document| {
            document.insert("gizmo".to_owned(), Value::String("written".to_owned()));
            Ok(())
        })
        .expect_err("a broken document stops the update");
        assert!(
            error.contains("is not valid YAML"),
            "unexpected message: {error}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("the document"),
            broken_text,
            "the failed update rewrote the document"
        );
        let _ = std::fs::remove_dir_all(&directory);
    }
}
