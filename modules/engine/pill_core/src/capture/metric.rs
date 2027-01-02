//! Declared capture metrics and the process-wide metric id table.
//!
//! # Responsibilities
//!
//! - Define [`Metric`] and [`LabelledMetric`] with const builders a `static`
//!   can hold, and typed [`MetricType`] and [`Unit`].
//! - Intern every metric by its owned name and optional label key, assigning an
//!   id once so a reloaded module's restated static gets the same id.
//! - Keep owned copies of names, descriptions and channel names, never
//!   pointers into a module's image.
//! - Refuse a project metric's attempt to reuse a reserved engine channel name
//!   with one warning.
//!
//! # Design
//!
//! A metric declaration is a `static` value. Its first recording resolves the
//! id once into the declaration's atomic cache; every later recording reads the
//! id without touching the table. The table itself holds one definition per
//! `(name, label key)` pair, and the capture writer asks it for the `metric`
//! records it writes.

// Standard library
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

// Current crate
use super::channel::Channel;
use super::recording;

// =============================================================================
// Types
// =============================================================================

/// What kind of value a metric records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MetricType {
    /// A repeated measurement; every sample is kept for its frame.
    Histogram,
    /// A value with a current state; only changes are written to a capture.
    Gauge,
}

impl MetricType {
    /// The type text a `metric` table record carries.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Histogram => "histogram",
            Self::Gauge => "gauge",
        }
    }
}

/// The unit a metric records its values in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Unit {
    /// No unit was declared.
    None,
    /// A count of things.
    Count,
    /// Milliseconds.
    Milliseconds,
    /// Seconds.
    Seconds,
    /// Bytes.
    Bytes,
    /// A percentage.
    Percent,
}

impl Unit {
    /// The unit text a `metric` table record carries.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Count => "count",
            Self::Milliseconds => "ms",
            Self::Seconds => "s",
            Self::Bytes => "bytes",
            Self::Percent => "%",
        }
    }
}

/// One metric's metadata, owned by the process metric table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricDefinition {
    /// The id the metric's values name.
    pub id: u32,
    /// The metric's full name.
    pub name: String,
    /// The single label key, when the metric is labelled.
    pub label: Option<String>,
    /// The value kind.
    pub metric_type: MetricType,
    /// The declared unit.
    pub unit: Unit,
    /// The channel that selects the metric, when declared.
    pub channel: Option<String>,
    /// The human-readable description.
    pub description: String,
}

/// A metric declared once and recorded through its methods.
///
/// `Metric::histogram("engine.frame_time_ms").unit(Unit::Milliseconds)` is a
/// const value, so it can live in a `static`.
pub struct Metric {
    name: &'static str,
    label_key: Option<&'static str>,
    metric_type: MetricType,
    unit: Unit,
    channel: Option<&'static str>,
    description: &'static str,
    id: AtomicU32,
}

/// A metric whose values also carry one label value, such as `pass=opaque`.
pub struct LabelledMetric {
    metric: Metric,
    label_key: &'static str,
}

const UNRESOLVED_ID: u32 = u32::MAX;

impl Metric {
    /// Declares a histogram metric named `name`.
    pub const fn histogram(name: &'static str) -> Self {
        Self {
            name,
            label_key: None,
            metric_type: MetricType::Histogram,
            unit: Unit::None,
            channel: None,
            description: "",
            id: AtomicU32::new(UNRESOLVED_ID),
        }
    }

    /// Declares a gauge metric named `name`.
    pub const fn gauge(name: &'static str) -> Self {
        Self {
            name,
            label_key: None,
            metric_type: MetricType::Gauge,
            unit: Unit::None,
            channel: None,
            description: "",
            id: AtomicU32::new(UNRESOLVED_ID),
        }
    }

    /// Sets the metric's unit.
    pub const fn unit(mut self, unit: Unit) -> Self {
        self.unit = unit;
        self
    }

    /// Sets the channel that selects this metric.
    pub const fn channel(mut self, channel: Channel) -> Self {
        self.channel = Some(channel.as_str());
        self
    }

    /// Sets the metric's description.
    pub const fn description(mut self, description: &'static str) -> Self {
        self.description = description;
        self
    }

    /// Gives the metric one label key, turning it into a [`LabelledMetric`].
    pub const fn label(mut self, label_key: &'static str) -> LabelledMetric {
        self.label_key = Some(label_key);
        LabelledMetric {
            metric: self,
            label_key,
        }
    }

    /// The metric's full name.
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// The metric's value kind.
    pub const fn metric_type(&self) -> MetricType {
        self.metric_type
    }

    /// Resolves (and caches) the metric's process-wide id.
    pub fn id(&self) -> u32 {
        let cached = self.id.load(Ordering::Relaxed);
        if cached != UNRESOLVED_ID {
            return cached;
        }
        let resolved = register_metric(
            self.name,
            self.label_key,
            self.metric_type,
            self.unit,
            self.channel,
            self.description,
        );
        self.id.store(resolved, Ordering::Relaxed);
        resolved
    }

    /// The metric's table definition.
    pub fn definition(&self) -> Option<MetricDefinition> {
        metric_definition(self.id())
    }

    /// Records one histogram sample.
    pub fn record(&self, value: f64) {
        self.record_at_frame(recording::frame_index(), value);
    }

    /// Records one histogram sample for an explicit frame.
    pub fn record_for_frame(&self, frame: u64, value: f64) {
        self.record_at_frame(frame, value);
    }

    /// Sets a gauge's current value.
    pub fn set(&self, value: f64) {
        self.set_at_frame(recording::frame_index(), value);
    }

    /// Sets a gauge's value for an explicit frame.
    pub fn set_for_frame(&self, frame: u64, value: f64) {
        self.set_at_frame(frame, value);
    }

    fn record_at_frame(&self, frame: u64, value: f64) {
        recording::record_metric_value(self.id(), self.metric_type, None, value, Some(frame));
        forward_metric_plot(self.metric_type, self.name, None, None, value);
    }

    fn set_at_frame(&self, frame: u64, value: f64) {
        recording::record_metric_value(self.id(), self.metric_type, None, value, Some(frame));
        forward_metric_plot(self.metric_type, self.name, None, None, value);
    }
}

impl LabelledMetric {
    /// The metric's full name.
    pub const fn name(&self) -> &'static str {
        self.metric.name()
    }

    /// The label key its values carry.
    pub const fn label_key(&self) -> &'static str {
        self.label_key
    }

    /// The metric's table definition.
    pub fn definition(&self) -> Option<MetricDefinition> {
        self.metric.definition()
    }

    /// Records one histogram sample under `label_value`.
    pub fn record(&self, label_value: &str, value: f64) {
        self.record_at_frame(recording::frame_index(), label_value, value);
    }

    /// Records one histogram sample for an explicit frame under `label_value`.
    pub fn record_for_frame(&self, frame: u64, label_value: &str, value: f64) {
        self.record_at_frame(frame, label_value, value);
    }

    /// Sets a gauge value under `label_value`.
    pub fn set(&self, label_value: &str, value: f64) {
        self.set_at_frame(recording::frame_index(), label_value, value);
    }

    /// Sets a gauge value for an explicit frame under `label_value`.
    pub fn set_for_frame(&self, frame: u64, label_value: &str, value: f64) {
        self.set_at_frame(frame, label_value, value);
    }

    fn record_at_frame(&self, frame: u64, label_value: &str, value: f64) {
        recording::record_metric_value(
            self.metric.id(),
            self.metric.metric_type,
            Some(label_value.to_owned()),
            value,
            Some(frame),
        );
        forward_metric_plot(
            self.metric.metric_type,
            self.metric.name,
            Some(self.label_key),
            Some(label_value),
            value,
        );
    }

    fn set_at_frame(&self, frame: u64, label_value: &str, value: f64) {
        recording::record_metric_value(
            self.metric.id(),
            self.metric.metric_type,
            Some(label_value.to_owned()),
            value,
            Some(frame),
        );
        forward_metric_plot(
            self.metric.metric_type,
            self.metric.name,
            Some(self.label_key),
            Some(label_value),
            value,
        );
    }
}

// =============================================================================
// Metric Table
// =============================================================================

#[derive(Default)]
struct MetricTable {
    definitions: Vec<MetricDefinition>,
    ids_by_key: HashMap<(String, Option<String>), u32>,
    warned_reserved_channels: HashSet<(String, String)>,
}

static METRICS: OnceLock<Mutex<MetricTable>> = OnceLock::new();

fn metric_table() -> MutexGuard<'static, MetricTable> {
    METRICS
        .get_or_init(|| Mutex::new(MetricTable::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Interns one metric and returns its stable id.
pub(crate) fn register_metric(
    name: &str,
    label_key: Option<&str>,
    metric_type: MetricType,
    unit: Unit,
    channel: Option<&str>,
    description: &str,
) -> u32 {
    let mut table = metric_table();
    let key = (name.to_owned(), label_key.map(str::to_owned));
    if let Some(&id) = table.ids_by_key.get(&key) {
        return id;
    }
    let channel = channel.filter(|channel_name| {
        if !Channel::is_reserved(channel_name) || is_engine_metric_name(name) {
            return true;
        }
        if table
            .warned_reserved_channels
            .insert((name.to_owned(), (*channel_name).to_owned()))
        {
            crate::warn!(
                target: "engine",
                metric = name,
                channel = *channel_name,
                "capture channel name is reserved by an engine channel; ignoring it"
            );
        }
        false
    });
    let id = table.definitions.len() as u32;
    table.definitions.push(MetricDefinition {
        id,
        name: name.to_owned(),
        label: label_key.map(str::to_owned),
        metric_type,
        unit,
        channel: channel.map(str::to_owned),
        description: description.to_owned(),
    });
    table.ids_by_key.insert(key, id);
    drop(table);
    super::writer::note_channel_declared(channel);
    id
}

/// Returns whether `name` belongs to the engine's built-in metric namespaces.
fn is_engine_metric_name(name: &str) -> bool {
    name.starts_with("engine.")
        || name.starts_with("ecs.")
        || name.starts_with("renderer.")
        || name.starts_with("profile.")
}

/// Returns one metric's definition by id.
pub fn metric_definition(id: u32) -> Option<MetricDefinition> {
    metric_table().definitions.get(id as usize).cloned()
}

/// Every metric definition in id order.
pub fn metric_definitions() -> Vec<MetricDefinition> {
    metric_table().definitions.clone()
}

fn forward_metric_plot(
    metric_type: MetricType,
    name: &'static str,
    label_key: Option<&'static str>,
    label_value: Option<&str>,
    value: f64,
) {
    super::forward_metric_update(metric_type, name, label_key, label_value, value);
}
