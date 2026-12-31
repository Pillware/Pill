//! Transform gizmos: handle geometry, drag math, picking and snapping.
//!
//! # Responsibilities
//!
//! - Name the tool's modes ([`GizmoMode`]: translate, rotate, scale) and
//!   spaces ([`GizmoSpace`]: world, local), and the settings a toolbar edits
//!   ([`GizmoSettings`]).
//! - Build the handle geometry a renderer draws, one handle id per axis of the
//!   active mode ([`build_geometry`]).
//! - Answer which handle a cursor ray is over ([`hit_test`]) and build the
//!   guides a drag draws ([`build_axis_guide`], [`build_dotted_segments`]).
//! - Do the drag math: project a cursor ray onto the dragged axis or rotation
//!   plane, and snap the result to the configured step.
//! - Name what a drag shows beside the gizmo ([`DragReadout`],
//!   [`format_drag_readout`]).
//! - Carry the editable-field table ([`RESOURCE_FIELDS`]) that the Inspector's
//!   rows and `SetResourceField` both use.
//!
//! # Design
//!
//! The geometry and the drag math are pure functions over plain arrays, so a
//! drag can be tested without a renderer or a window. The editor executable
//! owns the camera and the world; this module only does the arithmetic and
//! carries the tool's settings.
//!
//! Handle ids are stable numbers: `1..=3` for translate axes, `4..=6` for
//! translation planes, `11..=13` for rotate rings and `21..=23` for scale
//! axes, and `24` for the cube that scales every axis. A pick answers with the
//! id alone, and [`handle_kind`] decodes it into the mode and the axis it
//! belongs to (or the axis pair a plane spans), so the renderer never needs to
//! know what a handle means.

// External crates
use pill_engine::{Entity, FieldValue};
use serde::{Deserialize, Serialize};

// Current crate
use crate::tools::{ElementMove, ElementTransform};

// =============================================================================
// State
// =============================================================================

/// The gizmo tool's state: the settings the editor draws and drags with.
///
/// This is a world resource, not shell state. The executable owns the drag
/// (it holds the camera and receives the pick answers) and writes the
/// editor settings file; the shell only queues the commands. Both sides meet here,
/// so a shell reload keeps the tool as it is, and the draw, the pick and the
/// drag always agree about which handles are on screen.
#[derive(Clone, Copy, Debug, Default)]
pub struct GizmoState {
    /// What the tool edits, in which space, and how it snaps.
    pub settings: GizmoSettings,
    /// The active tool's frame the gizmo draws in, when the space row is on
    /// one. `None` means [`GizmoSettings::space`] decides, and a frame index
    /// the tool no longer offers falls back to it as well.
    pub tool_frame: Option<u8>,
}

impl pill_engine::Resource for GizmoState {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    fn shared_name() -> Option<&'static str> {
        Some(RESOURCE_NAME)
    }
}

// =============================================================================
// Resource fields
// =============================================================================

/// The name [`GizmoState`] registers under, which a `SetResourceField`
/// command must also carry. Keeping them the same lets a command written by
/// hand find the resource.
pub const RESOURCE_NAME: &str = "pill_editor_core::GizmoState";

/// One editable field of the gizmo settings.
///
/// It carries the name a command addresses the field by, the label the
/// Inspector's row shows, and the functions that read and write it.
#[derive(Clone, Copy, Debug)]
pub struct ResourceField {
    /// The field's name in a `SetResourceField` command.
    pub name: &'static str,
    /// The label the Inspector's row shows.
    pub label: &'static str,
    /// Read the field out of the settings.
    pub read: fn(&GizmoSettings) -> FieldValue,
    /// Write the field and return its previous value, which the command's
    /// inverse restores.
    pub write: fn(&mut GizmoSettings, &FieldValue) -> Result<FieldValue, String>,
}

/// Every editable field, in the order the Inspector lists them.
///
/// One table serves three readers: the write path ([`set_resource_field`]),
/// the read path ([`read_resource_field`]) and the Inspector's rows, through
/// [`crate::resources::EDITABLE_RESOURCES`]. Because they share it, a field the
/// Inspector offers can always be written, and a field that can be read can
/// always be written.
///
/// An enum field is written as its `U32` discriminant, in declaration order. A
/// step is written as an `F32`.
pub const RESOURCE_FIELDS: &[ResourceField] = &[
    ResourceField {
        name: "settings.mode",
        label: "Mode",
        read: |settings| FieldValue::U32(mode_discriminant(settings.mode)),
        write: |settings, field_value| {
            let previous_mode = settings.mode;
            settings.mode =
                mode_from_discriminant(u32_from_field_value("settings.mode", field_value)?)?;
            Ok(FieldValue::U32(mode_discriminant(previous_mode)))
        },
    },
    ResourceField {
        name: "settings.space",
        label: "Space",
        read: |settings| FieldValue::U32(space_discriminant(settings.space)),
        write: |settings, field_value| {
            let previous_space = settings.space;
            settings.space =
                space_from_discriminant(u32_from_field_value("settings.space", field_value)?)?;
            Ok(FieldValue::U32(space_discriminant(previous_space)))
        },
    },
    ResourceField {
        name: "settings.snap_grid",
        label: "Grid snapping",
        read: |settings| FieldValue::Bool(settings.snap_grid),
        write: |settings, field_value| {
            let previous_snap_grid = settings.snap_grid;
            settings.snap_grid = match field_value {
                FieldValue::Bool(value) => *value,
                other => {
                    return Err(format!(
                        "`settings.snap_grid` expects a Bool, got {other:?}"
                    ))
                }
            };
            Ok(FieldValue::Bool(previous_snap_grid))
        },
    },
    ResourceField {
        name: "settings.snap_angle",
        label: "Angle snapping",
        read: |settings| FieldValue::Bool(settings.snap_angle),
        write: |settings, field_value| {
            let previous_snap_angle = settings.snap_angle;
            settings.snap_angle = match field_value {
                FieldValue::Bool(value) => *value,
                other => {
                    return Err(format!(
                        "`settings.snap_angle` expects a Bool, got {other:?}"
                    ))
                }
            };
            Ok(FieldValue::Bool(previous_snap_angle))
        },
    },
    ResourceField {
        name: "settings.translate_step",
        label: "Move step",
        read: |settings| FieldValue::F32(settings.translate_step),
        write: |settings, field_value| {
            write_f32_field(
                &mut settings.translate_step,
                "settings.translate_step",
                field_value,
            )
        },
    },
    ResourceField {
        name: "settings.rotate_step_degrees",
        label: "Rotate step",
        read: |settings| FieldValue::F32(settings.rotate_step_degrees),
        write: |settings, field_value| {
            write_f32_field(
                &mut settings.rotate_step_degrees,
                "settings.rotate_step_degrees",
                field_value,
            )
        },
    },
    ResourceField {
        name: "settings.scale_step",
        label: "Scale step",
        read: |settings| FieldValue::F32(settings.scale_step),
        write: |settings, field_value| {
            write_f32_field(&mut settings.scale_step, "settings.scale_step", field_value)
        },
    },
];

/// The table's row for `field_name`, when it has one.
pub fn find_resource_field(field_name: &str) -> Option<&'static ResourceField> {
    RESOURCE_FIELDS.iter().find(|row| row.name == field_name)
}

/// Sets one field of the gizmo settings from a field value and returns the
/// previous value, for the command's inverse.
///
/// The engine cannot read or write a Rust resource's fields generically, so
/// [`RESOURCE_FIELDS`] lists the ones that may be written. This function is a
/// lookup in that table, then the row's own write.
///
/// # Errors
///
/// Returns the message to show the user when `resource_name` is not
/// [`RESOURCE_NAME`], when `field_name` is not in [`RESOURCE_FIELDS`], or when
/// `field_value` has a kind the field cannot hold.
pub fn set_resource_field(
    gizmo_settings: &mut GizmoSettings,
    resource_name: &str,
    field_name: &str,
    field_value: &FieldValue,
) -> Result<FieldValue, String> {
    refuse_other_resource_name(resource_name)?;
    let editable_field = find_resource_field(field_name).ok_or_else(|| {
        let field_names: Vec<&str> = RESOURCE_FIELDS.iter().map(|row| row.name).collect();
        format!(
            "`{field_name}` is not an editable field of `{RESOURCE_NAME}` ({})",
            field_names.join(", ")
        )
    })?;
    (editable_field.write)(gizmo_settings, field_value)
}

/// Reads one editable field of the gizmo settings: the reading half of the
/// table [`set_resource_field`] writes through.
///
/// # Errors
///
/// Returns the message to show the user when `resource_name` is not
/// [`RESOURCE_NAME`] or when `field_name` is not in [`RESOURCE_FIELDS`].
pub fn read_resource_field(
    gizmo_settings: &GizmoSettings,
    resource_name: &str,
    field_name: &str,
) -> Result<FieldValue, String> {
    refuse_other_resource_name(resource_name)?;
    let editable_field = find_resource_field(field_name)
        .ok_or_else(|| format!("`{field_name}` is not a readable field of `{RESOURCE_NAME}`"))?;
    Ok((editable_field.read)(gizmo_settings))
}

/// Refuses any resource but the gizmo state, and names it in the message.
fn refuse_other_resource_name(resource_name: &str) -> Result<(), String> {
    if resource_name == RESOURCE_NAME {
        Ok(())
    } else {
        Err(format!(
            "`{resource_name}` is not an editable resource (`{RESOURCE_NAME}` is)"
        ))
    }
}

/// Reads a `U32` out of a field value, also accepting a `U64` that fits.
fn u32_from_field_value(field_name: &str, field_value: &FieldValue) -> Result<u32, String> {
    match field_value {
        FieldValue::U32(value) => Ok(*value),
        FieldValue::U64(value) => {
            u32::try_from(*value).map_err(|_| format!("`{field_name}` does not fit a u32"))
        }
        other => Err(format!("`{field_name}` expects a U32, got {other:?}")),
    }
}

/// Writes one `f32` field and returns its previous value.
fn write_f32_field(
    field_slot: &mut f32,
    field_name: &str,
    field_value: &FieldValue,
) -> Result<FieldValue, String> {
    let next_value = match field_value {
        FieldValue::F32(value) => *value,
        FieldValue::F64(value) => *value as f32,
        other => return Err(format!("`{field_name}` expects an F32, got {other:?}")),
    };
    let previous_value = *field_slot;
    *field_slot = next_value;
    Ok(FieldValue::F32(previous_value))
}

/// The `U32` discriminant of a mode, in declaration order.
fn mode_discriminant(mode: GizmoMode) -> u32 {
    match mode {
        GizmoMode::Translate => 0,
        GizmoMode::Rotate => 1,
        GizmoMode::Scale => 2,
    }
}

/// The mode a discriminant names.
fn mode_from_discriminant(discriminant: u32) -> Result<GizmoMode, String> {
    match discriminant {
        0 => Ok(GizmoMode::Translate),
        1 => Ok(GizmoMode::Rotate),
        2 => Ok(GizmoMode::Scale),
        _ => Err("`settings.mode` is 0 (translate), 1 (rotate) or 2 (scale)".to_owned()),
    }
}

/// The `U32` discriminant of a space, in declaration order.
fn space_discriminant(space: GizmoSpace) -> u32 {
    match space {
        GizmoSpace::World => 0,
        GizmoSpace::Local => 1,
    }
}

/// The space a discriminant names.
fn space_from_discriminant(discriminant: u32) -> Result<GizmoSpace, String> {
    match discriminant {
        0 => Ok(GizmoSpace::World),
        1 => Ok(GizmoSpace::Local),
        _ => Err("`settings.space` is 0 (world) or 1 (local)".to_owned()),
    }
}

// =============================================================================
// Settings
// =============================================================================

/// Which transform a gizmo edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GizmoMode {
    /// Move the entity along one axis.
    Translate,
    /// Turn the entity around one axis.
    Rotate,
    /// Scale the entity along one axis.
    Scale,
}

impl From<GizmoMode> for crate::tools::BuiltinTool {
    /// The built-in tool a gizmo mode belongs to: the three modes and the three
    /// built-in tools are the same thing under two names.
    fn from(mode: GizmoMode) -> crate::tools::BuiltinTool {
        match mode {
            GizmoMode::Translate => crate::tools::BuiltinTool::Translate,
            GizmoMode::Rotate => crate::tools::BuiltinTool::Rotate,
            GizmoMode::Scale => crate::tools::BuiltinTool::Scale,
        }
    }
}

/// What "the axes" mean: the world's, or the entity's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GizmoSpace {
    /// The world's X/Y/Z.
    World,
    /// The entity's rotation applied to those axes.
    Local,
}

/// The tool's settings: what it edits, in which space, and how it snaps.
///
/// The editor settings file stores the mode, the space and the snapping flags. It
/// can also set the snapping steps, but a step written through the Inspector is
/// not saved back to it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct GizmoSettings {
    /// The active mode.
    #[serde(default = "default_mode")]
    pub mode: GizmoMode,
    /// Whether the handles align with the entity's own orientation.
    #[serde(default = "default_space")]
    pub space: GizmoSpace,
    /// Whether the translate and scale drags snap, each to its own step.
    #[serde(default)]
    pub snap_grid: bool,
    /// Whether the rotate drag snaps to the angle step.
    #[serde(default)]
    pub snap_angle: bool,
    /// Translate snapping step, in world units.
    #[serde(default = "default_translate_step")]
    pub translate_step: f32,
    /// Rotate snapping step, in degrees.
    #[serde(default = "default_rotate_step")]
    pub rotate_step_degrees: f32,
    /// Scale snapping step, as a factor increment.
    #[serde(default = "default_scale_step")]
    pub scale_step: f32,
}

fn default_mode() -> GizmoMode {
    GizmoMode::Translate
}

fn default_space() -> GizmoSpace {
    GizmoSpace::World
}

fn default_translate_step() -> f32 {
    0.5
}

fn default_rotate_step() -> f32 {
    15.0
}

fn default_scale_step() -> f32 {
    0.1
}

impl Default for GizmoSettings {
    fn default() -> Self {
        Self {
            mode: default_mode(),
            space: default_space(),
            snap_grid: false,
            snap_angle: false,
            translate_step: default_translate_step(),
            rotate_step_degrees: default_rotate_step(),
            scale_step: default_scale_step(),
        }
    }
}

impl GizmoSettings {
    /// Returns whether a drag in `mode` snaps: the grid flag for the translate
    /// and scale tools, the angle flag for the rotate tool.
    pub fn is_snapping(&self, mode: GizmoMode) -> bool {
        match mode {
            GizmoMode::Translate | GizmoMode::Scale => self.snap_grid,
            GizmoMode::Rotate => self.snap_angle,
        }
    }
}

// =============================================================================
// Handle ids
// =============================================================================

/// The handle id that picks one axis of a mode.
pub const fn axis_handle_id(mode: GizmoMode, axis_index: usize) -> u32 {
    match mode {
        GizmoMode::Translate => 1 + axis_index as u32,
        GizmoMode::Rotate => 11 + axis_index as u32,
        GizmoMode::Scale => 21 + axis_index as u32,
    }
}

/// The three translation planes, as the axis pairs they span.
pub const PLANE_PAIRS: [(usize, usize); 3] = [(0, 1), (0, 2), (1, 2)];

/// The handle id that picks one translation plane: the square between its two
/// axes. Only the translation tool has planes.
pub const fn plane_handle_id(first_axis: usize, second_axis: usize) -> u32 {
    let plane_index = match (first_axis, second_axis) {
        (0, 1) => 0,
        (0, 2) => 1,
        (1, 2) => 2,
        _ => 0,
    };
    4 + plane_index as u32
}

/// The handle id of the cube at the scale gizmo's origin, which scales every
/// axis by the same factor.
pub const ALL_AXES_SCALE_HANDLE_ID: u32 = 24;

/// What a handle id addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandleKind {
    /// One axis of one mode.
    Axis {
        /// The mode the axis belongs to.
        mode: GizmoMode,
        /// The axis index, `0..=2` for X, Y and Z.
        axis: usize,
    },
    /// A translation plane, spanned by two axes.
    Plane {
        /// The first axis of the plane.
        first: usize,
        /// The second axis of the plane.
        second: usize,
    },
    /// The cube at the scale gizmo's origin: it scales every axis.
    AllAxesScale,
}

impl HandleKind {
    /// The axis a single-axis handle drags along; `None` for a plane and for
    /// the cube that scales every axis.
    pub fn axis(self) -> Option<(GizmoMode, usize)> {
        match self {
            HandleKind::Axis { mode, axis } => Some((mode, axis)),
            HandleKind::Plane { .. } | HandleKind::AllAxesScale => None,
        }
    }

    /// The axis pair a plane handle spans; `None` for any other handle.
    pub fn plane(self) -> Option<(usize, usize)> {
        match self {
            HandleKind::Plane { first, second } => Some((first, second)),
            HandleKind::Axis { .. } | HandleKind::AllAxesScale => None,
        }
    }
}

/// What a handle id addresses; `None` for an id this module never issues.
///
/// Ids are stable numbers: `1..=3` translate axes, `4..=6` translation
/// planes, `11..=13` rotate rings, `21..=23` scale axes and `24` every scale
/// axis at once.
pub fn handle_kind(handle_id: u32) -> Option<HandleKind> {
    match handle_id {
        1..=3 => Some(HandleKind::Axis {
            mode: GizmoMode::Translate,
            axis: (handle_id - 1) as usize,
        }),
        4..=6 => {
            let (first_axis, second_axis) = PLANE_PAIRS[(handle_id - 4) as usize];
            Some(HandleKind::Plane {
                first: first_axis,
                second: second_axis,
            })
        }
        11..=13 => Some(HandleKind::Axis {
            mode: GizmoMode::Rotate,
            axis: (handle_id - 11) as usize,
        }),
        21..=23 => Some(HandleKind::Axis {
            mode: GizmoMode::Scale,
            axis: (handle_id - 21) as usize,
        }),
        ALL_AXES_SCALE_HANDLE_ID => Some(HandleKind::AllAxesScale),
        _ => None,
    }
}

/// Which mode and axis a handle belongs to; `None` for an id this module never
/// issues, for a plane handle, or for the cube that scales every axis.
pub fn handle_axis(handle_id: u32) -> Option<(GizmoMode, usize)> {
    handle_kind(handle_id).and_then(HandleKind::axis)
}

// =============================================================================
// Element handles
// =============================================================================

/// The first handle id an element handle may occupy.
///
/// The transform gizmo owns `1..=24`, and a pick answers with only the id it
/// was drawn with, so the element band starts well above them: no element can
/// ever be read as a gizmo handle, and no gizmo handle as an element.
pub const ELEMENT_HANDLE_BASE: u32 = 1000;

/// How many element handles one frame may address.
pub const ELEMENT_HANDLE_LIMIT: u32 = 4096;

/// The handle id the element in slot `element_index` of a frame's map is
/// pickable by.
pub const fn element_handle_id(element_index: u32) -> u32 {
    ELEMENT_HANDLE_BASE + element_index
}

/// The slot a handle id addresses, or `None` when the id is not an element
/// handle.
pub fn element_handle_slot(handle_id: u32) -> Option<usize> {
    if !(ELEMENT_HANDLE_BASE..ELEMENT_HANDLE_BASE + ELEMENT_HANDLE_LIMIT).contains(&handle_id) {
        return None;
    }
    Some((handle_id - ELEMENT_HANDLE_BASE) as usize)
}

/// What one element handle of a frame points at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElementHandleTarget {
    /// The entity the element belongs to.
    pub entity: Entity,
    /// The tool's own id for the element.
    pub element_id: u64,
    /// The kind's name, as the tool reported it.
    pub kind_name: String,
}

/// One frame's element handles.
///
/// A handle id is built from the element's slot in this list, so the slot
/// answers what the handle points at. The editor rebuilds the map every frame
/// from the active tool's report, so a handle can never outlive the element it
/// was drawn for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ElementHandleMap {
    targets: Vec<ElementHandleTarget>,
}

impl ElementHandleMap {
    /// An empty map, ready for a frame's handles.
    pub fn new() -> ElementHandleMap {
        ElementHandleMap::default()
    }

    /// Records `target` as the next handle and answers with its id.
    ///
    /// # Panics
    ///
    /// Panics when a frame reports more than [`ELEMENT_HANDLE_LIMIT`]
    /// elements; the limit is far above what a tool on one entity reports.
    pub fn push(&mut self, target: ElementHandleTarget) -> u32 {
        assert!(
            (self.targets.len() as u32) < ELEMENT_HANDLE_LIMIT,
            "a frame cannot address more than {ELEMENT_HANDLE_LIMIT} element handles"
        );
        let handle_id = element_handle_id(self.targets.len() as u32);
        self.targets.push(target);
        handle_id
    }

    /// What `handle_id` points at, or `None` when it is not one of this frame's
    /// element handles.
    pub fn target(&self, handle_id: u32) -> Option<&ElementHandleTarget> {
        self.targets.get(element_handle_slot(handle_id)?)
    }

    /// Whether the frame reported no elements.
    pub fn is_empty(&self) -> bool {
        self.targets.is_empty()
    }

    /// How many elements the frame reported.
    pub fn len(&self) -> usize {
        self.targets.len()
    }
}

// =============================================================================
// Appearance
// =============================================================================

/// The world axes, in handle order.
pub const AXES: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// The colour one axis draws in: X red, Y green, Z blue.
pub const AXIS_COLORS: [[f32; 4]; 3] = [
    [0.90, 0.25, 0.20, 1.0],
    [0.35, 0.80, 0.30, 1.0],
    [0.30, 0.50, 0.95, 1.0],
];

/// The colour the cube that scales every axis draws in: a light grey, so it
/// does not read as one of the axes.
pub const ALL_AXES_COLOR: [f32; 4] = [0.72, 0.72, 0.74, 1.0];

/// Half of a scale cube's side, as a fraction of the gizmo's length.
pub const SCALE_CUBE_HALF_SIZE: f32 = 0.08;

/// The factor a hovered handle's colour is multiplied by.
pub const HOVER_COLOR_FACTOR: f32 = 1.35;
/// The factor the active handle's colour is multiplied by.
pub const ACTIVE_COLOR_FACTOR: f32 = 0.70;

/// The plane squares' alpha: translucent, so the axis arrows behind them stay
/// visible.
pub const PLANE_ALPHA: f32 = 0.55;

/// Where a plane square's centre sits along both of its axes, as a fraction
/// of the gizmo's length.
pub const PLANE_OFFSET: f32 = 0.32;
/// Half of a plane square's side, as a fraction of the gizmo's length.
pub const PLANE_HALF_SIZE: f32 = 0.09;

/// The largest factor a scale handle may grow to during a drag. Past it the
/// handle would reach out of the view.
pub const SCALE_HANDLE_MAX_RATIO: f32 = 3.0;
/// The smallest factor a scale handle may shrink to during a drag. Below it
/// the handle would vanish into the origin.
pub const SCALE_HANDLE_MIN_RATIO: f32 = 0.2;

/// The handle the pointer is over and the handle a drag holds.
///
/// The geometry is built in this state, so a hover or a drag shows on the
/// handles the frame draws.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HandleStates {
    /// The handle under the pointer, if one is.
    pub hovered_handle_id: Option<u32>,
    /// The handle a drag holds, if one does.
    pub active_handle_id: Option<u32>,
}

impl HandleStates {
    /// The state one handle draws in: active wins over hovered.
    pub fn handle_state(self, handle_id: u32) -> HandleState {
        if self.active_handle_id == Some(handle_id) {
            HandleState::Active
        } else if self.hovered_handle_id == Some(handle_id) {
            HandleState::Hovered
        } else {
            HandleState::Idle
        }
    }
}

/// The visual state of one handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandleState {
    /// Normal appearance.
    Idle,
    /// Under the pointer: brighter.
    Hovered,
    /// Held by a drag: dimmer than the hover state.
    Active,
}

/// Returns `base_color` adjusted for the state `handle_id` is in.
pub fn style_handle_color(
    base_color: [f32; 4],
    handle_id: u32,
    handle_states: HandleStates,
) -> [f32; 4] {
    match handle_states.handle_state(handle_id) {
        HandleState::Idle => base_color,
        HandleState::Hovered => [
            (base_color[0] * HOVER_COLOR_FACTOR).min(1.0),
            (base_color[1] * HOVER_COLOR_FACTOR).min(1.0),
            (base_color[2] * HOVER_COLOR_FACTOR).min(1.0),
            base_color[3],
        ],
        HandleState::Active => [
            base_color[0] * ACTIVE_COLOR_FACTOR,
            base_color[1] * ACTIVE_COLOR_FACTOR,
            base_color[2] * ACTIVE_COLOR_FACTOR,
            base_color[3],
        ],
    }
}

/// Returns the colour a plane square draws in: the colour of the axis the
/// plane leaves out - the one it faces along - at [`PLANE_ALPHA`]. The XY
/// square is blue, the XZ square green and the YZ square red.
pub fn plane_color(first_axis: usize, second_axis: usize) -> [f32; 4] {
    // The three axis indices sum to 3, so the one the pair leaves out is what
    // remains.
    let facing_axis = 3 - first_axis - second_axis;
    let facing_color = AXIS_COLORS[facing_axis];
    [
        facing_color[0],
        facing_color[1],
        facing_color[2],
        PLANE_ALPHA,
    ]
}

// =============================================================================
// Geometry
// =============================================================================

/// One gizmo line: its two endpoints, its colour, and its handle id.
pub type GizmoLine = ([f32; 3], [f32; 3], [f32; 4], u32);

/// One gizmo triangle: its three points, its colour, and its handle id.
pub type GizmoTriangle = ([[f32; 3]; 3], [f32; 4], u32);

/// The handle geometry one gizmo draws.
///
/// The executable adds every line and triangle to the engine's `DebugDraw`,
/// and each one carries the id of the handle it belongs to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GizmoGeometry {
    /// Handle lines.
    pub lines: Vec<GizmoLine>,
    /// Handle triangles (arrow heads, cube heads and plane squares).
    pub triangles: Vec<GizmoTriangle>,
}

/// Builds the handles of `mode` around `origin`, one per basis vector, each
/// `length` long, with no hover or drag.
///
/// This is the plain form of [`build_geometry_styled`].
///
/// `basis` is the frame the axes draw in: the world axes, or those axes with
/// the entity's rotation applied for local space. The caller picks the space,
/// so the geometry itself needs no quaternions.
pub fn build_geometry(
    mode: GizmoMode,
    origin: [f32; 3],
    basis: [[f32; 3]; 3],
    length: f32,
) -> GizmoGeometry {
    build_geometry_styled(mode, origin, basis, [length; 3], HandleStates::default())
}

/// Builds the handles of `mode` around `origin`, one per basis vector, each as
/// long as `lengths` gives for its axis.
///
/// `handle_states` decides which handle is drawn hovered or active.
///
/// A scale drag passes the length [`scale_handle_lengths`] gives for the
/// dragged axis, so that handle grows and shrinks with the object's scale. The
/// translation tool also builds its three plane squares here, one between each
/// pair of axes, and the scale tool the cube at the origin that scales every
/// axis.
pub fn build_geometry_styled(
    mode: GizmoMode,
    origin: [f32; 3],
    basis: [[f32; 3]; 3],
    lengths: [f32; 3],
    handle_states: HandleStates,
) -> GizmoGeometry {
    let mut geometry = GizmoGeometry::default();
    // Step 1: one handle per basis vector - a line with an arrow head, a ring
    // or a line with a cube head, depending on the mode.
    for (axis_index, axis) in basis.iter().enumerate() {
        let handle_id = axis_handle_id(mode, axis_index);
        let color = style_handle_color(AXIS_COLORS[axis_index], handle_id, handle_states);
        let length = lengths[axis_index].max(1e-4);
        let tip = add(origin, scale(*axis, length));
        match mode {
            GizmoMode::Translate => {
                geometry.lines.push((origin, tip, color, handle_id));
                // The arrow head: a square base part-way along the axis,
                // with one triangle from each of its edges to the tip.
                push_arrow_head_triangles(
                    &mut geometry.triangles,
                    origin,
                    *axis,
                    tip,
                    color,
                    handle_id,
                );
            }
            GizmoMode::Scale => {
                geometry.lines.push((origin, tip, color, handle_id));
                push_cube_triangles(
                    &mut geometry.triangles,
                    tip,
                    *axis,
                    length * SCALE_CUBE_HALF_SIZE,
                    color,
                    handle_id,
                );
            }
            GizmoMode::Rotate => {
                // A full ring around the axis, cut into segments. Every
                // segment carries the ring's handle, so any part of the ring
                // can be grabbed.
                let (first_axis_direction, second_axis_direction) = plane_axes(*axis);
                let ring_segment_count = 48;
                let mut previous_point = ring_point(
                    origin,
                    first_axis_direction,
                    second_axis_direction,
                    length,
                    0.0,
                );
                for segment_index in 1..=ring_segment_count {
                    let angle_radians =
                        segment_index as f32 / ring_segment_count as f32 * std::f32::consts::TAU;
                    let point = ring_point(
                        origin,
                        first_axis_direction,
                        second_axis_direction,
                        length,
                        angle_radians,
                    );
                    geometry
                        .lines
                        .push((previous_point, point, color, handle_id));
                    previous_point = point;
                }
            }
        }
    }
    // Step 2: the three plane squares, which only the translation tool has.
    if mode == GizmoMode::Translate {
        for (first_axis, second_axis) in PLANE_PAIRS {
            let handle_id = plane_handle_id(first_axis, second_axis);
            let color = style_handle_color(
                plane_color(first_axis, second_axis),
                handle_id,
                handle_states,
            );
            let length = (lengths[first_axis] + lengths[second_axis]) * 0.5;
            push_plane_square(
                &mut geometry.triangles,
                origin,
                basis[first_axis],
                basis[second_axis],
                length,
                color,
                handle_id,
            );
        }
    }
    // Step 3: the cube at the origin, which only the scale tool has. Its size
    // follows the middle length, so stretching one axis leaves it as it was.
    if mode == GizmoMode::Scale {
        let mut sorted_lengths = lengths;
        sorted_lengths.sort_by(f32::total_cmp);
        push_cube_triangles(
            &mut geometry.triangles,
            origin,
            basis[0],
            sorted_lengths[1].max(1e-4) * SCALE_CUBE_HALF_SIZE,
            style_handle_color(ALL_AXES_COLOR, ALL_AXES_SCALE_HANDLE_ID, handle_states),
            ALL_AXES_SCALE_HANDLE_ID,
        );
    }
    geometry
}

/// Builds one translation plane's square as two triangles.
///
/// The square is centred [`PLANE_OFFSET`] times `length` along both of the
/// plane's axes, and its half-size is [`PLANE_HALF_SIZE`] times `length`.
fn push_plane_square(
    triangles: &mut Vec<GizmoTriangle>,
    origin: [f32; 3],
    first_axis_direction: [f32; 3],
    second_axis_direction: [f32; 3],
    length: f32,
    color: [f32; 4],
    handle_id: u32,
) {
    let center_offset = length * PLANE_OFFSET;
    let half_size = length * PLANE_HALF_SIZE;
    let center = add(
        origin,
        add(
            scale(first_axis_direction, center_offset),
            scale(second_axis_direction, center_offset),
        ),
    );
    let corner = |along_first: f32, along_second: f32| {
        add(
            center,
            add(
                scale(first_axis_direction, along_first * half_size),
                scale(second_axis_direction, along_second * half_size),
            ),
        )
    };
    let corners = [
        corner(-1.0, -1.0),
        corner(1.0, -1.0),
        corner(1.0, 1.0),
        corner(-1.0, 1.0),
    ];
    triangles.push(([corners[0], corners[1], corners[2]], color, handle_id));
    triangles.push(([corners[0], corners[2], corners[3]], color, handle_id));
}

/// One point of a rotation ring.
fn ring_point(
    origin: [f32; 3],
    first_axis_direction: [f32; 3],
    second_axis_direction: [f32; 3],
    radius: f32,
    angle_radians: f32,
) -> [f32; 3] {
    let (sin, cos) = angle_radians.sin_cos();
    add(
        origin,
        add(
            scale(first_axis_direction, radius * cos),
            scale(second_axis_direction, radius * sin),
        ),
    )
}

/// Builds an arrow head at `tip`: a square base 80% of the way along `axis`,
/// with one triangle from each of its edges to the tip.
///
/// The head is small next to the axis length, so it looks like an arrow from
/// any side.
fn push_arrow_head_triangles(
    triangles: &mut Vec<GizmoTriangle>,
    origin: [f32; 3],
    axis: [f32; 3],
    tip: [f32; 3],
    color: [f32; 4],
    handle_id: u32,
) {
    let (first_axis_direction, second_axis_direction) = plane_axes(axis);
    let square_center = add(origin, scale(subtract(tip, origin), 0.8));
    let half_size = distance(origin, tip) * 0.06;
    let corners = [
        add(
            add(square_center, scale(first_axis_direction, half_size)),
            scale(second_axis_direction, half_size),
        ),
        add(
            add(square_center, scale(first_axis_direction, -half_size)),
            scale(second_axis_direction, half_size),
        ),
        add(
            add(square_center, scale(first_axis_direction, -half_size)),
            scale(second_axis_direction, -half_size),
        ),
        add(
            add(square_center, scale(first_axis_direction, half_size)),
            scale(second_axis_direction, -half_size),
        ),
    ];
    for corner_index in 0..4 {
        let next_index = (corner_index + 1) % 4;
        triangles.push((
            [corners[corner_index], corners[next_index], tip],
            color,
            handle_id,
        ));
    }
}

/// Twelve triangles forming a small cube around `center`.
fn push_cube_triangles(
    triangles: &mut Vec<GizmoTriangle>,
    center: [f32; 3],
    axis: [f32; 3],
    half_size: f32,
    color: [f32; 4],
    handle_id: u32,
) {
    let (first_axis_direction, second_axis_direction) = plane_axes(axis);
    let corner = |along_first: f32, along_second: f32, along_axis: f32| {
        add(
            center,
            add(
                add(
                    scale(first_axis_direction, along_first * half_size),
                    scale(second_axis_direction, along_second * half_size),
                ),
                scale(axis, along_axis * half_size),
            ),
        )
    };
    let corners = [
        corner(-1.0, -1.0, -1.0),
        corner(1.0, -1.0, -1.0),
        corner(1.0, 1.0, -1.0),
        corner(-1.0, 1.0, -1.0),
        corner(-1.0, -1.0, 1.0),
        corner(1.0, -1.0, 1.0),
        corner(1.0, 1.0, 1.0),
        corner(-1.0, 1.0, 1.0),
    ];
    // Six faces, two triangles each.
    for (first_corner, second_corner, third_corner, fourth_corner) in [
        (0, 1, 2, 3),
        (4, 5, 6, 7),
        (0, 1, 5, 4),
        (1, 2, 6, 5),
        (2, 3, 7, 6),
        (3, 0, 4, 7),
    ] {
        triangles.push((
            [
                corners[first_corner],
                corners[second_corner],
                corners[third_corner],
            ],
            color,
            handle_id,
        ));
        triangles.push((
            [
                corners[first_corner],
                corners[third_corner],
                corners[fourth_corner],
            ],
            color,
            handle_id,
        ));
    }
}

// =============================================================================
// Drag math
// =============================================================================

/// Returns how far along `axis` the point closest to the cursor ray lies,
/// measured from `origin`. `None` when the ray runs parallel to the axis, or
/// when either direction has zero length.
///
/// This is where two lines come closest: the axis through `origin` and the
/// cursor ray. A translation drag applies the difference between the value
/// recorded at the press and the value now, so the entity follows the cursor
/// without jumping to it.
pub fn closest_distance_along_axis(
    origin: [f32; 3],
    axis: [f32; 3],
    ray_origin: [f32; 3],
    ray_direction: [f32; 3],
) -> Option<f32> {
    let axis = normalize(axis)?;
    let ray_direction = normalize(ray_direction)?;
    let origin_offset = subtract(origin, ray_origin);
    let axis_length_squared = dot(axis, axis);
    let axis_dot_ray_direction = dot(axis, ray_direction);
    let ray_direction_length_squared = dot(ray_direction, ray_direction);
    let axis_dot_origin_offset = dot(axis, origin_offset);
    let ray_direction_dot_origin_offset = dot(ray_direction, origin_offset);
    let denominator = axis_length_squared * ray_direction_length_squared
        - axis_dot_ray_direction * axis_dot_ray_direction;
    if denominator.abs() < 1e-6 {
        return None;
    }
    Some(
        (axis_dot_ray_direction * ray_direction_dot_origin_offset
            - ray_direction_length_squared * axis_dot_origin_offset)
            / denominator,
    )
}

/// Where the cursor ray meets the plane through `origin` whose normal is
/// `normal`. `None` when the ray runs parallel to the plane, when the hit lies
/// behind the ray's origin, or when `normal` has zero length.
pub fn ray_plane_point(
    origin: [f32; 3],
    normal: [f32; 3],
    ray_origin: [f32; 3],
    ray_direction: [f32; 3],
) -> Option<[f32; 3]> {
    let normal = normalize(normal)?;
    let denominator = dot(normal, ray_direction);
    if denominator.abs() < 1e-6 {
        return None;
    }
    let ray_distance = dot(normal, subtract(origin, ray_origin)) / denominator;
    if ray_distance < 0.0 {
        return None;
    }
    Some(add(ray_origin, scale(ray_direction, ray_distance)))
}

/// Returns how far right and up of `origin` the cursor ray points, added into
/// one distance in world units. It is measured on the plane through `origin`
/// that faces the camera, whose axes are `camera_right` and `camera_forward`.
/// `None` when the ray does not meet that plane.
///
/// The drag that scales every axis reads this: moving the pointer right or up
/// makes the value larger, and left or down makes it smaller.
pub fn measure_view_plane_offset(
    origin: [f32; 3],
    camera_right: [f32; 3],
    camera_forward: [f32; 3],
    ray_origin: [f32; 3],
    ray_direction: [f32; 3],
) -> Option<f32> {
    let point = ray_plane_point(origin, camera_forward, ray_origin, ray_direction)?;
    let camera_up = cross(camera_right, camera_forward);
    let (offset_right, offset_up) = plane_coordinates(origin, camera_right, camera_up, point);
    Some(offset_right + offset_up)
}

/// Returns the angle of `point` around `axis`, in radians, measured in the
/// basis of the axis's rotation ring.
///
/// A rotation drag records this angle at the press and reads it again on every
/// move. The difference is the rotation, so the entity does not jump on the
/// first frame.
pub fn plane_angle(origin: [f32; 3], axis: [f32; 3], point: [f32; 3]) -> f32 {
    let (first_axis_direction, second_axis_direction) = plane_axes(axis);
    let origin_to_point = subtract(point, origin);
    dot(origin_to_point, second_axis_direction).atan2(dot(origin_to_point, first_axis_direction))
}

/// Wraps an angle difference into `(-PI, PI]`.
///
/// Without the wrap, a drag past the seam - where the angle jumps from `PI` to
/// `-PI` - would turn the entity the long way round.
pub fn wrap_angle(angle_radians: f32) -> f32 {
    let mut wrapped_radians = angle_radians % std::f32::consts::TAU;
    if wrapped_radians > std::f32::consts::PI {
        wrapped_radians -= std::f32::consts::TAU;
    } else if wrapped_radians <= -std::f32::consts::PI {
        wrapped_radians += std::f32::consts::TAU;
    }
    wrapped_radians
}

/// Round `unsnapped_value` to the nearest multiple of `snap_step`; a
/// non-positive step leaves it alone.
pub fn snap_to_step(unsnapped_value: f32, snap_step: f32) -> f32 {
    if snap_step <= 0.0 {
        return unsnapped_value;
    }
    (unsnapped_value / snap_step).round() * snap_step
}

/// Returns the `[x, y, z, w]` quaternion that turns by `angle_radians` around
/// `axis`.
///
/// A zero-length axis gives the identity quaternion, so a caller never gets a
/// NaN rotation from a degenerate axis.
pub fn axis_angle_quaternion(axis: [f32; 3], angle_radians: f32) -> [f32; 4] {
    let Some(axis) = normalize(axis) else {
        return [0.0, 0.0, 0.0, 1.0];
    };
    let half_angle = angle_radians * 0.5;
    let (sin, cos) = half_angle.sin_cos();
    [axis[0] * sin, axis[1] * sin, axis[2] * sin, cos]
}

/// Rotate `vector` by the `[x, y, z, w]` quaternion.
pub fn rotate_vector(quaternion: [f32; 4], vector: [f32; 3]) -> [f32; 3] {
    let [x, y, z, w] = quaternion;
    let quaternion_length = (x * x + y * y + z * z + w * w).sqrt();
    if quaternion_length <= f32::EPSILON {
        return vector;
    }
    let (x, y, z, w) = (
        x / quaternion_length,
        y / quaternion_length,
        z / quaternion_length,
        w / quaternion_length,
    );
    // v' = v + 2 * cross(q.xyz, cross(q.xyz, v) + w * v)
    let axis = [x, y, z];
    let axis_cross_vector = cross(axis, vector);
    let axis_cross_with_w_term = cross(axis, add(axis_cross_vector, scale(vector, w)));
    add(vector, scale(axis_cross_with_w_term, 2.0))
}

/// The `[x, y, z, w]` quaternion that applies `left_quaternion` after
/// `right_quaternion`.
///
/// A drag's turn is composed onto the orientation the object had at the press.
/// This order applies that orientation first and the turn second, which is what
/// keeps a local-space drag turning about the object's own axis.
pub fn quaternion_product(left_quaternion: [f32; 4], right_quaternion: [f32; 4]) -> [f32; 4] {
    let [left_x, left_y, left_z, left_w] = left_quaternion;
    let [right_x, right_y, right_z, right_w] = right_quaternion;
    [
        left_w * right_x + left_x * right_w + left_y * right_z - left_z * right_y,
        left_w * right_y - left_x * right_z + left_y * right_w + left_z * right_x,
        left_w * right_z + left_x * right_y - left_y * right_x + left_z * right_w,
        left_w * right_w - left_x * right_x - left_y * right_y - left_z * right_z,
    ]
}

/// The three axes a rotation turns the world's X/Y/Z into, in axis order.
///
/// The gizmo draws and measures in these when the space is the object's own or
/// one of the tool's frames.
pub fn basis_from_rotation(rotation: [f32; 4]) -> [[f32; 3]; 3] {
    [
        rotate_vector(rotation, AXES[0]),
        rotate_vector(rotation, AXES[1]),
        rotate_vector(rotation, AXES[2]),
    ]
}

// =============================================================================
// Element drags
// =============================================================================

/// The value one drag move produced, before it becomes transforms.
///
/// A translate or scale drag measures a distance along its axis, or across the
/// view for the cube that scales every axis, a rotate drag
/// an angle around it, and a plane drag two distances inside its plane. The
/// caller takes the measurement; turning it into transforms is this module's
/// job.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DragValue {
    /// A distance along the dragged axis, or across the view for the cube that
    /// scales every axis, in world units.
    Distance(f32),
    /// A turn around the dragged axis, in radians.
    Angle(f32),
    /// Two distances inside the dragged plane, along its first and second
    /// axes.
    Plane(f32, f32),
}

/// What one drag move shows beside the gizmo while it runs.
///
/// The values are the ones the drag wrote - the snapped distance, angle or
/// scale factor, in the drag's own basis - so the label follows the active
/// space and snapping.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DragReadout {
    /// One axis translated by `distance` world units.
    Translate {
        /// The dragged axis: 0 for x, 1 for y, 2 for z.
        axis: usize,
        /// The distance moved along it, in world units.
        distance: f32,
    },
    /// One translation plane moved by `first` along `first_axis` and
    /// `second` along `second_axis`.
    Plane {
        /// The plane's first axis.
        first_axis: usize,
        /// The plane's second axis.
        second_axis: usize,
        /// The distance along `first_axis`, in world units.
        first: f32,
        /// The distance along `second_axis`, in world units.
        second: f32,
    },
    /// One axis rotated by `degrees`.
    Rotate {
        /// The snapped turn around the dragged axis, in degrees.
        degrees: f32,
    },
    /// One axis, or every axis, scaled by `factor`.
    Scale {
        /// The snapped scale factor against the press: 1 leaves it unchanged.
        factor: f32,
    },
}

/// The axis letters the label spells, indexed by axis.
const AXIS_LETTERS: [&str; 3] = ["X", "Y", "Z"];

/// Returns the text a drag shows beside the gizmo: `X 1.25`,
/// `X 1.25  Y -0.50`, `45.0°` or `1.25×`.
pub fn format_drag_readout(readout: DragReadout) -> String {
    let axis_letter = |axis: usize| AXIS_LETTERS[axis.min(AXIS_LETTERS.len() - 1)];
    // A value that rounds to zero folds onto positive zero, so the label
    // never prints a minus before zero.
    let round_to_places = |number: f32, places: i32| {
        let decimal_factor = 10.0_f32.powi(places);
        let rounded_number = (number * decimal_factor).round() / decimal_factor;
        if rounded_number == 0.0 {
            0.0
        } else {
            rounded_number
        }
    };
    match readout {
        DragReadout::Translate { axis, distance } => {
            format!("{} {:.2}", axis_letter(axis), round_to_places(distance, 2))
        }
        DragReadout::Plane {
            first_axis,
            second_axis,
            first,
            second,
        } => format!(
            "{} {:.2}  {} {:.2}",
            axis_letter(first_axis),
            round_to_places(first, 2),
            axis_letter(second_axis),
            round_to_places(second, 2),
        ),
        DragReadout::Rotate { degrees } => {
            format!("{:.1}°", round_to_places(degrees, 1))
        }
        DragReadout::Scale { factor } => {
            format!("{:.2}×", round_to_places(factor, 2))
        }
    }
}

/// The world transform each element in `element_transforms` takes when one
/// drag move is applied.
///
/// `origin` is the selection's pivot, so a turn and a scale both happen around
/// it. `basis` is the frame the gizmo is drawn in, so a drag in a turned frame
/// produces the world displacement that frame implies.
/// `reference_handle_length` is the handle length in world units, which a scale
/// drag's distance is measured against - the same measure the entity drag
/// uses.
///
/// A scale never turns negative: the factor and the written scale both stop at
/// 0.01, so elements cannot cross the pivot into a mirror.
pub fn compute_element_moves(
    dragged_handle_kind: HandleKind,
    origin: [f32; 3],
    basis: [[f32; 3]; 3],
    reference_handle_length: f32,
    element_transforms: &[(u64, ElementTransform)],
    drag_value: DragValue,
) -> Vec<ElementMove> {
    match (dragged_handle_kind, drag_value) {
        (
            HandleKind::Axis {
                mode: GizmoMode::Translate,
                axis,
            },
            DragValue::Distance(distance),
        ) => {
            let translation_delta = scale(basis[axis], distance);
            element_transforms
                .iter()
                .map(|(element_id, transform)| ElementMove {
                    element_id: *element_id,
                    transform: ElementTransform {
                        translation: add(transform.translation, translation_delta),
                        ..*transform
                    },
                })
                .collect()
        }
        (
            HandleKind::Axis {
                mode: GizmoMode::Rotate,
                axis,
            },
            DragValue::Angle(radians),
        ) => {
            let turn_rotation = axis_angle_quaternion(basis[axis], radians);
            element_transforms
                .iter()
                .map(|(element_id, transform)| {
                    let pivot_offset = add(transform.translation, scale(origin, -1.0));
                    ElementMove {
                        element_id: *element_id,
                        transform: ElementTransform {
                            translation: add(origin, rotate_vector(turn_rotation, pivot_offset)),
                            rotation: quaternion_product(turn_rotation, transform.rotation),
                            scale: transform.scale,
                        },
                    }
                })
                .collect()
        }
        (
            HandleKind::Axis {
                mode: GizmoMode::Scale,
                axis,
            },
            DragValue::Distance(distance),
        ) => {
            let scale_factor = compute_scale_factor(distance, reference_handle_length);
            element_transforms
                .iter()
                .map(|(element_id, transform)| {
                    let pivot_offset = add(transform.translation, scale(origin, -1.0));
                    // The axis component of the offset grows with the factor;
                    // the other two keep the element where it was across the
                    // axis.
                    let offset_along_axis = dot(pivot_offset, basis[axis]);
                    let moved_offset = add(
                        pivot_offset,
                        scale(basis[axis], offset_along_axis * (scale_factor - 1.0)),
                    );
                    let mut moved_scale = transform.scale;
                    moved_scale[axis] = (moved_scale[axis] * scale_factor).max(0.01);
                    ElementMove {
                        element_id: *element_id,
                        transform: ElementTransform {
                            translation: add(origin, moved_offset),
                            rotation: transform.rotation,
                            scale: moved_scale,
                        },
                    }
                })
                .collect()
        }
        (HandleKind::AllAxesScale, DragValue::Distance(distance)) => {
            let scale_factor = compute_scale_factor(distance, reference_handle_length);
            element_transforms
                .iter()
                .map(|(element_id, transform)| ElementMove {
                    element_id: *element_id,
                    transform: ElementTransform {
                        translation: add(
                            origin,
                            scale(subtract(transform.translation, origin), scale_factor),
                        ),
                        rotation: transform.rotation,
                        scale: transform
                            .scale
                            .map(|axis_scale| (axis_scale * scale_factor).max(0.01)),
                    },
                })
                .collect()
        }
        (HandleKind::Plane { first, second }, DragValue::Plane(first_value, second_value)) => {
            let translation_delta = add(
                scale(basis[first], first_value),
                scale(basis[second], second_value),
            );
            element_transforms
                .iter()
                .map(|(element_id, transform)| ElementMove {
                    element_id: *element_id,
                    transform: ElementTransform {
                        translation: add(transform.translation, translation_delta),
                        ..*transform
                    },
                })
                .collect()
        }
        // A value that does not fit the handle type moves nothing: a plane
        // drag never reports a distance, and an axis drag never reports two.
        _ => Vec::new(),
    }
}

/// Returns the factor a scale drag of `drag_distance` applies: 1 at the press,
/// 2 after one handle length, and never below 0.01.
fn compute_scale_factor(drag_distance: f32, reference_handle_length: f32) -> f32 {
    (1.0 + drag_distance / reference_handle_length.max(1e-4)).max(0.01)
}

/// The point the gizmo sits on for a set of elements: the average of their
/// world translations, or `None` when the set is empty.
pub fn selection_pivot(translations: &[[f32; 3]]) -> Option<[f32; 3]> {
    if translations.is_empty() {
        return None;
    }
    let mut sum = [0.0f32; 3];
    for translation in translations {
        sum = add(sum, *translation);
    }
    Some(scale(sum, 1.0 / translations.len() as f32))
}

// =============================================================================
// Space
// =============================================================================

/// Returns the space the gizmo's space row moves to next.
///
/// The space row is the viewport toolbar row that picks what the axes mean:
/// World, Local, or one of the tool's own frames. The cycle is World, Local,
/// then each frame in the tool's own order, then World again. `tool_frame` is
/// the frame in force - `None` while one of the settings' two spaces is - and
/// `frame_count` is how many the active tool offers, so a tool with no frames
/// leaves World and Local cycling into each other.
pub fn next_space(
    space: GizmoSpace,
    tool_frame: Option<u8>,
    frame_count: usize,
) -> (GizmoSpace, Option<u8>) {
    match tool_frame {
        Some(index) if (index as usize) + 1 < frame_count => (space, Some(index + 1)),
        Some(_) => (GizmoSpace::World, None),
        None => match space {
            GizmoSpace::World => (GizmoSpace::Local, None),
            GizmoSpace::Local if frame_count > 0 => (GizmoSpace::Local, Some(0)),
            GizmoSpace::Local => (GizmoSpace::World, None),
        },
    }
}

/// Puts the gizmo back on the space `tool_name` was last on, and answers
/// whether that changed the state.
///
/// A tool that was never switched keeps the space that is in force: choosing a
/// tool is not a space change on its own. A remembered frame the arriving tool
/// no longer offers for this selection falls back to the remembered space, so
/// a tool whose frame list shrank cannot leave the gizmo in a frame it cannot
/// name.
pub fn restore_tool_space(
    gizmo_state: &mut GizmoState,
    space_choices: &crate::tools::ToolSpaceChoices,
    tool_name: Option<&str>,
    frame_count: usize,
) -> bool {
    let Some(space_choice) = tool_name.and_then(|tool_name| space_choices.find_choice(tool_name))
    else {
        return false;
    };
    let tool_frame = space_choice
        .tool_frame
        .filter(|frame_index| (*frame_index as usize) < frame_count);
    let changed =
        gizmo_state.settings.space != space_choice.space || gizmo_state.tool_frame != tool_frame;
    gizmo_state.settings.space = space_choice.space;
    gizmo_state.tool_frame = tool_frame;
    changed
}

// =============================================================================
// Plane drags, scale handles and guides
// =============================================================================

/// Returns `point`'s coordinates along a plane's two axes, measured from
/// `origin`.
///
/// A plane drag records both at the press and reads them again on every move,
/// so the object follows the cursor without jumping to it.
/// [`closest_distance_along_axis`] does the same for a single axis. The two
/// axes are the gizmo's basis vectors, so world and local space both work.
pub fn plane_coordinates(
    origin: [f32; 3],
    first_axis_direction: [f32; 3],
    second_axis_direction: [f32; 3],
    point: [f32; 3],
) -> (f32, f32) {
    let origin_to_point = subtract(point, origin);
    (
        dot(origin_to_point, first_axis_direction),
        dot(origin_to_point, second_axis_direction),
    )
}

/// Returns the handle length for each axis during a scale drag.
///
/// The dragged axis follows the object's scale against its scale at the press.
/// The other axes keep `reference_length`.
///
/// The ratio is clamped to the range from [`SCALE_HANDLE_MIN_RATIO`] to
/// [`SCALE_HANDLE_MAX_RATIO`], so a zero scale written by a command in the
/// middle of a drag gives the shortest handle. A scale of nearly zero at the
/// press, or a current scale that is not finite, gives no usable ratio. The
/// handle then keeps `reference_length` instead of becoming NaN geometry.
pub fn scale_handle_lengths(
    reference_length: f32,
    original_scale: [f32; 3],
    current_scale: [f32; 3],
    axis_index: usize,
) -> [f32; 3] {
    let mut handle_lengths = [reference_length; 3];
    if axis_index >= 3 {
        return handle_lengths;
    }
    let scale_ratio = if original_scale[axis_index].abs() > 1e-4 {
        current_scale[axis_index] / original_scale[axis_index]
    } else {
        1.0
    };
    let clamped_ratio = if scale_ratio.is_finite() {
        scale_ratio.clamp(SCALE_HANDLE_MIN_RATIO, SCALE_HANDLE_MAX_RATIO)
    } else {
        1.0
    };
    handle_lengths[axis_index] = reference_length * clamped_ratio;
    handle_lengths
}

/// Returns the two ends of the guide line a single-axis drag draws: `span`
/// long on both sides of `origin`, along `axis`.
pub fn build_axis_guide(origin: [f32; 3], axis: [f32; 3], span: f32) -> ([f32; 3], [f32; 3]) {
    let axis = normalize(axis).unwrap_or(AXES[0]);
    (
        subtract(origin, scale(axis, span)),
        add(origin, scale(axis, span)),
    )
}

/// The most dashes [`build_dotted_segments`] builds for one line.
pub const MAX_DASH_COUNT: usize = 96;

/// Builds the dashes of a dotted line from `start` to `end`.
///
/// The dashes start at equal distances along the line. Each one is
/// `dash_length` long except the last, which has no gap after it and runs to
/// `end` exactly.
///
/// The caller derives the dash length from the camera distance, so the dots
/// look the same on screen at any zoom. A very long line gets
/// [`MAX_DASH_COUNT`] dashes instead of thousands. They still cover the whole
/// line, so the gaps and the last dash grow with its length.
pub fn build_dotted_segments(
    start: [f32; 3],
    end: [f32; 3],
    dash_length: f32,
) -> Vec<([f32; 3], [f32; 3])> {
    let line_length = distance(start, end);
    if line_length <= 1e-5 || dash_length <= 1e-5 {
        return Vec::new();
    }
    let dash_period = dash_length * 2.0;
    let dash_count = ((line_length / dash_period).ceil() as usize).clamp(1, MAX_DASH_COUNT);
    let direction = scale(subtract(end, start), 1.0 / line_length);
    let mut segments = Vec::with_capacity(dash_count);
    for dash_index in 0..dash_count {
        let dash_start_distance = line_length * dash_index as f32 / dash_count as f32;
        // The last dash reaches the end exactly, so the line always shows
        // where the pivot is now, whatever the dash count rounds to.
        let dash_end_distance = if dash_index + 1 == dash_count {
            line_length
        } else {
            (dash_start_distance + dash_length).min(line_length)
        };
        segments.push((
            add(start, scale(direction, dash_start_distance)),
            add(start, scale(direction, dash_end_distance)),
        ));
    }
    segments
}

// =============================================================================
// Picking
// =============================================================================

/// How far, in physical pixels, the hover and press tests reach past a drawn
/// handle.
///
/// One padding shared by the transform gizmo's handles and a tool's element
/// handles: the drawn geometry keeps its size, and only the pick test grows.
pub const HANDLE_HIT_PADDING_PIXELS: f32 = 4.0;

/// Returns the world-space radius the hover and press tests use around a
/// gizmo handle: `radius_fraction` of `handle_length`, floored so the radius
/// never collapses, plus [`HANDLE_HIT_PADDING_PIXELS`] converted at the
/// handle's depth with `world_per_pixel`.
pub fn hit_radius(handle_length: f32, radius_fraction: f32, world_per_pixel: f32) -> f32 {
    (handle_length * radius_fraction).max(1e-4)
        + HANDLE_HIT_PADDING_PIXELS * world_per_pixel.max(0.0)
}

/// Returns the handle under a cursor ray: the nearest one whose line passes
/// within `pick_radius` world units of the ray, or whose triangle the ray
/// enters or passes that close to an edge. `None` when the ray touches no
/// handle.
///
/// The test runs on the geometry the frame draws, the same numbers the
/// renderer turns into pixels, so the highlight cannot disagree with what is
/// on screen. `pick_radius` carries the pixel padding, so a widened handle
/// still wins over one further along the ray. The scale tool's centre cube is
/// the exception: it wins wherever the ray enters it with no other triangle in
/// front, because the axis lines start inside it.
pub fn hit_test(
    geometry: &GizmoGeometry,
    ray_origin: [f32; 3],
    ray_direction: [f32; 3],
    pick_radius: f32,
) -> Option<u32> {
    // Step 1: the centre cube, when it is the first triangle the ray enters.
    let first_entered_handle_id = geometry
        .triangles
        .iter()
        .filter_map(|(corners, _, handle_id)| {
            ray_triangle_intersection(ray_origin, ray_direction, *corners)
                .map(|distance_along_ray| (distance_along_ray, *handle_id))
        })
        .min_by(|left, right| left.0.total_cmp(&right.0))
        .map(|(_, handle_id)| handle_id);
    if first_entered_handle_id == Some(ALL_AXES_SCALE_HANDLE_ID) {
        return first_entered_handle_id;
    }
    let mut nearest_hit: Option<(f32, u32)> = None;
    let mut keep_if_nearer = |distance_along_ray: f32, handle_id: u32| {
        let is_nearer = match nearest_hit {
            None => true,
            Some((current_distance, _)) => distance_along_ray < current_distance,
        };
        if is_nearer {
            nearest_hit = Some((distance_along_ray, handle_id));
        }
    };
    // Step 2: the handle lines, within the pick radius of the ray.
    for (start, end, _, handle_id) in &geometry.lines {
        if let Some((distance_along_ray, distance_from_ray)) =
            ray_segment_distances(ray_origin, ray_direction, *start, *end)
        {
            if distance_from_ray <= pick_radius {
                keep_if_nearer(distance_along_ray, *handle_id);
            }
        }
    }
    // Step 3: the handle triangles: the ray enters one, or passes within the
    // pick radius of one of its edges.
    for (corners, _, handle_id) in &geometry.triangles {
        if let Some(distance_along_ray) =
            ray_triangle_intersection(ray_origin, ray_direction, *corners)
        {
            keep_if_nearer(distance_along_ray, *handle_id);
            continue;
        }
        for edge_index in 0..3 {
            if let Some((distance_along_ray, distance_from_ray)) = ray_segment_distances(
                ray_origin,
                ray_direction,
                corners[edge_index],
                corners[(edge_index + 1) % 3],
            ) {
                if distance_from_ray <= pick_radius {
                    keep_if_nearer(distance_along_ray, *handle_id);
                }
            }
        }
    }
    nearest_hit.map(|(_, handle_id)| handle_id)
}

/// Returns how far along the ray, and how far away from it, the ray comes
/// closest to the segment `start..end`.
///
/// A closest point behind the ray's origin is clamped to the origin, and one
/// past an end of the segment is clamped to that end. Each is clamped on its
/// own, and a ray parallel to the segment is measured from the ray's origin.
/// In those cases the returned distance can be larger than the real one.
/// `None` for a zero-length ray direction, or for a zero-length segment that
/// lies behind the origin.
fn ray_segment_distances(
    ray_origin: [f32; 3],
    ray_direction: [f32; 3],
    start: [f32; 3],
    end: [f32; 3],
) -> Option<(f32, f32)> {
    let ray_direction = normalize(ray_direction)?;
    let segment_vector = subtract(end, start);
    let segment_length = dot(segment_vector, segment_vector).sqrt();
    if segment_length <= 1e-6 {
        let distance_along_ray = dot(subtract(start, ray_origin), ray_direction);
        if distance_along_ray < 0.0 {
            return None;
        }
        let ray_point = add(ray_origin, scale(ray_direction, distance_along_ray));
        return Some((distance_along_ray, distance(ray_point, start)));
    }
    let segment_direction = scale(segment_vector, 1.0 / segment_length);
    let ray_origin_offset = subtract(ray_origin, start);
    let ray_direction_length_squared = dot(ray_direction, ray_direction);
    let ray_direction_dot_segment_direction = dot(ray_direction, segment_direction);
    let segment_direction_length_squared = dot(segment_direction, segment_direction);
    let ray_direction_dot_origin_offset = dot(ray_direction, ray_origin_offset);
    let segment_direction_dot_origin_offset = dot(segment_direction, ray_origin_offset);
    let denominator = ray_direction_length_squared * segment_direction_length_squared
        - ray_direction_dot_segment_direction * ray_direction_dot_segment_direction;
    let (distance_along_ray, distance_along_segment) = if denominator.abs() < 1e-6 {
        // Parallel: measure from the ray's own origin.
        (
            0.0f32,
            (segment_direction_dot_origin_offset / segment_direction_length_squared)
                .clamp(0.0, segment_length),
        )
    } else {
        let unclamped_ray_distance = (ray_direction_dot_segment_direction
            * segment_direction_dot_origin_offset
            - segment_direction_length_squared * ray_direction_dot_origin_offset)
            / denominator;
        let unclamped_segment_distance = (ray_direction_length_squared
            * segment_direction_dot_origin_offset
            - ray_direction_dot_segment_direction * ray_direction_dot_origin_offset)
            / denominator;
        (
            unclamped_ray_distance.max(0.0),
            unclamped_segment_distance.clamp(0.0, segment_length),
        )
    };
    let ray_point = add(ray_origin, scale(ray_direction, distance_along_ray));
    let segment_point = add(start, scale(segment_direction, distance_along_segment));
    Some((distance_along_ray, distance(ray_point, segment_point)))
}

/// Returns how far along the ray it hits the triangle `corners`, using the
/// Möller-Trumbore test. `None` for a miss, or for a triangle behind the ray's
/// origin.
pub fn ray_triangle_intersection(
    ray_origin: [f32; 3],
    ray_direction: [f32; 3],
    corners: [[f32; 3]; 3],
) -> Option<f32> {
    let ray_direction = normalize(ray_direction)?;
    let first_edge = subtract(corners[1], corners[0]);
    let second_edge = subtract(corners[2], corners[0]);
    let ray_cross_second_edge = cross(ray_direction, second_edge);
    let determinant = dot(first_edge, ray_cross_second_edge);
    if determinant.abs() < 1e-7 {
        return None;
    }
    let inverse_determinant = 1.0 / determinant;
    let first_corner_to_ray_origin = subtract(ray_origin, corners[0]);
    let second_corner_weight =
        dot(first_corner_to_ray_origin, ray_cross_second_edge) * inverse_determinant;
    if !(0.0..=1.0).contains(&second_corner_weight) {
        return None;
    }
    let corner_offset_cross_first_edge = cross(first_corner_to_ray_origin, first_edge);
    let third_corner_weight =
        dot(ray_direction, corner_offset_cross_first_edge) * inverse_determinant;
    if third_corner_weight < 0.0 || second_corner_weight + third_corner_weight > 1.0 {
        return None;
    }
    let distance_along_ray = dot(second_edge, corner_offset_cross_first_edge) * inverse_determinant;
    (distance_along_ray > 1e-4).then_some(distance_along_ray)
}

// =============================================================================
// Small vector helpers
// =============================================================================

/// Two unit vectors spanning the plane whose normal is `normal`.
pub fn plane_axes(normal: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let normal = normalize(normal).unwrap_or([0.0, 1.0, 0.0]);
    let reference_axis = if normal[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let first_axis_direction = normalize(cross(reference_axis, normal)).unwrap_or([1.0, 0.0, 0.0]);
    let second_axis_direction = cross(normal, first_axis_direction);
    (first_axis_direction, second_axis_direction)
}

/// `left + right`, per component.
pub fn add(left: [f32; 3], right: [f32; 3]) -> [f32; 3] {
    [left[0] + right[0], left[1] + right[1], left[2] + right[2]]
}

/// `left - right`, per component.
pub fn subtract(left: [f32; 3], right: [f32; 3]) -> [f32; 3] {
    [left[0] - right[0], left[1] - right[1], left[2] - right[2]]
}

/// `vector * factor`.
pub fn scale(vector: [f32; 3], factor: f32) -> [f32; 3] {
    [vector[0] * factor, vector[1] * factor, vector[2] * factor]
}

/// The dot product.
pub fn dot(left: [f32; 3], right: [f32; 3]) -> f32 {
    left[0] * right[0] + left[1] * right[1] + left[2] * right[2]
}

/// The cross product.
pub fn cross(left: [f32; 3], right: [f32; 3]) -> [f32; 3] {
    [
        left[1] * right[2] - left[2] * right[1],
        left[2] * right[0] - left[0] * right[2],
        left[0] * right[1] - left[1] * right[0],
    ]
}

/// `vector` scaled to unit length; `None` for a zero-length vector.
pub fn normalize(vector: [f32; 3]) -> Option<[f32; 3]> {
    let length = (vector[0] * vector[0] + vector[1] * vector[1] + vector[2] * vector[2]).sqrt();
    if length <= f32::EPSILON {
        return None;
    }
    Some([vector[0] / length, vector[1] / length, vector[2] / length])
}

/// The distance between two points.
pub fn distance(left: [f32; 3], right: [f32; 3]) -> f32 {
    let delta = subtract(left, right);
    dot(delta, delta).sqrt()
}

// =============================================================================
// Released drags
// =============================================================================

/// Returns the edits a released drag records, as `(index, value)` pairs in
/// array order.
///
/// `pressed_values` is the field's value at the press and `released_values` is
/// the value the drag wrote. `None` when the two are equal, because a click
/// that moved nothing is not an undo step.
///
/// Any length works, so the transform's arrays are covered too: `translation`
/// and `scale` hold 3 values and `rotation` holds 4.
pub fn collect_released_drag_edits(
    pressed_values: &[f32],
    released_values: &[f32],
) -> Option<Vec<(usize, f32)>> {
    if pressed_values == released_values {
        return None;
    }
    Some(
        released_values
            .iter()
            .enumerate()
            .map(|(index, value)| (index, *value))
            .collect(),
    )
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The handles of each mode are distinguishable and sit on their own axis.
    #[test]
    fn every_mode_builds_its_handles() {
        let origin = [1.0, 2.0, 3.0];
        let geometry = build_geometry(GizmoMode::Translate, origin, AXES, 2.0);
        assert_eq!(geometry.lines.len(), 3);
        assert!(!geometry.triangles.is_empty());
        for (axis_index, (start, end, _, handle_id)) in geometry.lines.iter().enumerate() {
            assert_eq!(*start, origin);
            assert_eq!(*handle_id, axis_handle_id(GizmoMode::Translate, axis_index));
            assert!((distance(*end, add(origin, scale(AXES[axis_index], 2.0)))).abs() < 1e-5);
        }
        let ring_geometry = build_geometry(GizmoMode::Rotate, origin, AXES, 1.0);
        assert_eq!(
            ring_geometry
                .lines
                .iter()
                .filter(|(_, _, _, handle_id)| *handle_id == 11)
                .count(),
            48,
            "the X ring's segments all carry its handle"
        );
        assert!(
            ring_geometry.triangles.is_empty(),
            "rings carry no triangles"
        );
        let cube_geometry = build_geometry(GizmoMode::Scale, origin, AXES, 1.0);
        assert!(!cube_geometry.triangles.is_empty(), "scale has cube heads");

        // A pick's handle names its mode and axis.
        assert_eq!(handle_axis(2), Some((GizmoMode::Translate, 1)));
        assert_eq!(handle_axis(13), Some((GizmoMode::Rotate, 2)));
        assert_eq!(handle_axis(21), Some((GizmoMode::Scale, 0)));
        assert_eq!(handle_axis(0), None);
        assert_eq!(handle_axis(99), None);
    }

    /// Snapping rounds to the step and a missing step leaves the value.
    #[test]
    fn snapping_rounds_to_the_step() {
        assert_eq!(snap_to_step(0.74, 0.5), 0.5);
        assert_eq!(snap_to_step(0.9, 0.5), 1.0);
        assert_eq!(snap_to_step(-0.74, 0.5), -0.5);
        assert_eq!(snap_to_step(7.3, 0.0), 7.3);
        assert_eq!(snap_to_step(16.0, 15.0), 15.0);
    }

    /// The closest point on an axis to a ray is where the drag reads its
    /// position from.
    #[test]
    fn the_axis_follows_the_cursor_ray() {
        // Straight down through x = 3: the closest point on X is 3.
        let distance_along_axis = closest_distance_along_axis(
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [3.0, 10.0, 0.0],
            [0.0, -1.0, 0.0],
        )
        .expect("not parallel");
        assert!(
            (distance_along_axis - 3.0).abs() < 1e-4,
            "t = {distance_along_axis}"
        );
        // A ray parallel to the axis has no closest point.
        assert!(closest_distance_along_axis(
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 5.0, 0.0],
            [1.0, 0.0, 0.0],
        )
        .is_none());
    }

    /// The rotation plane answers with the angle around the ring's axis.
    #[test]
    fn the_ring_angle_reads_the_plane() {
        // `plane_axes` gives the Y ring a basis that starts at +Z, so the +Z
        // point is angle zero and +X is a quarter turn later. The basis decides
        // the sign of that quarter turn; only its size is checked here.
        let axis = [0.0, 1.0, 0.0];
        let start_angle = plane_angle([0.0, 0.0, 0.0], axis, [0.0, 0.0, 1.0]);
        assert!(start_angle.abs() < 1e-4, "start = {start_angle}");
        let quarter_angle = plane_angle([0.0, 0.0, 0.0], axis, [1.0, 0.0, 0.0]);
        assert!(
            (quarter_angle.abs() - std::f32::consts::FRAC_PI_2).abs() < 1e-4,
            "quarter = {quarter_angle}"
        );
        // Crossing the seam keeps turning the short way.
        assert!((wrap_angle(350.0_f32.to_radians()) + 10.0_f32.to_radians()).abs() < 1e-4);
        // A ray straight down hits the horizontal plane; a parallel one does
        // not.
        assert!(ray_plane_point(
            [0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [4.0, 9.0, 5.0],
            [0.0, -1.0, 0.0]
        )
        .is_some());
        assert!(ray_plane_point(
            [0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [4.0, 9.0, 5.0],
            [1.0, 0.0, 0.0]
        )
        .is_none());
    }

    /// A local gizmo's axes are the entity's own, rotated.
    #[test]
    fn local_axes_follow_the_entities_rotation() {
        // 180 degrees around Y: the entity's X points along -X.
        let rotated = rotate_vector([0.0, 1.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        assert!((rotated[0] + 1.0).abs() < 1e-4, "rotated = {rotated:?}");
        // The identity leaves the axes alone.
        assert_eq!(
            rotate_vector([0.0, 0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
            [0.0, 1.0, 0.0]
        );
        // A quarter turn around Y, built from the angle: X goes to -Z.
        let quarter_turn = axis_angle_quaternion([0.0, 1.0, 0.0], std::f32::consts::FRAC_PI_2);
        let turned_vector = rotate_vector(quarter_turn, [1.0, 0.0, 0.0]);
        assert!(
            turned_vector[2] + 1.0 < 1e-4 && turned_vector[2] + 1.0 > -1e-4,
            "turned = {turned_vector:?}"
        );
        // A zero axis is the identity, not a NaN.
        let identity_quaternion = axis_angle_quaternion([0.0; 3], 1.0);
        assert_eq!(identity_quaternion, [0.0, 0.0, 0.0, 1.0]);
    }

    /// The translation tool carries one square per axis pair, and its handle
    /// ids name the pair.
    #[test]
    fn the_translation_tool_builds_three_plane_squares() {
        let origin = [0.0, 0.0, 0.0];
        let length = 2.0;
        let geometry = build_geometry(GizmoMode::Translate, origin, AXES, length);
        // Three axes plus three planes, two triangles per plane.
        let plane_handle_ids: Vec<u32> = (4..=6).collect();
        for handle_id in plane_handle_ids {
            let triangle_count = geometry
                .triangles
                .iter()
                .filter(|(_, _, id)| *id == handle_id)
                .count();
            assert_eq!(triangle_count, 2, "plane {handle_id} is one square");
        }
        // The XY square sits at the offset along +X and +Y.
        let expected_offset = length * PLANE_OFFSET;
        let xy_triangle = geometry
            .triangles
            .iter()
            .find(|(_, _, id)| *id == plane_handle_id(0, 1))
            .expect("the XY square exists");
        // The first triangle's corners 0 and 2 are the square's diagonal.
        let center = [
            (xy_triangle.0[0][0] + xy_triangle.0[2][0]) * 0.5,
            (xy_triangle.0[0][1] + xy_triangle.0[2][1]) * 0.5,
            (xy_triangle.0[0][2] + xy_triangle.0[2][2]) * 0.5,
        ];
        assert!(center[0] > 0.0 && center[1] > 0.0, "center {center:?}");
        assert!(
            (center[0] - expected_offset).abs() < 1e-4
                && (center[1] - expected_offset).abs() < 1e-4,
            "center {center:?}"
        );
        assert!(center[2].abs() < 1e-5, "the XY square stays at z = 0");
        // The plane handles resolve back to their axis pairs.
        assert_eq!(
            handle_kind(plane_handle_id(1, 2)),
            Some(HandleKind::Plane {
                first: 1,
                second: 2
            })
        );
        assert_eq!(handle_kind(4).and_then(HandleKind::axis), None);
        assert_eq!(
            handle_kind(2).and_then(HandleKind::axis),
            Some((GizmoMode::Translate, 1))
        );
    }

    /// The element band and the gizmo's own ids never overlap, in either
    /// direction: a picked id can only mean one thing.
    #[test]
    fn element_handles_and_gizmo_handles_never_overlap() {
        for handle_id in [1_u32, 2, 3, 4, 5, 6, 11, 12, 13, 21, 22, 23] {
            assert!(
                handle_kind(handle_id).is_some(),
                "{handle_id} is a gizmo handle"
            );
            assert_eq!(
                element_handle_slot(handle_id),
                None,
                "{handle_id} must not read as an element handle"
            );
        }
        for element_index in [0_u32, 1, 41, ELEMENT_HANDLE_LIMIT - 1] {
            let handle_id = element_handle_id(element_index);
            assert_eq!(element_handle_slot(handle_id), Some(element_index as usize));
            assert_eq!(
                handle_kind(handle_id),
                None,
                "{handle_id} must not read as a gizmo handle"
            );
        }
        assert_eq!(element_handle_slot(ELEMENT_HANDLE_BASE - 1), None);
        assert_eq!(
            element_handle_slot(ELEMENT_HANDLE_BASE + ELEMENT_HANDLE_LIMIT),
            None
        );
    }

    /// The frame's map answers the handles it handed out and nothing else.
    #[test]
    fn the_element_map_answers_its_own_handles() {
        let mut world = pill_engine::World::default();
        let first_entity = world.create_entity().build().expect("entity builds");
        let second_entity = world.create_entity().build().expect("entity builds");
        let mut element_handle_map = ElementHandleMap::new();
        assert!(element_handle_map.is_empty());
        let first_handle_id = element_handle_map.push(ElementHandleTarget {
            entity: first_entity,
            element_id: 4,
            kind_name: "point".to_string(),
        });
        let second_handle_id = element_handle_map.push(ElementHandleTarget {
            entity: second_entity,
            element_id: 9,
            kind_name: "roll".to_string(),
        });
        assert_eq!(first_handle_id, ELEMENT_HANDLE_BASE);
        assert_eq!(second_handle_id, ELEMENT_HANDLE_BASE + 1);
        assert_eq!(element_handle_map.len(), 2);
        assert_eq!(
            element_handle_map
                .target(first_handle_id)
                .map(|target| (target.entity, target.element_id)),
            Some((first_entity, 4))
        );
        assert_eq!(
            element_handle_map
                .target(second_handle_id)
                .map(|target| target.kind_name.as_str()),
            Some("roll")
        );
        assert_eq!(
            element_handle_map.target(7),
            None,
            "a gizmo id is not an element handle"
        );
        assert_eq!(
            element_handle_map.target(second_handle_id + 1),
            None,
            "a slot past the frame's report is empty"
        );
    }

    /// A hovered handle brightens, and a handle being dragged dims below its
    /// normal colour.
    #[test]
    fn handle_states_brighten_then_dim() {
        let base_color = AXIS_COLORS[0];
        let hovered_states = HandleStates {
            hovered_handle_id: Some(1),
            active_handle_id: None,
        };
        let hovered_color = style_handle_color(base_color, 1, hovered_states);
        assert!(
            hovered_color[0] > base_color[0]
                || hovered_color[1] > base_color[1]
                || hovered_color[2] > base_color[2]
        );
        let active_states = HandleStates {
            hovered_handle_id: Some(1),
            active_handle_id: Some(1),
        };
        let dragging_color = style_handle_color(base_color, 1, active_states);
        assert!(
            dragging_color[0] < base_color[0],
            "the active handle dims: {dragging_color:?}"
        );
        assert!(
            dragging_color[0] < hovered_color[0],
            "active is dimmer than hovered: {dragging_color:?} vs {hovered_color:?}"
        );
        // Other handles keep their normal look.
        assert_eq!(
            style_handle_color(base_color, 2, hovered_states),
            base_color
        );
        // A plane handle takes the colour of the axis it leaves out,
        // translucent: XY is blue, XZ green and YZ red.
        for (first_axis, second_axis, facing_axis) in [(0, 1, 2), (0, 2, 1), (1, 2, 0)] {
            let plane_square_color = plane_color(first_axis, second_axis);
            assert!(plane_square_color[3] < 1.0, "plane squares are translucent");
            assert_eq!(
                plane_square_color[..3],
                AXIS_COLORS[facing_axis][..3],
                "the square of axes {first_axis} and {second_axis}"
            );
            assert_eq!(
                plane_color(second_axis, first_axis),
                plane_square_color,
                "the pair's order does not matter"
            );
        }
    }

    /// A scale handle follows the scale factor, clamped at both ends.
    #[test]
    fn scale_handles_follow_the_scale_factor() {
        let reference_length = 2.0;
        let original_scale = [1.0, 1.0, 1.0];
        let grown = scale_handle_lengths(reference_length, original_scale, [2.0, 1.0, 1.0], 0);
        assert!((grown[0] - 4.0).abs() < 1e-5, "grown {grown:?}");
        assert!((grown[1] - reference_length).abs() < 1e-5, "others stay");
        let shrunk = scale_handle_lengths(reference_length, original_scale, [0.5, 1.0, 1.0], 0);
        assert!((shrunk[0] - 1.0).abs() < 1e-5, "shrunk {shrunk:?}");
        // The clamps hold against extreme and degenerate scales.
        let huge = scale_handle_lengths(reference_length, original_scale, [1000.0, 1.0, 1.0], 0);
        assert!((huge[0] - reference_length * SCALE_HANDLE_MAX_RATIO).abs() < 1e-5);
        let tiny = scale_handle_lengths(reference_length, original_scale, [0.0001, 1.0, 1.0], 0);
        assert!((tiny[0] - reference_length * SCALE_HANDLE_MIN_RATIO).abs() < 1e-5);
        let zero_original =
            scale_handle_lengths(reference_length, [0.0, 1.0, 1.0], [1.0, 1.0, 1.0], 0);
        assert!((zero_original[0] - reference_length).abs() < 1e-5);
        let not_finite =
            scale_handle_lengths(reference_length, original_scale, [f32::NAN, 1.0, 1.0], 0);
        assert!((not_finite[0] - reference_length).abs() < 1e-5);
    }

    /// The guides: a symmetric axis line and evenly spaced dashes.
    #[test]
    fn guides_span_both_directions_and_dash_evenly() {
        let (start, end) = build_axis_guide([1.0, 0.0, 0.0], AXES[1], 5.0);
        assert_eq!(start, [1.0, -5.0, 0.0]);
        assert_eq!(end, [1.0, 5.0, 0.0]);
        let dashes = build_dotted_segments([0.0, 0.0, 0.0], [10.0, 0.0, 0.0], 1.0);
        assert_eq!(dashes.len(), 5, "dash and gap are equal: {dashes:?}");
        assert_eq!(dashes[0].0, [0.0, 0.0, 0.0]);
        assert_eq!(dashes.last().expect("a dash").1, [10.0, 0.0, 0.0]);
        for (from, to) in &dashes[..dashes.len() - 1] {
            assert!((distance(*from, *to) - 1.0).abs() < 1e-4, "dash length");
        }
        // The last dash also fills the space a gap would take. Below the dash
        // limit that makes it at most twice `dash_length` long.
        let last_dash = dashes.last().expect("a dash");
        let last_length = distance(last_dash.0, last_dash.1);
        assert!(
            (1.0..=2.0 + 1e-4).contains(&last_length),
            "last dash {last_length}"
        );
        // A very long line is capped rather than building thousands of dashes.
        let capped_dashes = build_dotted_segments([0.0, 0.0, 0.0], [10_000.0, 0.0, 0.0], 0.01);
        assert_eq!(capped_dashes.len(), MAX_DASH_COUNT);
        assert!(build_dotted_segments([0.0; 3], [0.0; 3], 1.0).is_empty());
    }

    /// The hover test agrees with the geometry: lines within the radius and
    /// triangles on the ray both answer their handle.
    #[test]
    fn hit_testing_finds_lines_planes_and_nothing() {
        let origin = [0.0, 0.0, 0.0];
        let geometry = build_geometry(GizmoMode::Translate, origin, AXES, 2.0);
        // A ray from above, aimed at the middle of the X axis handle.
        let hit_handle_id = hit_test(&geometry, [1.0, 5.0, 0.0], [0.0, -1.0, 0.0], 0.05);
        assert_eq!(hit_handle_id, Some(axis_handle_id(GizmoMode::Translate, 0)));
        // Straight down through the XY square, away from any line.
        let plane_offset = 2.0 * PLANE_OFFSET;
        let plane_hit_handle_id = hit_test(
            &geometry,
            [plane_offset, plane_offset, 5.0],
            [0.0, 0.0, -1.0],
            0.02,
        );
        assert_eq!(
            plane_hit_handle_id,
            Some(plane_handle_id(0, 1)),
            "the XY square answers"
        );
        // A ray into empty space finds nothing.
        let missed_handle_id = hit_test(&geometry, [10.0, 10.0, 10.0], [0.0, 1.0, 0.0], 0.05);
        assert_eq!(missed_handle_id, None);
    }

    /// A triangle answers a ray that passes within the pick radius of one of
    /// its edges, so a wide handle's square can be grabbed just outside its
    /// drawn border.
    #[test]
    fn a_widened_hit_box_reaches_beside_a_plane_square() {
        let square = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let geometry = GizmoGeometry {
            lines: Vec::new(),
            triangles: vec![(square, [1.0, 1.0, 1.0, 1.0], plane_handle_id(0, 1))],
        };
        // A ray straight down passes 0.028 world units outside the
        // hypotenuse.
        let ray_origin = [0.52, 0.52, 1.0];
        let ray_direction = [0.0, 0.0, -1.0];
        assert_eq!(
            hit_test(&geometry, ray_origin, ray_direction, 0.05),
            Some(plane_handle_id(0, 1)),
            "the square answers inside the pick radius of its edge"
        );
        assert_eq!(
            hit_test(&geometry, ray_origin, ray_direction, 0.02),
            None,
            "the square ignores a ray outside the pick radius"
        );
    }

    /// The pick radius the runner passes is the editor setting's fraction of the
    /// handle length plus the shared pixel padding converted at the handle's
    /// depth.
    #[test]
    fn the_hit_radius_widens_a_handle_by_the_shared_pixel_padding() {
        let geometry = build_geometry(GizmoMode::Translate, [0.0; 3], AXES, 2.0);
        let world_per_pixel = 0.01;
        let pick_radius = hit_radius(2.0, 0.07, world_per_pixel);
        let base_radius = 2.0 * 0.07;
        let offset_inside_padding =
            base_radius + HANDLE_HIT_PADDING_PIXELS * world_per_pixel - 0.005;
        assert_eq!(
            hit_test(
                &geometry,
                [1.0, 5.0, offset_inside_padding],
                [0.0, -1.0, 0.0],
                pick_radius
            ),
            Some(axis_handle_id(GizmoMode::Translate, 0)),
            "the padded radius reaches past the base radius"
        );
        let offset_outside_padding =
            base_radius + HANDLE_HIT_PADDING_PIXELS * world_per_pixel + 0.005;
        assert_eq!(
            hit_test(
                &geometry,
                [1.0, 5.0, offset_outside_padding],
                [0.0, -1.0, 0.0],
                pick_radius
            ),
            None,
            "the padding stops at the shared pixel count"
        );
    }

    /// Where two widened handles overlap, the nearer one along the ray wins.
    #[test]
    fn a_widened_hit_box_loses_to_a_nearer_handle() {
        let geometry = GizmoGeometry {
            lines: vec![
                ([0.0, 0.0, 5.0], [1.0, 0.0, 5.0], [1.0; 4], 21),
                ([0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [1.0; 4], 22),
            ],
            triangles: Vec::new(),
        };
        // A ray straight down -Z passes 0.06 world units from both lines: the
        // nearer line at z=5 answers ahead of the one at z=1.
        let ray_origin = [0.5, 0.06, 10.0];
        let ray_direction = [0.0, 0.0, -1.0];
        assert_eq!(
            hit_test(&geometry, ray_origin, ray_direction, 0.1),
            Some(21),
            "the nearer widened handle wins"
        );
        assert_eq!(
            hit_test(&geometry, ray_origin, ray_direction, 0.05),
            None,
            "neither handle is inside a narrow radius"
        );
    }

    /// The drag readout spells each measured value the way its label shows
    /// it: axis and two decimals for a move, two components for a plane, one
    /// decimal and a degree mark for a turn, two decimals and a times mark
    /// for a scale.
    #[test]
    fn the_drag_readout_text_names_the_value_and_its_axis() {
        assert_eq!(
            format_drag_readout(DragReadout::Translate {
                axis: 0,
                distance: 1.25,
            }),
            "X 1.25"
        );
        assert_eq!(
            format_drag_readout(DragReadout::Translate {
                axis: 1,
                distance: -0.5,
            }),
            "Y -0.50"
        );
        assert_eq!(
            format_drag_readout(DragReadout::Plane {
                first_axis: 0,
                second_axis: 2,
                first: 1.25,
                second: -0.5,
            }),
            "X 1.25  Z -0.50"
        );
        assert_eq!(
            format_drag_readout(DragReadout::Rotate { degrees: 45.0 }),
            "45.0°"
        );
        assert_eq!(
            format_drag_readout(DragReadout::Rotate { degrees: -30.04 }),
            "-30.0°"
        );
        assert_eq!(
            format_drag_readout(DragReadout::Scale { factor: 1.25 }),
            "1.25×"
        );
        assert_eq!(
            format_drag_readout(DragReadout::Scale { factor: 0.5 }),
            "0.50×"
        );
    }

    /// Near-zero values read as zero without a minus, and a value that rounds
    /// up prints the carried digit.
    #[test]
    fn the_drag_readout_text_rounds_and_folds_negative_zero() {
        assert_eq!(
            format_drag_readout(DragReadout::Translate {
                axis: 2,
                distance: -0.001,
            }),
            "Z 0.00"
        );
        assert_eq!(
            format_drag_readout(DragReadout::Rotate { degrees: -0.01 }),
            "0.0°"
        );
        assert_eq!(
            format_drag_readout(DragReadout::Translate {
                axis: 0,
                distance: 1.256,
            }),
            "X 1.26"
        );
        assert_eq!(
            format_drag_readout(DragReadout::Scale { factor: 1.006 }),
            "1.01×"
        );
    }

    /// A released drag records one step, and only when it moved.
    ///
    /// The press's value on its own is not an undo entry.
    #[test]
    fn a_release_records_one_step_only_when_it_moved() {
        let pressed_values = [1.0, 2.0, 3.0];
        assert_eq!(
            collect_released_drag_edits(&pressed_values, &pressed_values),
            None
        );
        let released_values = [1.0, 2.0, 4.5];
        assert_eq!(
            collect_released_drag_edits(&pressed_values, &released_values),
            Some(vec![(0, 1.0), (1, 2.0), (2, 4.5)]),
            "every element of the field is written, in array order"
        );
        // A rotation is four wide; the same rule covers it.
        let released_rotation = [0.0, 0.0, 0.0, 1.0];
        assert_eq!(
            collect_released_drag_edits(&[0.0; 4], &released_rotation).map(|edits| edits.len()),
            Some(4)
        );
    }

    /// Every row of the field table reads, writes and round-trips.
    ///
    /// A value of the wrong kind is refused and leaves the field alone, and the
    /// Inspector's entry uses the same table in the same order.
    #[test]
    fn every_resource_field_reads_writes_and_round_trips() {
        let resource_entry = crate::resources::EDITABLE_RESOURCES
            .iter()
            .find(|entry| entry.name == RESOURCE_NAME)
            .expect("the gizmo settings are an editable resource");
        let inspector_field_names: Vec<&str> =
            resource_entry.fields.iter().map(|row| row.name).collect();
        let table_field_names: Vec<&str> = RESOURCE_FIELDS.iter().map(|row| row.name).collect();
        assert_eq!(
            inspector_field_names, table_field_names,
            "the Inspector offers the table's fields in order"
        );

        for field_row in RESOURCE_FIELDS {
            let mut gizmo_settings = GizmoSettings::default();
            let initial_value = (field_row.read)(&gizmo_settings);
            // A value the kind accepts and that differs from the current one.
            let changed_value = match &initial_value {
                FieldValue::Bool(value) => FieldValue::Bool(!*value),
                FieldValue::F32(value) => FieldValue::F32(value + 1.0),
                FieldValue::U32(value) => FieldValue::U32(u32::from(*value == 0)),
                other => panic!("{} reads an unexpected kind {other:?}", field_row.name),
            };
            let previous_value = set_resource_field(
                &mut gizmo_settings,
                RESOURCE_NAME,
                field_row.name,
                &changed_value,
            )
            .unwrap_or_else(|error| panic!("{} refused its own kind: {error}", field_row.name));
            assert_eq!(
                previous_value, initial_value,
                "{} answers the value it replaced, for the inverse",
                field_row.name
            );
            assert_eq!(
                (field_row.read)(&gizmo_settings),
                changed_value,
                "{}",
                field_row.name
            );
            assert_eq!(
                read_resource_field(&gizmo_settings, RESOURCE_NAME, field_row.name),
                Ok(changed_value.clone()),
                "{} reads back what the write took",
                field_row.name
            );
            set_resource_field(
                &mut gizmo_settings,
                RESOURCE_NAME,
                field_row.name,
                &initial_value,
            )
            .unwrap_or_else(|error| panic!("{} could not be put back: {error}", field_row.name));
            assert_eq!(
                (field_row.read)(&gizmo_settings),
                initial_value,
                "{} round-trips",
                field_row.name
            );

            // A kind the field cannot hold is refused, and changes nothing.
            let refused_value = match &initial_value {
                FieldValue::Bool(_) => FieldValue::U32(1),
                _ => FieldValue::Bool(true),
            };
            assert!(
                set_resource_field(
                    &mut gizmo_settings,
                    RESOURCE_NAME,
                    field_row.name,
                    &refused_value
                )
                .is_err(),
                "{} accepted {refused_value:?}",
                field_row.name
            );
            assert_eq!(
                (field_row.read)(&gizmo_settings),
                initial_value,
                "{} changed on a refused write",
                field_row.name
            );
        }
    }

    /// The space row moves through World, Local and then the tool's own frames,
    /// and a tool with no frames keeps cycling between World and Local.
    #[test]
    fn the_space_row_cycles_through_the_tools_frames() {
        // No frames: World, Local, World.
        let (space, tool_frame) = next_space(GizmoSpace::World, None, 0);
        assert_eq!((space, tool_frame), (GizmoSpace::Local, None));
        let (space, tool_frame) = next_space(space, tool_frame, 0);
        assert_eq!((space, tool_frame), (GizmoSpace::World, None));

        // Two frames: World, Local, the first frame, the second, World.
        let mut space_row = (GizmoSpace::World, None);
        let mut visited_spaces = Vec::new();
        for _ in 0..4 {
            space_row = next_space(space_row.0, space_row.1, 2);
            visited_spaces.push(space_row);
        }
        assert_eq!(
            visited_spaces,
            [
                (GizmoSpace::Local, None),
                (GizmoSpace::Local, Some(0)),
                (GizmoSpace::Local, Some(1)),
                (GizmoSpace::World, None),
            ]
        );
    }

    /// Choosing another tool puts the gizmo back where that tool left it, and a
    /// frame the tool no longer offers is dropped.
    #[test]
    fn choosing_a_tool_returns_to_its_own_space() {
        let mut space_choices = crate::tools::ToolSpaceChoices::default();
        space_choices.remember("fixture", GizmoSpace::Local, Some(1));
        space_choices.remember("spline", GizmoSpace::World, None);
        let mut gizmo_state = GizmoState::default();
        gizmo_state.settings.space = GizmoSpace::Local;
        gizmo_state.tool_frame = Some(0);

        assert!(restore_tool_space(
            &mut gizmo_state,
            &space_choices,
            Some("fixture"),
            2
        ));
        assert_eq!(gizmo_state.settings.space, GizmoSpace::Local);
        assert_eq!(gizmo_state.tool_frame, Some(1));

        assert!(restore_tool_space(
            &mut gizmo_state,
            &space_choices,
            Some("spline"),
            2
        ));
        assert_eq!(gizmo_state.settings.space, GizmoSpace::World);
        assert_eq!(gizmo_state.tool_frame, None);

        // A tool nobody switched leaves the state as it is, and a remembered
        // frame past the tool's current list falls back to its space.
        assert!(!restore_tool_space(
            &mut gizmo_state,
            &space_choices,
            Some("unknown"),
            2
        ));
        assert!(restore_tool_space(
            &mut gizmo_state,
            &space_choices,
            Some("fixture"),
            0
        ));
        assert_eq!(gizmo_state.settings.space, GizmoSpace::Local);
        assert_eq!(gizmo_state.tool_frame, None);
    }

    /// The elements a set of points turns into: one per id, in report order.
    fn build_point_elements(points: &[(u64, [f32; 3])]) -> Vec<(u64, ElementTransform)> {
        points
            .iter()
            .map(|(element_id, translation)| {
                (
                    *element_id,
                    ElementTransform::from_translation(*translation),
                )
            })
            .collect()
    }

    /// A translate drag in a turned frame moves the elements along that
    /// frame's own axis, which is what makes a tool frame worth offering.
    #[test]
    fn a_drag_in_a_turned_frame_moves_along_the_turned_axis() {
        // A frame turned a quarter turn around Y: its X axis points along -Z.
        let quarter_turn = axis_angle_quaternion([0.0, 1.0, 0.0], std::f32::consts::FRAC_PI_2);
        let basis = basis_from_rotation(quarter_turn);
        let element_transforms =
            build_point_elements(&[(0, [0.0, 0.0, 0.0]), (1, [1.0, 0.0, 0.0])]);
        let element_moves = compute_element_moves(
            HandleKind::Axis {
                mode: GizmoMode::Translate,
                axis: 0,
            },
            [0.0; 3],
            basis,
            1.0,
            &element_transforms,
            DragValue::Distance(2.0),
        );
        assert_eq!(element_moves.len(), 2);
        for (move_index, movement) in element_moves.iter().enumerate() {
            let expected_translation = if move_index == 0 {
                [0.0, 0.0, -2.0]
            } else {
                [1.0, 0.0, -2.0]
            };
            assert!(
                distance(movement.transform.translation, expected_translation) < 1e-4,
                "moved {move_index}: {:?}",
                movement.transform.translation
            );
        }
        // The identity basis is the world's, so the same drag goes along +X.
        let world_element_moves = compute_element_moves(
            HandleKind::Axis {
                mode: GizmoMode::Translate,
                axis: 0,
            },
            [0.0; 3],
            basis_from_rotation([0.0, 0.0, 0.0, 1.0]),
            1.0,
            &element_transforms,
            DragValue::Distance(2.0),
        );
        assert!(
            distance(
                world_element_moves[0].transform.translation,
                [2.0, 0.0, 0.0]
            ) < 1e-4
        );
    }

    /// A turn happens around the selection's pivot, and every element turns
    /// with it.
    #[test]
    fn turning_carries_the_elements_around_the_pivot() {
        let pivot = [10.0, 0.0, 0.0];
        // Two points either side of the pivot: a quarter turn around Y moves
        // one to +Z of the pivot and the other to -Z.
        let element_transforms =
            build_point_elements(&[(0, [11.0, 0.0, 0.0]), (1, [9.0, 0.0, 0.0])]);
        let element_moves = compute_element_moves(
            HandleKind::Axis {
                mode: GizmoMode::Rotate,
                axis: 1,
            },
            pivot,
            AXES,
            1.0,
            &element_transforms,
            DragValue::Angle(std::f32::consts::FRAC_PI_2),
        );
        assert!(distance(element_moves[0].transform.translation, [10.0, 0.0, -1.0]) < 1e-4);
        assert!(distance(element_moves[1].transform.translation, [10.0, 0.0, 1.0]) < 1e-4);
        // The turn is composed onto each element's own orientation.
        let start_rotation = [0.0, 0.0, 0.0, 1.0];
        assert_eq!(element_transforms[0].1.rotation, start_rotation);
        let turned = element_moves[0].transform.rotation;
        let expected_rotation = axis_angle_quaternion(AXES[1], std::f32::consts::FRAC_PI_2);
        assert!(
            (turned[1] - expected_rotation[1]).abs() < 1e-4
                && (turned[3] - expected_rotation[3]).abs() < 1e-4,
            "turned = {turned:?}"
        );
    }

    /// A scale drag grows the offset from the pivot and the element's own
    /// scale, and never crosses the pivot into a mirror.
    #[test]
    fn scaling_grows_the_offset_and_the_scale() {
        let element_transforms = build_point_elements(&[(0, [1.0, 0.0, 0.0])]);
        let element_moves = compute_element_moves(
            HandleKind::Axis {
                mode: GizmoMode::Scale,
                axis: 0,
            },
            [0.0; 3],
            AXES,
            2.0,
            &element_transforms,
            DragValue::Distance(2.0),
        );
        assert!(distance(element_moves[0].transform.translation, [2.0, 0.0, 0.0]) < 1e-4);
        assert!((element_moves[0].transform.scale[0] - 2.0).abs() < 1e-4);
        assert!((element_moves[0].transform.scale[1] - 1.0).abs() < 1e-4);

        // A distance far past the pivot keeps the smallest positive factor, so
        // no element flips through it.
        let shrunk_element_moves = compute_element_moves(
            HandleKind::Axis {
                mode: GizmoMode::Scale,
                axis: 0,
            },
            [0.0; 3],
            AXES,
            2.0,
            &element_transforms,
            DragValue::Distance(-10.0),
        );
        assert!(
            shrunk_element_moves[0].transform.scale[0] > 0.0,
            "scale stays positive"
        );
        assert!(shrunk_element_moves[0].transform.translation[0] > 0.0);
    }

    /// The scale tool's centre cube scales every axis and the offset from the
    /// pivot by one factor.
    #[test]
    fn the_centre_cube_scales_every_axis() {
        let element_transforms = build_point_elements(&[(0, [1.0, 2.0, 0.0])]);
        for (drag_distance, scale_factor) in [(2.0, 2.0), (-10.0, 0.01)] {
            let element_moves = compute_element_moves(
                HandleKind::AllAxesScale,
                [0.0; 3],
                AXES,
                2.0,
                &element_transforms,
                DragValue::Distance(drag_distance),
            );
            let moved_transform = element_moves[0].transform;
            assert_eq!(moved_transform.scale, [scale_factor; 3]);
            assert_eq!(
                moved_transform.translation,
                [scale_factor, 2.0 * scale_factor, 0.0]
            );
        }
    }

    /// A ray into the centre cube grabs it although the axis lines start
    /// inside it, a tip cube in front of it wins, and the axes stay grabbable
    /// beside it. The other tools have no such cube.
    #[test]
    fn the_centre_cube_is_grabbed_at_the_origin() {
        let geometry = build_geometry(GizmoMode::Scale, [0.0; 3], AXES, 2.0);
        assert_eq!(
            handle_kind(ALL_AXES_SCALE_HANDLE_ID),
            Some(HandleKind::AllAxesScale)
        );
        let camera_position = [4.0, 5.0, 6.0];
        let aim_at = |target: [f32; 3]| {
            let ray_direction = subtract(target, camera_position);
            hit_test(&geometry, camera_position, ray_direction, 0.05)
        };
        assert_eq!(aim_at([0.0; 3]), Some(ALL_AXES_SCALE_HANDLE_ID));
        assert_eq!(aim_at([1.0, 0.0, 0.0]), Some(21));
        assert_eq!(
            hit_test(&geometry, [0.01, 0.02, 9.0], [0.0, 0.0, -1.0], 0.05),
            Some(23),
            "the Z tip stands in front of the centre"
        );
        for mode in [GizmoMode::Translate, GizmoMode::Rotate] {
            assert!(build_geometry(mode, [0.0; 3], AXES, 2.0)
                .triangles
                .iter()
                .all(|(_, _, handle_id)| *handle_id != ALL_AXES_SCALE_HANDLE_ID));
        }
    }

    /// Moving the pointer right and up both raise the centre cube's measure.
    #[test]
    fn the_view_plane_offset_grows_right_and_up() {
        // A camera on +Z looks along -Z, with X to its right and Y up.
        let measure_at = |x: f32, y: f32| {
            measure_view_plane_offset(
                [0.0; 3],
                [1.0, 0.0, 0.0],
                [0.0, 0.0, -1.0],
                [x, y, 5.0],
                [0.0, 0.0, -1.0],
            )
        };
        assert_eq!(measure_at(0.0, 0.0), Some(0.0));
        assert_eq!(measure_at(1.0, 0.0), Some(1.0));
        assert_eq!(measure_at(0.0, 1.0), Some(1.0));
        assert_eq!(measure_at(-1.0, -1.0), Some(-2.0));
    }

    /// A plane drag moves by both of its distances, along its own two axes.
    #[test]
    fn a_plane_drag_moves_by_both_distances() {
        let turned_basis = basis_from_rotation(axis_angle_quaternion(
            [0.0, 1.0, 0.0],
            std::f32::consts::FRAC_PI_2,
        ));
        let element_moves = compute_element_moves(
            HandleKind::Plane {
                first: 0,
                second: 1,
            },
            [0.0; 3],
            turned_basis,
            1.0,
            &build_point_elements(&[(3, [0.0; 3])]),
            DragValue::Plane(2.0, 3.0),
        );
        let expected_translation = add(scale(turned_basis[0], 2.0), scale(turned_basis[1], 3.0));
        assert!(distance(element_moves[0].transform.translation, expected_translation) < 1e-4);
        // A value that does not fit the handle type moves nothing.
        assert!(compute_element_moves(
            HandleKind::Plane {
                first: 0,
                second: 1
            },
            [0.0; 3],
            AXES,
            1.0,
            &build_point_elements(&[(3, [0.0; 3])]),
            DragValue::Distance(1.0),
        )
        .is_empty());
    }

    /// The pivot is the average of the elements, and an empty set has none.
    #[test]
    fn the_pivot_is_the_average_of_the_elements() {
        assert_eq!(selection_pivot(&[]), None);
        let pivot = selection_pivot(&[[0.0, 0.0, 0.0], [2.0, 4.0, 6.0], [4.0, 2.0, 0.0]])
            .expect("three points have a pivot");
        assert!(distance(pivot, [2.0, 2.0, 2.0]) < 1e-4, "pivot {pivot:?}");
    }

    /// A composed turn applies the left quaternion after the right one, and a
    /// rotation's basis is the world's turned by it.
    #[test]
    fn turns_compose_and_build_a_basis() {
        let quarter_turn = axis_angle_quaternion([0.0, 1.0, 0.0], std::f32::consts::FRAC_PI_2);
        let half_turn = quaternion_product(quarter_turn, quarter_turn);
        // A half turn around Y sends +X to -X.
        assert!(distance(rotate_vector(half_turn, AXES[0]), [-1.0, 0.0, 0.0]) < 1e-4);
        assert_eq!(basis_from_rotation([0.0, 0.0, 0.0, 1.0]), AXES);
    }
}
