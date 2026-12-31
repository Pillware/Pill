//! The editor's command registry: named actions, their menus and their
//! rebindable shortcuts.
//!
//! # Responsibilities
//!
//! - Model a command ([`CommandSpec`]) and the registry that owns every
//!   registration ([`CommandRegistry`]), grouped by the registering module.
//! - Work out which chords a command answers to: the active keymap preset's
//!   defaults plus the keybindings file's overrides. Report every chord that
//!   two commands answer to.
//! - Parse and format a chord as the `ctrl+shift+p` text the keybindings file
//!   uses ([`Chord`], [`KeyName`]).
//! - Model the keybindings and editor settings files ([`KeybindingsFile`],
//!   [`EditorSettings`]) and read and write the gizmo settings a project
//!   starts with ([`read_gizmo_settings`], [`write_gizmo_settings`]).
//!
//! # Design
//!
//! The registry lives in a world resource as plain data, because the
//! executable, the reloadable shell and any editor crate all read or write it.
//! The executable resolves a chord and applies the batches the shell queued.
//! The shell paints the menus and queues commands.
//!
//! An editor crate adds commands with [`CommandRegistry::register`]. A module
//! that re-registers its owner replaces that owner's previous set, so a reload
//! never leaves duplicate commands behind.
//!
//! Chords are this crate's own serde types rather than the engine's input
//! types, so the files stay stable when the engine's key vocabulary changes.
//! The conversions to and from [`pill_engine::KeyCode`] live in [`KeyName`].

// Standard library
use std::collections::BTreeMap;
use std::str::FromStr;

// External crates
use pill_engine::Entity;
use serde::{Deserialize, Serialize};

// Current crate
use crate::drain::HistoryDirection;
use crate::editor_state::EditorCommand;
use crate::hooks::events::FieldEditPhase;
use crate::layout::EditorPanel;

// =============================================================================
// Keys and chords
// =============================================================================

/// The key vocabulary command bindings use.
///
/// Deliberately small: it holds only the keys a preset or a user binding can
/// name. The conversions to and from the engine's [`pill_engine::KeyCode`]
/// both sit in the impl below.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyName {
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
    I,
    J,
    K,
    L,
    M,
    N,
    O,
    P,
    Q,
    R,
    S,
    T,
    U,
    V,
    W,
    X,
    Y,
    Z,
    Space,
    Escape,
    Enter,
    Delete,
    Left,
    Right,
    Up,
    Down,
    F1,
    F3,
    F5,
    F6,
    F10,
    F12,
    Numpad1,
    Numpad3,
    Numpad7,
}

impl KeyName {
    /// Returns the engine key this name stands for. Every name has one, so
    /// the result is always `Some`.
    pub fn engine_key(self) -> Option<pill_engine::KeyCode> {
        use pill_engine::KeyCode as K;
        Some(match self {
            Self::A => K::KeyA,
            Self::B => K::KeyB,
            Self::C => K::KeyC,
            Self::D => K::KeyD,
            Self::E => K::KeyE,
            Self::F => K::KeyF,
            Self::G => K::KeyG,
            Self::H => K::KeyH,
            Self::I => K::KeyI,
            Self::J => K::KeyJ,
            Self::K => K::KeyK,
            Self::L => K::KeyL,
            Self::M => K::KeyM,
            Self::N => K::KeyN,
            Self::O => K::KeyO,
            Self::P => K::KeyP,
            Self::Q => K::KeyQ,
            Self::R => K::KeyR,
            Self::S => K::KeyS,
            Self::T => K::KeyT,
            Self::U => K::KeyU,
            Self::V => K::KeyV,
            Self::W => K::KeyW,
            Self::X => K::KeyX,
            Self::Y => K::KeyY,
            Self::Z => K::KeyZ,
            Self::Space => K::Space,
            Self::Escape => K::Escape,
            Self::Enter => K::Enter,
            Self::Delete => K::Delete,
            Self::Left => K::ArrowLeft,
            Self::Right => K::ArrowRight,
            Self::Up => K::ArrowUp,
            Self::Down => K::ArrowDown,
            Self::F1 => K::F1,
            Self::F3 => K::F3,
            Self::F5 => K::F5,
            Self::F6 => K::F6,
            Self::F10 => K::F10,
            Self::F12 => K::F12,
            Self::Numpad1 => K::Numpad1,
            Self::Numpad3 => K::Numpad3,
            Self::Numpad7 => K::Numpad7,
        })
    }

    /// Returns this vocabulary's name for an engine key, or `None` when it
    /// names no such key. Input events are turned into chords through this.
    pub fn from_engine(key: pill_engine::KeyCode) -> Option<Self> {
        use pill_engine::KeyCode as K;
        Some(match key {
            K::KeyA => Self::A,
            K::KeyB => Self::B,
            K::KeyC => Self::C,
            K::KeyD => Self::D,
            K::KeyE => Self::E,
            K::KeyF => Self::F,
            K::KeyG => Self::G,
            K::KeyH => Self::H,
            K::KeyI => Self::I,
            K::KeyJ => Self::J,
            K::KeyK => Self::K,
            K::KeyL => Self::L,
            K::KeyM => Self::M,
            K::KeyN => Self::N,
            K::KeyO => Self::O,
            K::KeyP => Self::P,
            K::KeyQ => Self::Q,
            K::KeyR => Self::R,
            K::KeyS => Self::S,
            K::KeyT => Self::T,
            K::KeyU => Self::U,
            K::KeyV => Self::V,
            K::KeyW => Self::W,
            K::KeyX => Self::X,
            K::KeyY => Self::Y,
            K::KeyZ => Self::Z,
            K::Space => Self::Space,
            K::Escape => Self::Escape,
            K::Enter => Self::Enter,
            K::Delete => Self::Delete,
            K::ArrowLeft => Self::Left,
            K::ArrowRight => Self::Right,
            K::ArrowUp => Self::Up,
            K::ArrowDown => Self::Down,
            K::F1 => Self::F1,
            K::F3 => Self::F3,
            K::F5 => Self::F5,
            K::F6 => Self::F6,
            K::F10 => Self::F10,
            K::F12 => Self::F12,
            K::Numpad1 => Self::Numpad1,
            K::Numpad3 => Self::Numpad3,
            K::Numpad7 => Self::Numpad7,
            _ => return None,
        })
    }
}

/// One shortcut: a key plus the modifiers that must be held with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Chord {
    /// Whether the control key is part of the chord.
    pub control: bool,
    /// Whether the shift key is part of the chord.
    pub shift: bool,
    /// Whether the alt key is part of the chord.
    pub alt: bool,
    /// The key itself.
    pub key: KeyName,
}

impl Chord {
    /// Builds a chord with no modifiers.
    pub fn without_modifiers(key: KeyName) -> Self {
        Self {
            control: false,
            shift: false,
            alt: false,
            key,
        }
    }

    /// Builds a chord from a key and the modifiers held with it.
    pub fn with(key: KeyName, control: bool, shift: bool, alt: bool) -> Self {
        Self {
            control,
            shift,
            alt,
            key,
        }
    }

    /// Formats the chord the way a person reads it: `Ctrl+Shift+P`. The files
    /// keep the lowercase form [`std::fmt::Display`] writes.
    pub fn format_for_display(&self) -> String {
        let mut chord_text = String::new();
        for (is_held, modifier_name) in [
            (self.control, "Ctrl+"),
            (self.shift, "Shift+"),
            (self.alt, "Alt+"),
        ] {
            if is_held {
                chord_text.push_str(modifier_name);
            }
        }
        // The variants are named after the keys, so their names are the text.
        chord_text.push_str(&format!("{:?}", self.key));
        chord_text
    }

    /// Returns whether this chord matches a key press with these modifiers.
    pub fn matches(&self, key: pill_engine::KeyCode, modifiers: pill_engine::Modifiers) -> bool {
        KeyName::from_engine(key) == Some(self.key)
            && self.control == modifiers.control
            && self.shift == modifiers.shift
            && self.alt == modifiers.alt
    }
}

impl std::fmt::Display for KeyName {
    /// Writes the lowercase key name the files use (`space`, `f10`,
    /// `numpad1`).
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", format!("{self:?}").to_lowercase())
    }
}

impl std::fmt::Display for Chord {
    /// Writes the `ctrl+shift+p` form: the syntax the keybindings file uses,
    /// and what the conflict log prints.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.control {
            write!(formatter, "ctrl+")?;
        }
        if self.shift {
            write!(formatter, "shift+")?;
        }
        if self.alt {
            write!(formatter, "alt+")?;
        }
        write!(formatter, "{}", self.key)
    }
}

/// The reason a chord or key name could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChordParseError(pub String);

impl std::fmt::Display for ChordParseError {
    /// Writes the reason the parse failed.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

impl FromStr for Chord {
    type Err = ChordParseError;

    /// Parses a chord such as `ctrl+shift+p`: the modifiers and one key, in
    /// any order and ignoring case. `control` is accepted for `ctrl`.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut chord = Chord::without_modifiers(KeyName::Escape);
        let mut key_seen = false;
        for part in text.split('+') {
            let part = part.trim();
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => chord.control = true,
                "shift" => chord.shift = true,
                "alt" => chord.alt = true,
                _ => {
                    chord.key = KeyName::from_str(part).map_err(|_| {
                        ChordParseError(format!("unknown key `{part}` in `{text}`"))
                    })?;
                    key_seen = true;
                }
            }
        }
        if !key_seen {
            return Err(ChordParseError(format!("no key in `{text}`")));
        }
        Ok(chord)
    }
}

impl FromStr for KeyName {
    type Err = ChordParseError;

    /// Parses a key name, ignoring case. `esc` and `del` are aliases, and
    /// `return` stands for enter.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let lowercased_text = text.to_ascii_lowercase();
        let named_key = match lowercased_text.as_str() {
            "space" => Some(Self::Space),
            "escape" | "esc" => Some(Self::Escape),
            "enter" | "return" => Some(Self::Enter),
            "delete" | "del" => Some(Self::Delete),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            "f1" => Some(Self::F1),
            "f3" => Some(Self::F3),
            "f5" => Some(Self::F5),
            "f6" => Some(Self::F6),
            "f10" => Some(Self::F10),
            "f12" => Some(Self::F12),
            "numpad1" => Some(Self::Numpad1),
            "numpad3" => Some(Self::Numpad3),
            "numpad7" => Some(Self::Numpad7),
            other => {
                let mut characters = other.chars();
                match (characters.next(), characters.next()) {
                    (Some(letter), None) if letter.is_ascii_lowercase() => LETTER_KEY_NAMES
                        .get(letter as usize - 'a' as usize)
                        .copied(),
                    _ => None,
                }
            }
        };
        named_key.ok_or_else(|| ChordParseError(format!("unknown key `{text}`")))
    }
}

/// The letter keys in alphabetical order. A single letter parses by its index
/// here.
const LETTER_KEY_NAMES: [KeyName; 26] = [
    KeyName::A,
    KeyName::B,
    KeyName::C,
    KeyName::D,
    KeyName::E,
    KeyName::F,
    KeyName::G,
    KeyName::H,
    KeyName::I,
    KeyName::J,
    KeyName::K,
    KeyName::L,
    KeyName::M,
    KeyName::N,
    KeyName::O,
    KeyName::P,
    KeyName::Q,
    KeyName::R,
    KeyName::S,
    KeyName::T,
    KeyName::U,
    KeyName::V,
    KeyName::W,
    KeyName::X,
    KeyName::Y,
    KeyName::Z,
];

// =============================================================================
// Presets
// =============================================================================

/// The keymap presets the editor ships.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeymapPreset {
    /// The editor's own preset and the default: Unity-like shortcuts, with
    /// Blender's middle-button camera navigation.
    #[default]
    Pill,
    /// Blender-like shortcuts, with the scene camera's pan on the plain middle
    /// button.
    Blender,
    /// Unity-like shortcuts.
    Unity,
    /// Godot-like shortcuts.
    Godot,
    /// Unreal-Engine-like shortcuts.
    Unreal,
}

impl std::fmt::Display for KeymapPreset {
    /// Writes the preset's name as the files spell it (`pill`, `blender`,
    /// `unity`, `godot`, `unreal`).
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::Pill => "pill",
            Self::Blender => "blender",
            Self::Unity => "unity",
            Self::Godot => "godot",
            Self::Unreal => "unreal",
        };
        write!(formatter, "{name}")
    }
}

// =============================================================================
// Commands
// =============================================================================

/// One registered command.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandSpec {
    /// Stable identifier (`editor.pause_toggle`).
    pub id: String,
    /// The title that menus and the palette show.
    pub title: String,
    /// Menu path (`["Edit", "Undo"]`); an empty path means no menu bar row, and
    /// segments between the first and the last name submenus
    /// (`["File", "Help", "About"]`).
    pub menu_path: Vec<String>,
    /// The default binding per preset; a preset that is absent leaves the
    /// command unbound in it.
    pub shortcuts: BTreeMap<KeymapPreset, Vec<Chord>>,
    /// Whether a menu draws a rule above this command's row, grouping it
    /// with the rows after it.
    pub has_separator_before: bool,
    /// The icon a place draws for the command, when the place has room for
    /// one.
    pub icon: Option<crate::icons::Icon>,
    /// Every place besides the menu bar the command appears in. The menu bar
    /// row is derived from [`Self::menu_path`] in [`CommandRegistry::views`].
    pub placements: Vec<crate::placements::UiSlot>,
}

impl CommandSpec {
    /// Builds a command with a title and no menu or bindings yet.
    pub fn new(id: &str, title: &str) -> Self {
        Self {
            id: id.to_string(),
            title: title.to_string(),
            menu_path: Vec::new(),
            shortcuts: BTreeMap::new(),
            has_separator_before: false,
            icon: None,
            placements: Vec::new(),
        }
    }

    /// Sets the icon a place draws for the command.
    pub fn with_icon(mut self, icon: crate::icons::Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Adds one place the command appears in.
    pub fn place(mut self, slot: crate::placements::UiSlot) -> Self {
        self.placements.push(slot);
        self
    }

    /// Adds a menu path.
    pub fn with_menu_path(mut self, menu_path: &[&str]) -> Self {
        self.menu_path = menu_path
            .iter()
            .map(|segment| segment.to_string())
            .collect();
        self
    }

    /// Marks that a rule is drawn above this command's menu row.
    pub fn separator(mut self) -> Self {
        self.has_separator_before = true;
        self
    }

    /// Adds one default chord for a preset.
    ///
    /// # Panics
    ///
    /// Panics when `chord_text` is not valid chord text. Every caller passes a
    /// literal (the built-in table, its tests and the test extension), so a
    /// bad string is a mistake in code rather than input to handle.
    pub fn bind(mut self, preset: KeymapPreset, chord_text: &str) -> Self {
        let chord = chord_text
            .parse::<Chord>()
            .unwrap_or_else(|error| panic!("built-in chord `{chord_text}` is invalid: {error}"));
        self.shortcuts.entry(preset).or_default().push(chord);
        self
    }
}

/// Every command every owner registered, plus the preset and the file
/// overrides that decide each command's chords.
///
/// A world resource (inserted by [`CommandRegistry::ensure`]); owners are
/// keyed by the module that registered them so a re-registration replaces
/// exactly that owner's set.
#[derive(Clone, Debug, Default)]
pub struct CommandRegistry {
    commands_by_owner: BTreeMap<String, Vec<CommandSpec>>,
    chord_overrides: BTreeMap<String, Vec<Chord>>,
    preset: KeymapPreset,
}

/// The owner the editor's own commands register under.
///
/// A command with this owner is one this build implements. Every other owner
/// is a module, and its commands reach that module through [`CommandInbox`]
/// instead of a table in the executable.
pub const BUILTIN_COMMAND_OWNER: &str = "editor";

impl CommandRegistry {
    /// Builds a registry holding only the built-in commands, under owner
    /// `editor`.
    pub fn with_builtins() -> Self {
        let mut registry = Self {
            commands_by_owner: BTreeMap::new(),
            chord_overrides: BTreeMap::new(),
            preset: KeymapPreset::default(),
        };
        registry.register(BUILTIN_COMMAND_OWNER, builtin_commands());
        registry
    }

    /// Registers the registry resource in `world` and inserts the built-ins
    /// when it is absent.
    pub fn ensure(world: &mut pill_engine::World) {
        crate::commands::ensure_resource_with(world, Self::with_builtins);
    }

    /// Replaces `owner`'s registrations with `commands`.
    pub fn register(&mut self, command_owner: &str, commands: Vec<CommandSpec>) {
        self.commands_by_owner
            .insert(command_owner.to_string(), commands);
    }

    /// Drops `owner`'s registrations, as the executable does when the module
    /// that registered them has gone.
    pub fn forget(&mut self, command_owner: &str) {
        self.commands_by_owner.remove(command_owner);
    }

    /// Every owner that holds commands, in key order.
    pub fn command_owners(&self) -> impl Iterator<Item = &str> {
        self.commands_by_owner.keys().map(String::as_str)
    }

    /// Iterates every command, owners in key order; the built-in commands
    /// belong to owner `editor`.
    pub fn commands(&self) -> impl Iterator<Item = &CommandSpec> {
        self.commands_by_owner.values().flatten()
    }

    /// Returns the command with this id, whichever owner registered it.
    pub fn command(&self, id: &str) -> Option<&CommandSpec> {
        self.commands().find(|spec| spec.id == id)
    }

    /// Returns the active preset.
    pub fn preset(&self) -> KeymapPreset {
        self.preset
    }

    /// Returns how many commands the keybindings file's overrides name; the
    /// `[editor] keybindings applied` log line prints it.
    pub fn chord_override_count(&self) -> usize {
        self.chord_overrides.len()
    }

    /// Returns the chords a command currently answers to: the file's override
    /// when it names this command (an empty list means unbound), or the
    /// preset's defaults otherwise.
    ///
    /// A command with no chord for the Pill preset answers to its Unity one
    /// there, because Pill's shortcuts follow Unity's. A module that binds only
    /// the other presets so keeps its shortcut in the default one.
    pub fn effective_chords(&self, id: &str) -> Vec<Chord> {
        if let Some(chords) = self.chord_overrides.get(id) {
            return chords.clone();
        }
        let Some(spec) = self.command(id) else {
            return Vec::new();
        };
        let mut preset_chords = spec.shortcuts.get(&self.preset);
        if self.preset == KeymapPreset::Pill {
            preset_chords = preset_chords.or_else(|| spec.shortcuts.get(&KeymapPreset::Unity));
        }
        preset_chords.cloned().unwrap_or_default()
    }

    /// Applies a keybindings file: switches to its preset when it names one,
    /// replaces the overrides with its own, and returns every problem found
    /// for the caller to report.
    ///
    /// An override for a command nothing has registered is kept, so it starts
    /// working once that id exists.
    pub fn apply_keybindings_file(&mut self, keybindings_file: &KeybindingsFile) -> Vec<String> {
        let mut problems = Vec::new();
        // Step 1: switch to the file's preset when it names one.
        if let Some(preset) = keybindings_file.preset {
            self.preset = preset;
        }
        // Step 2: replace every override with the file's own list.
        self.chord_overrides.clear();
        for (id, chord_texts) in &keybindings_file.overrides {
            if self.command(id).is_none() {
                problems.push(format!(
                    "keybindings: override for unknown command `{id}` (kept; it binds once that id exists)"
                ));
            }
            let mut chords = Vec::new();
            for text in chord_texts {
                match text.parse::<Chord>() {
                    Ok(chord) => chords.push(chord),
                    Err(error) => problems.push(format!("keybindings: {error}")),
                }
            }
            self.chord_overrides.insert(id.clone(), chords);
        }
        problems
    }

    /// Returns the command a key press runs, or `None` when no command is
    /// bound to it.
    ///
    /// The first command in the registry's order wins when two share a chord;
    /// [`Self::conflicts`] reports the collision.
    pub fn resolve(
        &self,
        key: pill_engine::KeyCode,
        modifiers: pill_engine::Modifiers,
    ) -> Option<&CommandSpec> {
        self.commands().find(|spec| {
            self.effective_chords(&spec.id)
                .iter()
                .any(|chord| chord.matches(key, modifiers))
        })
    }

    /// Returns every chord bound to more than one command, with the ids
    /// involved.
    pub fn conflicts(&self) -> Vec<(Chord, Vec<String>)> {
        let mut by_chord: BTreeMap<Chord, Vec<String>> = BTreeMap::new();
        for spec in self.commands() {
            for chord in self.effective_chords(&spec.id) {
                by_chord.entry(chord).or_default().push(spec.id.clone());
            }
        }
        by_chord
            .into_iter()
            .filter(|(_, ids)| ids.len() > 1)
            .collect()
    }

    /// Returns the commands as plain data, in the registry's order. The
    /// frame's snapshot carries these rows, so the menus and the palette build
    /// themselves without touching the world.
    pub fn views(&self) -> Vec<CommandView> {
        self.commands_by_owner
            .iter()
            .flat_map(|(owner, specs)| {
                specs.iter().map(move |spec| {
                    // A menu path is the one way to say a command is in a
                    // menu, so add the menu bar place the path stands for.
                    let mut placements = spec.placements.clone();
                    if !spec.menu_path.is_empty()
                        && !placements
                            .iter()
                            .any(|slot| matches!(slot, crate::placements::UiSlot::MenuBar { .. }))
                    {
                        placements.push(crate::placements::UiSlot::MenuBar {
                            path: spec.menu_path.clone(),
                        });
                    }
                    CommandView {
                        id: spec.id.clone(),
                        title: spec.title.clone(),
                        menu_path: spec.menu_path.clone(),
                        has_separator_before: spec.has_separator_before,
                        command_owner: owner.clone(),
                        icon: spec.icon,
                        shortcut: self
                            .effective_chords(&spec.id)
                            .first()
                            .map(Chord::format_for_display),
                        placements,
                    }
                })
            })
            .collect()
    }
}

/// One registered command as the UI sees it.
///
/// It is a copy, not a borrow. The frame's snapshot keeps these rows after the
/// world borrow ends, and a row's label and presence must come from the
/// registry that produced it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandView {
    /// Stable identifier (`editor.pause_toggle`).
    pub id: String,
    /// The title a menu row shows.
    pub title: String,
    /// The menu path; an empty path means no menu row.
    pub menu_path: Vec<String>,
    /// Whether a rule is drawn above the row.
    pub has_separator_before: bool,
    /// The crate that registered the command: `editor` for a built-in, the
    /// module name for everything a module owns.
    pub command_owner: String,
    /// The icon a place draws for the command, when it has one.
    pub icon: Option<crate::icons::Icon>,
    /// The first chord the active keymap binds to the command, as a menu shows
    /// it (`Ctrl+Shift+P`), or `None` when nothing is bound.
    pub shortcut: Option<String>,
    /// Every place the command appears in, including the menu bar row its
    /// path produces.
    pub placements: Vec<crate::placements::UiSlot>,
}

impl CommandView {
    /// Whether the editor's own code implements this command.
    ///
    /// A built-in draws a row only when the menu model has an action for it;
    /// a module's command always does, because running it is the module's own
    /// business.
    pub fn is_builtin(&self) -> bool {
        self.command_owner == BUILTIN_COMMAND_OWNER
    }
}

/// Returns the shortcut a menu shows for the command `command_id`, or `None`
/// when no such command is registered or nothing is bound to it.
pub fn find_command_shortcut<'a>(commands: &'a [CommandView], command_id: &str) -> Option<&'a str> {
    commands
        .iter()
        .find(|command| command.id == command_id)
        .and_then(|command| command.shortcut.as_deref())
}

/// One module's command set, as it queues it during `register`.
///
/// A module cannot write the registry itself. The executable binds each set to
/// the module's liveness marker, so a set whose module has unloaded is dropped
/// instead of leaving rows nothing answers.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandRegistration {
    /// The crate registering the commands.
    pub command_owner: String,
    /// The complete set, which replaces whatever that owner registered before.
    pub commands: Vec<CommandSpec>,
}

/// The command registrations queued since the executable last looked.
#[derive(Debug, Default)]
pub struct CommandRegistrations {
    /// The registrations, oldest first.
    pending_registrations: Vec<CommandRegistration>,
    /// The draw functions the modules asked for, oldest first.
    pending_draws: Vec<crate::placements::CommandDrawRequest>,
}

impl CommandRegistrations {
    /// Queues one set, as a module's `register` does.
    pub fn push(&mut self, registration: CommandRegistration) {
        self.pending_registrations.push(registration);
    }

    /// Takes every queued registration and leaves the queue empty.
    pub fn drain(&mut self) -> Vec<CommandRegistration> {
        std::mem::take(&mut self.pending_registrations)
    }

    /// Queues one draw function a module wants used for one place.
    pub fn push_draw(&mut self, request: crate::placements::CommandDrawRequest) {
        self.pending_draws.push(request);
    }

    /// Takes every queued draw request and leaves the queue empty.
    pub fn drain_draws(&mut self) -> Vec<crate::placements::CommandDrawRequest> {
        std::mem::take(&mut self.pending_draws)
    }

    /// Registers the resource in `world` and inserts it when it is absent.
    pub fn ensure(world: &mut pill_engine::World) {
        crate::commands::ensure_resource::<Self>(world);
    }
}

impl pill_engine::Resource for CommandRegistrations {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }
}

impl pill_engine::Resource for CommandRegistry {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }
}

/// Groups the registry's commands by their top-level menu, in command order.
/// Commands with no menu path are left out.
pub fn build_menu_tree(registry: &CommandRegistry) -> BTreeMap<String, Vec<&CommandSpec>> {
    let mut commands_by_menu: BTreeMap<String, Vec<&CommandSpec>> = BTreeMap::new();
    for spec in registry.commands() {
        let Some(top_menu) = spec.menu_path.first() else {
            continue;
        };
        commands_by_menu
            .entry(top_menu.clone())
            .or_default()
            .push(spec);
    }
    commands_by_menu
}

/// The built-in commands every editor has (owner `editor`).
///
/// This table is what the menu bar draws: a command with a menu path gets a
/// row. Its label is the command's title, except on the gizmo's space row,
/// which shows the space the gizmo is in, and on the play row, which follows
/// the run mode. A spec marked [`CommandSpec::separator`] has a line drawn
/// above its row. Removing a spec here removes its row.
fn builtin_commands() -> Vec<CommandSpec> {
    use KeymapPreset::{Blender, Godot, Pill, Unity, Unreal};
    let mut commands = vec![
        // Saving the layout carries no menu row: `Menu::ALL` has no Layout
        // menu, so a menu path here would describe a row the bar can never
        // draw.
        CommandSpec::new("editor.save_layout", "Save Layout")
            .bind(Pill, "ctrl+shift+l")
            .bind(Blender, "ctrl+alt+s")
            .bind(Unity, "ctrl+shift+l")
            .bind(Godot, "ctrl+alt+l")
            .bind(Unreal, "ctrl+shift+l"),
        // The pop-out pair: Pop Out moves a tab into its own window, and
        // Redock takes every tab of that window back into the main dock. The
        // tab's own context menu is the only place that knows which tab, so
        // neither command takes a menu path or a chord. The shell draws that
        // menu itself.
        CommandSpec::new("editor.popout_panel", "Pop Out Panel"),
        CommandSpec::new("editor.redock_panel", "Redock Popped Panels"),
        CommandSpec::new("editor.command_palette", "Command Palette")
            .bind(Pill, "ctrl+shift+p")
            .bind(Blender, "f3")
            .bind(Unity, "ctrl+shift+p")
            .bind(Godot, "ctrl+shift+p")
            .bind(Unreal, "ctrl+shift+p"),
        CommandSpec::new("editor.undo", "Undo")
            .with_menu_path(&["Edit", "Undo"])
            .bind(Pill, "ctrl+z")
            .bind(Blender, "ctrl+z")
            .bind(Unity, "ctrl+z")
            .bind(Godot, "ctrl+z")
            .bind(Unreal, "ctrl+z"),
        CommandSpec::new("editor.redo", "Redo")
            .with_menu_path(&["Edit", "Redo"])
            .bind(Pill, "ctrl+y")
            .bind(Blender, "ctrl+shift+z")
            .bind(Unity, "ctrl+y")
            .bind(Godot, "ctrl+shift+z")
            .bind(Unreal, "ctrl+y"),
        // The clipboard commands have no built-in action: a ctrl+c/x/v press
        // resolves to them and queues an invocation no module takes, so it
        // changes nothing in the world. A focused text field's own Edit
        // handling is what carries the key.
        CommandSpec::new("editor.copy", "Copy")
            .with_menu_path(&["Edit", "Copy"])
            .bind(Pill, "ctrl+c")
            .bind(Blender, "ctrl+c")
            .bind(Unity, "ctrl+c")
            .bind(Godot, "ctrl+c")
            .bind(Unreal, "ctrl+c"),
        CommandSpec::new("editor.cut", "Cut")
            .with_menu_path(&["Edit", "Cut"])
            .bind(Pill, "ctrl+x")
            .bind(Blender, "ctrl+x")
            .bind(Unity, "ctrl+x")
            .bind(Godot, "ctrl+x")
            .bind(Unreal, "ctrl+x"),
        CommandSpec::new("editor.paste", "Paste")
            .with_menu_path(&["Edit", "Paste"])
            .bind(Pill, "ctrl+v")
            .bind(Blender, "ctrl+v")
            .bind(Unity, "ctrl+v")
            .bind(Godot, "ctrl+v")
            .bind(Unreal, "ctrl+v"),
        // The transform tools: the chords are the ones Unity and
        // Unreal already use, and Blender's own grab/rotate/scale keys. The
        // titles are the viewport toolbar's row labels, so the panel and
        // the palette show the same word for a tool.
        CommandSpec::new("editor.tool_translate", "Translate")
            .bind(Pill, "w")
            .bind(Blender, "g")
            .bind(Unity, "w")
            .bind(Godot, "w")
            .bind(Unreal, "w"),
        CommandSpec::new("editor.tool_rotate", "Rotate")
            .bind(Pill, "e")
            .bind(Blender, "r")
            .bind(Unity, "e")
            .bind(Godot, "e")
            .bind(Unreal, "e"),
        CommandSpec::new("editor.tool_scale", "Scale")
            .bind(Pill, "r")
            .bind(Blender, "s")
            .bind(Unity, "r")
            .bind(Godot, "r")
            .bind(Unreal, "r"),
        // Unbound on purpose: the space toggle appears in the palette
        // and the viewport toolbar, and no preset has a free chord that
        // would also mean "local". The title names both spaces.
        CommandSpec::new("editor.tool_space_toggle", "Local / World Space"),
        CommandSpec::new("editor.tool_snap_toggle", "Snap")
            .bind(Pill, "ctrl+shift+x")
            .bind(Blender, "shift+x")
            .bind(Unity, "ctrl+shift+x")
            .bind(Godot, "ctrl+shift+x")
            .bind(Unreal, "ctrl+shift+x"),
        CommandSpec::new("editor.grid_toggle", "Grid"),
        // The simulation controls, which the menu bar's play toolbar draws.
        CommandSpec::new("editor.play_toggle", "Play / Stop Simulation")
            .bind(Pill, "ctrl+p")
            .bind(Blender, "ctrl+p")
            .bind(Unity, "ctrl+p")
            .bind(Godot, "ctrl+p")
            .bind(Unreal, "ctrl+p"),
        // Ctrl+P binds Play, and Ctrl+Shift+P opens the palette in every
        // preset but Blender's, so Pause takes Ctrl+Alt+P there. Blender's
        // pause stays on Space, which no other Blender binding uses.
        CommandSpec::new("editor.pause_toggle", "Pause / Resume Simulation")
            .bind(Pill, "ctrl+alt+p")
            .bind(Blender, "space")
            .bind(Unity, "ctrl+alt+p")
            .bind(Godot, "ctrl+alt+p")
            .bind(Unreal, "ctrl+alt+p"),
        CommandSpec::new("editor.step", "Step One Frame")
            .bind(Pill, "f10")
            .bind(Blender, "right")
            .bind(Unity, "f10")
            .bind(Godot, "f6")
            .bind(Unreal, "f10"),
        // Gives the keyboard and mouse back to the editor while the game
        // holds them. F1 binds it in every preset; the keybindings file
        // rebinds it for a project that uses F1 for something of its own. No
        // menu row: the key works while the game has the pointer, when the
        // menu cannot be reached.
        CommandSpec::new("editor.game_input_release", "Release Game Input")
            .bind(Pill, "f1")
            .bind(Blender, "f1")
            .bind(Unity, "f1")
            .bind(Godot, "f1")
            .bind(Unreal, "f1"),
        // The editor UI debugger's toggle: a development tool. F12 binds it in every preset, and a
        // function key runs its command even while a text field has focus.
        CommandSpec::new("editor.ui_debugger_toggle", "Editor UI Debugger")
            .bind(Pill, "f12")
            .bind(Blender, "f12")
            .bind(Unity, "f12")
            .bind(Godot, "f12")
            .bind(Unreal, "f12"),
        // The Entities tab's actions: creation makes one empty entity, and
        // deletion clears the selection in the same step. No chords: the
        // palette and the tab's context menu can both reach them.
        CommandSpec::new("editor.entity_create", "New Entity"),
        CommandSpec::new("editor.entity_delete", "Delete Entity")
            .with_menu_path(&["Edit", "Delete Entity"])
            .separator(),
        // The rows that create, open and write the scene document. Open acts on the
        // scene selected in the Assets tab. Save As carries no chord, like the
        // other chordless rows, because the menu and the palette reach it.
        CommandSpec::new("editor.scene_new", "New Scene")
            .with_menu_path(&["File", "New Scene"])
            .bind(Pill, "ctrl+n")
            .bind(Blender, "ctrl+n")
            .bind(Unity, "ctrl+n")
            .bind(Godot, "ctrl+n")
            .bind(Unreal, "ctrl+n"),
        CommandSpec::new("editor.scene_open", "Open Scene").with_menu_path(&["File", "Open Scene"]),
        CommandSpec::new("editor.scene_save", "Save Scene")
            .with_menu_path(&["File", "Save Scene"])
            .bind(Pill, "ctrl+s")
            .bind(Blender, "ctrl+s")
            .bind(Unity, "ctrl+s")
            .bind(Godot, "ctrl+s")
            .bind(Unreal, "ctrl+s"),
        CommandSpec::new("editor.scene_save_as", "Save Scene As")
            .with_menu_path(&["File", "Save Scene As"])
            .separator(),
        // The Assets dialogs' buttons. The Assets tab offers both, so neither
        // has a menu bar row.
        CommandSpec::new("editor.asset.create", "Create Asset..."),
        CommandSpec::new("editor.asset.rename", "Rename Asset"),
        // File's trailing rows: the sidecar write, the two settings tabs and
        // quitting.
        CommandSpec::new("editor.asset_write_meta", "Write Asset Meta")
            .with_menu_path(&["File", "Write Asset Meta"]),
        CommandSpec::new("editor.editor_settings_open", "Editor Settings")
            .with_menu_path(&["File", "Editor Settings"])
            .separator(),
        // The project's settings tab, under the editor's own: every declared
        // project and module setting, with the file each value comes from.
        CommandSpec::new("editor.project_settings_open", "Project Settings")
            .with_menu_path(&["File", "Project Settings"]),
        // File's Help submenu, above the quit row.
        CommandSpec::new("editor.about", "About Pill Editor").with_menu_path(&[
            "File",
            "Help",
            "About Pill Editor",
        ]),
        CommandSpec::new("editor.reset_factory_settings", "Reset Factory Settings")
            .with_menu_path(&["File", "Help", "Reset Factory Settings"]),
        CommandSpec::new("editor.quit", "Quit Editor")
            .with_menu_path(&["File", "Quit Editor"])
            .separator(),
        // One more scene view, ahead of the Window menu's tab rows: no chord,
        // because the menu and the palette can reach it.
        CommandSpec::new("editor.scene_new_view", "New Scene View")
            .with_menu_path(&["Window", "New Scene View"])
            .separator(),
    ];
    // Window: one row per built-in tab, in `EditorPanel::ALL` order, and the id
    // names the tab it activates. A scene view's title carries its number
    // (`Scene`, `Scene 2`, ...), and a module panel has no row.
    for tab in EditorPanel::ALL {
        let title = tab.title();
        commands.push(
            CommandSpec::new(
                &format!("editor.window_{}", tab.wire_name()),
                title.as_str(),
            )
            .with_menu_path(&["Window", title.as_str()]),
        );
    }
    // The way back from any arrangement of those tabs, below them.
    commands.push(
        CommandSpec::new("editor.reset_layout", "Reset Layout")
            .with_menu_path(&["Window", "Reset Layout"])
            .separator()
            .bind(Pill, "alt+r")
            .bind(Blender, "ctrl+alt+r")
            .bind(Unity, "alt+r")
            .bind(Godot, "ctrl+alt+r")
            .bind(Unreal, "alt+r"),
    );
    commands
}

// =============================================================================
// Files
// =============================================================================

/// The keybindings file: the active preset and the per-command chord
/// overrides.
///
/// Shape: `{ "preset": "unity", "overrides": { "editor.pause_toggle": ["space"] } }`.
/// A command missing from `overrides` keeps its preset binding; a command
/// listed with an empty array is unbound.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct KeybindingsFile {
    /// The preset to activate; absent keeps the current one.
    #[serde(default)]
    pub preset: Option<KeymapPreset>,
    /// Per-command chord lists replacing the preset's bindings.
    #[serde(default)]
    pub overrides: BTreeMap<String, Vec<String>>,
}

/// The typed view of the editor settings file: the theme layer, the gizmo entry,
/// the snapping steps, the viewport settings, the code editor command and the
/// history limits.
///
/// The Editor Settings tab reads and writes the same document key by key through
/// [`crate::editor_settings`]; the two owners only ever change their own keys.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EditorSettings {
    /// The user theme layer's file, absolute or relative to the state
    /// directory.
    #[serde(default)]
    pub theme: Option<String>,
    /// Transform snapping steps, in world units and degrees.
    #[serde(default)]
    pub snapping_steps: Option<SnappingSteps>,
    /// The gizmo tool's persisted state.
    #[serde(default)]
    pub gizmo: Option<StoredGizmoSettings>,
    /// The scene viewport's persisted settings.
    #[serde(default)]
    pub viewport: Option<StoredViewportSettings>,
    /// The command that opens the user's code editor.
    #[serde(default)]
    pub code_editor_command: Option<String>,
    /// Maximum undo steps kept (absent uses the history default, 500).
    #[serde(default)]
    pub history_step_cap: Option<usize>,
    /// Undo memory budget in megabytes (absent uses the default, 256).
    #[serde(default)]
    pub history_memory_budget_mb: Option<usize>,
}

/// Snapping steps the gizmo's drags use.
///
/// Every step has a default, because the toolbar's step popups and the
/// Editor Settings rows write one key at a time: a file can hold the translation
/// step alone. A required field would make that file unreadable as a whole,
/// and every other setting in it would fall back to its default too.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct SnappingSteps {
    /// Translation step in world units.
    #[serde(default = "default_translation_step")]
    pub translation: f32,
    /// Rotation step in degrees.
    #[serde(default = "default_rotation_step")]
    pub rotation_degrees: f32,
    /// Scale step, as a factor increment.
    #[serde(default = "default_scale_step")]
    pub scale: f32,
}

/// The translation step an editor settings file without one uses: the gizmo's own
/// default.
fn default_translation_step() -> f32 {
    crate::gizmo::GizmoSettings::default().translate_step
}

/// The rotation step an editor settings file without one uses: the gizmo's own
/// default.
fn default_rotation_step() -> f32 {
    crate::gizmo::GizmoSettings::default().rotate_step_degrees
}

/// The scale step an editor settings file without one uses: the gizmo's own
/// default.
fn default_scale_step() -> f32 {
    crate::gizmo::GizmoSettings::default().scale_step
}

/// The scene viewport's persisted settings: the camera's field of view, its
/// background colour, the grid's line colour and the grid's line width.
///
/// The colours are `#rrggbbaa` text in the file, and the grid colour's alpha is
/// the grid's visibility.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StoredViewportSettings {
    /// The scene camera's vertical field of view, in degrees.
    #[serde(default)]
    pub fov: Option<f32>,
    /// The colour each scene view's background clears to, as `#rrggbbaa` text.
    #[serde(default)]
    pub background: Option<String>,
    /// The scene grid's line colour, as `#rrggbbaa` text; an alpha of zero
    /// hides the grid.
    #[serde(default)]
    pub grid_colour: Option<String>,
    /// The scene grid's line width, in pixels.
    #[serde(default)]
    pub grid_line_width: Option<f32>,
}

/// The scene viewport's settings with their defaults applied: the camera's
/// vertical field of view in degrees, the background colour and the grid's
/// line colour (both in linear channels), and the grid's line width in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewportSettings {
    /// The scene camera's vertical field of view, in degrees.
    pub fov: f32,
    /// The colour each scene view's background clears to.
    pub background: [f32; 4],
    /// The scene grid's line colour; an alpha of zero hides the grid.
    pub grid_colour: [f32; 4],
    /// The scene grid's line width, in pixels.
    pub grid_line_width: f32,
}

impl Default for ViewportSettings {
    fn default() -> Self {
        Self {
            fov: crate::editor_settings::VIEWPORT_FOV_DEFAULT,
            background: crate::editor_settings::VIEWPORT_BACKGROUND_DEFAULT,
            grid_colour: crate::editor_settings::VIEWPORT_GRID_COLOUR_DEFAULT,
            grid_line_width: crate::editor_settings::VIEWPORT_GRID_LINE_WIDTH_DEFAULT,
        }
    }
}

impl ViewportSettings {
    /// Returns whether the scene grid draws: its colour's alpha is above zero.
    pub fn is_grid_visible(&self) -> bool {
        self.grid_colour[3] > 0.0
    }

    /// Builds the viewport settings an editor settings document describes, using
    /// the default for any value the document leaves out or writes as invalid.
    pub fn from_editor_settings(editor_settings: &EditorSettings) -> Self {
        let Some(viewport) = &editor_settings.viewport else {
            return Self::default();
        };
        let mut viewport_settings = Self::default();
        if let Some(fov) = viewport.fov.filter(|fov| fov.is_finite()) {
            viewport_settings.fov = fov.clamp(
                crate::editor_settings::VIEWPORT_FOV_RANGE.0,
                crate::editor_settings::VIEWPORT_FOV_RANGE.1,
            );
        }
        if let Some(background) = viewport
            .background
            .as_deref()
            .and_then(crate::editor_settings::parse_setting_color)
        {
            viewport_settings.background = background;
        }
        if let Some(grid_colour) = viewport
            .grid_colour
            .as_deref()
            .and_then(crate::editor_settings::parse_setting_color)
        {
            viewport_settings.grid_colour = grid_colour;
        }
        if let Some(grid_line_width) = viewport
            .grid_line_width
            .filter(|grid_line_width| grid_line_width.is_finite())
        {
            viewport_settings.grid_line_width = grid_line_width.clamp(
                crate::editor_settings::VIEWPORT_GRID_LINE_WIDTH_RANGE.0,
                crate::editor_settings::VIEWPORT_GRID_LINE_WIDTH_RANGE.1,
            );
        }
        viewport_settings
    }
}

/// Reads the scene viewport's settings the editor settings file holds. A missing or
/// unreadable file gives the defaults and never an error.
pub fn read_viewport_settings(directory: &std::path::Path) -> ViewportSettings {
    let editor_settings =
        crate::editor_files::read_yaml::<EditorSettings>(&directory.join(EDITOR_SETTINGS_FILE))
            .ok()
            .flatten()
            .unwrap_or_default();
    ViewportSettings::from_editor_settings(&editor_settings)
}

/// The gizmo tool's persisted state.
///
/// The top-level fields hold the last-used values; `projects` remembers a
/// choice per project, keyed by the project directory's name, so moving
/// between projects brings each one's tool back.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StoredGizmoSettings {
    /// The last active mode, when one was chosen.
    #[serde(default)]
    pub mode: Option<crate::gizmo::GizmoMode>,
    /// The last active space, when one was chosen.
    #[serde(default)]
    pub space: Option<crate::gizmo::GizmoSpace>,
    /// Whether the translate and scale drags snapped, when the toggle was
    /// used.
    #[serde(default)]
    pub snap_grid: Option<bool>,
    /// Whether the rotate drag snapped, when the toggle was used.
    #[serde(default)]
    pub snap_angle: Option<bool>,
    /// The older single snapping toggle an existing file may still hold. It is
    /// read as the value of both flags and never written.
    #[serde(default)]
    pub snap: Option<bool>,
    /// The component gizmo types the editor hides.
    #[serde(default)]
    pub hidden_types: Vec<String>,
    /// Per-project overrides, by project directory name.
    #[serde(default)]
    pub projects: BTreeMap<String, StoredProjectGizmoSettings>,
}

/// One project's gizmo choices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StoredProjectGizmoSettings {
    /// The project's last active mode.
    #[serde(default)]
    pub mode: Option<crate::gizmo::GizmoMode>,
    /// The project's last active space.
    #[serde(default)]
    pub space: Option<crate::gizmo::GizmoSpace>,
    /// The project's last grid snapping toggle.
    #[serde(default)]
    pub snap_grid: Option<bool>,
    /// The project's last angle snapping toggle.
    #[serde(default)]
    pub snap_angle: Option<bool>,
    /// The project's older single snapping toggle, read as both flags and
    /// never written.
    #[serde(default)]
    pub snap: Option<bool>,
}

/// The editor settings file's name, next to the layout file.
///
/// Declared here rather than in an editor frontend: the executable reads the
/// file and applies the shell's save commands to it, and both sides link this
/// crate.
pub const EDITOR_SETTINGS_FILE: &str = "editor_settings.yaml";

/// The keybindings file's name, next to the layout file.
///
/// The executable watches it and applies every change through
/// [`CommandRegistry::apply_keybindings_file`]; the preset and the overrides
/// it holds decide what each shortcut does.
pub const KEYBINDINGS_FILE: &str = "keybindings.yaml";

/// Reads the gizmo settings a project starts a session with.
///
/// The file's last-used values are applied first, then the project's own
/// remembered entry, then the defaults for anything neither sets. The snapping
/// steps come from the file alone, one set for every project. A missing or
/// unreadable file gives the defaults and never an error, so the tool works
/// before anyone changes a setting.
pub fn read_gizmo_settings(
    directory: &std::path::Path,
    project_directory_name: &str,
) -> crate::gizmo::GizmoSettings {
    // Step 1: read the file, treating a missing or unreadable one as empty.
    let editor_settings =
        crate::editor_files::read_yaml::<EditorSettings>(&directory.join(EDITOR_SETTINGS_FILE))
            .ok()
            .flatten()
            .unwrap_or_default();
    let mut gizmo_settings = crate::gizmo::GizmoSettings::default();
    if let Some(steps) = editor_settings.snapping_steps {
        gizmo_settings.translate_step = steps.translation;
        gizmo_settings.rotate_step_degrees = steps.rotation_degrees;
        gizmo_settings.scale_step = steps.scale;
    }
    let Some(gizmo) = &editor_settings.gizmo else {
        return gizmo_settings;
    };
    // Step 2: take the file's last-used values.
    if let Some(mode) = gizmo.mode {
        gizmo_settings.mode = mode;
    }
    if let Some(space) = gizmo.space {
        gizmo_settings.space = space;
    }
    if let Some(snap) = gizmo.snap {
        gizmo_settings.snap_grid = snap;
        gizmo_settings.snap_angle = snap;
    }
    if let Some(snap_grid) = gizmo.snap_grid {
        gizmo_settings.snap_grid = snap_grid;
    }
    if let Some(snap_angle) = gizmo.snap_angle {
        gizmo_settings.snap_angle = snap_angle;
    }
    // Step 3: let this project's own entry win.
    if let Some(project_entry) = gizmo.projects.get(project_directory_name) {
        if let Some(mode) = project_entry.mode {
            gizmo_settings.mode = mode;
        }
        if let Some(space) = project_entry.space {
            gizmo_settings.space = space;
        }
        if let Some(snap) = project_entry.snap {
            gizmo_settings.snap_grid = snap;
            gizmo_settings.snap_angle = snap;
        }
        if let Some(snap_grid) = project_entry.snap_grid {
            gizmo_settings.snap_grid = snap_grid;
        }
        if let Some(snap_angle) = project_entry.snap_angle {
            gizmo_settings.snap_angle = snap_angle;
        }
    }
    gizmo_settings
}

/// Writes one project's gizmo choices into the editor settings file.
///
/// This reads the document, changes only the gizmo keys and writes it back,
/// so every other key survives. The top-level fields hold the values written
/// last. A project without an entry of its own starts from those values; a
/// project with an entry starts from them with its own entry applied on top.
/// The write goes through a temporary file and a rename, so the live reload
/// reader never sees a half-written document.
///
/// # Errors
///
/// Returns a message when the file cannot be read, is not a YAML mapping, or
/// cannot be written back.
pub fn write_gizmo_settings(
    directory: &std::path::Path,
    project_directory_name: &str,
    gizmo_settings: &crate::gizmo::GizmoSettings,
) -> Result<(), String> {
    // Edit the document rather than writing a new one. A document that cannot
    // be read stops the save; overwriting it with one holding only `gizmo`
    // would erase every other key.
    crate::editor_settings::update_document(directory, |document| {
        let mut gizmo = document
            .get("gizmo")
            .and_then(|gizmo_value| gizmo_value.as_object().cloned())
            .unwrap_or_default();
        gizmo.insert("mode".to_string(), serde_json::json!(gizmo_settings.mode));
        gizmo.insert("space".to_string(), serde_json::json!(gizmo_settings.space));
        gizmo.insert(
            "snap_grid".to_string(),
            serde_json::json!(gizmo_settings.snap_grid),
        );
        gizmo.insert(
            "snap_angle".to_string(),
            serde_json::json!(gizmo_settings.snap_angle),
        );
        gizmo.remove("snap");
        let mut projects = gizmo
            .get("projects")
            .and_then(|projects_value| projects_value.as_object().cloned())
            .unwrap_or_default();
        projects.insert(
            project_directory_name.to_string(),
            serde_json::json!({
                "mode": gizmo_settings.mode,
                "space": gizmo_settings.space,
                "snap_grid": gizmo_settings.snap_grid,
                "snap_angle": gizmo_settings.snap_angle,
            }),
        );
        gizmo.insert("projects".to_string(), serde_json::Value::Object(projects));
        document.insert("gizmo".to_string(), serde_json::Value::Object(gizmo));
        Ok(())
    })
}

/// Writes the component gizmo types the editor hides into the editor settings
/// file.
///
/// This reads the document, changes only the `gizmo.hidden_types` key and
/// writes it back, so every other key survives. The list is what a reload and
/// the next session start from, which is why the executable owns the write.
///
/// # Errors
///
/// Returns a message when the file cannot be read, is not a YAML mapping, or
/// cannot be written back.
pub fn write_gizmo_hidden_types(
    directory: &std::path::Path,
    hidden_types: &[String],
) -> Result<(), String> {
    crate::editor_settings::update_document(directory, |document| {
        let mut gizmo = document
            .get("gizmo")
            .and_then(|gizmo_value| gizmo_value.as_object().cloned())
            .unwrap_or_default();
        gizmo.insert(
            "hidden_types".to_string(),
            serde_json::Value::Array(
                hidden_types
                    .iter()
                    .map(|type_name| serde_json::Value::String(type_name.clone()))
                    .collect(),
            ),
        );
        document.insert("gizmo".to_string(), serde_json::Value::Object(gizmo));
        Ok(())
    })
}

/// What a command invocation is about: the entity, asset or view the person
/// acted on.
///
/// A place that draws a command knows its subject: `InspectorComponentHeader`
/// knows its entity and component, `AssetContextMenu` knows the file, and
/// `ViewportToolbox` knows the view. A place that names one of the editor's
/// own commands has no subject.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum CommandTarget {
    /// No subject: a menu row, the palette or a shortcut.
    #[default]
    None,
    /// An entity, and the component when the place belongs to one component.
    Entity {
        /// The entity the place was drawn for.
        entity: Entity,
        /// The component's registered type name, when the place is per
        /// component.
        component: Option<String>,
    },
    /// An asset, by its project-relative key.
    Asset(String),
    /// A scene view, by index.
    View(u8),
}

/// One command the person asked for, with the subject it was asked about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandInvocation {
    /// The id the command registered under.
    pub id: String,
    /// What the invocation is about.
    pub target: CommandTarget,
}

impl CommandInvocation {
    /// An invocation of `id` with no subject, which is what a menu row, the
    /// palette and a shortcut produce.
    pub fn without_target(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            target: CommandTarget::None,
        }
    }

    /// The entity the invocation is about, when it is about one.
    pub fn entity(&self) -> Option<Entity> {
        match self.target {
            CommandTarget::Entity { entity, .. } => Some(entity),
            _ => None,
        }
    }

    /// The component the invocation is about, when the place is per component.
    pub fn component_name(&self) -> Option<&str> {
        match &self.target {
            CommandTarget::Entity { component, .. } => component.as_deref(),
            _ => None,
        }
    }
}

/// The world resource that carries the commands the person ran to the modules
/// that own them.
///
/// A module reads its own ids in a system of its own. The shell cannot call
/// into a module's code, and a reloadable module must not hand function
/// pointers across the reload boundary. An invocation no module takes within
/// [`COMMAND_INVOCATION_LIFETIME_FRAMES`] frames is dropped, so the queue
/// cannot grow without bound.
#[derive(Clone, Debug, Default)]
pub struct CommandInbox {
    /// The invocations, oldest first, each with the number of frames it has
    /// waited.
    pending_invocations: Vec<(CommandInvocation, u32)>,
}

/// How many frames an invocation waits for its module to take it.
pub const COMMAND_INVOCATION_LIFETIME_FRAMES: u32 = 120;

impl CommandInbox {
    /// Queues one invocation, as the executable does when a place reports it.
    pub fn push(&mut self, invocation: CommandInvocation) {
        self.pending_invocations.push((invocation, 0));
    }

    /// Takes every queued invocation of the command registered under `id`.
    pub fn take(&mut self, id: &str) -> Vec<CommandInvocation> {
        let mut taken_invocations = Vec::new();
        self.pending_invocations.retain(|(invocation, _)| {
            if invocation.id == id {
                taken_invocations.push(invocation.clone());
                false
            } else {
                true
            }
        });
        taken_invocations
    }

    /// Ages every waiting invocation by one frame and drops the ones nobody
    /// took, returning how many were dropped.
    pub fn age(&mut self) -> usize {
        let earlier_pending_invocation_count = self.pending_invocations.len();
        self.pending_invocations.retain_mut(|(_, frames_waited)| {
            *frames_waited += 1;
            *frames_waited < COMMAND_INVOCATION_LIFETIME_FRAMES
        });
        earlier_pending_invocation_count - self.pending_invocations.len()
    }

    /// Returns how many invocations are waiting.
    pub fn len(&self) -> usize {
        self.pending_invocations.len()
    }

    /// Returns whether no invocation is waiting.
    pub fn is_empty(&self) -> bool {
        self.pending_invocations.is_empty()
    }
}

impl pill_engine::Resource for CommandInbox {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }
}

/// Which form of an asset's path a person asked to copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetPathForm {
    /// The path below the asset root, the one the editor shows and game code
    /// loads the asset by.
    Relative,
    /// The file's full path on this computer.
    Absolute,
}

/// The world resource holding the engine mutations queued by command
/// handlers.
///
/// The shell has no `Engine`, so its handlers queue [`EditorCommand`]s
/// instead; the executable applies each batch at the frame boundary through
/// [`crate::drain::apply_pending_batches`].
#[derive(Clone, Debug, Default)]
pub struct PendingEditorCommands {
    /// The queued batches, drained by the executable.
    pub batches: Vec<PendingCommandBatch>,
    /// Asset keys the shell asked the executable to show in the platform's
    /// file manager, in request order.
    ///
    /// They are not commands: showing a file changes nothing in the world, so
    /// there is nothing to undo. The shell also cannot reach the asset root;
    /// only the executable knows where the project lives and which file
    /// manager the OS has.
    pub reveal_asset_keys: Vec<String>,
    /// Asset keys whose path the shell asked the executable to put on the
    /// clipboard, with the form asked for, in request order. Only the
    /// executable reaches the clipboard and knows where the asset root is.
    pub asset_path_copies: Vec<(String, AssetPathForm)>,
    /// Keys the shell asked the editor to show in the Assets panel, in request
    /// order. Not commands either: moving a selection changes nothing in the
    /// world, and only the executable owns the panel's open folder.
    pub focus_asset_keys: Vec<String>,
    /// Entities the shell asked the editor to show in the Entities panel, in
    /// request order. Not commands either: revealing a row changes nothing in
    /// the world, and only the executable owns the panels.
    pub entity_focuses: Vec<Entity>,
    /// Camera moves the shell asked a scene view for, with the view they belong
    /// to, in request order.
    ///
    /// Not commands either: a scene view's camera belongs to the executable,
    /// not to a world component, so the shared drain cannot apply them. The
    /// executable takes them off this list the same way it takes the focus
    /// requests.
    pub scene_camera_requests: Vec<(u8, crate::navigation::SceneCameraRequest)>,
    /// Editor setting previews the Editor Settings tab queued while a control is
    /// dragged: one `(key, text)` pair per previewed row. The executable
    /// applies them over the file document without writing the file and takes
    /// the list each frame, so a preview that stops arriving disappears.
    pub editor_setting_previews: Vec<(String, String)>,
}

impl PendingEditorCommands {
    /// Queues a batch that is applied but never recorded as an undo step
    /// (pause, step, a scripted command that is not an edit).
    pub fn push(&mut self, commands: Vec<EditorCommand>) {
        self.batches.push(PendingCommandBatch {
            commands,
            is_recorded: false,
            history_label: String::new(),
            coalesce_key: None,
            replay_direction: None,
            replay_label: None,
            field_edit_phase: FieldEditPhase::Committed,
        });
    }

    /// Queues the batch that replays one step of the undo history.
    ///
    /// The batch keeps `replay_direction` because the step is popped before
    /// its commands run. When a replay fails, the executable puts the step back
    /// on the side it came from; without that, the history would claim an edit
    /// that never happened. `history_label` is the step's own label, which the
    /// editor API's history callback reports.
    pub fn push_replay(
        &mut self,
        commands: Vec<EditorCommand>,
        replay_direction: HistoryDirection,
        history_label: Option<&str>,
    ) {
        self.batches.push(PendingCommandBatch {
            commands,
            is_recorded: false,
            history_label: String::new(),
            coalesce_key: None,
            replay_direction: Some(replay_direction),
            replay_label: history_label.map(str::to_string),
            field_edit_phase: FieldEditPhase::Committed,
        });
    }

    /// Asks the executable to show `asset_key` in the platform's file manager.
    /// It is relative to the asset root that holds it (the project's `res` or
    /// a module's resources).
    pub fn reveal_asset(&mut self, asset_key: impl Into<String>) {
        self.reveal_asset_keys.push(asset_key.into());
    }

    /// Takes the reveal requests that are waiting for the executable.
    pub fn take_reveal_asset_keys(&mut self) -> Vec<String> {
        std::mem::take(&mut self.reveal_asset_keys)
    }

    /// Asks the executable to put the path of `asset_key` on the clipboard in
    /// the form `path_form` names.
    pub fn copy_asset_path(&mut self, asset_key: impl Into<String>, path_form: AssetPathForm) {
        self.asset_path_copies.push((asset_key.into(), path_form));
    }

    /// Takes the path copies that are waiting for the executable.
    pub fn take_asset_path_copies(&mut self) -> Vec<(String, AssetPathForm)> {
        std::mem::take(&mut self.asset_path_copies)
    }

    /// Asks the editor to show `asset_key` in the Assets panel: the panel opens
    /// the folder that holds the asset and flashes it, without moving the
    /// selection.
    pub fn focus_asset(&mut self, asset_key: impl Into<String>) {
        self.focus_asset_keys.push(asset_key.into());
    }

    /// Takes the focus requests that are waiting for the executable.
    pub fn take_focus_asset_keys(&mut self) -> Vec<String> {
        std::mem::take(&mut self.focus_asset_keys)
    }

    /// Asks the editor to show `entity` in the Entities panel: the panel
    /// scrolls its row into view and flashes it, without moving the selection.
    pub fn focus_entity(&mut self, entity: Entity) {
        self.entity_focuses.push(entity);
    }

    /// Takes the entity focus requests that are waiting for the executable.
    pub fn take_entity_focuses(&mut self) -> Vec<Entity> {
        std::mem::take(&mut self.entity_focuses)
    }

    /// Asks one scene view's camera to do something. `view_index` is the scene
    /// view's index, the same one its tab carries.
    pub fn request_scene_camera(
        &mut self,
        view_index: usize,
        scene_camera_request: crate::navigation::SceneCameraRequest,
    ) {
        self.scene_camera_requests
            .push((view_index as u8, scene_camera_request));
    }

    /// Takes the camera requests that are waiting for the executable.
    pub fn take_scene_camera_requests(
        &mut self,
    ) -> Vec<(u8, crate::navigation::SceneCameraRequest)> {
        std::mem::take(&mut self.scene_camera_requests)
    }

    /// Queues an editor setting preview `(key, text)` for the running editor. The
    /// pair is never written to the editor settings file.
    pub fn push_editor_setting_preview(
        &mut self,
        editor_setting_key: String,
        preview_text: String,
    ) {
        self.editor_setting_previews
            .push((editor_setting_key, preview_text));
    }

    /// Takes the editor setting previews that are waiting for the executable.
    pub fn take_editor_setting_previews(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.editor_setting_previews)
    }

    /// Queues an edit the history should record as one undo step.
    ///
    /// `coalesce_key` merges continuous edits (a slider drag) that arrive
    /// back to back under the same key into the previous step.
    pub fn push_recorded(
        &mut self,
        commands: Vec<EditorCommand>,
        history_label: impl Into<String>,
        coalesce_key: Option<String>,
    ) {
        self.push_recorded_with_phase(
            commands,
            history_label,
            coalesce_key,
            FieldEditPhase::Committed,
        );
    }

    /// [`Self::push_recorded`] with the interaction phase its field edits
    /// report to the editor API's callbacks.
    ///
    /// A continuous control queues [`FieldEditPhase::Interactive`] frames while
    /// it is dragged and one [`FieldEditPhase::Committed`] batch on release;
    /// every other edit is a single committed batch.
    pub fn push_recorded_with_phase(
        &mut self,
        commands: Vec<EditorCommand>,
        history_label: impl Into<String>,
        coalesce_key: Option<String>,
        field_edit_phase: FieldEditPhase,
    ) {
        self.batches.push(PendingCommandBatch {
            commands,
            is_recorded: true,
            history_label: history_label.into(),
            coalesce_key,
            replay_direction: None,
            replay_label: None,
            field_edit_phase,
        });
    }
}

/// One queued batch and what the executable does with it at the frame
/// boundary.
#[derive(Clone, Debug)]
pub struct PendingCommandBatch {
    /// The commands to apply, in order.
    pub commands: Vec<EditorCommand>,
    /// Whether the batch is an edit the history records.
    pub is_recorded: bool,
    /// History label, when recorded.
    pub history_label: String,
    /// Continuous-edit key, when recorded.
    pub coalesce_key: Option<String>,
    /// The history move this batch replays, when it is one.
    pub replay_direction: Option<HistoryDirection>,
    /// The label of the history step this batch replays, when the replay
    /// came from one.
    pub replay_label: Option<String>,
    /// The interaction phase its field edits report to the editor API's
    /// callbacks.
    pub field_edit_phase: FieldEditPhase,
}

impl pill_engine::Resource for PendingEditorCommands {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }
}

/// Registers `T` and inserts the value `build_initial_value` builds when the
/// world holds none, then returns the stored value.
///
/// Registering the type is what a reload depends on: a generation that finds
/// the previous generation's value keeps it and still declares the type in
/// the world's resource table. The insert happens only when nothing is
/// stored, so a reload keeps the value the previous generation set.
///
/// # Panics
///
/// Panics when the world refuses the type's registration and stores no value.
pub fn ensure_resource_with<T: pill_engine::Resource>(
    world: &mut pill_engine::World,
    build_initial_value: impl FnOnce() -> T,
) -> &mut T {
    world.register_resource::<T>();
    if world.get_resource::<T>().is_none() {
        world.insert_resource(build_initial_value());
    }
    world
        .get_resource_mut::<T>()
        .expect("the resource was registered and inserted just above")
}

/// Registers `T` and inserts its default when the world holds none, then
/// returns the stored value.
///
/// The same two steps as [`ensure_resource_with`], for a resource whose
/// initial value is its default.
///
/// # Panics
///
/// Panics when the world refuses the type's registration and stores no value.
pub fn ensure_resource<T: pill_engine::Resource + Default>(
    world: &mut pill_engine::World,
) -> &mut T {
    ensure_resource_with(world, T::default)
}

/// Inserts every command resource the editor relies on, keeping the values a
/// previous generation set.
pub fn ensure_command_resources(world: &mut pill_engine::World) {
    CommandRegistry::ensure(world);
    ensure_resource::<CommandInbox>(world);
    CommandRegistrations::ensure(world);
    ensure_resource::<PendingEditorCommands>(world);
    ensure_resource::<crate::editor_state::EntityPickRequest>(world);
    crate::history::CommandHistory::ensure(world);
    crate::scene_workflow::SceneSession::ensure(world);
    // The editor API's callbacks: a registry for the requests the executable
    // binds, the queue modules register through, the notices a callback
    // posted, and the state the watch compares to report selection and tool
    // changes. All of them exist before the first frame, so a module's
    // `register` has somewhere to queue and the shell has something to read.
    crate::hooks::EditorHookRegistry::ensure(world);
    crate::hooks::EditorHookRequests::ensure(world);
    crate::hooks::HookNotices::ensure(world);
    crate::hooks::HookWatch::ensure(world);
    crate::viewport::EditorViewportState::ensure(world);
    // The state and draw functions module commands are drawn from.
    crate::placements::CommandStates::ensure(world);
    crate::placements::CommandDraws::ensure(world);
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A file whose snapping block holds only the translation step still reads
    /// as a whole. The toolbar's grid-steps popup writes such a block: the
    /// missing steps take the gizmo's defaults, and the viewport settings
    /// beside them still apply.
    #[test]
    fn a_partial_snapping_block_keeps_the_rest_of_the_file_readable() {
        let file_text = "snapping_steps:\n  translation: 0.25\nviewport:\n  fov: 75\n  background: '#9c6c6cff'\n";
        let file_settings = crate::editor_files::parse_yaml::<EditorSettings>(file_text.as_bytes())
            .expect("a partial snapping block parses");
        let snapping_steps = file_settings
            .snapping_steps
            .expect("the snapping block is read");
        let gizmo_defaults = crate::gizmo::GizmoSettings::default();
        assert_eq!(snapping_steps.translation, 0.25);
        assert_eq!(
            snapping_steps.rotation_degrees,
            gizmo_defaults.rotate_step_degrees
        );
        assert_eq!(snapping_steps.scale, gizmo_defaults.scale_step);
        let viewport_settings = ViewportSettings::from_editor_settings(&file_settings);
        assert_eq!(viewport_settings.fov, 75.0);
        assert_eq!(
            Some(viewport_settings.background),
            crate::editor_settings::parse_setting_color("#9c6c6cff")
        );
    }

    /// The gizmo choices round-trip through the editor settings file, and the
    /// keys another writer owns survive.
    #[test]
    fn gizmo_settings_round_trip_and_preserve_other_keys() {
        let directory = std::env::temp_dir().join(format!(
            "ecs-gizmo-settings-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join(EDITOR_SETTINGS_FILE),
            "theme: dark\nhistory_step_cap: 42\n",
        )
        .unwrap();
        let gizmo_settings = crate::gizmo::GizmoSettings {
            mode: crate::gizmo::GizmoMode::Rotate,
            space: crate::gizmo::GizmoSpace::Local,
            snap_grid: true,
            snap_angle: true,
            ..crate::gizmo::GizmoSettings::default()
        };
        write_gizmo_settings(&directory, "italian_brainrot", &gizmo_settings).unwrap();
        // A second project's write keeps the first project's entry.
        let other_project_settings = crate::gizmo::GizmoSettings {
            mode: crate::gizmo::GizmoMode::Scale,
            ..crate::gizmo::GizmoSettings::default()
        };
        write_gizmo_settings(&directory, "project_rs", &other_project_settings).unwrap();
        let editor_settings_bytes = std::fs::read(directory.join(EDITOR_SETTINGS_FILE)).unwrap();
        let document: serde_json::Value =
            crate::editor_files::parse_yaml(&editor_settings_bytes).unwrap();
        assert_eq!(document["theme"], "dark");
        assert_eq!(document["history_step_cap"], 42);
        assert_eq!(
            document["gizmo"]["projects"]["italian_brainrot"]["mode"],
            "rotate"
        );
        assert_eq!(document["gizmo"]["projects"]["project_rs"]["mode"], "scale");

        let read_back_settings = read_gizmo_settings(&directory, "italian_brainrot");
        assert_eq!(read_back_settings.mode, crate::gizmo::GizmoMode::Rotate);
        assert_eq!(read_back_settings.space, crate::gizmo::GizmoSpace::Local);
        assert!(read_back_settings.snap_grid);
        assert!(read_back_settings.snap_angle);
        // A project the file never saw keeps the last-used values.
        let unknown_project_settings = read_gizmo_settings(&directory, "circus_demo");
        assert_eq!(
            unknown_project_settings.mode,
            crate::gizmo::GizmoMode::Scale
        );
        // And no file at all gives the defaults.
        let empty_directory = std::env::temp_dir().join("ecs-gizmo-nonexistent-dir");
        let default_settings = read_gizmo_settings(&empty_directory, "anything");
        assert_eq!(default_settings, crate::gizmo::GizmoSettings::default());
        // A profile whose layout was never saved has no directory yet: the
        // write creates it instead of failing.
        let fresh_directory = directory.join("unsaved-profile");
        write_gizmo_settings(&fresh_directory, "italian_brainrot", &gizmo_settings).unwrap();
        assert_eq!(
            read_gizmo_settings(&fresh_directory, "italian_brainrot").mode,
            crate::gizmo::GizmoMode::Rotate
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    /// An editor settings file written by the older single snapping toggle starts a
    /// session with both snapping flags on, and the next save replaces the old
    /// key with the two new ones.
    #[test]
    fn an_old_single_snap_setting_turns_both_snapping_flags_on() {
        let directory = std::env::temp_dir().join(format!(
            "ecs-gizmo-snap-migration-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join(EDITOR_SETTINGS_FILE),
            "gizmo:\n  snap: true\n  projects:\n    legacy_project:\n      snap: true\n",
        )
        .unwrap();
        for project in ["another_project", "legacy_project"] {
            assert!(
                read_gizmo_settings(&directory, project).snap_grid,
                "{project} starts with grid snapping on"
            );
            assert!(
                read_gizmo_settings(&directory, project).snap_angle,
                "{project} starts with angle snapping on"
            );
        }

        // The next save replaces the old key with the two new ones.
        let gizmo_settings = crate::gizmo::GizmoSettings {
            snap_grid: true,
            snap_angle: true,
            ..crate::gizmo::GizmoSettings::default()
        };
        write_gizmo_settings(&directory, "legacy_project", &gizmo_settings).unwrap();
        let document: serde_json::Value = crate::editor_files::parse_yaml(
            &std::fs::read(directory.join(EDITOR_SETTINGS_FILE)).unwrap(),
        )
        .unwrap();
        assert!(document["gizmo"].get("snap").is_none());
        assert_eq!(document["gizmo"]["snap_grid"], true);
        assert_eq!(document["gizmo"]["snap_angle"], true);
        assert_eq!(
            document["gizmo"]["projects"]["legacy_project"]["snap_grid"],
            true
        );
        assert!(document["gizmo"]["projects"]["legacy_project"]
            .get("snap")
            .is_none());

        // A new key beside the old one wins over it, so a file carrying both
        // never turns a flag the person switched off back on.
        std::fs::write(
            directory.join(EDITOR_SETTINGS_FILE),
            "gizmo:\n  snap: true\n  snap_grid: false\n  snap_angle: false\n",
        )
        .unwrap();
        assert!(!read_gizmo_settings(&directory, "another_project").snap_grid);
        assert!(!read_gizmo_settings(&directory, "another_project").snap_angle);
        let _ = std::fs::remove_dir_all(&directory);
    }

    /// The viewport settings start at their defaults, take the file's values
    /// when it holds them, and keep the default for a value it writes as
    /// invalid.
    #[test]
    fn viewport_settings_resolve_from_editor_settings_with_defaults() {
        assert_eq!(
            ViewportSettings::from_editor_settings(&EditorSettings::default()),
            ViewportSettings::default()
        );
        assert!(
            ViewportSettings::default().is_grid_visible(),
            "the grid starts visible"
        );
        let mut editor_settings = EditorSettings {
            viewport: Some(StoredViewportSettings {
                fov: Some(42.0),
                background: Some("#00000000".to_string()),
                grid_colour: Some("#ff0000ff".to_string()),
                grid_line_width: Some(2.5),
            }),
            ..EditorSettings::default()
        };
        let mut viewport_settings = ViewportSettings::from_editor_settings(&editor_settings);
        assert_eq!(viewport_settings.fov, 42.0);
        assert_eq!(viewport_settings.background[3], 0.0);
        assert!((viewport_settings.grid_colour[0] - 1.0).abs() < 0.001);
        assert_eq!(viewport_settings.grid_line_width, 2.5);
        assert!(viewport_settings.is_grid_visible());

        editor_settings.viewport = Some(StoredViewportSettings {
            fov: Some(500.0),
            background: Some("not a colour".to_string()),
            grid_colour: Some("#ff000000".to_string()),
            grid_line_width: Some(100.0),
        });
        viewport_settings = ViewportSettings::from_editor_settings(&editor_settings);
        assert_eq!(
            viewport_settings.fov,
            crate::editor_settings::VIEWPORT_FOV_RANGE.1
        );
        assert_eq!(
            viewport_settings.grid_line_width,
            crate::editor_settings::VIEWPORT_GRID_LINE_WIDTH_RANGE.1,
            "a line width past the range is clamped to its widest"
        );
        assert_eq!(
            viewport_settings.background,
            crate::editor_settings::VIEWPORT_BACKGROUND_DEFAULT
        );
        assert!(
            !viewport_settings.is_grid_visible(),
            "a grid colour with no alpha hides the grid"
        );
    }

    #[test]
    fn chords_parse_and_format_round_trip() {
        let chord: Chord = "ctrl+shift+p".parse().unwrap();
        assert!(chord.control && chord.shift && !chord.alt);
        assert_eq!(chord.key, KeyName::P);
        assert_eq!(chord.to_string(), "ctrl+shift+p");
        let plain_chord: Chord = "space".parse().unwrap();
        assert_eq!(plain_chord, Chord::without_modifiers(KeyName::Space));
        assert!("ctrl+".parse::<Chord>().is_err());
        assert!("ctrl+bogus".parse::<Chord>().is_err());
        assert!("hyper+x".parse::<Chord>().is_err());
    }

    #[test]
    fn presets_rebind_builtins_and_overrides_win() {
        let mut registry = CommandRegistry::with_builtins();
        let pause_command_id = "editor.pause_toggle";
        // Pill is the default and pauses on Ctrl+Alt+P; Blender on Space.
        assert_eq!(registry.preset(), KeymapPreset::Pill);
        assert_eq!(
            registry.effective_chords(pause_command_id),
            vec![Chord::with(KeyName::P, true, false, true)]
        );
        let blender_keybindings: KeybindingsFile =
            serde_json::from_str(r#"{ "preset": "blender" }"#).unwrap();
        assert!(registry
            .apply_keybindings_file(&blender_keybindings)
            .is_empty());
        assert_eq!(
            registry.effective_chords(pause_command_id),
            vec![Chord::without_modifiers(KeyName::Space)]
        );
        // Switching the preset rebinds without touching any command. Unity
        // gives Ctrl+P to Play, so Pause answers to Ctrl+Alt+P there.
        let keybindings: KeybindingsFile =
            serde_json::from_str(r#"{ "preset": "unity" }"#).unwrap();
        assert!(registry.apply_keybindings_file(&keybindings).is_empty());
        assert_eq!(
            registry.effective_chords(pause_command_id),
            vec![Chord::with(KeyName::P, true, false, true)]
        );
        assert_eq!(
            registry.effective_chords("editor.play_toggle"),
            vec![Chord::with(KeyName::P, true, false, false)]
        );
        // A single override wins on top of the preset.
        let override_keybindings: KeybindingsFile = serde_json::from_str(
            r#"{ "preset": "unity", "overrides": { "editor.pause_toggle": ["ctrl+j"] } }"#,
        )
        .unwrap();
        assert!(registry
            .apply_keybindings_file(&override_keybindings)
            .is_empty());
        assert_eq!(
            registry.effective_chords(pause_command_id),
            vec![Chord::with(KeyName::J, true, false, false)]
        );
        // An empty list unbinds it.
        let unbinding_keybindings: KeybindingsFile =
            serde_json::from_str(r#"{ "overrides": { "editor.pause_toggle": [] } }"#).unwrap();
        registry.apply_keybindings_file(&unbinding_keybindings);
        assert!(registry.effective_chords(pause_command_id).is_empty());
    }

    /// The default preset binds every built-in command the other presets bind,
    /// and a module's command that names no Pill chord keeps its Unity one.
    #[test]
    fn the_pill_preset_binds_every_command_that_has_a_chord() {
        let mut registry = CommandRegistry::with_builtins();
        for spec in registry.commands() {
            assert_eq!(
                spec.shortcuts.contains_key(&KeymapPreset::Pill),
                !spec.shortcuts.is_empty(),
                "{} has a chord in some presets but none in Pill",
                spec.id
            );
        }
        assert!(registry.conflicts().is_empty());
        registry.register(
            "pill_gadget_editor",
            vec![CommandSpec::new("gadget.snap", "Snap to Gadget")
                .bind(KeymapPreset::Blender, "ctrl+j")
                .bind(KeymapPreset::Unity, "ctrl+k")],
        );
        assert_eq!(
            registry.effective_chords("gadget.snap"),
            vec![Chord::with(KeyName::K, true, false, false)]
        );
    }

    /// The game input release command answers to F1 in every preset, F1 is
    /// free there, and a keybindings override rebinds it like any other
    /// command.
    #[test]
    fn the_release_command_answers_to_f1_in_every_preset() {
        let mut registry = CommandRegistry::with_builtins();
        let release_command_id = "editor.game_input_release";
        for preset in ["pill", "blender", "unity", "godot", "unreal"] {
            let keybindings: KeybindingsFile =
                serde_json::from_str(&format!(r#"{{ "preset": "{preset}" }}"#)).unwrap();
            assert!(registry.apply_keybindings_file(&keybindings).is_empty());
            assert_eq!(
                registry.effective_chords(release_command_id),
                vec![Chord::without_modifiers(KeyName::F1)],
                "the release command answers to F1 in {preset}"
            );
            assert!(registry.conflicts().is_empty(), "F1 is free in {preset}");
        }
        let override_keybindings: KeybindingsFile =
            serde_json::from_str(r#"{ "overrides": { "editor.game_input_release": ["ctrl+r"] } }"#)
                .unwrap();
        assert!(registry
            .apply_keybindings_file(&override_keybindings)
            .is_empty());
        assert_eq!(
            registry.effective_chords(release_command_id),
            vec![Chord::with(KeyName::R, true, false, false)]
        );
        assert_eq!(
            registry
                .resolve(pill_engine::KeyCode::F1, pill_engine::Modifiers::default())
                .map(|spec| spec.id.as_str()),
            None,
            "the override takes F1 away from the release command"
        );
    }

    #[test]
    fn conflicts_and_unknown_overrides_are_reported() {
        let mut registry = CommandRegistry::with_builtins();
        let keybindings: KeybindingsFile = serde_json::from_str(
            r#"{ "overrides": { "editor.pause_toggle": ["f10"], "editor.nope": ["x"] } }"#,
        )
        .unwrap();
        let problems = registry.apply_keybindings_file(&keybindings);
        assert!(problems
            .iter()
            .any(|problem| problem.contains("editor.nope")));
        // The second file replaces the first one's overrides. Step takes
        // space, which the Blender preset gives to pause, so both
        // commands answer to one chord.
        let conflicting_keybindings: KeybindingsFile = serde_json::from_str(
            r#"{ "preset": "blender", "overrides": { "editor.step": ["space"] } }"#,
        )
        .unwrap();
        assert!(registry
            .apply_keybindings_file(&conflicting_keybindings)
            .is_empty());
        let conflicts = registry.conflicts();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].0, Chord::without_modifiers(KeyName::Space));
        assert!(conflicts[0].1.contains(&"editor.pause_toggle".to_string()));
        assert!(conflicts[0].1.contains(&"editor.step".to_string()));
    }

    #[test]
    fn command_owners_replace_their_own_set_only() {
        let mut registry = CommandRegistry::with_builtins();
        registry.register(
            "pill_gadget_editor",
            vec![
                CommandSpec::new("spline_editor.reset_offset", "Reset Spline Offset")
                    .with_menu_path(&["Spline", "Reset Offset"])
                    .bind(KeymapPreset::Blender, "ctrl+j"),
            ],
        );
        assert!(registry.command("spline_editor.reset_offset").is_some());
        assert!(registry.command("editor.pause_toggle").is_some());
        // The menu tree lists it under its top segment, beside the built-ins.
        let menus = build_menu_tree(&registry);
        assert!(menus.contains_key("Spline"));
        assert!(menus.contains_key("Edit"));
        assert!(!menus.contains_key("editor.command_palette"));
        // The next generation re-registers; nothing duplicates.
        registry.register(
            "pill_gadget_editor",
            vec![CommandSpec::new(
                "spline_editor.reset_offset",
                "Reset Spline Offset",
            )],
        );
        assert_eq!(
            registry
                .commands()
                .filter(|spec| spec.id.starts_with("spline_editor."))
                .count(),
            1
        );
    }

    #[test]
    fn resolve_finds_the_first_matching_command() {
        let registry = CommandRegistry::with_builtins();
        let modifiers = pill_engine::Modifiers::default();
        let resolved_command = registry.resolve(pill_engine::KeyCode::F10, modifiers);
        assert_eq!(
            resolved_command.map(|spec| spec.id.as_str()),
            Some("editor.step")
        );
        assert!(registry
            .resolve(pill_engine::KeyCode::KeyQ, modifiers)
            .is_none());
    }

    /// The palette, undo, redo and UI debugger commands answer to their
    /// preset's chord through [`CommandRegistry::resolve`].
    #[test]
    fn palette_undo_redo_and_ui_debugger_resolve_by_their_chords() {
        let mut registry = CommandRegistry::with_builtins();
        let command_ids = [
            "editor.command_palette",
            "editor.undo",
            "editor.redo",
            "editor.ui_debugger_toggle",
        ];
        for preset in ["pill", "blender", "unity", "godot", "unreal"] {
            let keybindings: KeybindingsFile =
                serde_json::from_str(&format!(r#"{{ "preset": "{preset}" }}"#)).unwrap();
            assert!(registry.apply_keybindings_file(&keybindings).is_empty());
            for command_id in command_ids {
                let chords = registry.effective_chords(command_id);
                assert_eq!(chords.len(), 1, "{command_id} has one chord in {preset}");
                let chord = chords[0];
                let key_code = chord
                    .key
                    .engine_key()
                    .expect("the chord names an engine key");
                let modifiers = pill_engine::Modifiers {
                    shift: chord.shift,
                    control: chord.control,
                    alt: chord.alt,
                    super_key: false,
                };
                assert_eq!(
                    registry
                        .resolve(key_code, modifiers)
                        .map(|spec| spec.id.as_str()),
                    Some(command_id),
                    "{command_id} resolves by {chord} in {preset}"
                );
            }
        }
    }

    #[test]
    fn views_carry_the_command_owner_and_a_forgotten_command_owner_loses_its_rows() {
        let mut registry = CommandRegistry::with_builtins();
        registry.register(
            "pill_gadget_editor",
            vec![CommandSpec::new("gadget.snap", "Snap to Gadget")
                .with_menu_path(&["Gadget", "Snap"])],
        );
        let gadget_view = registry
            .views()
            .into_iter()
            .find(|view| view.id == "gadget.snap")
            .expect("the module's command is a view");
        assert_eq!(gadget_view.command_owner, "pill_gadget_editor");
        assert!(!gadget_view.is_builtin());
        let built_in_view = registry
            .views()
            .into_iter()
            .find(|view| view.id == "editor.pause_toggle")
            .expect("the built-ins are views");
        assert!(built_in_view.is_builtin());
        // The owners list is what the executable prunes against its markers.
        assert!(registry
            .command_owners()
            .any(|command_owner| command_owner == "pill_gadget_editor"));
        registry.forget("pill_gadget_editor");
        assert!(registry.command("gadget.snap").is_none());
        assert!(registry.command("editor.pause_toggle").is_some());
        assert!(!registry
            .command_owners()
            .any(|command_owner| command_owner == "pill_gadget_editor"));
    }

    /// A menu row shows the active keymap's chord, so a preset change, a
    /// rebinding and an unbinding each reach it.
    #[test]
    fn a_views_shortcut_follows_the_active_keymap() {
        let shortcut_of = |registry: &CommandRegistry, command_id: &str| {
            find_command_shortcut(&registry.views(), command_id).map(str::to_owned)
        };
        let mut registry = CommandRegistry::with_builtins();
        registry.apply_keybindings_file(&KeybindingsFile {
            preset: Some(KeymapPreset::Unity),
            overrides: BTreeMap::new(),
        });
        assert_eq!(
            shortcut_of(&registry, "editor.command_palette").as_deref(),
            Some("Ctrl+Shift+P")
        );
        assert_eq!(
            shortcut_of(&registry, "editor.tool_translate").as_deref(),
            Some("W")
        );
        assert_eq!(shortcut_of(&registry, "editor.entity_create"), None);
        registry.apply_keybindings_file(&KeybindingsFile {
            preset: Some(KeymapPreset::Blender),
            overrides: [
                ("editor.undo".to_owned(), vec!["alt+f5".to_owned()]),
                ("editor.redo".to_owned(), Vec::new()),
            ]
            .into_iter()
            .collect(),
        });
        assert_eq!(
            shortcut_of(&registry, "editor.tool_translate").as_deref(),
            Some("G")
        );
        assert_eq!(
            shortcut_of(&registry, "editor.undo").as_deref(),
            Some("Alt+F5")
        );
        assert_eq!(shortcut_of(&registry, "editor.redo"), None);
    }

    #[test]
    fn an_invocation_waiting_for_its_module_ages_out() {
        let entity = pill_engine::Entity::from_raw(1, 0);
        let mut inbox = CommandInbox::default();
        inbox.push(CommandInvocation::without_target("gadget.snap"));
        inbox.push(CommandInvocation {
            id: "gadget.open".to_string(),
            target: CommandTarget::Entity {
                entity,
                component: Some("GadgetComponent".to_string()),
            },
        });
        // A module takes its own ids and leaves the rest waiting.
        let taken_invocations = inbox.take("gadget.snap");
        assert_eq!(
            taken_invocations,
            vec![CommandInvocation::without_target("gadget.snap")]
        );
        assert_eq!(inbox.len(), 1);
        assert_eq!(taken_invocations[0].entity(), None);
        // The one nobody took is dropped after its lifetime, not left forever.
        let mut waited_frame_count = 0;
        while !inbox.is_empty() {
            inbox.age();
            waited_frame_count += 1;
            assert!(waited_frame_count <= COMMAND_INVOCATION_LIFETIME_FRAMES);
        }
        assert_eq!(waited_frame_count, COMMAND_INVOCATION_LIFETIME_FRAMES);
    }

    #[test]
    fn an_entity_target_carries_its_component() {
        let entity = pill_engine::Entity::from_raw(7, 0);
        let invocation = CommandInvocation {
            id: "gadget.open".to_string(),
            target: CommandTarget::Entity {
                entity,
                component: Some("GadgetComponent".to_string()),
            },
        };
        assert_eq!(invocation.entity(), Some(entity));
        assert_eq!(invocation.component_name(), Some("GadgetComponent"));
        assert_eq!(CommandTarget::default(), CommandTarget::None);
    }

    /// A focus request queues no command: it only asks the executable to show
    /// the item in its panel, and it never changes the selection.
    #[test]
    fn a_focus_request_queues_no_command() {
        let mut pending = PendingEditorCommands::default();
        pending.focus_asset("materials/cube.material");
        let entity = Entity::from_raw(3, 0);
        pending.focus_entity(entity);
        assert!(
            pending.batches.is_empty(),
            "a focus request is no edit to apply"
        );
        assert_eq!(
            pending.take_focus_asset_keys(),
            vec!["materials/cube.material".to_string()]
        );
        assert_eq!(pending.take_entity_focuses(), vec![entity]);
        assert!(
            pending.take_focus_asset_keys().is_empty(),
            "a taken request is gone"
        );
        assert!(pending.take_entity_focuses().is_empty());
    }

    /// One resource the ensure test creates. It declares a shared name like
    /// the editor's own resources, so its id stays the same across generations.
    #[derive(Debug, Default, PartialEq)]
    struct EnsureProbe {
        /// A number that tells the stored copy apart from the default.
        stored_number: u32,
    }

    impl pill_engine::Resource for EnsureProbe {
        fn shared_name() -> Option<&'static str> {
            Some("pill_editor_core::EnsureProbe")
        }
    }

    /// Ensuring a resource inserts its default when absent, keeps the value a
    /// previous generation stored, and registers the type both times.
    #[test]
    fn ensuring_a_resource_registers_it_and_keeps_the_stored_value() {
        let mut world = pill_engine::World::new();
        let first_registration_sequence = world.resource_registration_sequence();
        assert_eq!(
            *ensure_resource::<EnsureProbe>(&mut world),
            EnsureProbe::default()
        );
        assert!(
            world.resource_registration_sequence() > first_registration_sequence,
            "the ensure registers the resource type"
        );

        world
            .get_resource_mut::<EnsureProbe>()
            .expect("the probe")
            .stored_number = 7;
        let second_registration_sequence = world.resource_registration_sequence();
        assert_eq!(
            ensure_resource::<EnsureProbe>(&mut world).stored_number,
            7,
            "the stored value survives the second call"
        );
        assert!(
            world.resource_registration_sequence() > second_registration_sequence,
            "the second ensure registers the type again"
        );
    }
}
