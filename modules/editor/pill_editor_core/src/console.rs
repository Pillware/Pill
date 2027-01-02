//! The Console tab's history and the filters that narrow it.
//!
//! # Responsibilities
//!
//! - Keep the lines the executable captures: owned strings, oldest first,
//!   capped at [`CONSOLE_LINES_MAX`].
//! - Sort every line into the engine channel or the game channel, so a
//!   project's own messages can be read apart from the engine's.
//! - Remember how each row was last laid out, so the tab can size the rows it
//!   has not drawn and spread new text layout over several frames.
//! - Define the filter state (the level and channel toggles, the search text)
//!   and the session state (wrap, line selection, a pending clear) that the
//!   shell's tab edits and the scripted channel also sets.
//! - Spell a row the way the terminal prints it, so the tab draws and copies
//!   the same text the terminal shows.
//!
//! # Design
//!
//! A world resource, filled by the executable each frame from the telemetry
//! capture ring and read by the shell's tab. Every string is owned: the
//! history outlives any module image that happened to log a line, and a
//! borrowed target would dangle across a reload.

// Standard library
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

// External crates
use pill_core::telemetry::capture::LogField;
use pill_core::telemetry::FIELD_SEPARATOR;

// Current crate
use crate::notices::NoticeLevel;

// =============================================================================
// Constants
// =============================================================================

/// How many lines the history keeps; older ones drop off.
pub const CONSOLE_LINES_MAX: usize = 2000;

/// The prefixes the engine's own code logs under.
///
/// The engine's crates are all named `pill_*`, and its tracing roots are
/// `engine::…` and `profile::…`. A target is split at its first `::`, and the
/// first part is matched against these prefixes. So
/// `pill_rendering::scene` and `pill_engine::asset::AssetManager`
/// are the engine's, while a project's `circus_demo::game` is the game's.
///
/// The rule has one edge case: a project crate whose name starts with `pill_`
/// is filed as the engine's, exactly as a crate named `engine_tools` is filed
/// by the `engine` prefix. That is a name collision, not a classification
/// error, and keeping the prefixes in one list makes it easy to see.
pub const ENGINE_LOG_TARGET_PREFIXES: [&str; 3] = ["engine", "pill_", "profile"];

/// The column width a level word is padded to, as the terminal pads it, so
/// every target lines up: `INFO `, `ERROR`.
pub const CONSOLE_LEVEL_WIDTH: usize = 5;

/// The gutter a block's body lines sit behind, as the terminal prints them.
pub const CONSOLE_BLOCK_GUTTER: &str = "│ ";

// =============================================================================
// Types
// =============================================================================

/// Which side of the running program a line came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConsoleChannel {
    /// The engine, the host and the editor itself.
    Engine,
    /// The project: its modules and its scripts.
    #[default]
    Game,
}

impl ConsoleChannel {
    /// The channel's lowercase name: `engine` or `game`.
    pub fn name(self) -> &'static str {
        match self {
            ConsoleChannel::Engine => "engine",
            ConsoleChannel::Game => "game",
        }
    }

    /// The channel a target belongs to.
    ///
    /// The engine, the host, the editor and the renderers log under a fixed
    /// set of prefixes ([`ENGINE_LOG_TARGET_PREFIXES`]). Every other crate is
    /// the project's, whatever its name happens to contain. The check is a
    /// prefix match on the crate name, not a substring search, so a project
    /// crate called `my_pill_game` stays in the game channel.
    pub fn from_target(target: &str) -> Self {
        let first_segment = target.split("::").next().unwrap_or(target);
        let engine_owned = ENGINE_LOG_TARGET_PREFIXES
            .iter()
            .any(|prefix| first_segment.starts_with(prefix));
        if engine_owned {
            ConsoleChannel::Engine
        } else {
            ConsoleChannel::Game
        }
    }
}

/// Which level toggles the Console tab has on.
///
/// Four toggles - error, warn, info and debug - where `debug` covers the
/// capture levels trace and debug. A line is shown when the toggle its level
/// belongs to is on, so an empty set shows nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsoleLevels {
    /// The state of the four toggles: error, warn, info and debug, in that
    /// order.
    toggles: [bool; 4],
}

impl ConsoleLevels {
    /// The toggle names in row order, which is also their order in `toggles`.
    const TOGGLE_NAMES: [&'static str; 4] = ["error", "warn", "info", "debug"];

    /// Every toggle on.
    pub const ALL: Self = Self { toggles: [true; 4] };

    /// The empty set: no level is shown.
    pub const NONE: Self = Self {
        toggles: [false; 4],
    };

    /// The index in `toggles` of the toggle a capture level belongs to.
    fn toggle_index(level: u8) -> usize {
        match level {
            0..=2 => 3,
            3 => 2,
            4 => 1,
            _ => 0,
        }
    }

    /// Whether the toggle `level` belongs to is on.
    pub fn shows(self, level: u8) -> bool {
        self.toggles[Self::toggle_index(level)]
    }

    /// The set `console filter <level>` means: that level and every level
    /// above it. `error` keeps errors only; `info` keeps info, warnings and
    /// errors; `debug` and `trace` keep all four.
    pub fn from_minimum_level(minimum_level: u8) -> Self {
        let mut levels = Self::NONE;
        for toggle_level in [2u8, 3, 4, 5] {
            if toggle_level >= minimum_level {
                levels.toggles[Self::toggle_index(toggle_level)] = true;
            }
        }
        levels
    }

    /// Whether every toggle is on.
    pub fn is_all(self) -> bool {
        self == Self::ALL
    }

    /// Flips the toggle `level` belongs to.
    pub fn toggle(&mut self, level: u8) {
        let toggle_index = Self::toggle_index(level);
        self.toggles[toggle_index] = !self.toggles[toggle_index];
    }

    /// One word for the counts line and the dump: `debug` when every toggle
    /// is on, `error`, `warn` or `info` when the set is that level and above,
    /// `none` when it is empty, `custom` for any other set.
    pub fn summary(self) -> &'static str {
        if self.is_all() {
            return "debug";
        }
        if self == Self::from_minimum_level(5) {
            return "error";
        }
        if self == Self::from_minimum_level(4) {
            return "warn";
        }
        if self == Self::from_minimum_level(3) {
            return "info";
        }
        if self == Self::NONE {
            return "none";
        }
        "custom"
    }

    /// The toggles that are on, comma-joined in row order (`error,warn`), as
    /// the dump prints them.
    pub fn to_comma_separated_names(self) -> String {
        let mut comma_separated_names = String::new();
        for (toggle_index, toggle_name) in Self::TOGGLE_NAMES.iter().enumerate() {
            if !self.toggles[toggle_index] {
                continue;
            }
            if !comma_separated_names.is_empty() {
                comma_separated_names.push(',');
            }
            comma_separated_names.push_str(toggle_name);
        }
        comma_separated_names
    }

    /// Reads a comma-separated list of toggle names: `error`, `warn`, `info`
    /// and `debug`; `all` for every toggle and `none` for the empty set.
    /// Returns `None` for a name that is not one of them, or for an empty
    /// list.
    pub fn parse(comma_separated_names: &str) -> Option<Self> {
        let mut levels = Self::NONE;
        let mut has_any_name = false;
        for toggle_name in comma_separated_names
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            has_any_name = true;
            match toggle_name.to_ascii_lowercase().as_str() {
                "all" => levels = Self::ALL,
                "none" => levels = Self::NONE,
                other => {
                    let level = parse_level_name(other)?;
                    if level == 1 {
                        // `trace` shares the debug toggle and is no toggle of
                        // its own.
                        return None;
                    }
                    levels.toggles[Self::toggle_index(level)] = true;
                }
            }
        }
        has_any_name.then_some(levels)
    }
}

impl Default for ConsoleLevels {
    fn default() -> Self {
        Self::ALL
    }
}

/// Which channel toggles the Console tab has on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsoleChannels {
    /// Show the engine's, the host's and the editor's own lines.
    pub engine_enabled: bool,
    /// Show the project's lines.
    pub game_enabled: bool,
}

impl ConsoleChannels {
    /// Both channels on.
    pub const ALL: Self = Self {
        engine_enabled: true,
        game_enabled: true,
    };

    /// The empty set: no channel is shown.
    pub const NONE: Self = Self {
        engine_enabled: false,
        game_enabled: false,
    };

    /// Whether `channel` is on.
    pub fn shows(self, channel: ConsoleChannel) -> bool {
        match channel {
            ConsoleChannel::Engine => self.engine_enabled,
            ConsoleChannel::Game => self.game_enabled,
        }
    }

    /// One word for the channels that are on: `both`, `engine`, `game` or
    /// `none`.
    pub fn summary(self) -> &'static str {
        match (self.engine_enabled, self.game_enabled) {
            (true, true) => "both",
            (true, false) => "engine",
            (false, true) => "game",
            (false, false) => "none",
        }
    }

    /// The toggles that are on, comma-joined in row order, as the dump prints
    /// them.
    pub fn to_comma_separated_names(self) -> String {
        match (self.engine_enabled, self.game_enabled) {
            (true, true) => "engine,game".to_string(),
            (true, false) => "engine".to_string(),
            (false, true) => "game".to_string(),
            (false, false) => String::new(),
        }
    }

    /// Reads a comma-separated list of channel names; `both`/`all` and `none`
    /// are accepted too. Returns `None` for a name that is not one of them, or
    /// for an empty list.
    pub fn parse(comma_separated_names: &str) -> Option<Self> {
        let mut channels = Self::NONE;
        let mut has_any_name = false;
        for channel_name in comma_separated_names
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            has_any_name = true;
            match channel_name.to_ascii_lowercase().as_str() {
                "engine" => channels.engine_enabled = true,
                "game" => channels.game_enabled = true,
                "both" | "all" => channels = Self::ALL,
                "none" => channels = Self::NONE,
                _ => return None,
            }
        }
        has_any_name.then_some(channels)
    }
}

impl Default for ConsoleChannels {
    fn default() -> Self {
        Self::ALL
    }
}

/// How many lines the channel filter and the search leave for each level
/// toggle, with the level filter itself ignored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConsoleLevelCounts {
    /// The counts for the four level toggles, in the same order as
    /// the toggles of [`ConsoleLevels`].
    counts: [usize; 4],
}

impl ConsoleLevelCounts {
    /// Adds one line at `level` to its toggle's count.
    fn add_line(&mut self, level: u8) {
        let toggle_index = ConsoleLevels::toggle_index(level);
        self.counts[toggle_index] += 1;
    }

    /// The count for the toggle `level` belongs to.
    pub fn count(self, level: u8) -> usize {
        self.counts[ConsoleLevels::toggle_index(level)]
    }
}

/// One console row, with owned strings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleLine {
    /// The capture ring's sequence number. The feed asks for the lines newer
    /// than the last one it folded in.
    pub sequence: u64,
    /// How severe the line is: 1 trace through 5 error.
    pub level: u8,
    /// The tracing target the line came from.
    pub target: String,
    /// The bracketed wall-clock time the terminal prints before the level.
    pub time: String,
    /// The formatted message, with its fields after [`FIELD_SEPARATOR`].
    pub message: String,
    /// The structured fields, in the order the logging call recorded them.
    pub fields: Vec<LogField>,
    /// Which channel the target put it in.
    pub channel: ConsoleChannel,
}

impl ConsoleLine {
    /// The level's short name, as the `[test] console` log line prints it
    /// (`info`, `warn`, ...).
    pub fn level_name(&self) -> &'static str {
        format_level_name(self.level)
    }
}

/// A line in the history, with the width its tab needs.
#[derive(Clone, Debug)]
pub struct KeptConsoleLine {
    /// The line, shared with every view that shows it, so a view of the whole
    /// history copies no text.
    pub line: Arc<ConsoleLine>,
    /// The row's widest text line, in characters. Measured once, when the line
    /// arrives, because every frame's view needs the maximum.
    pub widest_column_count: usize,
}

/// The console's history: the captured lines, the filters that narrow them,
/// and the feed's read position.
#[derive(Clone, Debug)]
pub struct ConsoleState {
    /// The kept lines, oldest first, capped at [`CONSOLE_LINES_MAX`].
    pub lines: VecDeque<KeptConsoleLine>,
    /// The newest capture sequence already folded in.
    pub last_sequence: u64,
    /// The level toggles in force.
    pub levels: ConsoleLevels,
    /// The channel toggles in force.
    pub channels: ConsoleChannels,
    /// A case-insensitive substring the message or target must contain.
    pub search_text: String,
}

impl ConsoleState {
    /// Adds one captured line, dropping the oldest once the history is full.
    pub fn push(&mut self, line: ConsoleLine) {
        self.last_sequence = self.last_sequence.max(line.sequence);
        self.lines.push_back(KeptConsoleLine {
            widest_column_count: measure_widest_row_columns(&format_row_text(&line)),
            line: Arc::new(line),
        });
        while self.lines.len() > CONSOLE_LINES_MAX {
            self.lines.pop_front();
        }
    }

    /// Whether `line` passes the channel filter and contains the lower-cased
    /// search text. The level filter is left out, because the level counts
    /// apply only these two.
    fn passes_other_filters(&self, line: &ConsoleLine, search_lowercase: &str) -> bool {
        self.channels.shows(line.channel)
            && (search_lowercase.is_empty()
                || line.message.to_lowercase().contains(search_lowercase)
                || line.target.to_lowercase().contains(search_lowercase))
    }

    /// The lines the filters leave, oldest first.
    pub fn visible_lines(&self) -> impl Iterator<Item = &ConsoleLine> {
        let search_lowercase = self.search_text.trim().to_lowercase();
        self.lines
            .iter()
            .map(|kept_line| &*kept_line.line)
            .filter(move |line| {
                self.levels.shows(line.level) && self.passes_other_filters(line, &search_lowercase)
            })
    }

    /// How many lines the filters leave.
    pub fn visible_line_count(&self) -> usize {
        self.visible_lines().count()
    }

    /// How many lines each level toggle would show: the lines that pass the
    /// channel filter and the search, the level filter itself ignored.
    pub fn level_counts(&self) -> ConsoleLevelCounts {
        let search_lowercase = self.search_text.trim().to_lowercase();
        let mut counts = ConsoleLevelCounts::default();
        for kept_line in &self.lines {
            if !self.passes_other_filters(&kept_line.line, &search_lowercase) {
                continue;
            }
            counts.add_line(kept_line.line.level);
        }
        counts
    }

    /// Empties the history and keeps the feed's read position, so the lines
    /// logged after the clear still arrive.
    pub fn clear_lines(&mut self) {
        self.lines.clear();
    }

    /// Applies the filters the shell edited, so the next read of the history
    /// uses them.
    pub fn apply_filter_settings(&mut self, filter_settings: &ConsoleFilterSettings) {
        self.levels = filter_settings.levels;
        self.channels = filter_settings.channels;
        self.search_text = filter_settings.search_text.clone();
    }

    /// The filters in force, so the executable can compare them with the
    /// session's copy.
    pub fn filter_settings(&self) -> ConsoleFilterSettings {
        ConsoleFilterSettings {
            levels: self.levels,
            channels: self.channels,
            search_text: self.search_text.clone(),
        }
    }

    /// Builds the tab's view: the filters in force, the counts, and every row
    /// they leave.
    pub fn view(&self) -> ConsoleView {
        let search_lowercase = self.search_text.trim().to_lowercase();
        let mut level_counts = ConsoleLevelCounts::default();
        let mut widest_row_column_count = 0;
        let mut lines = Vec::with_capacity(self.lines.len());
        for kept_line in &self.lines {
            if !self.passes_other_filters(&kept_line.line, &search_lowercase) {
                continue;
            }
            level_counts.add_line(kept_line.line.level);
            if self.levels.shows(kept_line.line.level) {
                widest_row_column_count =
                    widest_row_column_count.max(kept_line.widest_column_count);
                lines.push(Arc::clone(&kept_line.line));
            }
        }
        ConsoleView {
            levels: self.levels,
            channels: self.channels,
            level_counts,
            search_text: self.search_text.clone(),
            total_line_count: self.lines.len(),
            visible_line_count: lines.len(),
            widest_row_column_count,
            lines,
        }
    }

    /// The notification type a capture level maps to: warning for 4, failure
    /// for 5, and info for anything else.
    pub fn select_notice_level(level: u8) -> NoticeLevel {
        match level {
            4 => NoticeLevel::Warning,
            5 => NoticeLevel::Failure,
            _ => NoticeLevel::Info,
        }
    }
}

impl Default for ConsoleState {
    fn default() -> Self {
        Self {
            lines: VecDeque::new(),
            last_sequence: 0,
            levels: ConsoleLevels::ALL,
            channels: ConsoleChannels::ALL,
            search_text: String::new(),
        }
    }
}

impl pill_engine::Resource for ConsoleState {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }
}

/// What the Console tab draws: the filters in force and the rows they leave.
///
/// A copy taken for the frame's snapshot, like the menu bar's command rows.
/// The shell's tab reads the snapshot and never the world.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConsoleView {
    /// The level toggles in force.
    pub levels: ConsoleLevels,
    /// The channel toggles in force.
    pub channels: ConsoleChannels,
    /// How many lines each level toggle would show, with the other filters
    /// applied.
    pub level_counts: ConsoleLevelCounts,
    /// The search text in force.
    pub search_text: String,
    /// How many lines the history holds.
    pub total_line_count: usize,
    /// How many lines the filters leave.
    pub visible_line_count: usize,
    /// The widest row, in characters, of the rows this view carries.
    pub widest_row_column_count: usize,
    /// The rows the filters leave, oldest first, shared with the history.
    pub lines: Vec<Arc<ConsoleLine>>,
}

/// The filters the Console tab edits.
///
/// They live in the shell's session, not in [`ConsoleState`]. The tab draws
/// from the frame's snapshot and cannot reach the world, so it edits this
/// copy. The executable applies the copy to the history on the next frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleFilterSettings {
    /// The level toggles.
    pub levels: ConsoleLevels,
    /// The channel toggles.
    pub channels: ConsoleChannels,
    /// The search text.
    pub search_text: String,
}

impl Default for ConsoleFilterSettings {
    fn default() -> Self {
        Self {
            levels: ConsoleLevels::ALL,
            channels: ConsoleChannels::ALL,
            search_text: String::new(),
        }
    }
}

/// The Console tab's selected lines, by sequence number.
///
/// A click selects one line and makes it the anchor; a Shift-click selects
/// the range from the anchor over the displayed order; a Ctrl-click adds or
/// removes one line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConsoleSelection {
    /// The line a Shift-click extends the range from.
    anchor_sequence: Option<u64>,
    /// The selected lines' sequence numbers.
    selected_sequences: BTreeSet<u64>,
}

impl ConsoleSelection {
    /// Selects one line and anchors there.
    pub fn select_one(&mut self, sequence: u64) {
        self.anchor_sequence = Some(sequence);
        self.selected_sequences.clear();
        self.selected_sequences.insert(sequence);
    }

    /// Selects the range from the anchor to `sequence` over the displayed
    /// order. Selects just `sequence` when there is no anchor, or when either
    /// end of the range is not displayed.
    pub fn select_range(&mut self, sequence: u64, displayed_sequences: &[u64]) {
        let displayed_anchor_index = self.anchor_sequence.and_then(|anchor| {
            displayed_sequences
                .iter()
                .position(|displayed| *displayed == anchor)
        });
        let displayed_clicked_index = displayed_sequences
            .iter()
            .position(|displayed| *displayed == sequence);
        let (anchor_index, clicked_index) = match (displayed_anchor_index, displayed_clicked_index)
        {
            (Some(anchor_index), Some(clicked_index)) => (anchor_index, clicked_index),
            _ => {
                self.select_one(sequence);
                return;
            }
        };
        let range_start_index = anchor_index.min(clicked_index);
        let range_end_index = anchor_index.max(clicked_index);
        self.selected_sequences = displayed_sequences[range_start_index..=range_end_index]
            .iter()
            .copied()
            .collect();
    }

    /// Adds `sequence` to the selection and anchors there, or removes it when
    /// it is already selected.
    pub fn toggle_one(&mut self, sequence: u64) {
        if self.selected_sequences.remove(&sequence) {
            return;
        }
        self.anchor_sequence = Some(sequence);
        self.selected_sequences.insert(sequence);
    }

    /// Drops every selected line.
    pub fn clear(&mut self) {
        self.anchor_sequence = None;
        self.selected_sequences.clear();
    }

    /// Whether `sequence` is selected.
    pub fn contains(&self, sequence: u64) -> bool {
        self.selected_sequences.contains(&sequence)
    }

    /// How many lines are selected.
    pub fn selected_count(&self) -> usize {
        self.selected_sequences.len()
    }

    /// Whether no line is selected.
    pub fn is_empty(&self) -> bool {
        self.selected_sequences.is_empty()
    }
}

/// How one Console row was last laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsoleRowLayout {
    /// The columns the row wrapped at; `usize::MAX` for a row that does not
    /// wrap.
    pub wrap_column_count: usize,
    /// How many text lines the row takes at that width.
    pub line_count: usize,
    /// The egui pass that last drew the row's text, or `None` while the line
    /// count is only an estimate.
    pub last_drawn_pass: Option<u64>,
}

/// The layouts of the rows the Console tab shows, by line sequence number.
///
/// egui keeps laid out text only while every pass draws it. A row drawn in the
/// previous pass therefore costs almost nothing to draw again, and any other
/// row has to be laid out from its text, which is the tab's main cost.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConsoleRowLayouts {
    /// Each row's last layout.
    layouts_by_sequence: BTreeMap<u64, ConsoleRowLayout>,
}

impl ConsoleRowLayouts {
    /// Forgets the rows older than `oldest_sequence`, which the view no longer
    /// carries, and returns how many text lines they took.
    pub fn forget_rows_before(&mut self, oldest_sequence: u64) -> usize {
        let is_oldest_row_kept = self
            .layouts_by_sequence
            .first_key_value()
            .is_none_or(|(sequence, _)| *sequence >= oldest_sequence);
        if is_oldest_row_kept {
            return 0;
        }
        let kept_layouts = self.layouts_by_sequence.split_off(&oldest_sequence);
        let forgotten_layouts = std::mem::replace(&mut self.layouts_by_sequence, kept_layouts);
        forgotten_layouts
            .values()
            .map(|row_layout| row_layout.line_count)
            .sum()
    }

    /// Forgets every row that `shown_lines`, oldest first, does not carry, so a
    /// changed filter leaves no layout behind.
    pub fn forget_hidden_rows(&mut self, shown_lines: &[Arc<ConsoleLine>]) {
        if self.layouts_by_sequence.len() > shown_lines.len() {
            self.layouts_by_sequence.retain(|sequence, _| {
                shown_lines
                    .binary_search_by_key(sequence, |line| line.sequence)
                    .is_ok()
            });
        }
    }

    /// The layout `console_line` has now: the kept one when it has the
    /// requested width or its text was drawn in the previous pass, else a new
    /// estimate for the requested width.
    ///
    /// A row drawn at an old width keeps it, so a resized panel shows the old
    /// text until the row is laid out again.
    pub fn find_or_estimate(
        &mut self,
        console_line: &ConsoleLine,
        wrap_column_count: usize,
        current_pass: u64,
    ) -> ConsoleRowLayout {
        if let Some(row_layout) = self.layouts_by_sequence.get(&console_line.sequence) {
            if row_layout.wrap_column_count == wrap_column_count
                || row_layout.is_text_kept(current_pass)
            {
                return *row_layout;
            }
        }
        let estimated_layout = ConsoleRowLayout {
            wrap_column_count,
            line_count: count_wrapped_lines(&format_row_text(console_line), wrap_column_count),
            last_drawn_pass: None,
        };
        self.layouts_by_sequence
            .insert(console_line.sequence, estimated_layout);
        estimated_layout
    }

    /// Records the layout a row was drawn with.
    pub fn record_drawn_row(&mut self, sequence: u64, row_layout: ConsoleRowLayout) {
        self.layouts_by_sequence.insert(sequence, row_layout);
    }
}

impl ConsoleRowLayout {
    /// Whether egui still holds the row's laid out text in `current_pass`: the
    /// row was drawn in this pass or the one before.
    pub fn is_text_kept(&self, current_pass: u64) -> bool {
        self.last_drawn_pass
            .is_some_and(|drawn_pass| drawn_pass + 1 >= current_pass)
    }
}

/// The Console tab's session state: how rows are laid out, which lines are
/// selected, and a clear the tab asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleSession {
    /// Whether long rows wrap at the tab's width instead of scrolling both
    /// ways.
    pub should_wrap_rows: bool,
    /// The selected lines.
    pub selection: ConsoleSelection,
    /// Set by the tab's clear button and the scripted `console clear`. The
    /// executable empties the history on its next frame and resets the flag.
    pub clear_requested: bool,
    /// How each row was last laid out.
    pub row_layouts: ConsoleRowLayouts,
}

impl Default for ConsoleSession {
    fn default() -> Self {
        Self {
            should_wrap_rows: true,
            selection: ConsoleSelection::default(),
            clear_requested: false,
            row_layouts: ConsoleRowLayouts::default(),
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The short name of a capture level: `trace`, `debug`, `info`, `warn` or
/// `error`.
pub fn format_level_name(level: u8) -> &'static str {
    match level {
        0..=1 => "trace",
        2 => "debug",
        3 => "info",
        4 => "warn",
        _ => "error",
    }
}

/// The level word as the terminal prints it, padded to [`CONSOLE_LEVEL_WIDTH`]
/// columns: `TRACE`, `DEBUG`, `INFO `, `WARN `, `ERROR`.
pub fn format_level_label(level: u8) -> &'static str {
    match level {
        0..=1 => "TRACE",
        2 => "DEBUG",
        3 => "INFO ",
        4 => "WARN ",
        _ => "ERROR",
    }
}

/// The first line of a message: a block's heading, or the whole message when
/// it has one line.
pub fn split_message_heading(message: &str) -> &str {
    match message.split_once('\n') {
        Some((heading, _)) => heading,
        None => message,
    }
}

/// A block's body: the lines after the heading, without the closing line
/// breaks. Empty for a one-line message.
pub fn split_message_body(message: &str) -> &str {
    match message.split_once('\n') {
        Some((_, body)) => body.trim_end_matches(['\n', '\r']),
        None => "",
    }
}

/// The row as the terminal prints it: the time, the padded level, the target,
/// two spaces and the message, with a block's body lines behind the gutter.
pub fn format_row_text(line: &ConsoleLine) -> String {
    let mut row_text = String::new();
    if !line.time.is_empty() {
        row_text.push_str(&line.time);
        row_text.push(' ');
    }
    row_text.push_str(format_level_label(line.level));
    row_text.push(' ');
    row_text.push_str(&line.target);
    let heading = split_message_heading(&line.message);
    if !heading.is_empty() {
        row_text.push_str("  ");
        row_text.push_str(heading);
    }
    let body = split_message_body(&line.message);
    if !body.is_empty() {
        for body_line in body.lines() {
            row_text.push('\n');
            row_text.push_str(CONSOLE_BLOCK_GUTTER);
            row_text.push_str(body_line);
        }
    }
    row_text
}

/// The character count of the widest line of `row_text`, which is how many
/// columns the row needs when it does not wrap.
pub fn measure_widest_row_columns(row_text: &str) -> usize {
    row_text
        .lines()
        .map(|row| row.chars().count())
        .max()
        .unwrap_or(0)
}

/// How many text lines `row_text` takes when every line breaks after
/// `wrap_column_count` characters. Exact for monospace text; a character the
/// font draws wider makes the real count larger.
pub fn count_wrapped_lines(row_text: &str, wrap_column_count: usize) -> usize {
    row_text
        .lines()
        .map(|text_line| {
            text_line
                .chars()
                .count()
                .div_ceil(wrap_column_count.max(1))
                .max(1)
        })
        .sum::<usize>()
        .max(1)
}

/// The selected lines' text, in the order given: each line as the terminal
/// prints it, one per line.
pub fn format_selected_lines(lines: &[Arc<ConsoleLine>], selection: &ConsoleSelection) -> String {
    let selected_row_texts: Vec<String> = lines
        .iter()
        .filter(|line| selection.contains(line.sequence))
        .map(|line| format_row_text(line))
        .collect();
    selected_row_texts.join("\n")
}

/// The fields as the `name=value` text a line carries, built from the pairs
/// so a tab can draw each name and value in its own colour.
pub fn format_fields_text(fields: &[LogField]) -> String {
    let mut fields_text = String::new();
    for field in fields {
        if !fields_text.is_empty() {
            fields_text.push(' ');
        }
        fields_text.push_str(&field.name);
        fields_text.push('=');
        fields_text.push_str(&field.rendered_value);
    }
    fields_text
}

/// The heading of `line`'s message without the fields that follow it, for a
/// tab that draws the fields itself. `fields_text` is the text
/// [`format_fields_text`] builds from the line's fields. A message that is only
/// fields leaves an empty heading.
pub fn split_heading_without_fields<'a>(line: &'a ConsoleLine, fields_text: &str) -> &'a str {
    let heading = split_message_heading(&line.message);
    if fields_text.is_empty() {
        return heading;
    }
    if heading == fields_text {
        return "";
    }
    match heading.strip_suffix(fields_text) {
        Some(before_fields) => before_fields
            .strip_suffix(FIELD_SEPARATOR)
            .unwrap_or(before_fields),
        None => heading,
    }
}

/// The capture level a name stands for, or `None` when the name is not one of
/// them. The scripted `console filter` verb goes through this.
pub fn parse_level_name(requested_name: &str) -> Option<u8> {
    match requested_name {
        "trace" => Some(1),
        "debug" => Some(2),
        "info" => Some(3),
        "warn" => Some(4),
        "error" => Some(5),
        _ => None,
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// One console row at `level` from `target`, with no time and no fields.
    fn make_console_line(sequence: u64, level: u8, target: &str, message: &str) -> ConsoleLine {
        ConsoleLine {
            sequence,
            level,
            target: target.to_string(),
            time: String::new(),
            message: message.to_string(),
            fields: Vec::new(),
            channel: ConsoleChannel::from_target(target),
        }
    }

    #[test]
    fn engine_targets_and_project_targets_are_filed_in_their_channels() {
        // These targets all start with one of the prefixes: they name the
        // engine, the host, the editor, a renderer or the profiler.
        for target in [
            "engine::ecs",
            "engine::rendering",
            "pill_core::platform",
            "pill_engine::asset::AssetManager",
            "pill_development_host::loader",
            "pill_editor_core::menu",
            "pill_editor::runner",
            "pill_rendering::scene",
            "pill_renderer_api::limits",
            "profile::coarse",
        ] {
            assert_eq!(
                ConsoleChannel::from_target(target),
                ConsoleChannel::Engine,
                "{target} is one of the engine's own crates"
            );
        }
        // ...and any other crate is the game's, whatever its name contains.
        // None of these starts with a prefix, so each belongs to the game,
        // even where the name mentions an engine-side word
        // (`master_renderer_test`, `acme_editor`).
        for target in [
            "italian_brainrot::game",
            "project_rs::systems",
            "master_renderer_test::controls",
            "render_demo::controls",
            "acme_editor::panel",
            "head_circus::tick",
        ] {
            assert_eq!(
                ConsoleChannel::from_target(target),
                ConsoleChannel::Game,
                "{target} is a project's crate"
            );
        }
    }

    #[test]
    fn the_history_stays_bounded() {
        let mut console_state = ConsoleState::default();
        for sequence in 1..=(CONSOLE_LINES_MAX as u64 + 10) {
            console_state.push(make_console_line(sequence, 3, "engine::ecs", "tick"));
        }
        assert_eq!(console_state.lines.len(), CONSOLE_LINES_MAX);
        assert_eq!(console_state.last_sequence, CONSOLE_LINES_MAX as u64 + 10);
        // Ten lines went past the cap, so the first row kept is sequence 11.
        assert_eq!(
            console_state.lines.front().map(|row| row.line.sequence),
            Some(11)
        );
    }

    /// A level set with the toggles at `toggle_levels` on: 5 error, 4 warn,
    /// 3 info, 2 debug.
    fn make_levels(toggle_levels: &[u8]) -> ConsoleLevels {
        let mut levels = ConsoleLevels::NONE;
        for toggle_level in toggle_levels {
            levels.toggle(*toggle_level);
        }
        levels
    }

    #[test]
    fn the_filters_narrow_by_level_search_and_channel() {
        let mut console_state = ConsoleState::default();
        console_state.push(make_console_line(1, 3, "engine::ecs", "reload finished"));
        console_state.push(make_console_line(2, 4, "engine::ecs", "shader warning"));
        console_state.push(make_console_line(
            3,
            3,
            "project_rs::game",
            "spawned a cube",
        ));
        assert_eq!(console_state.visible_line_count(), 3);

        console_state.levels = ConsoleLevels::from_minimum_level(4);
        assert_eq!(console_state.visible_line_count(), 1);

        console_state.levels = ConsoleLevels::ALL;
        console_state.search_text = "CUBE".to_string();
        assert_eq!(console_state.visible_line_count(), 1);

        console_state.search_text.clear();
        console_state.channels = ConsoleChannels {
            engine_enabled: true,
            game_enabled: false,
        };
        assert_eq!(console_state.visible_line_count(), 2);
    }

    #[test]
    fn the_level_toggles_filter_each_level_and_debug_covers_trace() {
        let mut console_state = ConsoleState::default();
        console_state.push(make_console_line(1, 1, "engine::ecs", "trace line"));
        console_state.push(make_console_line(2, 2, "engine::ecs", "debug line"));
        console_state.push(make_console_line(3, 3, "engine::ecs", "info line"));
        console_state.push(make_console_line(4, 4, "engine::ecs", "warn line"));
        console_state.push(make_console_line(5, 5, "engine::ecs", "error line"));
        assert_eq!(console_state.visible_line_count(), 5);

        console_state.levels = make_levels(&[4, 5]);
        assert_eq!(console_state.visible_line_count(), 2, "error and warn only");

        console_state.levels = make_levels(&[2, 3]);
        assert_eq!(
            console_state.visible_line_count(),
            3,
            "the debug toggle shows trace and debug lines"
        );

        console_state.levels = ConsoleLevels::NONE;
        assert_eq!(
            console_state.visible_line_count(),
            0,
            "an empty set shows nothing"
        );
    }

    #[test]
    fn the_channel_toggles_filter_each_channel() {
        let mut console_state = ConsoleState::default();
        console_state.push(make_console_line(1, 3, "engine::ecs", "engine line"));
        console_state.push(make_console_line(2, 3, "project_rs::game", "game line"));
        assert_eq!(console_state.visible_line_count(), 2);

        console_state.channels = ConsoleChannels {
            engine_enabled: true,
            game_enabled: false,
        };
        assert_eq!(console_state.visible_line_count(), 1);
        console_state.channels = ConsoleChannels {
            engine_enabled: false,
            game_enabled: true,
        };
        assert_eq!(console_state.visible_line_count(), 1);
        console_state.channels = ConsoleChannels::NONE;
        assert_eq!(console_state.visible_line_count(), 0);
    }

    #[test]
    fn the_filter_verb_keeps_that_level_and_above() {
        let error_and_warn_levels = make_levels(&[4, 5]);
        assert_eq!(ConsoleLevels::from_minimum_level(5), make_levels(&[5]));
        assert_eq!(ConsoleLevels::from_minimum_level(4), error_and_warn_levels);
        assert_eq!(
            ConsoleLevels::from_minimum_level(3),
            make_levels(&[3, 4, 5])
        );
        assert_eq!(ConsoleLevels::from_minimum_level(2), ConsoleLevels::ALL);
        assert_eq!(ConsoleLevels::from_minimum_level(1), ConsoleLevels::ALL);

        // The dump's one word per set.
        assert_eq!(ConsoleLevels::ALL.summary(), "debug");
        assert_eq!(error_and_warn_levels.summary(), "warn");
        assert_eq!(ConsoleLevels::from_minimum_level(3).summary(), "info");
        assert_eq!(ConsoleLevels::from_minimum_level(4).summary(), "warn");
        assert_eq!(ConsoleLevels::from_minimum_level(5).summary(), "error");
        assert_eq!(ConsoleLevels::NONE.summary(), "none");
        assert_eq!(make_levels(&[3, 5]).summary(), "custom");

        // The set's list reads back into the set.
        assert_eq!(
            ConsoleLevels::ALL.to_comma_separated_names(),
            "error,warn,info,debug"
        );
        assert_eq!(
            error_and_warn_levels.to_comma_separated_names(),
            "error,warn"
        );
        assert_eq!(ConsoleLevels::NONE.to_comma_separated_names(), "");
        assert_eq!(
            ConsoleLevels::parse("error,warn"),
            Some(error_and_warn_levels)
        );
        assert_eq!(ConsoleLevels::parse(" all "), Some(ConsoleLevels::ALL));
        assert_eq!(ConsoleLevels::parse("none"), Some(ConsoleLevels::NONE));
        assert_eq!(ConsoleLevels::parse("info,fatal"), None);
        assert_eq!(ConsoleLevels::parse("trace"), None);
        assert_eq!(ConsoleLevels::parse(""), None);

        assert_eq!(ConsoleChannels::ALL.summary(), "both");
        assert_eq!(
            ConsoleChannels {
                engine_enabled: true,
                game_enabled: false
            }
            .summary(),
            "engine"
        );
        assert_eq!(
            ConsoleChannels {
                engine_enabled: false,
                game_enabled: true
            }
            .summary(),
            "game"
        );
        assert_eq!(ConsoleChannels::NONE.summary(), "none");
        assert_eq!(
            ConsoleChannels::ALL.to_comma_separated_names(),
            "engine,game"
        );
        assert_eq!(
            ConsoleChannels::parse("game"),
            Some(ConsoleChannels {
                engine_enabled: false,
                game_enabled: true
            })
        );
        assert_eq!(
            ConsoleChannels::parse("engine,game"),
            Some(ConsoleChannels::ALL)
        );
        assert_eq!(ConsoleChannels::parse("none"), Some(ConsoleChannels::NONE));
        assert_eq!(ConsoleChannels::parse("renderer"), None);
    }

    #[test]
    fn the_level_counts_ignore_only_the_level_filter() {
        let mut console_state = ConsoleState::default();
        console_state.push(make_console_line(1, 2, "engine::ecs", "trace of a reload"));
        console_state.push(make_console_line(
            2,
            3,
            "project_rs::game",
            "spawned a cube",
        ));
        console_state.push(make_console_line(3, 4, "engine::ecs", "shader warning"));
        console_state.push(make_console_line(4, 5, "engine::ecs", "gpu error"));

        let all_counts = console_state.level_counts();
        assert_eq!(all_counts.count(5), 1);
        assert_eq!(all_counts.count(4), 1);
        assert_eq!(all_counts.count(3), 1);
        assert_eq!(all_counts.count(2), 1);

        console_state.channels = ConsoleChannels {
            engine_enabled: true,
            game_enabled: false,
        };
        let engine_counts = console_state.level_counts();
        assert_eq!(engine_counts.count(5), 1);
        assert_eq!(engine_counts.count(4), 1);
        assert_eq!(
            engine_counts.count(3),
            0,
            "the game's line is out of the counts"
        );
        assert_eq!(engine_counts.count(2), 1);

        console_state.search_text = "reload".to_string();
        let searched_counts = console_state.level_counts();
        assert_eq!(searched_counts.count(2), 1, "the search narrows the counts");
        assert_eq!(searched_counts.count(5), 0);
        assert_eq!(searched_counts.count(4), 0);
        assert_eq!(searched_counts.count(3), 0);

        // The level toggles themselves never change the counts.
        console_state.levels = ConsoleLevels::from_minimum_level(5);
        assert_eq!(console_state.visible_line_count(), 0);
        assert_eq!(console_state.level_counts().count(2), 1);
    }

    #[test]
    fn clearing_empties_the_history_and_keeps_the_feed_going() {
        let mut console_state = ConsoleState::default();
        console_state.push(make_console_line(1, 3, "engine::ecs", "before the clear"));
        console_state.push(make_console_line(2, 3, "engine::ecs", "also before"));
        console_state.clear_lines();
        assert!(console_state.lines.is_empty());
        assert_eq!(console_state.view().total_line_count, 0);
        assert_eq!(
            console_state.last_sequence, 2,
            "the feed still asks for the lines after sequence 2"
        );

        console_state.push(make_console_line(3, 3, "engine::ecs", "after the clear"));
        assert_eq!(console_state.visible_line_count(), 1);
        assert_eq!(
            console_state.lines.front().map(|row| row.line.sequence),
            Some(3)
        );
    }

    #[test]
    fn a_click_selects_and_the_modifiers_extend_and_toggle() {
        let mut selection = ConsoleSelection::default();
        selection.select_one(2);
        assert!(selection.contains(2));
        assert_eq!(selection.selected_count(), 1);

        let displayed_sequences = [1u64, 2, 3, 4, 5];
        selection.select_range(4, &displayed_sequences);
        assert_eq!(
            selection.selected_count(),
            3,
            "the range runs from the anchor to the click"
        );
        for sequence in 2..=4 {
            assert!(selection.contains(sequence));
        }
        assert!(!selection.contains(1));

        selection.select_range(1, &displayed_sequences);
        assert_eq!(
            selection.selected_count(),
            2,
            "the anchor stayed at 2, so the range is 1..=2"
        );
        assert!(selection.contains(1));

        selection.toggle_one(3);
        assert!(selection.contains(3));
        assert_eq!(selection.selected_count(), 3, "Ctrl-click adds one line");
        selection.toggle_one(3);
        assert!(!selection.contains(3));
        assert_eq!(selection.selected_count(), 2, "Ctrl-click removes it again");

        selection.clear();
        assert!(selection.is_empty());
    }

    #[test]
    fn a_shift_click_without_its_anchor_on_screen_selects_one_line() {
        let mut selection = ConsoleSelection::default();
        selection.select_one(9);
        selection.select_range(3, &[1, 2, 3]);
        assert_eq!(selection.selected_count(), 1);
        assert!(selection.contains(3));
    }

    #[test]
    fn a_row_reads_like_the_terminal_line() {
        let mut plain_row = make_console_line(1, 3, "engine::engine", "tick | count=2");
        plain_row.time = "[09:05:07:042]".to_string();
        assert_eq!(
            format_row_text(&plain_row),
            "[09:05:07:042] INFO  engine::engine  tick | count=2"
        );

        let mut block_row = make_console_line(
            2,
            4,
            "engine::hot_reload",
            "Modules to build: | total=2\n1. pill_spline\n2. project",
        );
        block_row.time = "[09:05:07:043]".to_string();
        let heading_line = "[09:05:07:043] WARN  engine::hot_reload  Modules to build: | total=2";
        assert_eq!(
            format_row_text(&block_row),
            format!("{heading_line}\n│ 1. pill_spline\n│ 2. project")
        );
        assert_eq!(
            measure_widest_row_columns(&format_row_text(&block_row)),
            heading_line.chars().count(),
            "the widest line is the heading, not the whole block"
        );
        assert_eq!(
            split_message_heading(&block_row.message),
            "Modules to build: | total=2"
        );
        assert_eq!(
            split_message_body(&block_row.message),
            "1. pill_spline\n2. project"
        );
    }

    #[test]
    fn a_heading_loses_the_fields_the_line_text_carries() {
        let mut line_with_fields = make_console_line(1, 3, "engine::engine", "tick | count=2");
        line_with_fields.fields = vec![LogField {
            name: "count".to_string(),
            rendered_value: "2".to_string(),
        }];
        let fields_text = format_fields_text(&line_with_fields.fields);
        assert_eq!(fields_text, "count=2");
        assert_eq!(
            split_heading_without_fields(&line_with_fields, &fields_text),
            "tick"
        );

        let mut block_line = make_console_line(
            2,
            4,
            "engine::hot_reload",
            "Modules to build: | total=2\n1. a\n2. b",
        );
        block_line.fields = vec![LogField {
            name: "total".to_string(),
            rendered_value: "2".to_string(),
        }];
        let block_fields_text = format_fields_text(&block_line.fields);
        assert_eq!(
            split_heading_without_fields(&block_line, &block_fields_text),
            "Modules to build:"
        );
        assert_eq!(split_message_body(&block_line.message), "1. a\n2. b");

        // A message that is only fields leaves no heading.
        let mut fields_only_line =
            make_console_line(3, 3, "engine::engine", "modules=3 extensions=1");
        fields_only_line.fields = vec![
            LogField {
                name: "modules".to_string(),
                rendered_value: "3".to_string(),
            },
            LogField {
                name: "extensions".to_string(),
                rendered_value: "1".to_string(),
            },
        ];
        let fields_only_text = format_fields_text(&fields_only_line.fields);
        assert_eq!(
            split_heading_without_fields(&fields_only_line, &fields_only_text),
            ""
        );

        // A message without fields keeps its whole text.
        let plain_line = make_console_line(4, 3, "engine::engine", "tick");
        assert_eq!(split_heading_without_fields(&plain_line, ""), "tick");
    }

    #[test]
    fn a_selection_copies_in_displayed_order() {
        let mut first = make_console_line(1, 3, "engine::engine", "tick");
        first.time = "[09:05:07:042]".to_string();
        let mut second = make_console_line(2, 5, "engine::ecs", "gpu error");
        second.time = "[09:05:07:043]".to_string();
        let mut third = make_console_line(3, 3, "project_rs::game", "spawned a cube");
        third.time = "[09:05:07:044]".to_string();
        let lines = [first, second, third].map(Arc::new);

        let mut selection = ConsoleSelection::default();
        selection.select_one(3);
        selection.toggle_one(1);
        assert_eq!(
            format_selected_lines(&lines, &selection),
            "[09:05:07:042] INFO  engine::engine  tick\n\
             [09:05:07:044] INFO  project_rs::game  spawned a cube"
        );

        // A selected line that is no longer in the history contributes nothing.
        let mut missing_line_selection = ConsoleSelection::default();
        missing_line_selection.select_one(99);
        assert_eq!(format_selected_lines(&lines, &missing_line_selection), "");
    }

    #[test]
    fn the_view_carries_the_widest_row_and_shrinks_when_it_drops_out() {
        let mut console_state = ConsoleState::default();
        console_state.push(make_console_line(1, 3, "engine::ecs", "short"));
        let mut long_line = make_console_line(2, 3, "engine::ecs", &"x".repeat(300));
        long_line.time = "[09:05:07:042]".to_string();
        console_state.push(long_line);

        let view = console_state.view();
        assert_eq!(view.lines.len(), 2);
        assert_eq!(
            view.widest_row_column_count,
            format_row_text(&view.lines[1]).chars().count()
        );
        assert!(view.widest_row_column_count > format_row_text(&view.lines[0]).chars().count());

        // The view reaches back over the whole history, sharing its lines.
        for sequence in 3..=(CONSOLE_LINES_MAX as u64) {
            console_state.push(make_console_line(sequence, 3, "engine::ecs", "short"));
        }
        let full_view = console_state.view();
        assert_eq!(full_view.lines.len(), CONSOLE_LINES_MAX);
        assert_eq!(full_view.lines[0].sequence, 1);
        assert!(Arc::ptr_eq(&full_view.lines[0], &view.lines[0]));

        // The long line drops out of the history: the width follows.
        for extra_line_number in 1..=2 {
            console_state.push(make_console_line(
                CONSOLE_LINES_MAX as u64 + extra_line_number,
                3,
                "engine::ecs",
                "short",
            ));
        }
        let narrowed_view = console_state.view();
        assert_eq!(narrowed_view.lines.len(), CONSOLE_LINES_MAX);
        assert!(!narrowed_view
            .lines
            .iter()
            .any(|line| line.message == "x".repeat(300)));
        assert_eq!(
            narrowed_view.widest_row_column_count,
            format_row_text(&make_console_line(5, 3, "engine::ecs", "short"))
                .chars()
                .count()
        );
    }

    #[test]
    fn wrapped_lines_are_counted_per_text_line() {
        assert_eq!(count_wrapped_lines("", 10), 1);
        assert_eq!(count_wrapped_lines("0123456789", 10), 1);
        assert_eq!(count_wrapped_lines("0123456789a", 10), 2);
        assert_eq!(count_wrapped_lines("heading\n\n0123456789a", 10), 4);
        assert_eq!(count_wrapped_lines("heading\nbody", usize::MAX), 2);
    }

    /// A row keeps its old width while its text is still on screen, and gets
    /// an estimate for the new width once egui has dropped the text.
    #[test]
    fn a_row_layout_follows_the_width_once_its_text_is_dropped() {
        let console_line = make_console_line(7, 3, "engine::ecs", &"x".repeat(100));
        let mut row_layouts = ConsoleRowLayouts::default();
        let estimated_layout = row_layouts.find_or_estimate(&console_line, 200, 1);
        assert_eq!(estimated_layout.line_count, 1);
        assert!(!estimated_layout.is_text_kept(1));

        let drawn_layout = ConsoleRowLayout {
            last_drawn_pass: Some(1),
            ..estimated_layout
        };
        row_layouts.record_drawn_row(7, drawn_layout);
        assert_eq!(
            row_layouts.find_or_estimate(&console_line, 50, 2),
            drawn_layout
        );

        let narrowed_layout = row_layouts.find_or_estimate(&console_line, 50, 3);
        assert_eq!(narrowed_layout.wrap_column_count, 50);
        assert_eq!(narrowed_layout.line_count, 3);
        assert_eq!(narrowed_layout.last_drawn_pass, None);

        assert_eq!(row_layouts.forget_rows_before(7), 0);
        assert_eq!(row_layouts.forget_rows_before(8), 3);
        assert_eq!(row_layouts, ConsoleRowLayouts::default());
    }
}
