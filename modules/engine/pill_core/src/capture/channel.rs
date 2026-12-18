//! Capture channel names, selections and channel state reports.
//!
//! # Responsibilities
//!
//! - Name the engine's built-in capture channels with const [`Channel`] values.
//! - Keep an owned channel name ([`ChannelName`]) for tables and state reports.
//! - Hold one selection of channel names and metric-name patterns
//!   ([`ChannelSelection`]), distinguishing an explicit selection from the
//!   default that takes everything already switched on.
//! - Report whether a requested channel was gathered or missing, with the
//!   reason ([`ChannelState`], [`ChannelReport`]).
//!
//! # Design
//!
//! A channel is a name. The engine predeclares its built-in names; a project's
//! declared metric may name its own channel. Name patterns are for undeclared
//! metric names, so a pattern such as `open_world.*` selects matching values
//! without inventing a channel for every namespace.

// Standard library
use std::fmt;

/// The name the scope channel answers to beside its current name: a selection
/// and a capture file written by another build may still use it.
const SCOPE_CHANNEL_ALIAS_NAME: &str = "spans";

// =============================================================================
// Built-in Channels
// =============================================================================

/// A channel name a metric declaration can carry.
///
/// The engine's built-in names are associated constants; a project channel is
/// made with [`Channel::new`]. The name is a static string because a metric is
/// declared in a `static` initializer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Channel {
    name: &'static str,
}

impl Channel {
    /// The measured frame rate (`engine.fps`).
    pub const FPS: Self = Self::new("fps");
    /// The per-frame timings (`engine.frame_time_ms`, `engine.loop_period_ms`,
    /// `engine.present_time_ms`, `ecs.frame_time_ms`).
    pub const FRAME_TIME: Self = Self::new("frame_time");
    /// The world's entity count (`ecs.entities`).
    pub const ENTITY_COUNT: Self = Self::new("entity_count");
    /// The world's archetype count (`ecs.storage.archetypes`).
    pub const ARCHETYPE_COUNT: Self = Self::new("archetype_count");
    /// The registered component type count (`ecs.components`).
    pub const COMPONENT_COUNT: Self = Self::new("component_count");
    /// The registered system count (`ecs.systems`).
    pub const SYSTEM_COUNT: Self = Self::new("system_count");
    /// The per-system durations (`ecs.system_time_ms{system=…}`).
    pub const SYSTEM_DURATIONS: Self = Self::new("system_durations");
    /// GPU time of the frame and of each rendered pass (`renderer.gpu_ms`,
    /// `renderer.gpu_pass_ms{pass=…}`).
    pub const GPU_PASS_TIMES: Self = Self::new("gpu_pass_times");
    /// What the renderer drew: passes, triangles and instance bytes.
    pub const GPU_DRAW_CALLS: Self = Self::new("gpu_draw_calls");
    /// The render graph document of a surface.
    pub const GPU_RENDER_GRAPH: Self = Self::new("gpu_render_graph");
    /// Pipeline statistics of each rendered pass (`renderer.pipeline.*`);
    /// naming the channel is what switches the queries on.
    pub const GPU_PIPELINE_STATISTICS: Self = Self::new("gpu_pipeline_statistics");
    /// The recorded scope tree and every scope's span.
    pub const SCOPES: Self = Self::new("scopes");

    /// The built-in channel names, in the order a capture lists them.
    pub const ALL: &'static [Self] = &[
        Self::FPS,
        Self::FRAME_TIME,
        Self::ENTITY_COUNT,
        Self::ARCHETYPE_COUNT,
        Self::COMPONENT_COUNT,
        Self::SYSTEM_COUNT,
        Self::SYSTEM_DURATIONS,
        Self::GPU_PASS_TIMES,
        Self::GPU_DRAW_CALLS,
        Self::GPU_RENDER_GRAPH,
        Self::GPU_PIPELINE_STATISTICS,
        Self::SCOPES,
    ];

    /// Names a channel.
    pub const fn new(name: &'static str) -> Self {
        Self { name }
    }

    /// The channel's name as it appears in a capture file.
    pub const fn as_str(self) -> &'static str {
        self.name
    }

    /// Whether `name` is one of the engine's reserved channel names.
    ///
    /// The scope channel's alias counts as reserved too, so a project metric
    /// cannot name a channel a selector would resolve to the scope channel.
    pub fn is_reserved(name: &str) -> bool {
        name == SCOPE_CHANNEL_ALIAS_NAME || Self::ALL.iter().any(|channel| channel.name == name)
    }
}

/// Returns the channel name `name` resolves to.
///
/// The scope channel's alias resolves to the scope channel; every other name
/// is returned unchanged.
pub fn canonical_channel_name(name: &str) -> &str {
    if name == SCOPE_CHANNEL_ALIAS_NAME {
        Channel::SCOPES.as_str()
    } else {
        name
    }
}

// =============================================================================
// Owned Names
// =============================================================================

/// An owned channel name, used in metric tables and channel state reports.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ChannelName(String);

impl ChannelName {
    /// Copies `name` into an owned channel name.
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    /// The name as a borrowed string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for ChannelName {
    fn from(name: &str) -> Self {
        Self::new(name)
    }
}

impl From<String> for ChannelName {
    fn from(name: String) -> Self {
        Self::new(name)
    }
}

impl From<Channel> for ChannelName {
    fn from(channel: Channel) -> Self {
        Self::new(channel.as_str())
    }
}

impl fmt::Display for ChannelName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

// =============================================================================
// Selection
// =============================================================================

/// Which channels and undeclared metric names one capture asks for.
///
/// The default selection ([`ChannelSelection::all`]) is not explicit: it takes
/// what the build already records and switches no source on. A selection made
/// with [`ChannelSelection::from_names`] is explicit, so a named channel
/// switches its source on while the capture is open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChannelSelection {
    selectors: Vec<String>,
    explicit: bool,
}

impl ChannelSelection {
    /// The default selection: everything already switched on, switching nothing.
    pub fn all() -> Self {
        Self::default()
    }

    /// An explicit selection of channel names and/or metric-name patterns.
    ///
    /// Empty or whitespace-only names are ignored. If no name remains, the
    /// selection is still explicit and selects nothing. A legacy channel name
    /// is replaced by the channel name it resolves to.
    pub fn from_names(names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let selectors: Vec<String> = names
            .into_iter()
            .map(Into::into)
            .map(|name: String| {
                let trimmed = name.trim();
                canonical_channel_name(trimmed).to_owned()
            })
            .filter(|name| !name.is_empty())
            .collect();
        Self {
            selectors,
            explicit: true,
        }
    }

    /// Whether the selection was named explicitly rather than taking the default.
    pub fn is_explicit(&self) -> bool {
        self.explicit
    }

    /// The channel names and metric-name patterns the selection carries.
    pub fn selectors(&self) -> &[String] {
        &self.selectors
    }

    /// Whether `channel_name` is one of the selected channel names.
    ///
    /// A default selection takes every channel. Patterns select undeclared
    /// metric names, so only an exact channel name counts here.
    pub fn selects_channel(&self, channel_name: &str) -> bool {
        let channel_name = canonical_channel_name(channel_name);
        !self.explicit
            || self
                .selectors
                .iter()
                .any(|selector| selector == channel_name)
    }

    /// Whether a metric is selected by its channel or by a name pattern.
    ///
    /// A declared metric with a channel is selected when that channel is named.
    /// An undeclared metric (no channel) is selected when a selector matches
    /// its name, with `*` matching any run of characters.
    pub fn selects_metric(&self, metric_name: &str, channel_name: Option<&str>) -> bool {
        if !self.explicit {
            return true;
        }
        if let Some(channel_name) = channel_name {
            if self.selects_channel(channel_name) {
                return true;
            }
        }
        self.selectors
            .iter()
            .any(|selector| wildcard_matches(selector, metric_name))
    }

    /// Whether any selector matches `name`, treating `*` as a wildcard.
    pub fn matches_name(&self, name: &str) -> bool {
        !self.explicit
            || self
                .selectors
                .iter()
                .any(|selector| wildcard_matches(selector, name))
    }
}

/// Returns whether `text` matches `pattern`, where `*` matches any run.
fn wildcard_matches(pattern: &str, text: &str) -> bool {
    if !pattern.contains('*') {
        return pattern == text;
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    let mut remaining = text;
    for (index, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if index == 0 {
            let Some(remainder) = remaining.strip_prefix(part) else {
                return false;
            };
            remaining = remainder;
            continue;
        }
        let Some(position) = remaining.find(part) else {
            return false;
        };
        remaining = &remaining[position + part.len()..];
    }
    match parts.last() {
        Some(last) if !last.is_empty() => {
            if pattern.ends_with('*') {
                true
            } else {
                text.ends_with(last)
            }
        }
        _ => true,
    }
}

// =============================================================================
// State Reports
// =============================================================================

/// Whether a requested channel reached the capture, and why not when missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelState {
    /// The channel's source was available and its records are in the capture.
    Gathered,
    /// The channel was requested but its source could not record.
    Missing {
        /// Why the source could not record.
        reason: String,
    },
}

impl ChannelState {
    /// The state text a capture record carries (`gathered` or `missing`).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Gathered => "gathered",
            Self::Missing { .. } => "missing",
        }
    }

    /// The missing reason, when the channel was missing.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Gathered => None,
            Self::Missing { reason } => Some(reason),
        }
    }
}

/// One requested channel and what happened to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelReport {
    /// The channel name.
    pub name: ChannelName,
    /// Whether it was gathered or missing.
    pub state: ChannelState,
}
