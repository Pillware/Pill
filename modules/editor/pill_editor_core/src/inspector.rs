//! The Inspector's editing helpers. This module builds the rows a component
//! section draws, the edits those rows queue, and the reads and patches of an
//! asset's settings document.
//!
//! # Responsibilities
//!
//! - The section the tab draws: its label ([`format_component_label`]), its
//!   icon ([`pick_component_icon`]) and its rows ([`build_field_rows`]) - which
//!   widget each field asks for and the rows a field's decorators declare.
//! - The grouped-row model: [`RowLeaf`], [`build_grouped_row`] and
//!   [`collect_channel_run`] combine a colour's channels, or a struct's dotted
//!   fields, into one row.
//! - The cached row model ([`CachedRows`], [`take_component_rows`]), so a
//!   section redraws without rebuilding its rows.
//! - The edit builders and their history labels: `SetComponentField`,
//!   `SetArrayElement`, [`EditorCommand::SetFieldAsset`],
//!   [`EditorCommand::SetFieldEntity`] and the resource field write, so the
//!   shell's widgets and the scripted channel queue identical edits.
//! - Text into a value and back: [`parse_field_value`],
//!   [`format_field_value_text`] and one element of an array value
//!   ([`read_array_element`]).
//! - Reference rows: the asset builders ([`build_asset_reference_edit`],
//!   [`build_selection_asset_reference_edit`]) with the assets a picker offers
//!   ([`list_asset_picker_candidates`]), and the entity labels a reference
//!   takes ([`parse_entity_reference`]).
//! - Asset settings as editable data: key paths (`a.b[0]`), leaf reads and
//!   patches, and the [`EditorCommand::SetAssetSettings`] builder.
//!
//! # Design
//!
//! Everything here is plain data and commands. The shell draws widgets and
//! queues batches, the executable applies them at the frame boundary, and the
//! history records them. The asset settings document is handled the same way:
//! this module reads and patches it, and the shell draws its rows.

// Standard library
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

// External crates
use egui::Color32;
use pill_engine::component_registry::FieldDecorator;
use pill_engine::{Entity, FieldValue};
use serde_json::Value as JsonValue;

// Current crate
use crate::editor_state::{
    AssetListing, ComponentView, EditorCommand, EngineAsset, EntityDetail, EntityListEntry,
};
use crate::icons::Icon;
use crate::session::InspectorSession;

// =============================================================================
// Constants
// =============================================================================

/// How many side-by-side elements a vector row holds at most: X, Y, Z, W.
pub const VECTOR_AXIS_COUNT_MAX: usize = 4;

/// The channel suffixes a colour row reads, in order.
pub const COLOR_CHANNELS: [&str; 4] = ["r", "g", "b", "a"];

/// The axis suffixes a grouped vector row reads, in order.
pub const VECTOR_AXES: [&str; 4] = ["x", "y", "z", "w"];

/// How many channels a colour row needs at least: red, green and blue.
pub const COLOR_CHANNEL_COUNT_MIN: usize = 3;

/// The shortest grouped vector row: two axes.
pub const VECTOR_AXIS_COUNT_MIN: usize = 2;

// =============================================================================
// Labels and icons
// =============================================================================

/// The name after the last `::`, for labels and history entries.
pub fn shorten_type_name(type_name: &str) -> &str {
    type_name.rsplit("::").next().unwrap_or(type_name)
}

/// The title a component section's header shows.
///
/// A component is named the way Unity names it: without its type suffix, so
/// the engine's `TransformComponent` reads `Transform`. A type without that
/// suffix keeps its own short name.
pub fn format_component_label(type_name: &str) -> &str {
    let short_name = shorten_type_name(type_name);
    short_name.strip_suffix("Component").unwrap_or(short_name)
}

/// The duotone icon a component section's header draws, picked from the words
/// in its type name.
///
/// An icon an editor module declared wins over this guess
/// (`editor_icons::resolve_component_icon`); every other type is matched on
/// the words in its name. A transform gets arrows that point in all
/// directions, a collider an outlined cube, and a mesh or model a cube. A
/// sprite or texture gets an image, a material a sphere and a camera a
/// monitor. A light gets a power switch, except a directional light, which
/// gets the sun. Audio gets a play mark, and a script, behaviour or system a
/// code mark. A rigid body, physics or velocity name gets outward arrows.
/// Every other name gets the property sliders.
pub fn pick_component_icon(type_name: &str) -> Icon {
    let lowered_type_name = type_name.to_lowercase();
    if lowered_type_name.contains("transform") {
        Icon::ArrowsOutCardinal
    } else if lowered_type_name.contains("collider") || lowered_type_name.contains("collision") {
        Icon::CubeTransparent
    } else if lowered_type_name.contains("mesh") || lowered_type_name.contains("model") {
        Icon::Cube
    } else if lowered_type_name.contains("sprite")
        || lowered_type_name.contains("texture")
        || lowered_type_name.contains("image")
    {
        Icon::Image
    } else if lowered_type_name.contains("material") {
        Icon::Sphere
    } else if lowered_type_name.contains("direction") && lowered_type_name.contains("light") {
        Icon::Sun
    } else if lowered_type_name.contains("light") {
        Icon::Power
    } else if lowered_type_name.contains("camera") {
        Icon::Camera
    } else if lowered_type_name.contains("audio") || lowered_type_name.contains("sound") {
        Icon::Play
    } else if lowered_type_name.contains("script")
        || lowered_type_name.contains("behaviour")
        || lowered_type_name.contains("behavior")
        || lowered_type_name.contains("system")
    {
        Icon::Code
    } else if lowered_type_name.contains("rigid")
        || lowered_type_name.contains("physics")
        || lowered_type_name.contains("velocity")
    {
        Icon::ArrowsOut
    } else {
        Icon::SlidersHorizontal
    }
}

/// The duotone icon a scene badge draws for an entity, or `None` when the
/// entity gets no mark.
///
/// A label that names a Camera component gets the camera icon, one that names
/// a Directional Light the sun, and one that names any other Light the light
/// icon. Any other label returns `None`, which the badge draws as a plain dot.
/// The label is the component list the Hierarchy row already carries. This is
/// the fallback: a badge an editor module declared wins over it
/// (`editor_icons::resolve_badge_icon`).
pub fn pick_badge_icon(archetype_label: &str) -> Option<Icon> {
    if archetype_label.contains("Camera") {
        Some(Icon::Camera)
    } else if archetype_label.contains("DirectionalLight") {
        Some(Icon::Sun)
    } else if archetype_label.contains("Light") {
        Some(Icon::Power)
    } else {
        None
    }
}

// =============================================================================
// Field widgets
// =============================================================================

/// The widget a value's kind asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FieldWidget {
    /// A boolean: a checkbox.
    Checkbox,
    /// A whole number: a drag field, which you drag to change and can also
    /// type into.
    Integer,
    /// A floating point number: a drag field with decimals.
    Float,
    /// A value with no editor of its own: a heap-backed string, a long array,
    /// a list or an opaque payload.
    ReadOnly,
    /// A `[Range]` on a floating point field: a slider bounded by `min` and
    /// `max`.
    FloatSlider {
        /// Lowest value the slider offers.
        min: f32,
        /// Highest value the slider offers.
        max: f32,
    },
    /// A `[Range]` on a whole-number field: a slider in whole steps.
    IntegerSlider {
        /// Lowest value the slider offers.
        min: f32,
        /// Highest value the slider offers.
        max: f32,
    },
    /// A `[Min]` on a floating point field: a drag value with a floor.
    FloatDrag {
        /// Lowest value the drag value accepts.
        min: f32,
    },
    /// A `[Min]` on a whole-number field: a drag value with a floor.
    IntegerDrag {
        /// Lowest value the drag value accepts.
        min: f32,
    },
    /// A declared enum: a dropdown of its variants, which the value's own tag
    /// lists ([`pill_engine::parse_enum_tag`]).
    Enum,
}

/// The widget a field's current value asks for.
pub fn choose_field_widget(field_value: &FieldValue) -> FieldWidget {
    match field_value {
        FieldValue::Bool(_) => FieldWidget::Checkbox,
        FieldValue::F32(_) | FieldValue::F64(_) => FieldWidget::Float,
        FieldValue::I8(_)
        | FieldValue::I16(_)
        | FieldValue::I32(_)
        | FieldValue::I64(_)
        | FieldValue::U8(_)
        | FieldValue::U16(_)
        | FieldValue::U32(_)
        | FieldValue::U64(_)
        | FieldValue::Usize(_)
        | FieldValue::Isize(_) => FieldWidget::Integer,
        FieldValue::Enum { .. } => FieldWidget::Enum,
        FieldValue::Array(_)
        | FieldValue::List { .. }
        | FieldValue::Elements(_)
        | FieldValue::Struct(_)
        | FieldValue::Asset { .. }
        | FieldValue::Entity { .. }
        | FieldValue::Opaque { .. } => FieldWidget::ReadOnly,
        // A string whose bytes live behind the value itself cannot be written
        // through the field layer: the writer refuses a heap-backed field, so
        // the row offers the read-only widget instead of an editor.
        FieldValue::Text(_) => FieldWidget::ReadOnly,
    }
}

/// The widget a field's value asks for once its decorators are applied.
///
/// A decorator that cannot apply to the value is ignored, not refused: a
/// `[Range]` on a string or a `[TextArea]` on a number still draws its field.
/// The declaration only says how a field should look, and a wrong one must not
/// hide the field it decorates. A range wins over a minimum, because a slider
/// already bounds the value below. `[TextArea]` and `[Multiline]` have no
/// widget to shape: every string value reports [`FieldWidget::ReadOnly`].
pub fn choose_decorated_field_widget(
    field_value: &FieldValue,
    decorators: &[FieldDecorator],
) -> FieldWidget {
    // Step 1: Read what the decorators say. A later decorator of the same
    // kind replaces an earlier one.
    let mut widget = choose_field_widget(field_value);
    let mut range_bounds: Option<(f32, f32)> = None;
    let mut minimum_value: Option<f32> = None;
    for decorator in decorators {
        match decorator {
            FieldDecorator::Range { min, max } => range_bounds = Some((*min, *max)),
            FieldDecorator::Min(value) => minimum_value = Some(*value),
            FieldDecorator::HideInInspector
            | FieldDecorator::Header(_)
            | FieldDecorator::Space(_)
            | FieldDecorator::Tooltip(_)
            | FieldDecorator::TextArea { .. }
            | FieldDecorator::Multiline(_)
            | FieldDecorator::Color
            | FieldDecorator::Vector => {}
        }
    }
    // Step 2: A range turns the drag field into a slider. It wins over a
    // minimum because a slider already bounds the value below.
    if let Some((min, max)) = range_bounds {
        widget = match widget {
            FieldWidget::Float => FieldWidget::FloatSlider { min, max },
            FieldWidget::Integer => FieldWidget::IntegerSlider { min, max },
            other => other,
        };
    } else if let Some(min) = minimum_value {
        widget = match widget {
            FieldWidget::Float => FieldWidget::FloatDrag { min },
            FieldWidget::Integer => FieldWidget::IntegerDrag { min },
            other => other,
        };
    }
    widget
}

// =============================================================================
// Rows
// =============================================================================

/// One writable leaf of a grouped row.
///
/// A leaf is one field, or one element inside a field's array value. A colour
/// held as `[f32; 4]` writes `SetArrayElement` four times; one held as four
/// scalar fields writes `SetComponentField` four times. Either way, committing
/// the row records one step.
#[derive(Clone, Debug, PartialEq)]
pub struct RowLeaf {
    /// The field's position in the component's field list (the value's, too).
    pub field_index: usize,
    /// The field's registered name, which the edit names.
    pub field_name: String,
    /// The element inside the field's array value, when the field is one.
    pub element_index: Option<usize>,
}

/// One row of a component section.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldRow {
    /// A separator line with the text a field's `[Header]` declared.
    Header {
        /// Text the line shows.
        text: String,
    },
    /// A vertical gap a field's `[Space]` declared.
    Space {
        /// Gap height, in pixels.
        pixels: f32,
    },
    /// One field with the widget its kind asks for.
    Single {
        /// The field's position in the component's field list (the value's,
        /// too).
        field_index: usize,
        /// The field's registered name.
        field_name: String,
        /// The widget to draw.
        widget: FieldWidget,
        /// Text the field's `[Tooltip]` declared, shown on hover of the label.
        tooltip: Option<String>,
    },
    /// A short array of scalars: one row, one widget per element, labelled
    /// with the element's axis (`X`, `Y`, `Z`, `W`) - Unity's vector row.
    Vector {
        /// The array's position in the component's field list.
        field_index: usize,
        /// The field's registered name.
        field_name: String,
        /// The element widgets' kind.
        widget: FieldWidget,
        /// How many elements the row holds (2..=[`VECTOR_AXIS_COUNT_MAX`]).
        element_count: usize,
        /// Whether the row offers the button that links its components
        /// ([`has_linkable_components`]).
        can_link_components: bool,
        /// Text the field's `[Tooltip]` declared, shown on hover of the label.
        tooltip: Option<String>,
    },
    /// A reference to an asset: the asset it names, a picker of the assets
    /// of its type, a clear button and a drop target for the Assets tab.
    Asset {
        /// The field's position in the component's field list.
        field_index: usize,
        /// The field's registered name.
        field_name: String,
        /// The registered name of the asset type the field references, when
        /// recorded; the picker offers only assets of this type.
        asset_type: Option<String>,
        /// Text the field's `[Tooltip]` declared, shown on hover of the label.
        tooltip: Option<String>,
    },
    /// A reference to another entity: the entity's Hierarchy label, a picker
    /// over the scene's entities, a viewport pick, a clear button and a drop
    /// target for the Entities tab.
    Entity {
        /// The field's position in the component's field list.
        field_index: usize,
        /// The field's registered name.
        field_name: String,
        /// Text the field's `[Tooltip]` declared, shown on hover of the label.
        tooltip: Option<String>,
    },
    /// A colour: one swatch, and a popup that holds the picker. Its leaves are
    /// the channels, which are either one array field's elements or one scalar
    /// field each.
    Color {
        /// The channels the row writes, in R/G/B[/A] order.
        leaves: Vec<RowLeaf>,
        /// The name the row labels itself with.
        row_label: String,
        /// Text the first channel's `[Tooltip]` declared, shown on hover of the
        /// label.
        tooltip: Option<String>,
    },
    /// A vector assembled from consecutive leaves that share a dotted prefix
    /// and carry a `#[pill(vector)]` decorator. It draws as one row of X/Y/Z
    /// numeric fields, the way a `[f32; 3]` field already draws.
    VectorGroup {
        /// The axes the row writes, in X/Y/Z[/W] order.
        leaves: Vec<RowLeaf>,
        /// The element widgets' kind.
        widget: FieldWidget,
        /// The name the row labels itself with.
        row_label: String,
        /// Whether the row offers the button that links its components
        /// ([`has_linkable_components`]).
        can_link_components: bool,
        /// Text the first leaf's `[Tooltip]` declared, shown on hover of the
        /// label.
        tooltip: Option<String>,
    },
    /// A field shown read-only (a long array, a list, an opaque value).
    ReadOnly {
        /// The field's position in the component's field list.
        field_index: usize,
        /// The field's registered name.
        field_name: String,
        /// Text the field's `[Tooltip]` declared, shown on hover of the label.
        tooltip: Option<String>,
    },
}

/// The rows a component section draws, in field order.
///
/// A scalar array of two to four elements becomes one vector row, the way
/// Unity draws a `Vector3` as three fields on one line. With the colour
/// decorator, an array of three or four elements becomes a colour row instead.
/// Any other array draws as one read-only row.
///
/// The decorators are applied here, so the shell only draws what the model
/// asks for. `[HideInInspector]` drops the field together with its header and
/// gap. `[Header]` and `[Space]` add their own rows above the field, in
/// declaration order. A `[Tooltip]` is shown on the field's row.
pub fn build_field_rows(component: &ComponentView) -> Vec<FieldRow> {
    let mut rows = Vec::new();
    let mut field_index = 0;
    while field_index < component.fields.len() {
        // Step 1: Read the field's descriptor and value, and skip a hidden
        // field together with the rows it declared.
        let Some(descriptor) = component.fields.get(field_index) else {
            break;
        };
        let Some(field_value) = component.field_values.get(field_index) else {
            break;
        };
        // A hidden field takes its decorations with it. A header drawn over
        // nothing would look worse than drawing nothing at all.
        if descriptor
            .decorators
            .iter()
            .any(|decorator| matches!(decorator, FieldDecorator::HideInInspector))
        {
            field_index += 1;
            continue;
        }
        // Step 2: Add the rows the decorators declare, and keep the tooltip
        // for the field's own row.
        let mut tooltip: Option<String> = None;
        for decorator in descriptor.decorators.iter() {
            match decorator {
                FieldDecorator::Header(text) => rows.push(FieldRow::Header {
                    text: text.to_string(),
                }),
                FieldDecorator::Space(pixels) => rows.push(FieldRow::Space { pixels: *pixels }),
                FieldDecorator::Tooltip(text) => tooltip = Some(text.to_string()),
                FieldDecorator::HideInInspector
                | FieldDecorator::Range { .. }
                | FieldDecorator::TextArea { .. }
                | FieldDecorator::Multiline(_)
                | FieldDecorator::Min(_)
                | FieldDecorator::Color
                | FieldDecorator::Vector => {}
            }
        }
        // Step 3: A run of scalar leaves that share a dotted prefix and carry a
        // grouping decorator draws as one row: a colour's channels or a
        // vector's axes. When the engine registers a nested struct as separate
        // dotted fields (`fill.r`, `fill.g`), the run makes them show as the
        // one value they were.
        if let Some((row, consumed_field_count)) =
            build_grouped_row(component, field_index, tooltip.clone())
        {
            rows.push(row);
            field_index += consumed_field_count;
            continue;
        }
        // Step 4: Add a row for the one field, with the widget its kind and
        // its decorators ask for.
        let widget = choose_decorated_field_widget(field_value, descriptor.decorators.as_ref());
        let row = match field_value {
            FieldValue::Array(elements)
                if (COLOR_CHANNEL_COUNT_MIN..=VECTOR_AXIS_COUNT_MAX).contains(&elements.len())
                    && elements.iter().all(|element| {
                        matches!(
                            choose_field_widget(element),
                            FieldWidget::Integer | FieldWidget::Float
                        )
                    })
                    && descriptor
                        .decorators
                        .iter()
                        .any(|decorator| matches!(decorator, FieldDecorator::Color)) =>
            {
                FieldRow::Color {
                    leaves: (0..elements.len())
                        .map(|element_index| RowLeaf {
                            field_index,
                            field_name: descriptor.name.to_string(),
                            element_index: Some(element_index),
                        })
                        .collect(),
                    row_label: descriptor.name.to_string(),
                    tooltip,
                }
            }
            FieldValue::Array(elements)
                if (2..=VECTOR_AXIS_COUNT_MAX).contains(&elements.len())
                    && elements.iter().all(|element| {
                        matches!(
                            choose_field_widget(element),
                            FieldWidget::Integer | FieldWidget::Float
                        )
                    }) =>
            {
                FieldRow::Vector {
                    field_index,
                    field_name: descriptor.name.to_string(),
                    // A range belongs to one scalar, so a vector row keeps the
                    // plain element widget. The tooltip still applies.
                    widget: choose_field_widget(elements.first().expect("the array is not empty")),
                    element_count: elements.len(),
                    can_link_components: has_linkable_components(&descriptor.name),
                    tooltip,
                }
            }
            FieldValue::Asset { asset_type, .. } => FieldRow::Asset {
                field_index,
                field_name: descriptor.name.to_string(),
                asset_type: asset_type.clone(),
                tooltip,
            },
            FieldValue::Entity { .. } => FieldRow::Entity {
                field_index,
                field_name: descriptor.name.to_string(),
                tooltip,
            },
            FieldValue::Array(_)
            | FieldValue::List { .. }
            | FieldValue::Elements(_)
            | FieldValue::Struct(_)
            | FieldValue::Opaque { .. } => FieldRow::ReadOnly {
                field_index,
                field_name: descriptor.name.to_string(),
                tooltip,
            },
            _ => FieldRow::Single {
                field_index,
                field_name: descriptor.name.to_string(),
                widget,
                tooltip,
            },
        };
        rows.push(row);
        field_index += 1;
    }
    rows
}

/// The grouped row that starts at `start_index`, with how many fields it
/// consumed.
///
/// A field that carries both grouping decorators follows the run its suffix
/// starts: `r` reads as a colour, `x` as a vector. The first field's suffix
/// decides which run can match at all, so only one grouping is tried.
fn build_grouped_row(
    component: &ComponentView,
    start_index: usize,
    tooltip: Option<String>,
) -> Option<(FieldRow, usize)> {
    if let Some(leaves) = collect_channel_run(
        component,
        start_index,
        &COLOR_CHANNELS,
        &FieldDecorator::Color,
        COLOR_CHANNEL_COUNT_MIN,
    ) {
        let consumed_field_count = leaves.len();
        let row_label = build_grouped_row_label(component, start_index, "color");
        return Some((
            FieldRow::Color {
                leaves,
                row_label,
                tooltip,
            },
            consumed_field_count,
        ));
    }
    let leaves = collect_channel_run(
        component,
        start_index,
        &VECTOR_AXES,
        &FieldDecorator::Vector,
        VECTOR_AXIS_COUNT_MIN,
    )?;
    let consumed_field_count = leaves.len();
    let row_label = build_grouped_row_label(component, start_index, "vector");
    let widget = component
        .field_values
        .get(start_index)
        .map(choose_field_widget)
        .unwrap_or(FieldWidget::Float);
    Some((
        FieldRow::VectorGroup {
            leaves,
            widget,
            can_link_components: has_linkable_components(&row_label),
            row_label,
            tooltip,
        },
        consumed_field_count,
    ))
}

/// Returns whether the components of the vector field `field_name` can be
/// linked, so that an edit of one changes the others too.
///
/// Only a scale is: its components are factors of one size. A position's or a
/// rotation's components mean different things, so changing them together has
/// no use.
pub fn has_linkable_components(field_name: &str) -> bool {
    split_leaf_name(field_name).1 == "scale"
}

/// The name a grouped row labels itself with: the dotted prefix its leaves
/// share.
///
/// When the leaves have no prefix, the row is named after its kind. The
/// `Color` component's own channels are `r`, `g`, `b` and `a`, with nothing in
/// front of them.
fn build_grouped_row_label(
    component: &ComponentView,
    start_index: usize,
    fallback_label: &str,
) -> String {
    match component
        .fields
        .get(start_index)
        .map(|field| split_leaf_name(field.name.as_str()))
    {
        Some((prefix, _)) if !prefix.is_empty() => prefix.to_string(),
        _ => fallback_label.to_string(),
    }
}

/// The dotted prefix and last segment of a leaf field's name: `fill.g` is
/// (`fill`, `g`), and a bare `g` is (`""`, `g`).
pub fn split_leaf_name(field_name: &str) -> (&str, &str) {
    match field_name.rfind('.') {
        Some(dot) => (&field_name[..dot], &field_name[dot + 1..]),
        None => ("", field_name),
    }
}

/// A run of consecutive scalar leaves, starting at `start_index`, that form
/// the channels of one grouped row.
///
/// Every leaf in the run must share the first leaf's dotted prefix, carry
/// `required_decorator`, hold a numeric value and use the next suffix from
/// `suffixes` in order. The run stops at the first leaf that does not match.
/// A run shorter than `minimum_leaf_count` is no row at all: a `fill.r` with
/// no `fill.g` is just a float.
fn collect_channel_run(
    component: &ComponentView,
    start_index: usize,
    suffixes: &[&str],
    required_decorator: &FieldDecorator,
    minimum_leaf_count: usize,
) -> Option<Vec<RowLeaf>> {
    let first_field = component.fields.get(start_index)?;
    let (prefix, first_suffix) = split_leaf_name(first_field.name.as_str());
    // Step 1: The run starts only at the first suffix with the grouping
    // decorator.
    if first_suffix != suffixes[0] || !first_field.decorators.contains(required_decorator) {
        return None;
    }
    // Step 2: Read the following leaves while the prefix, the suffix and the
    // decorator still match.
    let mut leaves = Vec::new();
    for (offset, suffix) in suffixes.iter().enumerate() {
        let Some(descriptor) = component.fields.get(start_index + offset) else {
            break;
        };
        let Some(field_value) = component.field_values.get(start_index + offset) else {
            break;
        };
        let (candidate_prefix, candidate_suffix) = split_leaf_name(descriptor.name.as_str());
        if candidate_prefix != prefix
            || candidate_suffix != *suffix
            || !descriptor.decorators.contains(required_decorator)
            || !matches!(
                choose_field_widget(field_value),
                FieldWidget::Integer | FieldWidget::Float
            )
        {
            break;
        }
        leaves.push(RowLeaf {
            field_index: start_index + offset,
            field_name: descriptor.name.to_string(),
            element_index: None,
        });
    }
    (leaves.len() >= minimum_leaf_count).then_some(leaves)
}

// =============================================================================
// Cached rows
// =============================================================================

/// The log lines a drawn row can emit, held as bits. There are two: the row's
/// own line, and the `mixed` line that a scalar or vector row adds when the
/// selected entities disagree on its value.
///
/// A cached row carries this, so a row redrawn every frame still logs each
/// line only once. The session finds the row by its position in the cached
/// model, so no key has to be built.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LoggedRowLines(u8);

impl LoggedRowLines {
    /// The row's own `[editor] inspector row kind=…` line.
    pub const ROW_LINE: u8 = 1 << 0;
    /// The `mixed` line a row adds when the selection disagrees on its value.
    pub const MIXED_LINE: u8 = 1 << 1;

    /// Whether the line `line_bit` names has already been logged for this row.
    #[must_use]
    pub fn has(self, line_bit: u8) -> bool {
        self.0 & line_bit != 0
    }

    /// Mark the line `line_bit` names as logged.
    pub fn mark(&mut self, line_bit: u8) {
        self.0 |= line_bit;
    }
}

/// One row of a component's cached model and the lines it has already logged.
#[derive(Clone, Debug, PartialEq)]
pub struct CachedRow {
    /// The row to draw.
    pub row: FieldRow,
    /// The lines this row already logged for the entity it shows.
    pub logged_lines: LoggedRowLines,
}

/// One component's cached row model and the selection's write targets.
///
/// The rows are rebuilt only when the result of [`compute_row_layout`]
/// changes. The targets are rebuilt only when the selection changes, or when a
/// selected entity gains or loses this component. Both live in the shared
/// session, so a shell reload keeps them.
#[derive(Default)]
pub struct CachedRows {
    /// The layout the cached rows were built from.
    pub layout: Option<RowLayout>,
    /// The rows, in field order, each with the lines it has already logged.
    pub rows: Vec<CachedRow>,
    /// The selection the cached targets were derived from.
    pub targets_stamp: Option<u64>,
    /// The entities the section's edits reach (the primary first).
    pub targets: Vec<Entity>,
}

/// The layout fingerprint of one component's row model.
///
/// It covers the field names, the decorators and the value kinds that
/// [`build_field_rows`] reads, but never the values themselves, so editing a
/// value does not rebuild the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowLayout(u64);

/// The stamp that decides when a component's cached rows are rebuilt.
pub fn compute_row_layout(component: &ComponentView) -> RowLayout {
    let mut hasher = DefaultHasher::new();
    component.fields.len().hash(&mut hasher);
    component.field_values.len().hash(&mut hasher);
    for (descriptor, value) in component.fields.iter().zip(component.field_values.iter()) {
        descriptor.name.hash(&mut hasher);
        descriptor.decorators.len().hash(&mut hasher);
        for decorator in descriptor.decorators.iter() {
            hash_decorator(decorator, &mut hasher);
        }
        hash_value_kind(value, &mut hasher);
    }
    RowLayout(hasher.finish())
}

/// Hash what one decorator adds to the row model: its kind, plus the text it
/// shows and the numbers that size or bound its row.
fn hash_decorator(decorator: &FieldDecorator, hasher: &mut DefaultHasher) {
    match decorator {
        FieldDecorator::HideInInspector => 0u8.hash(hasher),
        FieldDecorator::Header(text) => {
            1u8.hash(hasher);
            text.hash(hasher);
        }
        FieldDecorator::Space(pixels) => {
            2u8.hash(hasher);
            pixels.to_bits().hash(hasher);
        }
        FieldDecorator::Tooltip(text) => {
            3u8.hash(hasher);
            text.hash(hasher);
        }
        FieldDecorator::Range { min, max } => {
            4u8.hash(hasher);
            min.to_bits().hash(hasher);
            max.to_bits().hash(hasher);
        }
        FieldDecorator::Min(value) => {
            5u8.hash(hasher);
            value.to_bits().hash(hasher);
        }
        FieldDecorator::TextArea { min_lines, .. } => {
            6u8.hash(hasher);
            min_lines.hash(hasher);
        }
        FieldDecorator::Multiline(count) => {
            7u8.hash(hasher);
            count.hash(hasher);
        }
        FieldDecorator::Color => 8u8.hash(hasher),
        FieldDecorator::Vector => 9u8.hash(hasher),
    }
}

/// Hash the parts of a value the row model reads: its kind, an array's element
/// count and element kinds, a list's element count, an asset's type and an
/// enum's tag.
fn hash_value_kind(field_value: &FieldValue, hasher: &mut DefaultHasher) {
    let value_kind: u8 = match field_value {
        FieldValue::F32(_) => 1,
        FieldValue::F64(_) => 2,
        FieldValue::I8(_) => 3,
        FieldValue::I16(_) => 4,
        FieldValue::I32(_) => 5,
        FieldValue::I64(_) => 6,
        FieldValue::U8(_) => 7,
        FieldValue::U16(_) => 8,
        FieldValue::U32(_) => 9,
        FieldValue::U64(_) => 10,
        FieldValue::Bool(_) => 11,
        FieldValue::Usize(_) => 12,
        FieldValue::Isize(_) => 13,
        FieldValue::Array(_) => 14,
        FieldValue::List { .. } => 15,
        FieldValue::Text(_) => 16,
        FieldValue::Asset { .. } => 17,
        FieldValue::Entity { .. } => 18,
        FieldValue::Opaque { .. } => 19,
        FieldValue::Enum { .. } => 20,
        FieldValue::Elements(_) => 21,
        FieldValue::Struct(_) => 22,
    };
    value_kind.hash(hasher);
    match field_value {
        FieldValue::Array(elements) | FieldValue::Elements(elements) => {
            elements.len().hash(hasher);
            for element in elements {
                hash_value_kind(element, hasher);
            }
        }
        FieldValue::List { element_count, .. } => element_count.hash(hasher),
        FieldValue::Asset { asset_type, .. } => asset_type.hash(hasher),
        // The tag lists the variants the dropdown offers.
        FieldValue::Enum { type_tag, .. } => type_tag.hash(hasher),
        _ => {}
    }
}

/// A stamp over the two facts that change a component's write targets: which
/// entities are selected, and whether each of them carries the component.
fn compute_targets_stamp(selected_details: &[EntityDetail], component_type_name: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    selected_details.len().hash(&mut hasher);
    for detail in selected_details {
        detail.entity.hash(&mut hasher);
        detail
            .components
            .iter()
            .any(|view| view.type_name == component_type_name)
            .hash(&mut hasher);
    }
    hasher.finish()
}

/// Take one component's cached rows and write targets out of the session, and
/// rebuild whichever part changed.
///
/// The rows cannot stay in the session while they are drawn: drawing them also
/// needs the same `&mut InspectorSession`, for its pickers and rectangles.
/// After drawing the section's rows, the caller gives the rows and the targets
/// back with [`store_component_rows`].
pub fn take_component_rows(
    session: &mut InspectorSession,
    component: &ComponentView,
    selected_details: &[EntityDetail],
    primary: Entity,
) -> (Vec<CachedRow>, Vec<Entity>) {
    let component_type_name = component.type_name.as_str();
    let layout = compute_row_layout(component);
    let targets_stamp = compute_targets_stamp(selected_details, component_type_name);
    // Step 1: Create this component's cache entry the first time it draws.
    if !session.row_models.contains_key(component_type_name) {
        session
            .row_models
            .insert(component_type_name.to_string(), CachedRows::default());
    }
    let row_model = session
        .row_models
        .get_mut(component_type_name)
        .expect("the row-model entry was inserted just above");
    // Step 2: Rebuild the rows when the layout fingerprint moved.
    if row_model.layout != Some(layout) {
        row_model.layout = Some(layout);
        row_model.rows = build_field_rows(component)
            .into_iter()
            .map(|row| CachedRow {
                row,
                logged_lines: LoggedRowLines::default(),
            })
            .collect();
    }
    // Step 3: Rebuild the write targets when the selection moved.
    if row_model.targets_stamp != Some(targets_stamp) {
        row_model.targets_stamp = Some(targets_stamp);
        collect_selection_targets_into(
            selected_details,
            primary,
            component_type_name,
            &mut row_model.targets,
        );
    }
    // Step 4: Hand both out. The cache keeps its slots, empty, until the
    // caller stores the rows back.
    (
        std::mem::take(&mut row_model.rows),
        std::mem::take(&mut row_model.targets),
    )
}

/// Hand one component's rows and targets back after its section drew.
pub fn store_component_rows(
    session: &mut InspectorSession,
    component_type_name: &str,
    rows: Vec<CachedRow>,
    targets: Vec<Entity>,
) {
    let Some(row_model) = session.row_models.get_mut(component_type_name) else {
        return;
    };
    row_model.rows = rows;
    row_model.targets = targets;
}

// =============================================================================
// Axis labels
// =============================================================================

/// The axis label a vector row shows for the element at `axis_index`: `X`, `Y`,
/// `Z` or `W`.
pub fn axis_label(axis_index: usize) -> &'static str {
    match axis_index {
        0 => "X",
        1 => "Y",
        2 => "Z",
        _ => "W",
    }
}

/// The colour a vector row's axis label takes: X red, Y green, Z blue, and
/// grey for a fourth element.
pub fn axis_color(axis_index: usize) -> Color32 {
    match axis_index {
        0 => Color32::from_rgb(214, 96, 96),
        1 => Color32::from_rgb(112, 190, 112),
        2 => Color32::from_rgb(104, 148, 232),
        _ => Color32::GRAY,
    }
}

// =============================================================================
// Edit builders
// =============================================================================

/// The recorded component attach, labelled `add {short}`: the Component
/// menu's picker and the scripted channel share it.
pub fn build_component_add(entity: Entity, component_type_name: &str) -> (EditorCommand, String) {
    (
        EditorCommand::AddComponent {
            entity,
            component: component_type_name.to_string(),
        },
        format!("add {}", shorten_type_name(component_type_name)),
    )
}

/// The recorded component detach, labelled `remove {short}`.
pub fn build_component_remove(
    entity: Entity,
    component_type_name: &str,
) -> (EditorCommand, String) {
    (
        EditorCommand::RemoveComponent {
            entity,
            component: component_type_name.to_string(),
        },
        format!("remove {}", shorten_type_name(component_type_name)),
    )
}

/// The recorded whole-field edit: `SetComponentField` labelled `set {short}.{field}`.
pub fn build_component_field_edit(
    entity: Entity,
    component_type_name: &str,
    field_name: &str,
    field_value: FieldValue,
) -> (EditorCommand, String) {
    (
        EditorCommand::SetComponentField {
            entity,
            component: component_type_name.to_string(),
            field: field_name.to_string(),
            value: field_value,
        },
        format!(
            "set {}.{}",
            shorten_type_name(component_type_name),
            field_name
        ),
    )
}

/// The recorded asset reference edit: `SetFieldAsset` under the field edit's
/// label (`set Component.field`).
///
/// `asset_reference` is a path relative to the project's `res` folder, a guid,
/// or the name the asset was added to the store under. `None` clears the
/// reference.
pub fn build_asset_reference_edit(
    entity: Entity,
    component_type_name: &str,
    field_name: &str,
    asset_reference: Option<String>,
) -> (EditorCommand, String) {
    (
        EditorCommand::SetFieldAsset {
            entity,
            component: component_type_name.to_string(),
            field: field_name.to_string(),
            reference: asset_reference,
        },
        format!(
            "set {}.{}",
            shorten_type_name(component_type_name),
            field_name
        ),
    )
}

/// [`build_asset_reference_edit`] for every entity of `targets`, as one
/// recorded step whose label and undo key come from the primary, like
/// [`build_selection_field_edit`].
pub fn build_selection_asset_reference_edit(
    targets: &[Entity],
    primary: Entity,
    component_type_name: &str,
    field_name: &str,
    asset_reference: Option<String>,
) -> (Vec<EditorCommand>, String, String) {
    build_selection_batch(
        targets,
        primary,
        component_type_name,
        field_name,
        |target| {
            build_asset_reference_edit(
                target,
                component_type_name,
                field_name,
                asset_reference.clone(),
            )
        },
    )
}

/// The recorded entity reference edit: `SetFieldEntity` under the field edit's
/// label (`set Component.field`).
///
/// `entity_reference` is the entity to point at, and `None` clears the
/// reference.
pub fn build_entity_reference_edit(
    entity: Entity,
    component_type_name: &str,
    field_name: &str,
    entity_reference: Option<Entity>,
) -> (EditorCommand, String) {
    (
        EditorCommand::SetFieldEntity {
            entity,
            component: component_type_name.to_string(),
            field: field_name.to_string(),
            reference: entity_reference,
        },
        format!(
            "set {}.{}",
            shorten_type_name(component_type_name),
            field_name
        ),
    )
}

/// [`build_entity_reference_edit`] for every entity of `targets`, as one
/// recorded step whose label and undo key come from the primary, like
/// [`build_selection_field_edit`].
pub fn build_selection_entity_reference_edit(
    targets: &[Entity],
    primary: Entity,
    component_type_name: &str,
    field_name: &str,
    entity_reference: Option<Entity>,
) -> (Vec<EditorCommand>, String, String) {
    build_selection_batch(
        targets,
        primary,
        component_type_name,
        field_name,
        |target| {
            build_entity_reference_edit(target, component_type_name, field_name, entity_reference)
        },
    )
}

// =============================================================================
// Reference rows
// =============================================================================

/// The entities an entity row's picker offers: every entity the Hierarchy
/// lists, in its order.
///
/// The row's own entity stays in the list. A component that references its own
/// entity is odd but harmless, and hiding it would make the picker disagree
/// with the Hierarchy for a rule the user could not see.
pub fn list_entity_candidates(hierarchy_entries: &[EntityListEntry]) -> Vec<&EntityListEntry> {
    hierarchy_entries.iter().collect()
}

/// The rows a picker offers for `asset_type`.
///
/// The listing's files of the type come first, then the store's own assets of
/// that type - the ones built in code, which a directory walk cannot find.
/// Both sides compare the type name's last segment, so a module's spelling of
/// a type and the renderer's agree however each was registered. A field
/// without a recorded type offers nothing, rather than every asset of every
/// type.
pub fn list_asset_picker_candidates<'a>(
    asset_listings: &'a [AssetListing],
    engine_assets: &'a [EngineAsset],
    asset_type: Option<&str>,
) -> (Vec<&'a AssetListing>, Vec<&'a EngineAsset>) {
    let Some(asset_type) = asset_type else {
        return (Vec::new(), Vec::new());
    };
    (
        asset_listings
            .iter()
            .filter(|entry| type_names_match(entry.kind.text(), asset_type))
            .collect(),
        engine_assets
            .iter()
            .filter(|asset| type_names_match(&asset.type_name, asset_type))
            .collect(),
    )
}

/// Whether a row's type name is the one a field asked for, compared on the
/// last `::` segment.
fn type_names_match(row_type_name: &str, field_type_name: &str) -> bool {
    row_type_name.rsplit("::").next() == field_type_name.rsplit("::").next()
}

/// The listing's files of a field's type, in listing order.
///
/// This is the file half of what an asset row's picker offers;
/// [`list_asset_picker_candidates`] adds the store's own assets.
pub fn list_asset_file_candidates<'a>(
    asset_listings: &'a [AssetListing],
    asset_type: Option<&str>,
) -> Vec<&'a AssetListing> {
    list_asset_picker_candidates(asset_listings, &[], asset_type).0
}

/// The key that names the listing row of `asset_path`, so a reference field's
/// focus button can show that row in the Assets panel.
///
/// Answers `None` when the listing holds no row for the path: a reference to a
/// missing file, or one the store builds in code, has no row to show.
pub fn find_listing_key_for_path(
    asset_listings: &[AssetListing],
    asset_path: &str,
) -> Option<String> {
    asset_listings
        .iter()
        .find(|row| row.path == asset_path)
        .map(|row| row.key().to_string())
}

/// Whether a scripted or typed value names "no reference": empty text or the
/// word `none`, either of which clears an asset or entity reference field.
pub fn is_cleared_reference(reference_text: &str) -> bool {
    matches!(reference_text.trim(), "" | "none" | "None")
}

/// The entity a scripted reference names: a Hierarchy label (`3v0`), a bare
/// slot id (`3`, read as generation 0), or `None` for text that clears the
/// reference ([`is_cleared_reference`]).
///
/// # Errors
///
/// A message naming the text when it is not an entity label.
pub fn parse_entity_reference(reference_text: &str) -> Result<Option<Entity>, String> {
    if is_cleared_reference(reference_text) {
        return Ok(None);
    }
    let trimmed_text = reference_text.trim();
    let (id_text, generation_text) = match trimmed_text.split_once('v') {
        Some((id, generation)) => (id, generation),
        None => (trimmed_text, "0"),
    };
    let id: u64 = id_text
        .parse()
        .map_err(|_| format!("`{trimmed_text}` is not an entity label (`<id>v<generation>`)"))?;
    let generation: u32 = generation_text
        .parse()
        .map_err(|_| format!("`{trimmed_text}` is not an entity label (`<id>v<generation>`)"))?;
    Ok(Some(Entity::from_raw(id, generation)))
}

// =============================================================================
// Element edits
// =============================================================================

/// The recorded array-element edit: `SetArrayElement` labelled
/// `set {short}[{index}].{field}`.
pub fn build_element_edit(
    entity: Entity,
    component_type_name: &str,
    field_name: &str,
    element_index: usize,
    element_value: FieldValue,
) -> (EditorCommand, String) {
    (
        EditorCommand::SetArrayElement {
            entity,
            component: component_type_name.to_string(),
            field: field_name.to_string(),
            index: element_index,
            value: element_value,
        },
        build_element_edit_label(component_type_name, field_name, element_index),
    )
}

/// The step label an array element's edit records under:
/// `set {short}[{index}].{field}`.
fn build_element_edit_label(
    component_type_name: &str,
    field_name: &str,
    element_index: usize,
) -> String {
    format!(
        "set {}[{}].{}",
        shorten_type_name(component_type_name),
        element_index,
        field_name
    )
}

/// The continuous-edit key one inspector widget's commits share, so a drag
/// or a typing run merges into one undo step.
pub fn build_field_coalesce_key(
    entity: Entity,
    component_type_name: &str,
    field_name: &str,
) -> String {
    format!("inspector.{entity}.{component_type_name}.{field_name}")
}

/// The selected entities one component's edit reaches: the primary first, then
/// every other selected entity that carries the component.
///
/// When a selection has entities without the component, only the ones that
/// carry it are edited. Writing to an entity without it would fail the command
/// and put an error in the Console for a row that showed nothing.
pub fn collect_selection_targets(
    selected_details: &[EntityDetail],
    primary: Entity,
    component_type_name: &str,
) -> Vec<Entity> {
    let mut targets = Vec::new();
    collect_selection_targets_into(selected_details, primary, component_type_name, &mut targets);
    targets
}

/// [`collect_selection_targets`], written into a caller's buffer so a redraw
/// reuses the allocation.
pub fn collect_selection_targets_into(
    selected_details: &[EntityDetail],
    primary: Entity,
    component_type_name: &str,
    targets: &mut Vec<Entity>,
) {
    targets.clear();
    targets.push(primary);
    for detail in selected_details {
        if detail.entity == primary {
            continue;
        }
        if detail
            .components
            .iter()
            .any(|view| view.type_name == component_type_name)
        {
            targets.push(detail.entity);
        }
    }
}

/// One recorded batch that writes `field_value` into the field `field_name` on
/// every target, with its label and coalesce key.
///
/// The label names the primary's component and field, so a step reads the same
/// whether one entity or ten were written. The coalesce key is the primary's,
/// so one drag across a multi-selection is one undo step.
pub fn build_selection_field_edit(
    targets: &[Entity],
    primary: Entity,
    component_type_name: &str,
    field_name: &str,
    field_value: FieldValue,
) -> (Vec<EditorCommand>, String, String) {
    build_selection_batch(
        targets,
        primary,
        component_type_name,
        field_name,
        |target| {
            build_component_field_edit(target, component_type_name, field_name, field_value.clone())
        },
    )
}

/// One recorded batch that writes one element of an array field on every
/// target.
///
/// The step's label and coalesce key both name the element, which is what
/// [`build_element_write`] does for a single entity. A drag on one element of
/// an array is one undo step, and drags on two elements are two.
pub fn build_selection_element_edit(
    targets: &[Entity],
    primary: Entity,
    component_type_name: &str,
    field_name: &str,
    element_index: usize,
    element_value: FieldValue,
) -> (Vec<EditorCommand>, String, String) {
    build_selection_batch(
        targets,
        primary,
        component_type_name,
        &build_element_coalesce_field_name(field_name, element_index),
        |target| {
            build_element_edit(
                target,
                component_type_name,
                field_name,
                element_index,
                element_value.clone(),
            )
        },
    )
}

/// One recorded field write on an editor-editable resource.
///
/// The command is `SetResourceField`, labelled `set {resource}.{field}`. A
/// resource has no selection, so there is no per-entity batch here.
pub fn build_resource_field_edit(
    resource_type_name: &str,
    field_name: &str,
    field_value: FieldValue,
) -> (EditorCommand, String) {
    (
        EditorCommand::SetResourceField {
            resource: resource_type_name.to_string(),
            field: field_name.to_string(),
            value: field_value,
        },
        format!("set {resource_type_name}.{field_name}"),
    )
}

/// The coalesce key a resource field's writes share, so a drag on one row is
/// one undo step.
pub fn build_resource_coalesce_key(resource_type_name: &str, field_name: &str) -> String {
    format!("resource.{resource_type_name}.{field_name}")
}

/// The field name an array element's coalesce key carries: `field[index]`.
fn build_element_coalesce_field_name(field_name: &str, element_index: usize) -> String {
    format!("{field_name}[{element_index}]")
}

/// A selection's batch of one-entity edits.
///
/// `build_target_edit` runs once per target, then once more for the primary,
/// whose label names the step. Every selection builder has this shape: one
/// command per target, with the primary's label and coalesce key. A new
/// reference kind is therefore a new `build_target_edit`, not another copy of
/// the loop.
fn build_selection_batch(
    targets: &[Entity],
    primary: Entity,
    component_type_name: &str,
    coalesce_field_name: &str,
    build_target_edit: impl Fn(Entity) -> (EditorCommand, String),
) -> (Vec<EditorCommand>, String, String) {
    // Step 1: One command per target.
    let mut commands = Vec::with_capacity(targets.len());
    for target in targets {
        commands.push(build_target_edit(*target).0);
    }
    // Step 2: Take the label and the coalesce key from the primary's edit, so
    // the whole batch records one step.
    let (_command, label) = build_target_edit(primary);
    (
        commands,
        label,
        build_field_coalesce_key(primary, component_type_name, coalesce_field_name),
    )
}

/// The element at `element_index` of an array value, or `None` when the value
/// is not an array or the index is past its end.
pub fn read_array_element(field_value: &FieldValue, element_index: usize) -> Option<FieldValue> {
    let FieldValue::Array(elements) = field_value else {
        return None;
    };
    elements.get(element_index).cloned()
}

// =============================================================================
// Writes
// =============================================================================

/// What one value edit queues: the step's commands, the label it records
/// under, and the key that collapses consecutive writes from one drag.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordedEdit {
    /// The commands, in the order the batch applies them.
    pub commands: Vec<EditorCommand>,
    /// The history label the step records under.
    pub label: String,
    /// Consecutive writes sharing this key merge into one undo step.
    pub coalesce_key: String,
}

impl RecordedEdit {
    /// One entity's edit, with the key its field coalesces on.
    fn from_entity_edit(labelled_command: (EditorCommand, String), coalesce_key: String) -> Self {
        Self {
            commands: vec![labelled_command.0],
            label: labelled_command.1,
            coalesce_key,
        }
    }

    /// A selection's batch, which carries its own label and key.
    fn from_selection_batch(selection_batch: (Vec<EditorCommand>, String, String)) -> Self {
        Self {
            commands: selection_batch.0,
            label: selection_batch.1,
            coalesce_key: selection_batch.2,
        }
    }
}

/// What a field's text names when the field is a reference rather than a value.
enum ReferenceWrite {
    /// The asset reference the text names, `None` to clear it.
    Asset(Option<String>),
    /// The entity reference the text names, `None` to clear it.
    Entity(Option<Entity>),
}

/// The reference `value_text` names when `current_value` is a reference, or
/// `None` when the field holds a plain value.
///
/// This is the one place that knows how a reference row reads its text, and
/// [`build_field_write`] and [`build_selection_field_write`] both use it. The
/// two differ in how many entities they write, never in what the text means.
///
/// # Errors
///
/// The message saying why the text does not name an entity.
fn parse_reference_write(
    current_value: &FieldValue,
    value_text: &str,
) -> Option<Result<ReferenceWrite, String>> {
    if matches!(current_value, FieldValue::Asset { .. }) {
        let asset_reference =
            (!is_cleared_reference(value_text)).then(|| value_text.trim().to_owned());
        return Some(Ok(ReferenceWrite::Asset(asset_reference)));
    }
    if matches!(current_value, FieldValue::Entity { .. }) {
        return Some(parse_entity_reference(value_text).map(ReferenceWrite::Entity));
    }
    None
}

/// One recorded entity reference write: [`build_entity_reference_edit`] with
/// the field's coalesce key.
///
/// The editor uses it when the user picks the referenced entity by clicking it
/// in a viewport. That pick then records the same step as a selection batch
/// with one target.
pub fn build_entity_reference_write(
    entity: Entity,
    component_type_name: &str,
    field_name: &str,
    entity_reference: Option<Entity>,
) -> RecordedEdit {
    RecordedEdit::from_entity_edit(
        build_entity_reference_edit(entity, component_type_name, field_name, entity_reference),
        build_field_coalesce_key(entity, component_type_name, field_name),
    )
}

/// One field's write, decided in one place.
///
/// What a field's text means depends on the value it edits. An asset reference
/// takes a path, a guid or a store name. An entity reference takes a Hierarchy
/// label. Any other value takes its own text. The scripted channel and a module
/// panel both write through here, so a new [`FieldValue`] family is one branch
/// rather than one per surface. The Inspector's own widgets queue typed edits
/// instead and never reach this text path.
///
/// # Errors
///
/// The message saying why the text does not name a value for this field.
pub fn build_field_write(
    entity: Entity,
    component_type_name: &str,
    field_name: &str,
    current_value: &FieldValue,
    value_text: &str,
) -> Result<RecordedEdit, String> {
    let coalesce_key = build_field_coalesce_key(entity, component_type_name, field_name);
    match parse_reference_write(current_value, value_text) {
        Some(Ok(ReferenceWrite::Asset(reference))) => Ok(RecordedEdit::from_entity_edit(
            build_asset_reference_edit(entity, component_type_name, field_name, reference),
            coalesce_key,
        )),
        Some(Ok(ReferenceWrite::Entity(reference))) => Ok(RecordedEdit::from_entity_edit(
            build_entity_reference_edit(entity, component_type_name, field_name, reference),
            coalesce_key,
        )),
        Some(Err(message)) => Err(message),
        None => {
            let field_value = parse_field_value(value_text, current_value)?;
            Ok(RecordedEdit::from_entity_edit(
                build_component_field_edit(entity, component_type_name, field_name, field_value),
                coalesce_key,
            ))
        }
    }
}

/// One array element's write, keyed on the element.
///
/// The key names `field[index]`, so two drags on two elements of one array are
/// two undo steps.
///
/// # Errors
///
/// A message when the index is outside the array or the text does not parse
/// against the element's kind.
pub fn build_element_write(
    entity: Entity,
    component_type_name: &str,
    field_name: &str,
    current_value: &FieldValue,
    element_index: usize,
    value_text: &str,
) -> Result<RecordedEdit, String> {
    let current_element_value = read_array_element(current_value, element_index)
        .ok_or_else(|| format!("`{field_name}[{element_index}]` is outside the array"))?;
    let parsed_element_value = parse_field_value(value_text, &current_element_value)?;
    let coalesce_key = build_field_coalesce_key(
        entity,
        component_type_name,
        &build_element_coalesce_field_name(field_name, element_index),
    );
    Ok(RecordedEdit::from_entity_edit(
        build_element_edit(
            entity,
            component_type_name,
            field_name,
            element_index,
            parsed_element_value,
        ),
        coalesce_key,
    ))
}

/// One field's write over a selection: the same three cases as
/// [`build_field_write`], recorded once for the whole set.
///
/// # Errors
///
/// The message saying why the text does not name a value for this field.
pub fn build_selection_field_write(
    targets: &[Entity],
    primary: Entity,
    component_type_name: &str,
    field_name: &str,
    current_value: &FieldValue,
    value_text: &str,
) -> Result<RecordedEdit, String> {
    match parse_reference_write(current_value, value_text) {
        Some(Ok(ReferenceWrite::Asset(reference))) => Ok(RecordedEdit::from_selection_batch(
            build_selection_asset_reference_edit(
                targets,
                primary,
                component_type_name,
                field_name,
                reference,
            ),
        )),
        Some(Ok(ReferenceWrite::Entity(reference))) => Ok(RecordedEdit::from_selection_batch(
            build_selection_entity_reference_edit(
                targets,
                primary,
                component_type_name,
                field_name,
                reference,
            ),
        )),
        Some(Err(message)) => Err(message),
        None => {
            let field_value = parse_field_value(value_text, current_value)?;
            Ok(RecordedEdit::from_selection_batch(
                build_selection_field_edit(
                    targets,
                    primary,
                    component_type_name,
                    field_name,
                    field_value,
                ),
            ))
        }
    }
}

/// One recorded batch that writes every leaf of a grouped row, across the whole
/// selection, as one undo step.
///
/// `leaf_values` holds one value per leaf, in the row's own order. The label and
/// the coalesce key both name the first leaf, in the form the single-field
/// writes use: with the element's index for an array element, without it
/// otherwise. So a colour row's picker and its first channel's own field record
/// the same step, not two names for one edit.
pub fn build_selection_leaf_edit(
    targets: &[Entity],
    primary: Entity,
    component_type_name: &str,
    leaves: &[RowLeaf],
    leaf_values: &[FieldValue],
) -> (Vec<EditorCommand>, String, String) {
    let mut commands = Vec::with_capacity(targets.len() * leaves.len());
    // Step 1: One command per leaf, for every target.
    for target in targets {
        for (leaf, value) in leaves.iter().zip(leaf_values) {
            let command = match leaf.element_index {
                Some(element) => {
                    build_element_edit(
                        *target,
                        component_type_name,
                        &leaf.field_name,
                        element,
                        value.clone(),
                    )
                    .0
                }
                None => {
                    build_component_field_edit(
                        *target,
                        component_type_name,
                        &leaf.field_name,
                        value.clone(),
                    )
                    .0
                }
            };
            commands.push(command);
        }
    }
    // Step 2: Label and key the batch on the first leaf, in the form the
    // single-field writes use for that leaf.
    let label = match leaves.first() {
        Some(leaf) => match leaf.element_index {
            Some(element) => {
                build_element_edit_label(component_type_name, &leaf.field_name, element)
            }
            None => format!(
                "set {}.{}",
                shorten_type_name(component_type_name),
                leaf.field_name
            ),
        },
        None => format!("set {}", shorten_type_name(component_type_name)),
    };
    let coalesce_key = leaves
        .first()
        .map(|leaf| match leaf.element_index {
            Some(element) => build_field_coalesce_key(
                primary,
                component_type_name,
                &build_element_coalesce_field_name(&leaf.field_name, element),
            ),
            None => build_field_coalesce_key(primary, component_type_name, &leaf.field_name),
        })
        .unwrap_or_default();
    (commands, label, coalesce_key)
}

// =============================================================================
// Text and values
// =============================================================================

/// Parse an edited text back into the kind `current_value` already holds.
///
/// The scripted channel and a module panel both commit text through this. A
/// float field takes a float, a text field takes the text without the spaces
/// around it, and a kind with no editor is refused.
///
/// # Errors
///
/// A message when the text is not a value of the current kind: not a float, an
/// integer, an unsigned number or a boolean, or not a variant of the enum. It
/// also fails when the field's kind has no editor here.
pub fn parse_field_value(
    value_text: &str,
    current_value: &FieldValue,
) -> Result<FieldValue, String> {
    let trimmed_text = value_text.trim();
    let parsed_value = match current_value {
        FieldValue::F32(_) => FieldValue::F32(trimmed_text.parse().map_err(|_| "not a float")?),
        FieldValue::F64(_) => FieldValue::F64(trimmed_text.parse().map_err(|_| "not a float")?),
        FieldValue::I8(_) => FieldValue::I8(trimmed_text.parse().map_err(|_| "not an integer")?),
        FieldValue::I16(_) => FieldValue::I16(trimmed_text.parse().map_err(|_| "not an integer")?),
        FieldValue::I32(_) => FieldValue::I32(trimmed_text.parse().map_err(|_| "not an integer")?),
        FieldValue::I64(_) => FieldValue::I64(trimmed_text.parse().map_err(|_| "not an integer")?),
        FieldValue::U8(_) => FieldValue::U8(trimmed_text.parse().map_err(|_| "not an unsigned")?),
        FieldValue::U16(_) => FieldValue::U16(trimmed_text.parse().map_err(|_| "not an unsigned")?),
        FieldValue::U32(_) => FieldValue::U32(trimmed_text.parse().map_err(|_| "not an unsigned")?),
        FieldValue::U64(_) => FieldValue::U64(trimmed_text.parse().map_err(|_| "not an unsigned")?),
        FieldValue::Usize(_) => {
            FieldValue::Usize(trimmed_text.parse().map_err(|_| "not an unsigned")?)
        }
        FieldValue::Isize(_) => {
            FieldValue::Isize(trimmed_text.parse().map_err(|_| "not an integer")?)
        }
        FieldValue::Bool(_) => FieldValue::Bool(trimmed_text.parse().map_err(|_| "not a boolean")?),
        FieldValue::Text(_) => FieldValue::Text(trimmed_text.to_string()),
        // An enum takes a variant's name; its discriminant is accepted too.
        FieldValue::Enum { type_tag, .. } => {
            let enum_tag = pill_engine::parse_enum_tag(type_tag)
                .ok_or_else(|| format!("`{type_tag}` is not a readable enum tag"))?;
            let discriminant = enum_tag
                .discriminant_of(trimmed_text)
                .or_else(|| {
                    trimmed_text
                        .parse::<i64>()
                        .ok()
                        .filter(|number| enum_tag.variant_name(*number).is_some())
                })
                .ok_or_else(|| {
                    let variant_names: Vec<&str> =
                        enum_tag.variants.iter().map(|(name, _)| *name).collect();
                    format!(
                        "`{trimmed_text}` is not a variant of `{}` ({})",
                        enum_tag.type_name,
                        variant_names.join(", ")
                    )
                })?;
            FieldValue::Enum {
                type_tag,
                discriminant,
            }
        }
        other => return Err(format!("`{other:?}` fields are not editable here")),
    };
    Ok(parsed_value)
}

/// One field value in the text form the Inspector's widgets show and commit.
///
/// This is the one display-text rule for [`FieldValue`]: the shell's rows, the
/// resource section and a module panel all show a value through here, and a
/// panel writes the text back through `PanelCommand::SetField`.
pub fn format_field_value_text(field_value: &FieldValue) -> String {
    match field_value {
        FieldValue::F32(value) => format!("{value}"),
        FieldValue::F64(value) => format!("{value}"),
        FieldValue::I8(value) => format!("{value}"),
        FieldValue::I16(value) => format!("{value}"),
        FieldValue::I32(value) => format!("{value}"),
        FieldValue::I64(value) => format!("{value}"),
        FieldValue::U8(value) => format!("{value}"),
        FieldValue::U16(value) => format!("{value}"),
        FieldValue::U32(value) => format!("{value}"),
        FieldValue::U64(value) => format!("{value}"),
        FieldValue::Usize(value) => format!("{value}"),
        FieldValue::Isize(value) => format!("{value}"),
        FieldValue::Bool(value) => format!("{value}"),
        FieldValue::Text(value) => value.clone(),
        FieldValue::Array(elements) | FieldValue::Elements(elements) => {
            format!("[{}]", elements.len())
        }
        FieldValue::List { element_count, .. } => format!("[{element_count}]"),
        FieldValue::Enum { discriminant, .. } => field_value
            .enum_variant_name()
            .map_or_else(|| discriminant.to_string(), str::to_string),
        other => format!("{other:?}"),
    }
}

// =============================================================================
// Settings documents
// =============================================================================

/// One segment of a settings key path: an object key or an array index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsKeySegment {
    /// A key of a JSON object.
    Key(String),
    /// An index of a JSON array.
    Index(usize),
}

/// Parse a settings key path: dotted object keys with `[i]` array indexes,
/// like `waves[0].amplitude`.
///
/// # Errors
///
/// A message naming the text when a key is empty, a bracket is unbalanced, an
/// index is not a number, or the path names no key at all.
pub fn parse_settings_key_path(key_path_text: &str) -> Result<Vec<SettingsKeySegment>, String> {
    let mut key_path = Vec::new();
    let mut key = String::new();
    let mut characters = key_path_text.chars().peekable();
    // Step 1: Read the path one character at a time. A dot or a bracket ends
    // the key being read; a bracket also starts an index.
    while let Some(character) = characters.next() {
        match character {
            '.' => {
                if key.is_empty() {
                    // A dot right after an index is a separator (`a[0].b`);
                    // anywhere else it has no key to end.
                    match key_path.last() {
                        Some(SettingsKeySegment::Index(_)) => {}
                        _ => return Err(format!("`{key_path_text}` has an empty key")),
                    }
                } else {
                    key_path.push(SettingsKeySegment::Key(std::mem::take(&mut key)));
                }
            }
            '[' => {
                if !key.is_empty() {
                    key_path.push(SettingsKeySegment::Key(std::mem::take(&mut key)));
                }
                let mut index_text = String::new();
                let mut is_index_closed = false;
                for index_character in characters.by_ref() {
                    if index_character == ']' {
                        is_index_closed = true;
                        break;
                    }
                    index_text.push(index_character);
                }
                // A bracket that never closes is an unbalanced `[`, not an
                // index. Accepting it would edit a leaf the user did not
                // name.
                if !is_index_closed {
                    return Err(format!("`{key_path_text}` has an unbalanced `[`"));
                }
                let index: usize = index_text
                    .parse()
                    .map_err(|_| format!("`{key_path_text}` has a bad index `[{index_text}]`"))?;
                key_path.push(SettingsKeySegment::Index(index));
            }
            ']' => return Err(format!("`{key_path_text}` has an unbalanced `]`")),
            other => key.push(other),
        }
    }
    // Step 2: Read the key the input ended on, then refuse a path that names
    // no key at all.
    if !key.is_empty() {
        key_path.push(SettingsKeySegment::Key(key));
    }
    if key_path.is_empty() {
        return Err(format!("`{key_path_text}` names no key"));
    }
    Ok(key_path)
}

/// The text form of a key path: what labels and coalescing keys use.
pub fn format_settings_key_path(key_path: &[SettingsKeySegment]) -> String {
    let mut key_path_text = String::new();
    for segment in key_path {
        match segment {
            SettingsKeySegment::Key(key) => {
                if !key_path_text.is_empty() {
                    key_path_text.push('.');
                }
                key_path_text.push_str(key);
            }
            SettingsKeySegment::Index(index) => {
                key_path_text.push('[');
                key_path_text.push_str(&index.to_string());
                key_path_text.push(']');
            }
        }
    }
    key_path_text
}

/// The settings leaf a key path names, when the document holds it.
pub fn find_settings_leaf<'a>(
    settings_document: &'a JsonValue,
    key_path: &[SettingsKeySegment],
) -> Option<&'a JsonValue> {
    let mut current_value = settings_document;
    for segment in key_path {
        current_value = match segment {
            SettingsKeySegment::Key(key) => current_value.get(key)?,
            SettingsKeySegment::Index(index) => current_value.get(index)?,
        };
    }
    Some(current_value)
}

/// Replace the settings leaf a key path names.
///
/// The leaf and every container on the way to it must already exist.
/// [`patch_or_insert_settings_leaf`] is the version that creates what the
/// document lacks.
///
/// # Errors
///
/// A message naming the segment the document does not hold, or saying that the
/// path is empty.
pub fn patch_settings(
    settings_document: &mut JsonValue,
    key_path: &[SettingsKeySegment],
    leaf_value: JsonValue,
) -> Result<(), String> {
    let (last_segment, parent_segments) = key_path
        .split_last()
        .ok_or_else(|| "a settings key path cannot be empty".to_string())?;
    let mut current_value = settings_document;
    // Step 1: Walk to the leaf's parent, refusing a segment the document lacks.
    for segment in parent_segments {
        current_value = match segment {
            SettingsKeySegment::Key(key) => current_value
                .get_mut(key)
                .ok_or_else(|| format!("`{key}` is not in the settings"))?,
            SettingsKeySegment::Index(index) => current_value
                .get_mut(index)
                .ok_or_else(|| format!("element [{index}] is not in the settings"))?,
        };
    }
    // Step 2: Write the leaf itself.
    let leaf_slot = match last_segment {
        SettingsKeySegment::Key(key) => current_value
            .get_mut(key)
            .ok_or_else(|| format!("`{key}` is not in the settings"))?,
        SettingsKeySegment::Index(index) => current_value
            .get_mut(index)
            .ok_or_else(|| format!("element [{index}] is not in the settings"))?,
    };
    *leaf_slot = leaf_value;
    Ok(())
}

/// Replace the settings leaf a key path names, creating what is missing on the
/// way.
///
/// This follows the asset-settings rule: a slot or a reference row is drawn
/// from what the *type* declares, so the file may not hold the key yet. An
/// unbound texture slot is exactly that, and the first write is the one that
/// creates it. A missing parent object is created, and an array index one past
/// the end appends. [`patch_settings`] is the strict twin: it fails unless
/// every segment the path names is already in the document.
///
/// # Errors
///
/// A message naming the segment it could not reach: a parent that is not an
/// object or an array, an index past the end of an array, or an empty path.
pub fn patch_or_insert_settings_leaf(
    settings_document: &mut JsonValue,
    key_path: &[SettingsKeySegment],
    leaf_value: JsonValue,
) -> Result<(), String> {
    let (last_segment, parent_segments) = key_path
        .split_last()
        .ok_or_else(|| "a settings key path cannot be empty".to_string())?;
    let mut current_value = settings_document;
    // Step 1: Walk the parents, creating a missing object on the way.
    for (segment_index, segment) in parent_segments.iter().enumerate() {
        current_value = match segment {
            SettingsKeySegment::Key(key) => {
                if !current_value.is_object() {
                    return Err(format!("`{key}` is not in the settings"));
                }
                let parent_object = current_value
                    .as_object_mut()
                    .ok_or_else(|| format!("`{key}` is not in the settings"))?;
                parent_object
                    .entry(key.clone())
                    .or_insert_with(|| JsonValue::Object(serde_json::Map::new()))
            }
            SettingsKeySegment::Index(index) => {
                // An index one past the end appends, but only when the element
                // it creates is an object. A path that would need a new array
                // to hold it is refused.
                let creates_object = matches!(
                    parent_segments.get(segment_index + 1),
                    Some(SettingsKeySegment::Key(_))
                ) || matches!(last_segment, SettingsKeySegment::Key(_));
                let elements = current_value
                    .as_array_mut()
                    .ok_or_else(|| format!("element [{index}] is not in the settings"))?;
                if *index == elements.len() && creates_object {
                    elements.push(JsonValue::Object(serde_json::Map::new()));
                }
                elements
                    .get_mut(*index)
                    .ok_or_else(|| format!("element [{index}] is not in the settings"))?
            }
        };
    }
    // Step 2: Write the last segment, appending to an array when the index is
    // one past its end.
    match last_segment {
        SettingsKeySegment::Key(key) => {
            let leaf_object = current_value
                .as_object_mut()
                .ok_or_else(|| format!("`{key}` is not in the settings"))?;
            leaf_object.insert(key.clone(), leaf_value);
        }
        SettingsKeySegment::Index(index) => match current_value {
            JsonValue::Array(elements) if *index == elements.len() => elements.push(leaf_value),
            _ => {
                let leaf_slot = current_value
                    .get_mut(*index)
                    .ok_or_else(|| format!("element [{index}] is not in the settings"))?;
                *leaf_slot = leaf_value;
            }
        },
    }
    Ok(())
}

/// Parse an edited text back into the JSON kind `current_value` already holds.
///
/// An array is a colour or a vector parameter: its text holds the channels,
/// bracketed and comma separated, and it must have as many numbers as the value
/// it replaces.
///
/// # Errors
///
/// A message when the text is not a value of the current kind: not a boolean,
/// not an integer or a number, not a finite number, or not a list of numbers as
/// long as the array it replaces. It also fails when the document's kind has no
/// editor here.
pub fn parse_settings_value(
    value_text: &str,
    current_value: &JsonValue,
) -> Result<JsonValue, String> {
    let trimmed_text = value_text.trim();
    let parsed_value = match current_value {
        JsonValue::Bool(_) => JsonValue::Bool(trimmed_text.parse().map_err(|_| "not a boolean")?),
        JsonValue::Number(number) => {
            if number.is_i64() || number.is_u64() {
                let integer_value: i64 = trimmed_text.parse().map_err(|_| "not an integer")?;
                JsonValue::Number(integer_value.into())
            } else {
                let number_value: f64 = trimmed_text.parse().map_err(|_| "not a number")?;
                JsonValue::Number(
                    serde_json::Number::from_f64(number_value).ok_or("not a finite number")?,
                )
            }
        }
        JsonValue::String(_) => JsonValue::String(trimmed_text.to_string()),
        JsonValue::Array(channels) => {
            let parsed_channels: Vec<f64> =
                serde_json::from_str(trimmed_text).map_err(|_| "not a list of numbers")?;
            if parsed_channels.len() != channels.len() {
                return Err(format!(
                    "a list of {} numbers, not {}",
                    channels.len(),
                    parsed_channels.len()
                ));
            }
            let channel_values: Option<Vec<JsonValue>> = parsed_channels
                .into_iter()
                .map(|channel| serde_json::Number::from_f64(channel).map(JsonValue::Number))
                .collect();
            JsonValue::Array(channel_values.ok_or("a channel is not a finite number")?)
        }
        other => return Err(format!("`{other}` settings are not editable here")),
    };
    Ok(parsed_value)
}

/// The recorded settings edit: `SetAssetSettings` under the label
/// `set asset {key}`.
pub fn build_asset_settings_edit(
    asset_path: &str,
    settings_document: JsonValue,
    key_path_text: &str,
) -> (EditorCommand, String) {
    (
        EditorCommand::SetAssetSettings {
            path: asset_path.to_string(),
            settings: settings_document,
        },
        format!("set asset {key_path_text}"),
    )
}

/// The continuous-edit key one settings widget's commits share.
pub fn build_asset_settings_coalesce_key(asset_path: &str, key_path_text: &str) -> String {
    format!("inspector.asset.{asset_path}.{key_path_text}")
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor_state::AssetKind;
    use serde_json::json;

    /// A detail whose components are named by their short names, enough to
    /// answer which entities carry a component.
    fn build_entity_detail(entity: Entity, component_names: &[&str]) -> EntityDetail {
        EntityDetail {
            entity,
            components: component_names
                .iter()
                .map(|name| ComponentView {
                    type_name: name.to_string(),
                    persistable: true,
                    editable: true,
                    fields: Vec::new(),
                    field_values: Vec::new(),
                    asset_labels: Vec::new(),
                    entity_labels: Vec::new(),
                })
                .collect(),
        }
    }

    /// A multi-selection edits the entities that carry the component, and skips
    /// the ones that do not.
    #[test]
    fn selection_targets_skip_entities_without_the_component() {
        let primary = Entity::from_raw(1, 0);
        let transform_and_health_entity = Entity::from_raw(2, 0);
        let health_only_entity = Entity::from_raw(3, 0);
        let selected_details = vec![
            build_entity_detail(primary, &["Transform"]),
            build_entity_detail(transform_and_health_entity, &["Transform", "Health"]),
            build_entity_detail(health_only_entity, &["Health"]),
        ];
        assert_eq!(
            collect_selection_targets(&selected_details, primary, "Transform"),
            vec![primary, transform_and_health_entity]
        );
        assert_eq!(
            collect_selection_targets(&selected_details, primary, "Health"),
            vec![primary, transform_and_health_entity, health_only_entity]
        );
    }

    /// A component view with one scalar field of the given kind.
    fn build_single_field_view(field_value: FieldValue) -> ComponentView {
        ComponentView {
            type_name: "TransformComponent".to_string(),
            persistable: true,
            editable: true,
            fields: vec![crate::editor_state::ComponentFieldView {
                name: "speed".to_string(),
                decorators: Vec::new(),
            }],
            field_values: vec![field_value],
            asset_labels: Vec::new(),
            entity_labels: Vec::new(),
        }
    }

    /// The row model is rebuilt on a layout change, not on a value edit.
    ///
    /// The stamp reads kinds and lengths, and the cache keeps its rows - with
    /// the lines they already logged - across a frame that only changed a
    /// value.
    #[test]
    fn the_row_model_rebuilds_on_layout_not_on_values() {
        let mut view = build_single_field_view(FieldValue::F32(1.0));
        let layout = compute_row_layout(&view);
        view.field_values[0] = FieldValue::F32(2.5);
        assert_eq!(
            compute_row_layout(&view),
            layout,
            "a value edit must not rebuild the row model"
        );
        view.field_values[0] = FieldValue::Bool(true);
        assert_ne!(
            compute_row_layout(&view),
            layout,
            "a value kind change must rebuild it"
        );

        let mut session = InspectorSession::default();
        let primary = Entity::from_raw(1, 0);
        let value_view = build_single_field_view(FieldValue::F32(1.0));
        let (mut rows, targets) = take_component_rows(&mut session, &value_view, &[], primary);
        assert_eq!(rows.len(), 1);
        assert_eq!(targets, vec![primary]);
        assert!(!rows[0].logged_lines.has(LoggedRowLines::ROW_LINE));
        rows[0].logged_lines.mark(LoggedRowLines::ROW_LINE);
        store_component_rows(&mut session, &value_view.type_name, rows, targets);

        let (rows, targets) = take_component_rows(&mut session, &value_view, &[], primary);
        assert!(
            rows[0].logged_lines.has(LoggedRowLines::ROW_LINE),
            "the cached row keeps the line it already logged"
        );
        store_component_rows(&mut session, &value_view.type_name, rows, targets);

        let mut edited_view = value_view.clone();
        edited_view.field_values[0] = FieldValue::F32(9.0);
        let (rows, targets) = take_component_rows(&mut session, &edited_view, &[], primary);
        assert!(
            rows[0].logged_lines.has(LoggedRowLines::ROW_LINE),
            "a value edit kept the rows"
        );
        store_component_rows(&mut session, &edited_view.type_name, rows, targets);

        edited_view.field_values[0] = FieldValue::Bool(false);
        let (rows, _) = take_component_rows(&mut session, &edited_view, &[], primary);
        assert!(
            !rows[0].logged_lines.has(LoggedRowLines::ROW_LINE),
            "a layout change logs the new row"
        );
    }

    /// One row's commit over a multi-selection is one recorded batch: one
    /// command per target, named and coalesced by the primary.
    #[test]
    fn a_selection_field_edit_batches_every_target() {
        let primary = Entity::from_raw(1, 0);
        let second = Entity::from_raw(2, 0);
        let (commands, label, coalesce_key) = build_selection_field_edit(
            &[primary, second],
            primary,
            "Transform",
            "speed",
            FieldValue::F32(2.5),
        );
        assert_eq!(commands.len(), 2);
        assert_eq!(label, "set Transform.speed");
        assert_eq!(
            coalesce_key,
            build_field_coalesce_key(primary, "Transform", "speed")
        );
        let entities: Vec<Entity> = commands
            .iter()
            .map(|command| match command {
                EditorCommand::SetComponentField { entity, .. } => *entity,
                other => panic!("a selection edit queued {other:?}"),
            })
            .collect();
        assert_eq!(entities, vec![primary, second]);
    }

    #[test]
    fn labels_shorten_the_component_name() {
        let entity = Entity::from_raw(3, 0);
        let (command, label) = build_component_field_edit(
            entity,
            "pill_engine::TransformComponent",
            "speed",
            FieldValue::F32(1.0),
        );
        assert_eq!(label, "set TransformComponent.speed");
        assert!(matches!(command, EditorCommand::SetComponentField { .. }));
        let (_, label) = build_element_edit(
            entity,
            "pill_engine::TransformComponent",
            "translation",
            2,
            FieldValue::F32(1.0),
        );
        assert_eq!(label, "set TransformComponent[2].translation");
        assert_eq!(
            build_field_coalesce_key(entity, "Component", "speed"),
            format!("inspector.{entity}.Component.speed")
        );
    }

    /// The one `FieldValue` display-text table covers every kind, including
    /// the integer and container kinds.
    #[test]
    fn field_values_format_for_display() {
        assert_eq!(format_field_value_text(&FieldValue::F32(1.5)), "1.5");
        assert_eq!(format_field_value_text(&FieldValue::U32(7)), "7");
        assert_eq!(format_field_value_text(&FieldValue::Isize(-2)), "-2");
        assert_eq!(format_field_value_text(&FieldValue::Bool(true)), "true");
        assert_eq!(
            format_field_value_text(&FieldValue::Text("hi".to_string())),
            "hi"
        );
        assert_eq!(
            format_field_value_text(&FieldValue::Array(vec![
                FieldValue::I32(1),
                FieldValue::I32(2)
            ])),
            "[2]"
        );
        assert_eq!(
            format_field_value_text(&FieldValue::List {
                element_tag: "i32",
                element_count: 4,
            }),
            "[4]"
        );
    }

    #[test]
    fn parse_follows_the_current_kind() {
        assert_eq!(
            parse_field_value(" 4.25 ", &FieldValue::F32(0.0)),
            Ok(FieldValue::F32(4.25))
        );
        assert!(parse_field_value("true", &FieldValue::F32(0.0)).is_err());
        assert_eq!(
            parse_field_value("true", &FieldValue::Bool(false)),
            Ok(FieldValue::Bool(true))
        );
        assert_eq!(
            parse_field_value("hello world", &FieldValue::Text(String::new())),
            Ok(FieldValue::Text("hello world".to_string()))
        );
        assert!(parse_field_value("1", &FieldValue::Array(Vec::new())).is_err());
        // Every kind the widget table calls an Integer parses: a drawn integer
        // field must accept its own edit.
        let integers = [
            (FieldValue::I8(0), FieldValue::I8(7)),
            (FieldValue::I16(0), FieldValue::I16(7)),
            (FieldValue::I32(0), FieldValue::I32(7)),
            (FieldValue::I64(0), FieldValue::I64(7)),
            (FieldValue::U8(0), FieldValue::U8(7)),
            (FieldValue::U16(0), FieldValue::U16(7)),
            (FieldValue::U32(0), FieldValue::U32(7)),
            (FieldValue::U64(0), FieldValue::U64(7)),
            (FieldValue::Usize(0), FieldValue::Usize(7)),
            (FieldValue::Isize(0), FieldValue::Isize(7)),
        ];
        for (sample, expected) in integers {
            assert_eq!(
                parse_field_value("7", &sample),
                Ok(expected),
                "an integer field the widget table draws must accept its own edit"
            );
        }
    }

    /// The write paths share one decision: an element write coalesces on the
    /// element, and a field write handles the reference kinds.
    ///
    /// A module panel therefore records the same step shapes the Inspector's
    /// own rows record.
    #[test]
    fn every_write_path_coalesces_and_branches_the_same() {
        let entity = Entity::from_raw(1, 0);
        let array_value = FieldValue::Array(vec![FieldValue::F32(1.0), FieldValue::F32(2.0)]);
        let first_element_write =
            build_element_write(entity, "Demo", "path", &array_value, 0, "5.0").expect("writes");
        let second_element_write =
            build_element_write(entity, "Demo", "path", &array_value, 1, "5.0").expect("writes");
        assert_ne!(
            first_element_write.coalesce_key, second_element_write.coalesce_key,
            "two elements of one array are two undo steps"
        );
        assert!(
            first_element_write.coalesce_key.ends_with("path[0]"),
            "{}",
            first_element_write.coalesce_key
        );
        assert!(build_element_write(entity, "Demo", "path", &array_value, 9, "1.0").is_err());

        // An asset reference takes a path, an entity reference a label (or the
        // word that clears it), and a scalar takes its own text.
        let asset_value = FieldValue::Asset {
            asset_type: None,
            index: 0,
            generation: 0,
        };
        let asset_write = build_field_write(entity, "Demo", "mesh", &asset_value, "textures/a.png")
            .expect("writes");
        assert!(matches!(
            asset_write.commands[0],
            EditorCommand::SetFieldAsset { .. }
        ));
        let entity_value = FieldValue::Entity {
            id: 0,
            generation: 0,
        };
        let cleared_entity_write =
            build_field_write(entity, "Demo", "target", &entity_value, "none").expect("writes");
        assert!(matches!(
            cleared_entity_write.commands[0],
            EditorCommand::SetFieldEntity {
                reference: None,
                ..
            }
        ));
        assert!(build_field_write(entity, "Demo", "speed", &FieldValue::F32(0.0), "fast").is_err());
    }

    #[test]
    fn element_field_reads_arrays_only() {
        let array_value = FieldValue::Array(vec![
            FieldValue::F32(1.0),
            FieldValue::F32(2.0),
            FieldValue::F32(3.0),
        ]);
        assert_eq!(
            read_array_element(&array_value, 1),
            Some(FieldValue::F32(2.0))
        );
        assert_eq!(read_array_element(&array_value, 9), None);
        assert_eq!(read_array_element(&FieldValue::F32(1.0), 0), None);
    }

    #[test]
    fn key_paths_parse_and_render() {
        let key_path = parse_settings_key_path("waves[0].amplitude").expect("parses");
        assert_eq!(
            key_path,
            vec![
                SettingsKeySegment::Key("waves".to_string()),
                SettingsKeySegment::Index(0),
                SettingsKeySegment::Key("amplitude".to_string()),
            ]
        );
        assert_eq!(format_settings_key_path(&key_path), "waves[0].amplitude");
        assert!(parse_settings_key_path("").is_err());
        assert!(parse_settings_key_path("a..b").is_err());
        assert!(parse_settings_key_path("a[x]").is_err());
        // An unterminated index and a stray bracket are both refused.
        assert!(parse_settings_key_path("waves[0").is_err());
        assert!(parse_settings_key_path("waves[").is_err());
        assert!(parse_settings_key_path("waves]").is_err());
    }

    #[test]
    fn settings_leaves_read_and_patch() {
        let mut document = json!({
            "flip_v": false,
            "waves": [{ "amplitude": 1.0 }],
        });
        let key_path = parse_settings_key_path("waves[0].amplitude").expect("parses");
        assert_eq!(
            find_settings_leaf(&document, &key_path),
            Some(&JsonValue::from(1.0))
        );
        patch_settings(&mut document, &key_path, json!(2.5)).expect("patches");
        assert_eq!(
            find_settings_leaf(&document, &key_path),
            Some(&JsonValue::from(2.5))
        );
        patch_settings(&mut document, &key_path, json!(7)).expect("patches");
        assert_eq!(find_settings_leaf(&document, &key_path), Some(&json!(7)));
        let missing_path = parse_settings_key_path("nope").expect("parses");
        assert!(patch_settings(&mut document, &missing_path, json!(1)).is_err());
    }

    /// The inserting patch follows the asset-settings rule: it creates a slot
    /// that the type declares but the file does not hold yet, with the parent
    /// it needs, while the strict patch keeps refusing the same path.
    #[test]
    fn the_inserting_patch_creates_the_leaf_the_file_lacks() {
        let mut document = json!({ "textures": { "albedo": "aa" } });
        let slot_path = parse_settings_key_path("textures.base_color").expect("parses");
        assert!(patch_settings(&mut document, &slot_path, json!("bb")).is_err());
        patch_or_insert_settings_leaf(&mut document, &slot_path, json!("bb")).expect("inserts");
        assert_eq!(
            find_settings_leaf(&document, &slot_path),
            Some(&json!("bb"))
        );
        // The sibling the file already held is untouched.
        assert_eq!(
            find_settings_leaf(&document, &slot_path[..1]),
            Some(&json!({ "albedo": "aa", "base_color": "bb" }))
        );

        // A missing parent object is made, not refused.
        let mut empty_document = json!({});
        let deep_path = parse_settings_key_path("textures.normal").expect("parses");
        patch_or_insert_settings_leaf(&mut empty_document, &deep_path, json!("cc"))
            .expect("creates the parent");
        assert_eq!(
            find_settings_leaf(&empty_document, &deep_path),
            Some(&json!("cc"))
        );

        // One past the end of an array appends; further past it is refused.
        let mut passes_document = json!({ "passes": [{ "guid": "a" }] });
        let append_path = parse_settings_key_path("passes[1].guid").expect("parses");
        patch_or_insert_settings_leaf(&mut passes_document, &append_path, json!("b"))
            .expect("appends");
        assert_eq!(passes_document["passes"][1]["guid"], json!("b"));
        let gap_path = parse_settings_key_path("passes[5].guid").expect("parses");
        assert!(
            patch_or_insert_settings_leaf(&mut passes_document, &gap_path, json!("c")).is_err()
        );
    }

    #[test]
    fn settings_values_parse_following_the_current_kind() {
        assert_eq!(parse_settings_value("true", &json!(false)), Ok(json!(true)));
        assert_eq!(parse_settings_value("2", &json!(1)), Ok(json!(2)));
        assert_eq!(parse_settings_value("2.5", &json!(1.0)), Ok(json!(2.5)));
        assert_eq!(
            parse_settings_value("Normal", &json!("Color")),
            Ok(json!("Normal"))
        );
        assert!(parse_settings_value("2", &json!("Color")).is_ok());
        assert!(parse_settings_value("nope", &json!(1)).is_err());
        assert!(parse_settings_value("1", &json!({"a": 1})).is_err());
    }

    /// A colour parameter holds its channels as a list, so its text is a list
    /// too: the same length, and every channel a finite number.
    #[test]
    fn a_colour_parameter_parses_as_its_list_of_channels() {
        assert_eq!(
            parse_settings_value("[0.25, 0.5, 1.0]", &json!([1.0, 1.0, 1.0])),
            Ok(json!([0.25, 0.5, 1.0]))
        );
        assert!(
            parse_settings_value("[1, 0, 0, 1]", &json!([1.0, 1.0, 1.0])).is_err(),
            "a channel count that differs is refused"
        );
        assert!(parse_settings_value("[1, 0]", &json!([1.0, 1.0, 1.0])).is_err());
        assert!(parse_settings_value("red", &json!([1.0, 1.0, 1.0])).is_err());
    }

    #[test]
    fn settings_edits_label_and_coalesce() {
        let (command, label) = build_asset_settings_edit(
            "textures/rock.png",
            json!({"texture_type": "Normal"}),
            "texture_type",
        );
        assert_eq!(label, "set asset texture_type");
        assert!(matches!(command, EditorCommand::SetAssetSettings { .. }));
        assert_eq!(
            build_asset_settings_coalesce_key("textures/rock.png", "texture_type"),
            "inspector.asset.textures/rock.png.texture_type"
        );
    }

    #[test]
    fn component_add_and_remove_record_the_native_labels() {
        let entity = Entity::from_raw(3, 0);
        let (add_command, add_label) =
            build_component_add(entity, "pill_engine::TransformComponent");
        assert_eq!(add_label, "add TransformComponent");
        assert!(matches!(add_command, EditorCommand::AddComponent { .. }));
        let (remove_command, remove_label) =
            build_component_remove(entity, "italian_brainrot::TagAlphaComponent");
        assert_eq!(remove_label, "remove TagAlphaComponent");
        assert!(matches!(
            remove_command,
            EditorCommand::RemoveComponent { .. }
        ));
    }

    /// A component view over a field/value pair list.
    fn build_component_view(type_name: &str, field_values: Vec<FieldValue>) -> ComponentView {
        /// Field names for the fixture, indexed by the value's position.
        const FIELD_NAMES: [&str; 8] = ["a", "b", "c", "d", "e", "f", "g", "h"];
        ComponentView {
            asset_labels: Vec::new(),
            entity_labels: Vec::new(),
            type_name: type_name.to_string(),
            persistable: false,
            editable: true,
            fields: field_values
                .iter()
                .enumerate()
                .map(|(index, _)| crate::editor_state::ComponentFieldView {
                    name: FIELD_NAMES[index].to_string(),
                    decorators: Vec::new(),
                })
                .collect(),
            field_values,
        }
    }

    #[test]
    fn the_widget_follows_the_value_kind() {
        assert_eq!(
            choose_field_widget(&FieldValue::Bool(true)),
            FieldWidget::Checkbox
        );
        assert_eq!(
            choose_field_widget(&FieldValue::F32(1.0)),
            FieldWidget::Float
        );
        assert_eq!(
            choose_field_widget(&FieldValue::F64(1.0)),
            FieldWidget::Float
        );
        for value in [
            FieldValue::I8(1),
            FieldValue::I16(1),
            FieldValue::I32(1),
            FieldValue::I64(1),
            FieldValue::U8(1),
            FieldValue::U16(1),
            FieldValue::U32(1),
            FieldValue::U64(1),
            FieldValue::Usize(1),
            FieldValue::Isize(1),
        ] {
            assert_eq!(choose_field_widget(&value), FieldWidget::Integer);
        }
        // A heap-backed string cannot be written through the field layer, so
        // the row model reports the read-only widget for it.
        assert_eq!(
            choose_field_widget(&FieldValue::Text("x".to_string())),
            FieldWidget::ReadOnly
        );
        assert_eq!(
            choose_field_widget(&FieldValue::Opaque {
                type_tag: "struct:x",
                bytes: vec![0; 4]
            }),
            FieldWidget::ReadOnly
        );
    }

    #[test]
    fn a_short_scalar_array_becomes_one_vector_row() {
        let transform_view = build_component_view(
            "TransformComponent",
            vec![
                FieldValue::Array(vec![
                    FieldValue::F32(1.0),
                    FieldValue::F32(2.0),
                    FieldValue::F32(3.0),
                ]),
                FieldValue::Bool(true),
            ],
        );
        assert_eq!(
            build_field_rows(&transform_view),
            vec![
                FieldRow::Vector {
                    field_index: 0,
                    field_name: "a".to_string(),
                    widget: FieldWidget::Float,
                    element_count: 3,
                    can_link_components: false,
                    tooltip: None,
                },
                FieldRow::Single {
                    field_index: 1,
                    field_name: "b".to_string(),
                    widget: FieldWidget::Checkbox,
                    tooltip: None,
                },
            ]
        );
    }

    #[test]
    fn a_long_or_non_scalar_array_stays_read_only() {
        let long_array_view = build_component_view(
            "Big",
            vec![FieldValue::Array(
                (0..8).map(|index| FieldValue::F32(index as f32)).collect(),
            )],
        );
        assert_eq!(
            build_field_rows(&long_array_view),
            vec![FieldRow::ReadOnly {
                field_index: 0,
                field_name: "a".to_string(),
                tooltip: None,
            }]
        );
        let nested_array_view = build_component_view(
            "Nested",
            vec![FieldValue::Array(vec![
                FieldValue::Array(vec![FieldValue::F32(1.0), FieldValue::F32(2.0)]),
                FieldValue::Array(vec![FieldValue::F32(3.0), FieldValue::F32(4.0)]),
            ])],
        );
        assert_eq!(
            build_field_rows(&nested_array_view),
            vec![FieldRow::ReadOnly {
                field_index: 0,
                field_name: "a".to_string(),
                tooltip: None,
            }]
        );
        let list_view = build_component_view(
            "List",
            vec![FieldValue::List {
                element_tag: "f32",
                element_count: 3,
            }],
        );
        assert_eq!(
            build_field_rows(&list_view),
            vec![FieldRow::ReadOnly {
                field_index: 0,
                field_name: "a".to_string(),
                tooltip: None,
            }]
        );
    }

    #[test]
    fn a_two_element_array_is_a_vector_too() {
        let view = build_component_view(
            "Vec2-ish",
            vec![FieldValue::Array(vec![
                FieldValue::I32(1),
                FieldValue::I32(2),
            ])],
        );
        assert_eq!(
            build_field_rows(&view),
            vec![FieldRow::Vector {
                field_index: 0,
                field_name: "a".to_string(),
                widget: FieldWidget::Integer,
                element_count: 2,
                can_link_components: false,
                tooltip: None,
            }]
        );
    }

    /// A component whose fields carry the decorations at their position.
    fn build_decorated_view(
        field_values: Vec<FieldValue>,
        decorators_by_field: Vec<Vec<FieldDecorator>>,
    ) -> ComponentView {
        /// Field names for the fixture, indexed by the value's position.
        const FIELD_NAMES: [&str; 8] = ["a", "b", "c", "d", "e", "f", "g", "h"];
        ComponentView {
            asset_labels: Vec::new(),
            entity_labels: Vec::new(),
            type_name: "Decorated".to_string(),
            persistable: false,
            editable: true,
            fields: field_values
                .iter()
                .enumerate()
                .map(|(index, _)| crate::editor_state::ComponentFieldView {
                    name: FIELD_NAMES[index].to_string(),
                    decorators: decorators_by_field[index].clone(),
                })
                .collect(),
            field_values,
        }
    }

    #[test]
    fn header_and_space_decorators_become_rows_above_their_field() {
        let view = build_decorated_view(
            vec![FieldValue::F32(1.0), FieldValue::Bool(true)],
            vec![
                vec![
                    FieldDecorator::Header("Timing".into()),
                    FieldDecorator::Space(10.0),
                ],
                Vec::new(),
            ],
        );
        assert_eq!(
            build_field_rows(&view),
            vec![
                FieldRow::Header {
                    text: "Timing".to_string(),
                },
                FieldRow::Space { pixels: 10.0 },
                FieldRow::Single {
                    field_index: 0,
                    field_name: "a".to_string(),
                    widget: FieldWidget::Float,
                    tooltip: None,
                },
                FieldRow::Single {
                    field_index: 1,
                    field_name: "b".to_string(),
                    widget: FieldWidget::Checkbox,
                    tooltip: None,
                },
            ]
        );
    }

    #[test]
    fn a_hidden_field_takes_its_header_and_gap_with_it() {
        let view = build_decorated_view(
            vec![FieldValue::F32(1.0), FieldValue::F32(2.0)],
            vec![
                vec![
                    FieldDecorator::Header("Hidden".into()),
                    FieldDecorator::HideInInspector,
                ],
                vec![FieldDecorator::Tooltip("Kept".into())],
            ],
        );
        assert_eq!(
            build_field_rows(&view),
            vec![FieldRow::Single {
                field_index: 1,
                field_name: "b".to_string(),
                widget: FieldWidget::Float,
                tooltip: Some("Kept".to_string()),
            }]
        );
    }

    #[test]
    fn a_range_decorator_picks_the_slider_for_the_value_kind() {
        let view = build_decorated_view(
            vec![FieldValue::F32(50.0), FieldValue::I32(5)],
            vec![
                vec![FieldDecorator::Range {
                    min: 0.0,
                    max: 100.0,
                }],
                vec![FieldDecorator::Range {
                    min: 0.0,
                    max: 100.0,
                }],
            ],
        );
        assert_eq!(
            build_field_rows(&view),
            vec![
                FieldRow::Single {
                    field_index: 0,
                    field_name: "a".to_string(),
                    widget: FieldWidget::FloatSlider {
                        min: 0.0,
                        max: 100.0,
                    },
                    tooltip: None,
                },
                FieldRow::Single {
                    field_index: 1,
                    field_name: "b".to_string(),
                    widget: FieldWidget::IntegerSlider {
                        min: 0.0,
                        max: 100.0,
                    },
                    tooltip: None,
                },
            ]
        );
    }

    #[test]
    fn a_minimum_decorator_clamps_the_drag_value() {
        let view = build_decorated_view(
            vec![FieldValue::F32(1.0), FieldValue::I32(1)],
            vec![
                vec![FieldDecorator::Min(0.0)],
                vec![FieldDecorator::Min(-5.0)],
            ],
        );
        assert_eq!(
            build_field_rows(&view),
            vec![
                FieldRow::Single {
                    field_index: 0,
                    field_name: "a".to_string(),
                    widget: FieldWidget::FloatDrag { min: 0.0 },
                    tooltip: None,
                },
                FieldRow::Single {
                    field_index: 1,
                    field_name: "b".to_string(),
                    widget: FieldWidget::IntegerDrag { min: -5.0 },
                    tooltip: None,
                },
            ]
        );
    }

    /// `[TextArea]` and `[Multiline]` shape a text box, but every string value
    /// reports the read-only widget, so a text field has no box to shape. The
    /// decorators are ignored instead of promising an edit the field writer
    /// refuses.
    #[test]
    fn text_decorators_wait_for_a_writable_text_row() {
        let view = build_decorated_view(
            vec![FieldValue::Text("a".into()), FieldValue::Text("b".into())],
            vec![
                vec![FieldDecorator::TextArea {
                    min_lines: 3,
                    max_lines: 10,
                }],
                vec![FieldDecorator::Multiline(5)],
            ],
        );
        assert_eq!(
            build_field_rows(&view),
            vec![
                FieldRow::Single {
                    field_index: 0,
                    field_name: "a".to_string(),
                    widget: FieldWidget::ReadOnly,
                    tooltip: None,
                },
                FieldRow::Single {
                    field_index: 1,
                    field_name: "b".to_string(),
                    widget: FieldWidget::ReadOnly,
                    tooltip: None,
                },
            ]
        );
    }

    #[test]
    fn decorators_that_cannot_apply_leave_the_widget_alone() {
        let numeric_view = build_decorated_view(
            vec![FieldValue::F32(1.0), FieldValue::Text("x".into())],
            vec![
                vec![FieldDecorator::TextArea {
                    min_lines: 3,
                    max_lines: 3,
                }],
                vec![FieldDecorator::Range { min: 0.0, max: 1.0 }],
            ],
        );
        assert_eq!(
            build_field_rows(&numeric_view),
            vec![
                FieldRow::Single {
                    field_index: 0,
                    field_name: "a".to_string(),
                    widget: FieldWidget::Float,
                    tooltip: None,
                },
                FieldRow::Single {
                    field_index: 1,
                    field_name: "b".to_string(),
                    widget: FieldWidget::ReadOnly,
                    tooltip: None,
                },
            ]
        );
        // A range belongs to one scalar: a vector row keeps the plain element
        // widget and the tooltip.
        let vector_view = build_decorated_view(
            vec![FieldValue::Array(vec![
                FieldValue::F32(1.0),
                FieldValue::F32(2.0),
            ])],
            vec![vec![
                FieldDecorator::Range { min: 0.0, max: 1.0 },
                FieldDecorator::Tooltip("Vec".into()),
            ]],
        );
        assert_eq!(
            build_field_rows(&vector_view),
            vec![FieldRow::Vector {
                field_index: 0,
                field_name: "a".to_string(),
                widget: FieldWidget::Float,
                element_count: 2,
                can_link_components: false,
                tooltip: Some("Vec".to_string()),
            }]
        );
    }

    #[test]
    fn labels_drop_the_component_suffix_and_the_module_path() {
        assert_eq!(
            format_component_label("pill_engine::TransformComponent"),
            "Transform"
        );
        assert_eq!(format_component_label("TransformComponent"), "Transform");
        assert_eq!(
            format_component_label("italian_brainrot::TagAlphaComponent"),
            "TagAlpha"
        );
        assert_eq!(format_component_label("pill_spline::Spline"), "Spline");
        assert_eq!(format_component_label("Weird"), "Weird");
    }

    #[test]
    fn icons_follow_the_component_name() {
        assert_eq!(
            pick_component_icon("x::TransformComponent"),
            Icon::ArrowsOutCardinal
        );
        assert_eq!(pick_component_icon("x::MeshRendererComponent"), Icon::Cube);
        assert_eq!(pick_component_icon("x::BoxCollider"), Icon::CubeTransparent);
        assert_eq!(pick_component_icon("x::SpriteComponent"), Icon::Image);
        assert_eq!(pick_component_icon("x::TextureAsset"), Icon::Image);
        assert_eq!(pick_component_icon("x::MaterialComponent"), Icon::Sphere);
        assert_eq!(
            pick_component_icon("x::DirectionalLightComponent"),
            Icon::Sun
        );
        assert_eq!(pick_component_icon("x::PointLightComponent"), Icon::Power);
        assert_eq!(pick_component_icon("x::CameraComponent"), Icon::Camera);
        assert_eq!(pick_component_icon("x::AudioSource"), Icon::Play);
        assert_eq!(pick_component_icon("x::HealthBehaviour"), Icon::Code);
        assert_eq!(pick_component_icon("x::SomeScript"), Icon::Code);
        assert_eq!(pick_component_icon("x::RigidbodyBody"), Icon::ArrowsOut);
        assert_eq!(
            pick_component_icon("x::UnknownThing"),
            Icon::SlidersHorizontal
        );
    }

    #[test]
    fn a_light_badge_is_the_sun_only_for_a_directional_light() {
        assert_eq!(pick_badge_icon("Transform, Camera"), Some(Icon::Camera));
        assert_eq!(
            pick_badge_icon("Transform, DirectionalLightComponent"),
            Some(Icon::Sun)
        );
        assert_eq!(pick_badge_icon("Transform, PointLight"), Some(Icon::Power));
        assert_eq!(pick_badge_icon("Transform, MeshRenderer"), None);
    }

    #[test]
    fn vector_axes_are_named_and_coloured_like_the_gizmo_guides() {
        assert_eq!(
            (0..4).map(axis_label).collect::<Vec<_>>(),
            vec!["X", "Y", "Z", "W"]
        );
        let red = axis_color(0);
        let green = axis_color(1);
        let blue = axis_color(2);
        assert!(red.r() > red.g() && red.r() > red.b(), "X is red-ish");
        assert!(
            green.g() > green.r() && green.g() > green.b(),
            "Y is green-ish"
        );
        assert!(blue.b() > blue.r() && blue.b() > blue.g(), "Z is blue-ish");
        assert_eq!(axis_color(3), Color32::GRAY);
    }

    /// An asset value becomes an asset row carrying the field's asset type,
    /// not a read-only row.
    #[test]
    fn an_asset_value_is_an_asset_row() {
        let view = build_component_view(
            "demo::Renderer",
            vec![FieldValue::Asset {
                asset_type: Some("demo::Mesh".to_owned()),
                index: 0,
                generation: 0,
            }],
        );
        assert_eq!(
            build_field_rows(&view),
            vec![FieldRow::Asset {
                field_index: 0,
                field_name: "a".to_owned(),
                asset_type: Some("demo::Mesh".to_owned()),
                tooltip: None,
            }]
        );
    }

    /// The picker offers the listing's files of the field's type only, and
    /// nothing for a field whose type is not recorded.
    #[test]
    fn asset_candidates_are_the_files_of_the_fields_type() {
        let build_asset_listing = |path: &str, kind: &str| AssetListing {
            root: String::new(),
            path: path.to_owned(),
            read_only: false,
            kind: AssetKind::parse(kind),
            standalone: false,
            has_meta: true,
            guid: None,
            guid_owner: None,
        };
        let asset_listings = vec![
            build_asset_listing("models", "folder"),
            build_asset_listing("models/cube.obj", "demo::Mesh"),
            build_asset_listing("textures/a.png", "demo::Texture"),
            build_asset_listing("models/plane.obj", "demo::Mesh"),
        ];
        let paths: Vec<&str> = list_asset_file_candidates(&asset_listings, Some("demo::Mesh"))
            .iter()
            .map(|entry| entry.path.as_str())
            .collect();
        assert_eq!(paths, ["models/cube.obj", "models/plane.obj"]);
        assert!(list_asset_file_candidates(&asset_listings, None).is_empty());
    }

    /// A picker offers the project's files of the type first, then the store's
    /// own assets of it - the ones built in code, which a directory walk cannot
    /// find. A type that neither side has offers nothing.
    #[test]
    fn a_picker_offers_the_files_and_the_engines_own_assets() {
        let build_asset_listing = |path: &str, kind: &str| AssetListing {
            root: String::new(),
            path: path.to_owned(),
            read_only: false,
            kind: AssetKind::parse(kind),
            standalone: true,
            has_meta: true,
            guid: Some(format!("file-{path}")),
            guid_owner: None,
        };
        let build_engine_asset = |name: &str, kind: &str| EngineAsset {
            type_name: kind.to_owned(),
            name: name.to_owned(),
            guid: Some(format!("engine-{name}")),
        };
        let asset_listings = vec![
            build_asset_listing("passes/unlit.render_pass", "demo::RenderPass"),
            build_asset_listing("passes/pbr.render_pass", "demo::RenderPass"),
        ];
        let engine_assets = vec![
            build_engine_asset("pill.pbr.opaque", "pill_rendering::RenderPass"),
            build_engine_asset("pill.pbr.sky", "pill_rendering::RenderPass"),
            build_engine_asset("pill.pbr.material", "pill_rendering::Material"),
        ];
        let (files, built_assets) =
            list_asset_picker_candidates(&asset_listings, &engine_assets, Some("RenderPass"));
        let paths: Vec<&str> = files.iter().map(|row| row.path.as_str()).collect();
        assert_eq!(
            paths,
            ["passes/unlit.render_pass", "passes/pbr.render_pass"]
        );
        let engine_asset_names: Vec<&str> = built_assets
            .iter()
            .map(|asset| asset.name.as_str())
            .collect();
        assert_eq!(
            engine_asset_names,
            ["pill.pbr.opaque", "pill.pbr.sky"],
            "the module's passes come after the project's files"
        );
        // A type neither side names offers nothing.
        let (files, built_assets) =
            list_asset_picker_candidates(&asset_listings, &engine_assets, Some("demo::Scene"));
        assert!(files.is_empty() && built_assets.is_empty());
    }

    /// An entity value becomes an entity row, not a read-only one.
    #[test]
    fn an_entity_value_is_an_entity_row() {
        let view = build_component_view(
            "demo::Follower",
            vec![FieldValue::Entity {
                id: 7,
                generation: 2,
            }],
        );
        assert_eq!(
            build_field_rows(&view),
            vec![FieldRow::Entity {
                field_index: 0,
                field_name: "a".to_owned(),
                tooltip: None,
            }]
        );
    }

    /// The picker offers every listed entity in the Hierarchy's order, and a
    /// typed or scripted label reads back as the handle it names.
    #[test]
    fn entity_references_round_trip_through_their_labels() {
        let listed_entity = EntityListEntry {
            entity: Entity::from_raw(9, 3),
            display_label: "9v3".to_owned(),
            component_count: 1,
            archetype_label: String::new(),
            component_types: Vec::new(),
        };
        let hierarchy_entries = vec![listed_entity];
        assert_eq!(list_entity_candidates(&hierarchy_entries).len(), 1);
        assert_eq!(
            parse_entity_reference(&EntityListEntry::display_label_of(Entity::from_raw(9, 3))),
            Ok(Some(Entity::from_raw(9, 3)))
        );
        assert_eq!(
            parse_entity_reference("9"),
            Ok(Some(Entity::from_raw(9, 0)))
        );
        assert_eq!(parse_entity_reference("none"), Ok(None));
        assert!(parse_entity_reference("not-an-entity").is_err());
    }

    /// The entity edit builders queue `SetFieldEntity` under the field edit's
    /// label, once per selected entity, and the clear names no entity.
    #[test]
    fn entity_edits_queue_set_field_entity_for_the_selection() {
        let first = Entity::from_raw(1, 0);
        let second = Entity::from_raw(2, 0);
        let referenced_entity = Entity::from_raw(4, 1);
        let (commands, label, coalesce_key) = build_selection_entity_reference_edit(
            &[first, second],
            first,
            "demo::Follower",
            "follow",
            Some(referenced_entity),
        );
        assert_eq!(label, "set Follower.follow");
        assert_eq!(
            coalesce_key,
            build_field_coalesce_key(first, "demo::Follower", "follow")
        );
        assert_eq!(commands.len(), 2);
        assert!(matches!(
            &commands[1],
            EditorCommand::SetFieldEntity { entity, reference: Some(entity_ref), .. }
                if *entity == second && *entity_ref == referenced_entity
        ));
        let (clear_command, _label) =
            build_entity_reference_edit(first, "demo::Follower", "follow", None);
        assert!(matches!(
            clear_command,
            EditorCommand::SetFieldEntity {
                reference: None,
                ..
            }
        ));
    }

    /// The asset edit builders queue `SetFieldAsset` under the field edit's
    /// label, once per selected entity, and `none` reads as a clear.
    #[test]
    fn asset_edits_queue_set_field_asset_for_the_selection() {
        let first = Entity::from_raw(1, 0);
        let second = Entity::from_raw(2, 0);
        let (commands, label, _key) = build_selection_asset_reference_edit(
            &[first, second],
            first,
            "demo::MeshRendererComponent",
            "mesh",
            Some("models/cube.obj".to_owned()),
        );
        assert_eq!(label, "set MeshRendererComponent.mesh");
        assert_eq!(commands.len(), 2);
        assert!(matches!(
            &commands[1],
            EditorCommand::SetFieldAsset { entity, reference: Some(path), .. }
                if *entity == second && path == "models/cube.obj"
        ));
        assert!(is_cleared_reference(" none "));
        assert!(!is_cleared_reference("models/cube.obj"));
    }

    /// A component whose fields carry their own names and decorations, for the
    /// grouped-row tests: a nested type's leaves are dotted, so the fixture
    /// names them itself.
    fn build_named_field_view(
        field_entries: Vec<(&'static str, FieldValue, Vec<FieldDecorator>)>,
    ) -> ComponentView {
        ComponentView {
            asset_labels: Vec::new(),
            entity_labels: Vec::new(),
            type_name: "demo::Grouped".to_string(),
            persistable: false,
            editable: true,
            fields: field_entries
                .iter()
                .map(
                    |(name, _, decorators)| crate::editor_state::ComponentFieldView {
                        name: name.to_string(),
                        decorators: decorators.clone(),
                    },
                )
                .collect(),
            field_values: field_entries
                .into_iter()
                .map(|(_, value, _)| value)
                .collect(),
        }
    }

    /// The `Color` component's four channels are one colour row: `r`, `g`,
    /// `b` and `a` share a (empty) prefix and carry the colour decorator.
    #[test]
    fn a_colour_components_channels_draw_as_one_colour_row() {
        let build_color_fields = |channel_value: f32| {
            vec![
                (
                    "r",
                    FieldValue::F32(channel_value),
                    vec![FieldDecorator::Color],
                ),
                (
                    "g",
                    FieldValue::F32(channel_value),
                    vec![FieldDecorator::Color],
                ),
                (
                    "b",
                    FieldValue::F32(channel_value),
                    vec![FieldDecorator::Color],
                ),
                ("a", FieldValue::F32(1.0), vec![FieldDecorator::Color]),
            ]
        };
        let view = build_named_field_view(build_color_fields(0.5));
        assert_eq!(
            build_field_rows(&view),
            vec![FieldRow::Color {
                leaves: vec![
                    RowLeaf {
                        field_index: 0,
                        field_name: "r".to_string(),
                        element_index: None,
                    },
                    RowLeaf {
                        field_index: 1,
                        field_name: "g".to_string(),
                        element_index: None,
                    },
                    RowLeaf {
                        field_index: 2,
                        field_name: "b".to_string(),
                        element_index: None,
                    },
                    RowLeaf {
                        field_index: 3,
                        field_name: "a".to_string(),
                        element_index: None,
                    },
                ],
                row_label: "color".to_string(),
                tooltip: None,
            }]
        );
    }

    /// A nested struct's leaves (`fill.r`, `fill.g`, `fill.b`) collapse into
    /// one colour row, and the field after them keeps its own row.
    #[test]
    fn dotted_colour_leaves_collapse_into_one_row() {
        let view = build_named_field_view(vec![
            ("fill.r", FieldValue::F32(1.0), vec![FieldDecorator::Color]),
            ("fill.g", FieldValue::F32(0.5), vec![FieldDecorator::Color]),
            ("fill.b", FieldValue::F32(0.25), vec![FieldDecorator::Color]),
            ("strength", FieldValue::F32(2.0), Vec::new()),
        ]);
        assert_eq!(
            build_field_rows(&view),
            vec![
                FieldRow::Color {
                    leaves: vec![
                        RowLeaf {
                            field_index: 0,
                            field_name: "fill.r".to_string(),
                            element_index: None,
                        },
                        RowLeaf {
                            field_index: 1,
                            field_name: "fill.g".to_string(),
                            element_index: None,
                        },
                        RowLeaf {
                            field_index: 2,
                            field_name: "fill.b".to_string(),
                            element_index: None,
                        },
                    ],
                    row_label: "fill".to_string(),
                    tooltip: None,
                },
                FieldRow::Single {
                    field_index: 3,
                    field_name: "strength".to_string(),
                    widget: FieldWidget::Float,
                    tooltip: None,
                },
            ]
        );
    }

    #[test]
    fn only_a_scale_links_its_components() {
        for (field_name, can_link_components) in [
            ("scale", true),
            ("local.scale", true),
            ("translation", false),
            ("rotation", false),
            ("scale.offset", false),
        ] {
            assert_eq!(
                has_linkable_components(field_name),
                can_link_components,
                "{field_name}"
            );
        }
    }

    /// Dotted leaves marked as a vector draw as one vector row, and a lone
    /// channel without its partner stays a plain field.
    #[test]
    fn dotted_vector_leaves_collapse_into_one_row() {
        let view = build_named_field_view(vec![
            (
                "point.x",
                FieldValue::F32(1.0),
                vec![FieldDecorator::Vector],
            ),
            (
                "point.y",
                FieldValue::F32(2.0),
                vec![FieldDecorator::Vector],
            ),
            (
                "point.z",
                FieldValue::F32(3.0),
                vec![FieldDecorator::Vector],
            ),
            (
                "stray.x",
                FieldValue::F32(4.0),
                vec![FieldDecorator::Vector],
            ),
        ]);
        assert_eq!(
            build_field_rows(&view),
            vec![
                FieldRow::VectorGroup {
                    leaves: vec![
                        RowLeaf {
                            field_index: 0,
                            field_name: "point.x".to_string(),
                            element_index: None,
                        },
                        RowLeaf {
                            field_index: 1,
                            field_name: "point.y".to_string(),
                            element_index: None,
                        },
                        RowLeaf {
                            field_index: 2,
                            field_name: "point.z".to_string(),
                            element_index: None,
                        },
                    ],
                    widget: FieldWidget::Float,
                    row_label: "point".to_string(),
                    can_link_components: false,
                    tooltip: None,
                },
                FieldRow::Single {
                    field_index: 3,
                    field_name: "stray.x".to_string(),
                    widget: FieldWidget::Float,
                    tooltip: None,
                },
            ]
        );
    }

    /// A `[f32; 3]` field that declares the colour decorator draws as one
    /// colour row whose leaves are the array's own elements.
    #[test]
    fn a_colour_array_draws_one_colour_row() {
        let view = build_decorated_view(
            vec![FieldValue::Array(vec![
                FieldValue::F32(1.0),
                FieldValue::F32(0.0),
                FieldValue::F32(0.0),
            ])],
            vec![vec![FieldDecorator::Color]],
        );
        assert_eq!(
            build_field_rows(&view),
            vec![FieldRow::Color {
                leaves: vec![
                    RowLeaf {
                        field_index: 0,
                        field_name: "a".to_string(),
                        element_index: Some(0),
                    },
                    RowLeaf {
                        field_index: 0,
                        field_name: "a".to_string(),
                        element_index: Some(1),
                    },
                    RowLeaf {
                        field_index: 0,
                        field_name: "a".to_string(),
                        element_index: Some(2),
                    },
                ],
                row_label: "a".to_string(),
                tooltip: None,
            }]
        );
    }

    /// A grouped row's commit writes every channel and every selected entity,
    /// as one batch under one label.
    #[test]
    fn a_grouped_row_edit_writes_every_channel_in_one_batch() {
        let first = Entity::from_raw(1, 0);
        let second = Entity::from_raw(2, 0);
        let leaves = vec![
            RowLeaf {
                field_index: 0,
                field_name: "fill.r".to_string(),
                element_index: None,
            },
            RowLeaf {
                field_index: 1,
                field_name: "fill.g".to_string(),
                element_index: None,
            },
            RowLeaf {
                field_index: 2,
                field_name: "fill.b".to_string(),
                element_index: None,
            },
        ];
        let channel_values = vec![
            FieldValue::F32(0.1),
            FieldValue::F32(0.2),
            FieldValue::F32(0.3),
        ];
        let (commands, label, coalesce_key) = build_selection_leaf_edit(
            &[first, second],
            first,
            "demo::Grouped",
            &leaves,
            &channel_values,
        );
        assert_eq!(label, "set Grouped.fill.r");
        assert_eq!(
            coalesce_key,
            build_field_coalesce_key(first, "demo::Grouped", "fill.r")
        );
        assert_eq!(commands.len(), 6, "three channels on two entities");
        assert!(matches!(
            &commands[5],
            EditorCommand::SetComponentField { entity, field, .. }
                if *entity == second && field == "fill.b"
        ));
    }

    /// One array element's colour records the same step whether it is written
    /// through the row's picker or one channel at a time: an element leaf's
    /// label and coalesce key are the per-element form.
    #[test]
    fn a_colours_picker_and_its_channels_record_the_same_step() {
        let entity = Entity::from_raw(1, 0);
        let leaves: Vec<RowLeaf> = (0..3)
            .map(|element_index| RowLeaf {
                field_index: 0,
                field_name: "a".to_string(),
                element_index: Some(element_index),
            })
            .collect();
        let picked_channels = vec![
            FieldValue::F32(1.0),
            FieldValue::F32(0.0),
            FieldValue::F32(0.0),
        ];
        let (picker_commands, picker_label, picker_coalesce_key) =
            build_selection_leaf_edit(&[entity], entity, "demo::Tint", &leaves, &picked_channels);
        let (channel_commands, channel_label, channel_coalesce_key) = build_selection_element_edit(
            &[entity],
            entity,
            "demo::Tint",
            "a",
            0,
            FieldValue::F32(1.0),
        );
        assert_eq!(picker_label, "set Tint[0].a");
        assert_eq!(channel_label, picker_label);
        assert_eq!(channel_coalesce_key, picker_coalesce_key);
        assert_eq!(
            picker_commands.first(),
            channel_commands.first(),
            "one element, one command"
        );
    }
}
