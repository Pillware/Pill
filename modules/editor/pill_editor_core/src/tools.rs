//! The editor's tool layer: the modes a scene view can be in.
//!
//! # Responsibilities
//!
//! - Declare [`EditorTool`], the value a tool is described by: the name a
//!   command and the scripted channel spell, the label the viewport toolbar
//!   shows, its optional shortcut, and the component that makes it offered for
//!   an entity.
//! - Hold the registered tools and the active one in [`ToolRegistry`], and
//!   name the three built-ins the editor always offers.
//! - Declare [`ToolExtension`], what a crate adds to a tool another crate owns:
//!   kinds, elements, frames, menu rows, chords and the press answer. The
//!   registry merges an attached extension's additions into what the base tool
//!   reports, and chains the hooks so the base always answers first.
//! - Turn what a tool reports into what the editor draws and picks: the
//!   element handles of one frame ([`build_element_handles`]) and the selection
//!   a marquee produces ([`build_marquee_selection`]).
//!
//! # Design
//!
//! A tool is a **mode**, not a widget: exactly one is active at a time, and
//! the editor's draw, pick and drag paths read which one it is. This module is
//! the vocabulary; the editor core applies the modes it already knows (the
//! transform gizmo's translate, rotate and scale), and an extension's editor
//! crate registers its own through the same registry.
//!
//! Everything here is plain data. A registered tool is a record of strings and
//! flags rather than a trait object, because the record outlives the image
//! that declared it: a reload replaces the record instead of dangling a
//! pointer into the image that is about to be unmapped.
//!
//! The registry is a world resource, so it survives a shell reload and Play and
//! Stop leave it alone. Its [`RESOURCE_NAME`] gives every artifact that compiles
//! this crate one identity for it.

// Standard library
use std::collections::BTreeMap;
use std::fmt;

// External crates
use pill_core::telemetry::telemetry_target;
use pill_engine::{Engine, Entity, World};
use pill_renderer_api::GizmoPointShape;

// Current crate
use crate::editor_state::{
    EditorCommand, EditorSelection, ElementRef, ElementSelection, SelectionClick,
};
use crate::gizmo::{
    style_handle_color, ElementHandleMap, ElementHandleTarget, GizmoSpace, GizmoState,
    HandleStates, HANDLE_HIT_PADDING_PIXELS,
};

// =============================================================================
// Tools
// =============================================================================

/// The three modes the editor offers with no extension loaded.
///
/// They are global tools: offered whatever the selection holds, because they
/// act on whole entities. A component tool names its own component instead and
/// is offered only for an entity that carries it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuiltinTool {
    /// Move the selection.
    Translate,
    /// Turn the selection.
    Rotate,
    /// Resize the selection.
    Scale,
}

impl BuiltinTool {
    /// Every built-in, in the order the viewport toolbar lists them.
    pub const ALL: [BuiltinTool; 3] = [
        BuiltinTool::Translate,
        BuiltinTool::Rotate,
        BuiltinTool::Scale,
    ];

    /// The name a command and the scripted channel use for this tool. It is
    /// also the word the scripted grammar uses for the matching gizmo mode.
    pub fn name(self) -> &'static str {
        match self {
            BuiltinTool::Translate => "translate",
            BuiltinTool::Rotate => "rotate",
            BuiltinTool::Scale => "scale",
        }
    }

    /// The label the viewport toolbar and the menus show.
    pub fn label(self) -> &'static str {
        match self {
            BuiltinTool::Translate => "Translate",
            BuiltinTool::Rotate => "Rotate",
            BuiltinTool::Scale => "Scale",
        }
    }

    /// The tool a name spells, when it spells one of the built-ins.
    pub fn from_name(tool_name: &str) -> Option<BuiltinTool> {
        BuiltinTool::ALL
            .into_iter()
            .find(|tool| tool.name().eq_ignore_ascii_case(tool_name))
    }

    /// The gizmo mode this tool drives: the three built-ins are the three
    /// modes, under the names tools use.
    pub fn gizmo_mode(self) -> crate::gizmo::GizmoMode {
        match self {
            BuiltinTool::Translate => crate::gizmo::GizmoMode::Translate,
            BuiltinTool::Rotate => crate::gizmo::GizmoMode::Rotate,
            BuiltinTool::Scale => crate::gizmo::GizmoMode::Scale,
        }
    }
}

/// What a tool tells the editor about itself.
///
/// The built-ins implement it here. An extension's tool implements it in its
/// own editor crate, and the editor core copies the answers into a
/// [`RegisteredTool`] record, so nothing keeps a pointer into an image that a
/// reload can unload.
pub trait EditorTool {
    /// The name a command and the scripted channel spell.
    fn name(&self) -> &'static str;

    /// The label the viewport toolbar and the menus show.
    fn label(&self) -> &'static str;

    /// The keyboard shortcut's text, when the tool has one.
    fn shortcut(&self) -> Option<&'static str> {
        None
    }

    /// Whether the tool is offered whatever the selection holds.
    ///
    /// The built-ins are global. A component tool answers `false`, because it
    /// is offered only while its component is selected.
    fn is_global(&self) -> bool {
        true
    }

    /// The component that makes the tool offered for an entity.
    ///
    /// The name is matched against an entity's component names in full or by
    /// its `::` suffix, so a crate can name its own component without spelling
    /// the module path. The default, `None`, means no entity offers the tool.
    /// That covers a global tool and a tool that declares nothing, such as a
    /// test fixture; neither gets a row in the viewport toolbar.
    fn required_component_name(&self) -> Option<&'static str> {
        None
    }
}

impl EditorTool for BuiltinTool {
    fn name(&self) -> &'static str {
        BuiltinTool::name(*self)
    }

    fn label(&self) -> &'static str {
        BuiltinTool::label(*self)
    }

    fn shortcut(&self) -> Option<&'static str> {
        match self {
            BuiltinTool::Translate => Some("w"),
            BuiltinTool::Rotate => Some("e"),
            BuiltinTool::Scale => Some("r"),
        }
    }
}

/// One registered tool, as the registry keeps it.
///
/// The record holds owned strings and flags only. It must stay readable after
/// the image that registered it is gone, so a reload replaces the record
/// rather than leaving a pointer into the old image.
#[derive(Clone, Debug)]
pub struct RegisteredTool {
    /// The name a command spells.
    pub name: String,
    /// The label the viewport toolbar shows.
    pub label: String,
    /// The shortcut's text, when the tool has one.
    pub shortcut: Option<String>,
    /// Whether the tool is offered whatever the selection holds.
    pub is_global: bool,
    /// The component that makes the tool offered for an entity, matched by
    /// full name or by its `::` suffix.
    pub required_component_name: Option<String>,
    /// The tool's optional element reporting.
    pub element_hooks: ToolElementHooks,
}

impl PartialEq for RegisteredTool {
    /// Compares what a reader sees. The hooks are code addresses a reload
    /// replaces, so comparing them would report a difference no reader can
    /// act on.
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.label == other.label
            && self.shortcut == other.shortcut
            && self.is_global == other.is_global
            && self.required_component_name == other.required_component_name
    }
}

impl Eq for RegisteredTool {}

impl RegisteredTool {
    /// Records `tool` as the registry keeps it, with no element reporting.
    pub fn from_tool(tool: &dyn EditorTool) -> RegisteredTool {
        RegisteredTool::with_hooks(tool, ToolElementHooks::default())
    }

    /// Records `tool` as the registry keeps it, with its element reporting.
    pub fn with_hooks(tool: &dyn EditorTool, element_hooks: ToolElementHooks) -> RegisteredTool {
        RegisteredTool {
            name: tool.name().to_string(),
            label: tool.label().to_string(),
            shortcut: tool.shortcut().map(str::to_string),
            is_global: tool.is_global(),
            required_component_name: tool.required_component_name().map(str::to_string),
            element_hooks,
        }
    }

    /// Whether `entity` carries the component that makes this tool offered.
    ///
    /// A global tool needs no component and a tool that declares none names no
    /// entity's component, so neither is ever offered this way.
    pub fn is_offered_for(&self, entity: Entity, world: &World) -> bool {
        !self.is_global
            && self
                .required_component_name
                .as_deref()
                .is_some_and(|required| has_component_named(world, entity, required))
    }
}

// =============================================================================
// Elements a tool reports
// =============================================================================

/// What one kind of element a tool exposes looks like and allows.
///
/// Plain owned data: the editor keeps what a tool's reporting hook filled in,
/// even after the image that declared the kind is gone.
#[derive(Clone, Debug, PartialEq)]
pub struct ElementKind {
    /// The kind's name, which is what a selection stores and what a refusal
    /// names.
    pub name: String,
    /// The silhouette the editor draws its handles as.
    pub shape: pill_renderer_api::GizmoPointShape,
    /// How wide its handles draw, in pixels, in every view.
    pub size_pixels: f32,
    /// The colour its idle handles draw in.
    pub color: [f32; 4],
    /// Whether a Ctrl/Shift click is allowed to extend a selection of this
    /// kind. Only tests read the field, so no click asks it.
    pub allows_multi_select: bool,
    /// Whether a marquee over empty space selects the elements it covers.
    pub allows_box_select: bool,
}

impl ElementKind {
    /// A kind with the editor's defaults: a circular handle nine pixels wide,
    /// white, multi-select and box-select allowed.
    pub fn new(name: impl Into<String>) -> ElementKind {
        ElementKind {
            name: name.into(),
            shape: pill_renderer_api::GizmoPointShape::Circle,
            size_pixels: 9.0,
            color: [0.92, 0.92, 0.92, 1.0],
            allows_multi_select: true,
            allows_box_select: true,
        }
    }
}

/// Where one element is in the world, or where a drag moved it to.
///
/// The struct holds the same three parts as the engine's transform component,
/// as plain arrays. A tool reads its component into this shape when it reports
/// an element, and writes it back when the editor hands it a moved one. The
/// editor never reads a component's layout itself: the tool owns the mapping
/// between its data and these numbers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ElementTransform {
    /// The element's place, in world space.
    pub translation: [f32; 3],
    /// The element's orientation, a unit quaternion in `x y z w` order.
    pub rotation: [f32; 4],
    /// The element's scale.
    pub scale: [f32; 3],
}

impl ElementTransform {
    /// The rotation that turns nothing.
    pub const IDENTITY_ROTATION: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
    /// The scale that resizes nothing.
    pub const UNIT_SCALE: [f32; 3] = [1.0, 1.0, 1.0];

    /// An unrotated, unscaled transform at `translation`.
    pub fn from_translation(translation: [f32; 3]) -> ElementTransform {
        ElementTransform {
            translation,
            rotation: ElementTransform::IDENTITY_ROTATION,
            scale: ElementTransform::UNIT_SCALE,
        }
    }
}

/// One element a tool reports for the entity it is editing.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolElement {
    /// The tool's own id for the element, stable while its component is.
    pub id: u64,
    /// The kind's name. The editor keeps one kind per selection, so a set that
    /// mixes kinds is refused by name.
    pub kind: String,
    /// Where it sits, in world space.
    pub transform: ElementTransform,
}

/// One element a drag moved, with the world transform it takes.
///
/// The editor works out where the drag puts each element and hands the whole
/// set to the tool in one call. A tool therefore never does the gizmo or frame
/// maths itself.
#[derive(Clone, Debug, PartialEq)]
pub struct ElementMove {
    /// The tool's own id for the element.
    pub element_id: u64,
    /// The world transform the element ends up with.
    pub transform: ElementTransform,
}

/// One extra coordinate frame a tool offers the gizmo's space toggle, named
/// after what it aligns with.
///
/// A tool returns these for the current selection, so one frame can differ from
/// the next: a spline's frame follows the curve's tangent at the selected
/// point, not a property of the entity.
#[derive(Clone, Debug, PartialEq)]
pub struct CoordinateFrame {
    /// The name the space row, the menus and the log show.
    pub name: String,
    /// The rotation its axes are turned by, a unit quaternion in `x y z w`
    /// order, about the selection's pivot.
    pub rotation: [f32; 4],
}

/// Fills `reported_kinds` with the kinds a tool exposes.
pub type ToolKindReportFn = fn(reported_kinds: &mut Vec<ElementKind>);
/// Fills `reported_elements` with the elements `entity` has, as `world` describes it.
pub type ToolElementReportFn =
    fn(entity: Entity, world: &World, reported_elements: &mut Vec<ToolElement>);

/// Writes moved elements back into the tool's component.
///
/// The editor calls this with the world transforms a drag produced, and the
/// tool maps them onto whatever it stores. The gizmo maths, the snapping and
/// the undo step all stay the editor's.
pub type ToolSetTransformsFn = fn(entity: Entity, moves: &[ElementMove], world: &mut World);

/// Fills `offered_frames` with the frames the tool offers for the selection.
///
/// `selected_element_ids` holds the ids the element selection is on, in
/// selection order, which is what a frame computed at the pivot needs.
pub type ToolFrameReportFn = fn(
    entity: Entity,
    selected_element_ids: &[u64],
    world: &World,
    offered_frames: &mut Vec<CoordinateFrame>,
);

/// The optional element-reporting half of a tool.
///
/// These are plain function pointers rather than trait methods. A record
/// outlives the image that registered it, so a reload puts the arriving image's
/// pointers in place of the old ones. The registry checks each field itself
/// before it calls it. [`ToolElementHooks::reports_elements`], which needs two
/// fields, and [`ToolElementHooks::moves_elements`] name the checks the editor
/// makes before it draws element handles or starts an element drag.
#[derive(Clone, Copy, Debug, Default)]
pub struct ToolElementHooks {
    /// The kinds the tool exposes, `None` when it reports no elements.
    pub report_kinds: Option<ToolKindReportFn>,
    /// The elements the entity has, `None` when the tool reports none.
    pub report_elements: Option<ToolElementReportFn>,
    /// The write-back a gizmo drag calls, `None` when the tool's elements
    /// cannot be moved.
    pub set_transforms: Option<ToolSetTransformsFn>,
    /// The extra coordinate frames the gizmo's space toggle offers, `None` when
    /// the tool brings none.
    pub report_frames: Option<ToolFrameReportFn>,
    /// The rows the tool adds to the element context menu, `None` when it adds
    /// none.
    pub report_menu_entries: Option<ToolMenuReportFn>,
    /// The action behind those rows, `None` when the tool's menu is empty.
    pub run_menu_entry: Option<ToolMenuRunFn>,
    /// How the tool inserts an element, `None` when it cannot.
    pub insert_element: Option<ToolInsertElementFn>,
    /// How the tool removes elements, `None` when it cannot.
    pub remove_elements: Option<ToolRemoveElementsFn>,
    /// What a press on one of the tool's elements means, `None` for the
    /// editor's own rule.
    pub respond_to_press: Option<ToolPressFn>,
    /// What a key means while the tool owns the element selection, `None` for
    /// the editor's own rule.
    pub respond_to_key: Option<ToolKeyFn>,
    /// The tool's own note of every selection change.
    pub on_selection_changed: Option<ToolSelectionChangedFn>,
}

impl ToolElementHooks {
    /// Whether the tool reports elements at all.
    pub fn reports_elements(self) -> bool {
        self.report_kinds.is_some() && self.report_elements.is_some()
    }

    /// Whether a drag can move the tool's elements.
    pub fn moves_elements(self) -> bool {
        self.set_transforms.is_some()
    }
}

// =============================================================================
// What a tool does beside reporting
// =============================================================================

/// One row a tool adds to the element context menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElementMenuEntry {
    /// The id the menu spells and `element menu <item>` names.
    pub id: String,
    /// The label the row shows.
    pub label: String,
}

/// Fills `menu_entries` with the menu rows the tool adds for the selection.
///
/// `selected_element_ids` holds the ids the element selection is on, in
/// selection order, so a row can depend on what is selected.
pub type ToolMenuReportFn = fn(
    entity: Entity,
    kind_name: &str,
    selected_element_ids: &[u64],
    world: &World,
    menu_entries: &mut Vec<ElementMenuEntry>,
);

/// Runs one of the tool's menu rows, answering the commands it asks for.
///
/// The commands are the row's whole effect and run as one recorded batch, so a
/// menu row undoes in one step. A row that changes nothing answers an empty
/// list, and an id the tool does not know answers an error naming it.
pub type ToolMenuRunFn = fn(
    entity: Entity,
    kind_name: &str,
    selected_element_ids: &[u64],
    row_id: &str,
    world: &World,
) -> Result<Vec<EditorCommand>, String>;

/// Inserts one element of the tool's component.
///
/// `requested_element_id` is the id the caller asks the element to take, which
/// is what an undo that restores a removed element needs. `None` lets the tool
/// choose one. The answer is the id the element now has, or `None` when the
/// tool cannot insert it.
pub type ToolInsertElementFn = fn(
    entity: Entity,
    kind_name: &str,
    requested_element_id: Option<u64>,
    transform: ElementTransform,
    world: &mut World,
) -> Option<u64>;

/// Removes elements of the tool's component, answering how many it removed.
pub type ToolRemoveElementsFn =
    fn(entity: Entity, kind_name: &str, element_ids: &[u64], world: &mut World) -> usize;

/// What a press on one element does.
///
/// The editor asks before it applies its own rule, so a tool can select what
/// it wants, run recorded commands, or take the press and let nothing else see
/// it.
#[derive(Clone, Debug, PartialEq)]
pub enum PressResponse {
    /// The editor's own select, extend and gizmo rule.
    Default,
    /// Select exactly these elements, of the pressed element's kind.
    Select(Vec<u64>),
    /// Run these commands instead, as one recorded batch.
    Commands(Vec<EditorCommand>),
    /// Do nothing at all: the selection stays as it is and no drag starts.
    Consume,
}

/// Answers one press on one element of the tool's own kind.
///
/// `click` is what the held modifiers mean, so a tool's rule can honour Shift
/// and Ctrl the way the editor's does.
pub type ToolPressFn = fn(
    entity: Entity,
    element_id: u64,
    click: SelectionClick,
    selected_element_ids: &[u64],
    world: &World,
) -> PressResponse;

/// What a key does while the tool owns an element selection.
#[derive(Clone, Debug, PartialEq)]
pub enum KeyResponse {
    /// The editor's own rule, then the keybindings.
    Default,
    /// The tool took the key; nothing else sees it.
    Consume,
    /// Run these commands, as one recorded batch.
    Commands(Vec<EditorCommand>),
}

/// Answers one key press while the tool owns an element selection.
///
/// `chord` is the key's wire name, lower case: `delete`, `k`. The hook is asked
/// only while an element selection exists and a tool is active, so a key the
/// editor binds keeps working everywhere else.
pub type ToolKeyFn =
    fn(entity: Entity, chord: &str, selected_element_ids: &[u64], world: &World) -> KeyResponse;

/// Hears every element-selection change, whatever changed it: a click, a
/// marquee, an undo, or a command that cleared the slot.
pub type ToolSelectionChangedFn =
    fn(entity: Entity, previous_element_ids: &[u64], current_element_ids: &[u64], world: &World);

// =============================================================================
// Element handles
// =============================================================================

/// The colour a selected element's handle draws in: the orange the scene's
/// selection outline uses, so one selection reads as one selection.
pub const SELECTED_ELEMENT_COLOR: [f32; 4] = pill_renderer_api::editor::SELECTION_COLOR;

/// How far beyond half an element's pixel size a press still picks it, before
/// [`HANDLE_HIT_PADDING_PIXELS`] is added.
///
/// The scene pick never tests an element's mark, so this margin belongs to the
/// editor's own hit test.
/// [`ElementHandle::covers_pixel`] is the only test that decides which pixels
/// belong to a handle.
pub const ELEMENT_PICK_SLACK_PIXELS: f32 = 1.0;

/// One element of one frame, as the editor draws and picks it.
///
/// The editor builds these every frame from the active tool's report, so a
/// handle can never outlive the element it names. The fields are what the draw
/// call and the hit test need, so neither has to read the tool again.
#[derive(Clone, Debug, PartialEq)]
pub struct ElementHandle {
    /// The handle id the element is pickable by.
    pub handle_id: u32,
    /// The entity the element belongs to.
    pub entity: Entity,
    /// The tool's own id for the element.
    pub element_id: u64,
    /// The kind's name, as the tool reported it.
    pub kind: String,
    /// Where it sits and which way it is turned, in world space.
    pub transform: ElementTransform,
    /// The silhouette the handle draws as.
    pub shape: GizmoPointShape,
    /// How wide it draws, in pixels, in every view.
    pub size_pixels: f32,
    /// The colour it draws in, with its selection and hover state applied.
    pub color: [f32; 4],
    /// Whether it is part of the current selection.
    pub selected: bool,
}

impl ElementHandle {
    /// What a pick on this handle means.
    pub fn target(&self) -> ElementHandleTarget {
        ElementHandleTarget {
            entity: self.entity,
            element_id: self.element_id,
            kind_name: self.kind.clone(),
        }
    }

    /// Whether a press at `x`/`y` hits the handle, in the same pixels the
    /// handle was projected to.
    ///
    /// `centre` is where the handle was projected. The test covers a square
    /// around that centre: half the handle's pixel size (at least half a pixel)
    /// plus [`ELEMENT_PICK_SLACK_PIXELS`] and [`HANDLE_HIT_PADDING_PIXELS`] on
    /// each side, the same pixel padding the transform gizmo's handles get. It
    /// is the square a drawn mark covers, not its silhouette, so a circle's
    /// corners are pickable too.
    pub fn covers_pixel(&self, x: f32, y: f32, centre: (f32, f32)) -> bool {
        let reach_pixels =
            self.size_pixels.max(1.0) * 0.5 + ELEMENT_PICK_SLACK_PIXELS + HANDLE_HIT_PADDING_PIXELS;
        (x - centre.0).abs() <= reach_pixels && (y - centre.1).abs() <= reach_pixels
    }
}

/// Returns the element handle a press at `x`/`y` picks: among the handles
/// whose widened pick square covers the pixel, the one nearest `eye`, the
/// later handle of a frame winning a tie.
///
/// `handle_centres` is where each handle projected, one entry per handle in the
/// same order, `None` for a handle behind the camera or with no view.
pub fn pick_element_handle(
    handles: &[ElementHandle],
    handle_centres: &[Option<(f32, f32)>],
    eye: [f32; 3],
    x: f32,
    y: f32,
) -> Option<u32> {
    let mut nearest: Option<(f32, u32)> = None;
    for (handle, centre) in handles.iter().zip(handle_centres) {
        let Some(centre) = *centre else {
            continue;
        };
        if !handle.covers_pixel(x, y, centre) {
            continue;
        }
        let distance = crate::gizmo::distance(eye, handle.transform.translation);
        let replaces_nearest = match nearest {
            None => true,
            Some((best_distance, _)) => distance <= best_distance,
        };
        if replaces_nearest {
            nearest = Some((distance, handle.handle_id));
        }
    }
    nearest.map(|(_, handle_id)| handle_id)
}

/// What one frame's elements look like and which handle picks each.
///
/// `reported_elements` is the active tool's report for `entity`, in its own
/// order, so a range click and a marquee both read the order the tool draws in.
/// An element whose kind the tool does not describe is drawn with
/// [`ElementKind::new`]'s defaults: a tool bug must not make an element
/// invisible.
pub fn build_element_handles(
    reported_elements: &[ToolElement],
    element_kinds: &[ElementKind],
    entity: Entity,
    selected_elements: &ElementSelection,
    handle_states: HandleStates,
) -> (Vec<ElementHandle>, ElementHandleMap) {
    let mut handles = Vec::with_capacity(reported_elements.len());
    let mut handle_map = ElementHandleMap::new();
    for element in reported_elements {
        let kind = element_kinds
            .iter()
            .find(|kind| kind.name == element.kind)
            .cloned()
            .unwrap_or_else(|| ElementKind::new(element.kind.clone()));
        let is_selected =
            selected_elements.kind() == kind.name && selected_elements.contains(entity, element.id);
        let base_color = if is_selected {
            SELECTED_ELEMENT_COLOR
        } else {
            kind.color
        };
        let handle_id = handle_map.push(ElementHandleTarget {
            entity,
            element_id: element.id,
            kind_name: kind.name.clone(),
        });
        handles.push(ElementHandle {
            handle_id,
            entity,
            element_id: element.id,
            kind: kind.name,
            transform: element.transform,
            shape: kind.shape,
            size_pixels: kind.size_pixels,
            color: style_handle_color(base_color, handle_id, handle_states),
            selected: is_selected,
        });
    }
    (handles, handle_map)
}

// =============================================================================
// Marquee
// =============================================================================

/// Where one reported element of one frame sits on a scene view's surface.
///
/// The editor projects the report itself, because only it knows the view's
/// camera. The marquee rule then needs no camera and is a plain rectangle
/// test.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectedElement {
    /// The element the report names, as the selection stores it.
    pub element: ElementRef,
    /// The kind's name, as the tool reported it.
    pub kind: String,
    /// Its place on the surface, in that surface's pixels, from the left edge.
    pub x: f32,
    /// Its place on the surface, in that surface's pixels, from the top edge.
    pub y: f32,
}

/// The rectangle a marquee drag covers, in one view's pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarqueeRect {
    /// The left edge.
    pub min_x: f32,
    /// The top edge.
    pub min_y: f32,
    /// The right edge.
    pub max_x: f32,
    /// The bottom edge.
    pub max_y: f32,
}

impl MarqueeRect {
    /// The rectangle two drag corners enclose, in either direction.
    pub fn from_corners(first_corner: (f32, f32), second_corner: (f32, f32)) -> MarqueeRect {
        MarqueeRect {
            min_x: first_corner.0.min(second_corner.0),
            min_y: first_corner.1.min(second_corner.1),
            max_x: first_corner.0.max(second_corner.0),
            max_y: first_corner.1.max(second_corner.1),
        }
    }

    /// Whether `(x, y)` lies inside the rectangle, edges included.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.min_x && x <= self.max_x && y >= self.min_y && y <= self.max_y
    }
}

/// The selection a marquee produces from one frame's projected elements.
///
/// A marquee selects elements of one kind only, like every element selection.
/// It takes the first kind, in the order the tool reported its kinds, that has
/// an element inside the rectangle, and every element of that kind the
/// rectangle covers. A kind whose [`ElementKind::allows_box_select`] is off is
/// never taken. When no element is covered the selection is empty, which the
/// caller records as a clear.
pub fn build_marquee_selection(
    projected_elements: &[ProjectedElement],
    marquee: MarqueeRect,
    element_kinds: &[ElementKind],
) -> ElementSelection {
    let mut selection = ElementSelection::default();
    for kind in element_kinds.iter().filter(|kind| kind.allows_box_select) {
        let covered_elements: Vec<ElementRef> = projected_elements
            .iter()
            .filter(|element| element.kind == kind.name && marquee.contains(element.x, element.y))
            .map(|element| element.element)
            .collect();
        if covered_elements.is_empty() {
            continue;
        }
        selection.set(kind.name.clone(), covered_elements);
        return selection;
    }
    selection
}

// =============================================================================
// Extensions
// =============================================================================

/// The optional halves an extension adds to the tool it extends.
///
/// Every field is a plain function pointer, and `None` means the extension
/// does not add that half. The registry records the pointers, so a reload
/// registers the arriving image's in place of the old ones, exactly as
/// [`ToolElementHooks`] does for a tool. The registry gates each capability on
/// its field itself.
#[derive(Clone, Copy, Debug, Default)]
pub struct ToolExtensionHooks {
    /// The element kinds it adds.
    pub report_kinds: Option<ToolKindReportFn>,
    /// The elements it reports for the entity, of its own kinds.
    pub report_elements: Option<ToolElementReportFn>,
    /// How a drag writes its elements back.
    pub set_transforms: Option<ToolSetTransformsFn>,
    /// The extra coordinate frames it offers.
    pub report_frames: Option<ToolFrameReportFn>,
    /// The rows it adds to the element context menu.
    pub report_menu_entries: Option<ToolMenuReportFn>,
    /// The action behind those rows.
    pub run_menu_entry: Option<ToolMenuRunFn>,
    /// How it inserts one of its elements.
    pub insert_element: Option<ToolInsertElementFn>,
    /// How it removes its elements.
    pub remove_elements: Option<ToolRemoveElementsFn>,
    /// What a press on one of its elements means.
    pub respond_to_press: Option<ToolPressFn>,
    /// What one of its chords means.
    pub respond_to_key: Option<ToolKeyFn>,
}

impl ToolExtensionHooks {
    /// The extension's hooks in the base tool's element-hook shape.
    ///
    /// An extension never hears selection changes, so that hook stays `None`.
    fn into_element_hooks(self) -> ToolElementHooks {
        ToolElementHooks {
            report_kinds: self.report_kinds,
            report_elements: self.report_elements,
            set_transforms: self.set_transforms,
            report_frames: self.report_frames,
            report_menu_entries: self.report_menu_entries,
            run_menu_entry: self.run_menu_entry,
            insert_element: self.insert_element,
            remove_elements: self.remove_elements,
            respond_to_press: self.respond_to_press,
            respond_to_key: self.respond_to_key,
            on_selection_changed: None,
        }
    }
}

/// A crate's addition to a tool another crate owns.
///
/// There is no tool object and no `self` here on purpose. A registry record
/// outlives the image that registered it, so the extension states its
/// declaration and its hooks as associated items: the registry copies them
/// into a [`RegisteredToolExtension`] and a reload registers the arriving
/// image's hooks in place of the old ones.
///
/// An extension can only **add**. It cannot remove or rename what the base tool
/// declares, and nothing it declares is visible while the base tool is not
/// active.
pub trait ToolExtension {
    /// The extension's own name: what `dump tools` and the logs show.
    fn name() -> &'static str;

    /// The base tool it extends, by the name a command spells.
    fn base_tool_name() -> &'static str;

    /// The kinds of the base tool its additions apply to.
    ///
    /// Empty, the default, means every kind the base tool reports. A non-empty
    /// list keeps its menu rows, presses, keys, inserts and removes out of the
    /// other kinds, so an extension's rows never appear for an element they do
    /// not describe.
    fn applicable_kinds() -> &'static [&'static str] {
        &[]
    }

    /// The component an entity must carry for the extension to be attached.
    ///
    /// It is matched against the entity's component names by full name or by
    /// `::` suffix, the way every other component name in the editor is. `None`
    /// attaches the extension to every entity its base tool edits.
    fn required_component_name() -> Option<&'static str> {
        None
    }

    /// Where the extension sorts against the others on the same base.
    ///
    /// Lower runs first: its menu rows come earlier and its chord wins a clash.
    /// Equal values keep name order, so the chain never depends on the order
    /// the crates happened to register in.
    fn order() -> i32 {
        0
    }

    /// The chords it answers, as [`crate::scripted::key_code_name`] spells
    /// them (`x`, `delete`).
    fn keys() -> &'static [&'static str] {
        &[]
    }

    /// What it adds to the tool. Every hook defaults to nothing.
    fn hooks() -> ToolExtensionHooks {
        ToolExtensionHooks::default()
    }
}

/// One registered extension, as the registry keeps it.
///
/// Owned strings and function pointers only, for the same reason
/// [`RegisteredTool`] is: the record must be readable after the image that
/// registered it is gone.
#[derive(Clone, Debug)]
pub struct RegisteredToolExtension {
    /// The extension's own name.
    pub name: String,
    /// The base tool's name.
    pub base_tool_name: String,
    /// The kinds its additions apply to; empty means every kind.
    pub applicable_kinds: Vec<String>,
    /// The component an entity must carry; `None` attaches to every entity.
    pub required_component_name: Option<String>,
    /// Its place in the chain against the other extensions of one base.
    pub order: i32,
    /// The chords it answers.
    pub keys: Vec<String>,
    /// What it adds.
    pub hooks: ToolExtensionHooks,
}

impl PartialEq for RegisteredToolExtension {
    /// Compares what a reader sees. The hooks are code addresses a reload
    /// replaces, so comparing them would report a difference no reader can act
    /// on.
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.base_tool_name == other.base_tool_name
            && self.applicable_kinds == other.applicable_kinds
            && self.required_component_name == other.required_component_name
            && self.order == other.order
            && self.keys == other.keys
    }
}

impl Eq for RegisteredToolExtension {}

impl RegisteredToolExtension {
    /// Records `E` as the registry keeps it.
    pub fn from_extension<E: ToolExtension>() -> RegisteredToolExtension {
        RegisteredToolExtension {
            name: E::name().to_string(),
            base_tool_name: E::base_tool_name().to_string(),
            applicable_kinds: E::applicable_kinds()
                .iter()
                .map(|kind| kind.to_string())
                .collect(),
            required_component_name: E::required_component_name().map(str::to_string),
            order: E::order(),
            keys: E::keys().iter().map(|key| key.to_string()).collect(),
            hooks: E::hooks(),
        }
    }

    /// Whether its additions apply to the kind named `kind_name`.
    pub fn applies_to_kind(&self, kind_name: &str) -> bool {
        self.applicable_kinds.is_empty()
            || self
                .applicable_kinds
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(kind_name))
    }

    /// Whether it answers `chord`.
    pub fn binds_key(&self, chord: &str) -> bool {
        self.keys
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(chord))
    }

    /// Whether `entity` carries the component the extension requires.
    ///
    /// An extension that requires none is always attached.
    pub fn applies_to_entity(&self, entity: Entity, world: &World) -> bool {
        let Some(required_component_name) = self.required_component_name.as_deref() else {
            return true;
        };
        has_component_named(world, entity, required_component_name)
    }
}

// =============================================================================
// Registry
// =============================================================================

/// The shared name [`ToolRegistry`] registers under, so every artifact that
/// compiles this crate finds one registry.
pub const RESOURCE_NAME: &str = "pill_editor_core::ToolRegistry";

/// Whether `entity` carries a component named `required_component_name`.
///
/// The name is matched in full or by its `::` suffix. Every declaration that
/// names a component follows that rule, so a crate can name its own component
/// without spelling the module path. A name that matches nothing is simply
/// absent.
pub fn has_component_named(world: &World, entity: Entity, required_component_name: &str) -> bool {
    let component_suffix = format!("::{required_component_name}");
    world
        .entity_component_names(entity)
        .is_some_and(|component_names| {
            component_names
                .iter()
                .any(|name| name == required_component_name || name.ends_with(&component_suffix))
        })
}

/// One step in the element-hook chain: the active tool's element hooks or one
/// attached extension's, with the extension whose filters apply to the step.
#[derive(Clone, Copy)]
struct HookStep<'a> {
    /// The element hooks the step contributes.
    element_hooks: ToolElementHooks,
    /// The extension whose kind and key filters the step obeys, `None` for the
    /// active tool's own hooks.
    extension: Option<&'a RegisteredToolExtension>,
}

impl HookStep<'_> {
    /// Whether the step's hooks answer elements of the kind named `kind_name`.
    ///
    /// The active tool has no kind filter; an extension names the kinds its
    /// additions apply to.
    fn applies_to_kind(&self, kind_name: &str) -> bool {
        self.extension
            .is_none_or(|extension| extension.applies_to_kind(kind_name))
    }

    /// Whether the step's key hook answers `chord` for elements of the kind
    /// named `kind_name`.
    ///
    /// The active tool's key hook answers every chord; an extension answers
    /// only the chords it declares, for the kinds it adds to.
    fn applies_to_key(&self, kind_name: &str, chord: &str) -> bool {
        self.extension.is_none_or(|extension| {
            extension.binds_key(chord) && extension.applies_to_kind(kind_name)
        })
    }
}

/// Every registered tool, and which one is active.
///
/// One tool is active at a time; `None` is the neutral state (no tool), which
/// is what `tool none` produces. The three built-ins are present from the
/// registry's creation, so a fresh editor's `dump tools` lists them before the
/// viewport toolbar has been drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolRegistry {
    /// The registered tools, in registration order.
    tools: Vec<RegisteredTool>,
    /// The registered extensions, sorted by `(order, name)`.
    extensions: Vec<RegisteredToolExtension>,
    /// The active tool's name, or `None` when no tool is active.
    active_tool_name: Option<String>,
    /// The built-in tool that was active last, so leaving a component tool
    /// returns to it.
    last_builtin_tool: Option<BuiltinTool>,
}

impl Default for ToolRegistry {
    fn default() -> Self {
        let mut registry = ToolRegistry {
            tools: Vec::new(),
            extensions: Vec::new(),
            active_tool_name: None,
            last_builtin_tool: None,
        };
        for tool in BuiltinTool::ALL {
            registry.register_tool(&tool);
        }
        registry
    }
}

impl ToolRegistry {
    /// Registers `tool`, replacing the record with the same name.
    ///
    /// Replacing in place rather than appending is what a reload relies on:
    /// the arriving image's record must take the old one's slot, so the
    /// viewport toolbar row and any command naming the tool keep working.
    pub fn register_tool(&mut self, tool: &dyn EditorTool) {
        self.register_tool_with_hooks(tool, ToolElementHooks::default());
    }

    /// Registers `tool` with its element reporting, replacing the record with
    /// the same name.
    ///
    /// A tool that reports elements registers through this call: the hooks are
    /// plain function pointers of the image that declared the tool, so the
    /// reload's re-registration is what keeps them pointing at live code.
    pub fn register_tool_with_hooks(
        &mut self,
        tool: &dyn EditorTool,
        element_hooks: ToolElementHooks,
    ) {
        let tool_record = RegisteredTool::with_hooks(tool, element_hooks);
        match self
            .tools
            .iter_mut()
            .find(|registered| registered.name == tool_record.name)
        {
            Some(existing) => *existing = tool_record,
            None => self.tools.push(tool_record),
        }
    }

    /// The active tool's record, or `None` when no tool is active.
    pub fn active_tool_record(&self) -> Option<&RegisteredTool> {
        let active_tool_name = self.active_tool_name.as_deref()?;
        self.tools
            .iter()
            .find(|tool| tool.name.eq_ignore_ascii_case(active_tool_name))
    }

    // -------------------------------------------------------------------------
    // Extensions
    // -------------------------------------------------------------------------

    /// Registers an extension of a tool another crate owns.
    ///
    /// Registration replaces the record with the same name, which is what a
    /// reload relies on, and keeps the list sorted by `(order, name)` so the
    /// chain never depends on the order the crates happened to load in.
    ///
    /// A chord two extensions of one base both bind is resolved by that order.
    /// The clash is logged once, when the extension that creates it is first
    /// registered: re-registering an extension a reload replaced does not log
    /// it again.
    pub fn register_extension<E: ToolExtension>(&mut self) {
        // Step 1: copy the declaration into an owned record.
        let extension_record = RegisteredToolExtension::from_extension::<E>();
        let is_new = !self
            .extensions
            .iter()
            .any(|registered| registered.name == extension_record.name);
        // Step 2: take the slot the same name already holds, or add a record.
        match self
            .extensions
            .iter_mut()
            .find(|registered| registered.name == extension_record.name)
        {
            Some(existing) => *existing = extension_record.clone(),
            None => self.extensions.push(extension_record.clone()),
        }
        // Step 3: keep the chain in `(order, name)` order.
        self.extensions.sort_by(|left, right| {
            left.order
                .cmp(&right.order)
                .then_with(|| left.name.cmp(&right.name))
        });
        if is_new {
            self.report_key_conflicts(&extension_record);
        }
    }

    /// Logs every chord `extension_record` binds that another extension of its
    /// base binds too, naming the extension that wins it.
    fn report_key_conflicts(&self, extension_record: &RegisteredToolExtension) {
        for chord in &extension_record.keys {
            let mut binding_extensions: Vec<&RegisteredToolExtension> = self
                .extensions
                .iter()
                .filter(|other| {
                    other
                        .base_tool_name
                        .eq_ignore_ascii_case(&extension_record.base_tool_name)
                        && other.binds_key(chord)
                })
                .collect();
            if binding_extensions.len() < 2 {
                continue;
            }
            binding_extensions.sort_by(|left, right| {
                left.order
                    .cmp(&right.order)
                    .then_with(|| left.name.cmp(&right.name))
            });
            let extension_names = binding_extensions
                .iter()
                .map(|extension| extension.name.as_str())
                .collect::<Vec<&str>>()
                .join(",");
            pill_core::info!(
                target: telemetry_target::EDITOR,
                base = extension_record.base_tool_name.as_str(),
                chord = chord.as_str(),
                extensions = extension_names.as_str(),
                winner = binding_extensions[0].name.as_str(),
                "tool extension key conflict"
            );
        }
    }

    /// Every registered extension, sorted by `(order, name)`.
    pub fn extensions(&self) -> &[RegisteredToolExtension] {
        &self.extensions
    }

    /// Drops every registered extension.
    ///
    /// The scripted `extensions` command calls this to put the plain tool back.
    /// No record is left holding a dropped extension's function pointers.
    pub fn clear_extensions(&mut self) {
        self.extensions.clear();
    }

    /// The extensions attached to the active tool for `entity`.
    ///
    /// Attached means: a tool is active, its name is the extension's base, and
    /// the entity carries the component the extension requires. The list is
    /// empty when no tool is active and when no extension is registered, which
    /// is the case for an editor nobody extended.
    pub fn find_attached_extensions<'a>(
        &'a self,
        entity: Entity,
        world: &World,
    ) -> Vec<&'a RegisteredToolExtension> {
        let Some(active_tool_name) = self.active_tool_name.as_deref() else {
            return Vec::new();
        };
        self.extensions
            .iter()
            .filter(|extension| {
                extension
                    .base_tool_name
                    .eq_ignore_ascii_case(active_tool_name)
                    && extension.applies_to_entity(entity, world)
            })
            .collect()
    }

    /// Whether the extension called `extension_name` is attached for `entity`,
    /// which is the `attached` value `dump tools` logs.
    pub fn is_extension_attached(
        &self,
        extension_name: &str,
        entity: Entity,
        world: &World,
    ) -> bool {
        self.find_attached_extensions(entity, world)
            .iter()
            .any(|extension| extension.name == extension_name)
    }

    /// The element-hook chain for the active tool and its attached extensions:
    /// the base tool's hooks first, then each attached extension's in
    /// `(order, name)` order.
    ///
    /// Every method that asks an extension's hooks reads them through this
    /// chain, so the order is decided in one place.
    fn build_hook_chain<'a>(&'a self, entity: Entity, world: &World) -> Vec<HookStep<'a>> {
        let mut hook_chain = Vec::new();
        if let Some(tool) = self.active_tool_record() {
            hook_chain.push(HookStep {
                element_hooks: tool.element_hooks,
                extension: None,
            });
        }
        for extension in self.find_attached_extensions(entity, world) {
            hook_chain.push(HookStep {
                element_hooks: extension.hooks.into_element_hooks(),
                extension: Some(extension),
            });
        }
        hook_chain
    }

    /// Collects the rows `report_step_rows` adds for each step of `hook_chain`
    /// that `accepts_step` lets through, in chain order.
    ///
    /// The base tool's rows are kept as reported. An extension's row is skipped
    /// when `is_same_row` matches it with one already collected, so an
    /// extension adds a row instead of replacing the base tool's.
    fn collect_hook_rows<T>(
        hook_chain: &[HookStep<'_>],
        accepts_step: impl Fn(&HookStep<'_>) -> bool,
        report_step_rows: impl Fn(&HookStep<'_>, &mut Vec<T>),
        is_same_row: impl Fn(&T, &T) -> bool,
    ) -> Vec<T> {
        let mut rows = Vec::new();
        for step in hook_chain {
            if !accepts_step(step) {
                continue;
            }
            let mut step_rows = Vec::new();
            report_step_rows(step, &mut step_rows);
            for row in step_rows {
                if step.extension.is_some() && rows.iter().any(|known| is_same_row(known, &row)) {
                    continue;
                }
                rows.push(row);
            }
        }
        rows
    }

    /// Whether `matches_step` is true for any step in `hook_chain`.
    fn has_hook_step_matching(
        hook_chain: &[HookStep<'_>],
        matches_step: impl Fn(&HookStep<'_>) -> bool,
    ) -> bool {
        hook_chain.iter().any(matches_step)
    }

    /// Returns the first answer along `hook_chain` that differs from `default`,
    /// or `default` when no accepted step gives one.
    fn resolve_hook_answer<T>(
        hook_chain: &[HookStep<'_>],
        accepts_step: impl Fn(&HookStep<'_>) -> bool,
        default: T,
        mut call_hook: impl FnMut(&HookStep<'_>) -> Option<T>,
    ) -> T
    where
        T: PartialEq,
    {
        for step in hook_chain {
            if !accepts_step(step) {
                continue;
            }
            if let Some(response) = call_hook(step) {
                if response != default {
                    return response;
                }
            }
        }
        default
    }

    /// Returns the first successful result along `hook_chain`, or `None` when no
    /// accepted step succeeds.
    fn resolve_first_hook_success<T>(
        hook_chain: &[HookStep<'_>],
        accepts_step: impl Fn(&HookStep<'_>) -> bool,
        mut call_hook: impl FnMut(&HookStep<'_>) -> Option<Result<T, String>>,
    ) -> Option<T> {
        for step in hook_chain {
            if !accepts_step(step) {
                continue;
            }
            if let Some(Ok(value)) = call_hook(step) {
                return Some(value);
            }
        }
        None
    }

    /// The kinds the active tool and its attached extensions expose, in their
    /// own order.
    ///
    /// The base tool's kinds come first, then each attached extension's, so an
    /// extension's kind is an addition the base has never heard of. A kind name
    /// the base already declares is not replaced: the first declaration wins,
    /// which is what keeps an extension from renaming what it extends.
    ///
    /// Empty when no tool is active or nothing reports elements.
    pub fn collect_active_kinds(&self, entity: Entity, world: &World) -> Vec<ElementKind> {
        let hook_chain = self.build_hook_chain(entity, world);
        Self::collect_hook_rows(
            &hook_chain,
            |_| true,
            |step, kinds| {
                if let Some(report_kinds) = step.element_hooks.report_kinds {
                    report_kinds(kinds);
                }
            },
            |known: &ElementKind, added: &ElementKind| known.name == added.name,
        )
    }

    /// One of the active tool's kinds, by name.
    ///
    /// The base tool's own kinds only: a caller that needs a kind an extension
    /// added asks [`Self::collect_active_kinds`], which merges both halves.
    pub fn find_active_kind(&self, kind_name: &str) -> Option<ElementKind> {
        let mut kinds = Vec::new();
        if let Some(report_kinds) = self
            .active_tool_record()
            .and_then(|tool| tool.element_hooks.report_kinds)
        {
            report_kinds(&mut kinds);
        }
        kinds.into_iter().find(|kind| kind.name == kind_name)
    }

    /// The elements the active tool and its attached extensions report for
    /// `entity`, in their own order.
    ///
    /// Empty when no tool is active or nothing reports elements.
    pub fn collect_active_elements(&self, entity: Entity, world: &World) -> Vec<ToolElement> {
        let hook_chain = self.build_hook_chain(entity, world);
        Self::collect_hook_rows(
            &hook_chain,
            |_| true,
            |step, elements| {
                if let Some(report_elements) = step.element_hooks.report_elements {
                    report_elements(entity, world, elements);
                }
            },
            |_: &ToolElement, _: &ToolElement| false,
        )
    }

    /// Whether the active tool, or an attached extension, reports something for
    /// `entity` that the editor can draw.
    ///
    /// This is the gate the editor asks before it reports element handles at
    /// all: a tool that reports no elements, with no attached extension that
    /// does, leaves the entity with none.
    pub fn active_tool_reports_elements(&self, entity: Entity, world: &World) -> bool {
        let hook_chain = self.build_hook_chain(entity, world);
        Self::has_hook_step_matching(&hook_chain, |step| step.element_hooks.reports_elements())
    }

    /// Whether the active tool writes element transforms back.
    ///
    /// The editor asks this before it offers an element drag: a tool that
    /// reports elements but takes no moves leaves the drag on the entity. An
    /// attached extension that can move its own elements counts, so a base
    /// tool that only draws them still gets a drag once an extension adds the
    /// write-back.
    pub fn active_tool_moves_elements(&self, entity: Entity, world: &World) -> bool {
        let hook_chain = self.build_hook_chain(entity, world);
        Self::has_hook_step_matching(&hook_chain, |step| step.element_hooks.moves_elements())
    }

    /// Whether the active tool or an attached extension removes elements.
    ///
    /// Delete falls through to the entity rule when nothing can: the gate the
    /// editor asks before it queues an element removal.
    pub fn active_tool_removes_elements(&self, entity: Entity, world: &World) -> bool {
        let hook_chain = self.build_hook_chain(entity, world);
        Self::has_hook_step_matching(&hook_chain, |step| {
            step.element_hooks.remove_elements.is_some()
        })
    }

    /// Hands `moves` to the active tool's write-back and to every attached
    /// extension's, and answers whether anything took them.
    ///
    /// Every writer is called: a tool writes its own elements and an extension
    /// its own, so each one ignores the ids it does not know. The editor's gizmo
    /// drag and its undo step both write through this one call, so a tool sees
    /// no difference between a live drag and a restored value.
    pub fn set_element_transforms(
        &self,
        entity: Entity,
        moves: &[ElementMove],
        world: &mut World,
    ) -> bool {
        let mut has_written_transforms = false;
        for step in self.build_hook_chain(entity, world) {
            if let Some(write_back) = step.element_hooks.set_transforms {
                write_back(entity, moves, world);
                has_written_transforms = true;
            }
        }
        has_written_transforms
    }

    /// The extra coordinate frames the active tool and its attached extensions
    /// offer for `selected_element_ids`, in their own order.
    ///
    /// Empty when no tool is active, nothing brings frames, or they have
    /// nothing to say about this selection.
    pub fn collect_active_frames(
        &self,
        entity: Entity,
        selected_element_ids: &[u64],
        world: &World,
    ) -> Vec<CoordinateFrame> {
        let hook_chain = self.build_hook_chain(entity, world);
        Self::collect_hook_rows(
            &hook_chain,
            |_| true,
            |step, frames| {
                if let Some(report_frames) = step.element_hooks.report_frames {
                    report_frames(entity, selected_element_ids, world, frames);
                }
            },
            |_: &CoordinateFrame, _: &CoordinateFrame| false,
        )
    }

    /// The menu rows the active tool and its attached extensions add for
    /// `selected_element_ids`.
    ///
    /// The base tool's rows come first, then each extension's in
    /// `(order, name)` order, so an extension's row always reads after what it
    /// extends. A row id the base already uses is skipped: an extension cannot
    /// replace a base entry, only add one beside it.
    ///
    /// Empty when no tool is active, nothing adds rows, or they have nothing to
    /// say about this selection.
    pub fn collect_element_menu_entries(
        &self,
        entity: Entity,
        kind_name: &str,
        selected_element_ids: &[u64],
        world: &World,
    ) -> Vec<ElementMenuEntry> {
        let hook_chain = self.build_hook_chain(entity, world);
        Self::collect_hook_rows(
            &hook_chain,
            |step| step.applies_to_kind(kind_name),
            |step, rows| {
                if let Some(report_menu) = step.element_hooks.report_menu_entries {
                    report_menu(entity, kind_name, selected_element_ids, world, rows);
                }
            },
            |known: &ElementMenuEntry, added: &ElementMenuEntry| known.id == added.id,
        )
    }

    /// Runs one of the active tool's menu rows, answering the commands it asks
    /// for.
    ///
    /// The base tool is asked first; an extension answers only when the base
    /// refuses the row, so an extension can add rows but never take one over.
    ///
    /// # Errors
    ///
    /// Returns a message when no tool is active, when nothing adds a menu, or
    /// when nobody claims `row_id`, so a menu row nobody registered is reported
    /// instead of silently running nothing.
    pub fn run_element_menu_entry(
        &self,
        entity: Entity,
        kind_name: &str,
        selected_element_ids: &[u64],
        row_id: &str,
        world: &World,
    ) -> Result<Vec<EditorCommand>, String> {
        // Step 1: the base tool answers, or refuses by naming what it adds.
        let Some(tool) = self.active_tool_record() else {
            return Err(format!("no tool is active, so '{row_id}' has no menu row"));
        };
        let base_outcome = match tool.element_hooks.run_menu_entry {
            Some(run) => run(entity, kind_name, selected_element_ids, row_id, world),
            None => Err(format!("the tool '{}' adds no menu rows", tool.name)),
        };
        if base_outcome.is_ok() {
            return base_outcome;
        }
        // Step 2: ask the attached extensions, and answer the first that takes
        // the row.
        let hook_chain = self.build_hook_chain(entity, world);
        if let Some(commands) = Self::resolve_first_hook_success(
            &hook_chain,
            |step| step.extension.is_some() && step.applies_to_kind(kind_name),
            |step| {
                step.element_hooks
                    .run_menu_entry
                    .map(|run| run(entity, kind_name, selected_element_ids, row_id, world))
            },
        ) {
            return Ok(commands);
        }
        // Nobody took the row, so the base tool's refusal is the answer.
        base_outcome
    }

    /// Inserts one element through the active tool or an attached extension,
    /// answering its id.
    ///
    /// The base tool is asked first, then the extensions in order; an extension
    /// adds an element of its own kind, which the base refuses by not knowing
    /// it. `None` when nothing can insert, which the caller reports as a refused
    /// edit instead of writing nothing.
    pub fn insert_element(
        &self,
        entity: Entity,
        kind_name: &str,
        requested_element_id: Option<u64>,
        transform: ElementTransform,
        world: &mut World,
    ) -> Option<u64> {
        let hook_chain = self.build_hook_chain(entity, world);
        Self::resolve_hook_answer(
            &hook_chain,
            |step| step.applies_to_kind(kind_name),
            None,
            |step| {
                step.element_hooks
                    .insert_element
                    .map(|insert| insert(entity, kind_name, requested_element_id, transform, world))
            },
        )
    }

    /// Removes elements through the active tool and every attached extension,
    /// answering how many went.
    ///
    /// `None` when no tool is active or nothing can remove elements of this
    /// kind. `Some(0)` when a remove hook ran but removed nothing.
    pub fn remove_elements(
        &self,
        entity: Entity,
        kind_name: &str,
        element_ids: &[u64],
        world: &mut World,
    ) -> Option<usize> {
        let mut total_removed_count = None;
        for step in self.build_hook_chain(entity, world) {
            if !step.applies_to_kind(kind_name) {
                continue;
            }
            if let Some(remove) = step.element_hooks.remove_elements {
                let removed_count = remove(entity, kind_name, element_ids, world);
                total_removed_count = Some(total_removed_count.unwrap_or(0) + removed_count);
            }
        }
        total_removed_count
    }

    /// What the active tool and its attached extensions make of a press on one
    /// element of the kind named `kind_name`.
    ///
    /// The base tool is asked first, and an extension is asked only while the
    /// answer so far is [`PressResponse::Default`]. The first answer that is not
    /// `Default` wins.
    pub fn respond_to_element_press(
        &self,
        entity: Entity,
        element_id: u64,
        kind_name: &str,
        click: SelectionClick,
        selected_element_ids: &[u64],
        world: &World,
    ) -> PressResponse {
        let hook_chain = self.build_hook_chain(entity, world);
        Self::resolve_hook_answer(
            &hook_chain,
            |step| step.applies_to_kind(kind_name),
            PressResponse::Default,
            |step| {
                step.element_hooks
                    .respond_to_press
                    .map(|press| press(entity, element_id, click, selected_element_ids, world))
            },
        )
    }

    /// What the active tool and its attached extensions make of a key press over
    /// its element selection.
    ///
    /// Same chain as [`Self::respond_to_element_press`]: the base tool first,
    /// then the extensions attached to `entity` in `(order, name)` order. An
    /// extension is asked only for a chord it declares. When two extensions
    /// declare one chord, the lower `order` is asked first, and the first answer
    /// that is not `Default` wins.
    ///
    /// [`KeyResponse::Default`] when nothing claims the key, so the editor's own
    /// rule and then the keybindings still see it.
    pub fn respond_to_element_key(
        &self,
        entity: Entity,
        kind_name: &str,
        chord: &str,
        selected_element_ids: &[u64],
        world: &World,
    ) -> KeyResponse {
        let hook_chain = self.build_hook_chain(entity, world);
        Self::resolve_hook_answer(
            &hook_chain,
            |step| step.applies_to_key(kind_name, chord),
            KeyResponse::Default,
            |step| {
                step.element_hooks
                    .respond_to_key
                    .map(|answer| answer(entity, chord, selected_element_ids, world))
            },
        )
    }

    /// Tells the active tool that the element selection changed.
    ///
    /// Called for every change whatever made it, so a tool that mirrors the
    /// selection somewhere hears about an undo the same way it hears about a
    /// click.
    pub fn notify_element_selection_changed(
        &self,
        entity: Entity,
        previous_element_ids: &[u64],
        current_element_ids: &[u64],
        world: &World,
    ) {
        if let Some(changed) = self
            .active_tool_record()
            .and_then(|tool| tool.element_hooks.on_selection_changed)
        {
            changed(entity, previous_element_ids, current_element_ids, world);
        }
    }

    /// The registered tools, in registration order.
    pub fn tools(&self) -> &[RegisteredTool] {
        &self.tools
    }

    /// The component tools `entity` is offered, in registration order.
    ///
    /// A tool is offered only when it is not global and the entity carries the
    /// component it declares. The viewport toolbar draws one row per entry and
    /// names it by the tool's own name; the built-ins are global, so they never
    /// appear here.
    pub fn collect_offered_component_tools(
        &self,
        entity: Entity,
        world: &World,
    ) -> Vec<&RegisteredTool> {
        self.tools
            .iter()
            .filter(|tool| tool.is_offered_for(entity, world))
            .collect()
    }

    /// The active tool's name, or `None` when no tool is active.
    pub fn active_tool_name(&self) -> Option<&str> {
        self.active_tool_name.as_deref()
    }

    /// The built-in tool that was active last, or Translate when no built-in
    /// has been chosen yet. It is where leaving a component tool goes back to.
    pub fn last_builtin_tool(&self) -> BuiltinTool {
        self.last_builtin_tool.unwrap_or(BuiltinTool::Translate)
    }

    /// Returns whether `tool_name` is a registered tool's name.
    pub fn contains(&self, tool_name: &str) -> bool {
        self.tools
            .iter()
            .any(|tool| tool.name.eq_ignore_ascii_case(tool_name))
    }

    /// Makes the tool `tool_name` active, or clears the active tool with `None`.
    ///
    /// # Errors
    ///
    /// Returns a message naming the tools that exist when `tool_name` is not one
    /// of them, so a scripted line or a row that names a tool nobody registered
    /// says so instead of silently doing nothing.
    pub fn set_active(&mut self, tool_name: Option<&str>) -> Result<(), String> {
        match tool_name {
            None => {
                self.active_tool_name = None;
                Ok(())
            }
            Some(tool_name) => {
                let Some(tool) = self
                    .tools
                    .iter()
                    .find(|tool| tool.name.eq_ignore_ascii_case(tool_name))
                else {
                    let known_names: Vec<&str> =
                        self.tools.iter().map(|tool| tool.name.as_str()).collect();
                    return Err(format!(
                        "no tool is named '{tool_name}'; the registered tools are {}",
                        known_names.join(", ")
                    ));
                };
                if let Some(builtin) = BuiltinTool::from_name(&tool.name) {
                    self.last_builtin_tool = Some(builtin);
                }
                self.active_tool_name = Some(tool.name.clone());
                Ok(())
            }
        }
    }
}

impl pill_engine::Resource for ToolRegistry {
    /// Infrastructure, not game state: Play leaves this value alone and Stop
    /// does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    fn shared_name() -> Option<&'static str> {
        Some(RESOURCE_NAME)
    }
}

impl fmt::Display for ToolRegistry {
    /// One line per tool, the active one marked. An extension follows the tool
    /// it extends, indented and marked with where it sits in the chain.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for tool in &self.tools {
            let is_active = self.active_tool_name.as_deref() == Some(tool.name.as_str());
            writeln!(
                formatter,
                "{}{} ({})",
                if is_active { "* " } else { "  " },
                tool.label,
                tool.name
            )?;
            for extension in self
                .extensions
                .iter()
                .filter(|extension| extension.base_tool_name.eq_ignore_ascii_case(&tool.name))
            {
                writeln!(
                    formatter,
                    "    + {} (order {})",
                    extension.name, extension.order
                )?;
            }
        }
        Ok(())
    }
}

// =============================================================================
// The space each tool remembers
// =============================================================================

/// The shared name [`ToolSpaceChoices`] registers under, so every artifact
/// that compiles this crate finds one set of choices.
pub const SPACE_CHOICES_RESOURCE_NAME: &str = "pill_editor_core::ToolSpaceChoices";

/// The gizmo space one tool was last on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpaceChoice {
    /// The space setting that was in force.
    pub space: GizmoSpace,
    /// The tool frame it was in, when that was one of the tool's own frames.
    pub tool_frame: Option<u8>,
}

/// The gizmo space and tool frame each tool was last switched to, for the
/// session.
///
/// The gizmo's space is a setting the editor settings file keeps, so it can only
/// name World or Local. A tool frame is session state: this resource remembers
/// which frame a tool was on, so choosing another tool and coming back returns
/// to it. A tool that was never switched has no entry here.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolSpaceChoices {
    choices_by_tool: BTreeMap<String, SpaceChoice>,
}

impl ToolSpaceChoices {
    /// What `tool_name` was last on, or `None` when it was never switched.
    pub fn find_choice(&self, tool_name: &str) -> Option<SpaceChoice> {
        self.choices_by_tool.get(tool_name).copied()
    }

    /// Records that `tool_name` is now on `space`, in `tool_frame` when that is
    /// one of the tool's frames.
    pub fn remember(&mut self, tool_name: &str, space: GizmoSpace, tool_frame: Option<u8>) {
        self.choices_by_tool
            .insert(tool_name.to_string(), SpaceChoice { space, tool_frame });
    }
}

impl pill_engine::Resource for ToolSpaceChoices {
    /// Infrastructure, not game state: Play leaves this value alone and Stop
    /// does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    fn shared_name() -> Option<&'static str> {
        Some(SPACE_CHOICES_RESOURCE_NAME)
    }
}

// =============================================================================
// World access
// =============================================================================

/// Returns the world's tool registry, registering its type and inserting the
/// built-ins when the world has none.
///
/// Every writer goes through this function so the three built-ins are present
/// even in a world built by a test or by a headless run that never drew the
/// viewport toolbar.
pub fn tool_registry_mut(world: &mut World) -> &mut ToolRegistry {
    crate::commands::ensure_resource::<ToolRegistry>(world)
}

/// The frames the active tool offers for what the gizmo draws on: the element
/// selection's own entity, or the primary entity when no element is selected.
///
/// The space row, the snapshot and the per-tool memory all read the frames
/// here, so one index names the same frame in each of them.
pub fn collect_selection_frames(world: &World) -> Vec<CoordinateFrame> {
    let Some(registry) = world.get_resource::<ToolRegistry>() else {
        return Vec::new();
    };
    let selection = world.get_resource::<EditorSelection>();
    let (entity, selected_element_ids) = match selection {
        Some(selection) => (
            selection
                .elements()
                .element_owner()
                .or_else(|| selection.primary_entity()),
            selection
                .elements()
                .elements()
                .iter()
                .map(|element| element.id)
                .collect::<Vec<u64>>(),
        ),
        None => (None, Vec::new()),
    };
    match entity {
        Some(entity) => registry.collect_active_frames(entity, &selected_element_ids, world),
        None => Vec::new(),
    }
}

/// What a tool acts on: an entity, a kind name, and the selected element ids in
/// selection order.
///
/// The entity is the one the element selection belongs to, or the primary
/// entity when no element is selected yet. The menu, the key hook and the
/// snapshot all read it here, so they are told about the same subject. A press
/// takes its entity and kind from the handle it hit instead.
pub fn find_element_selection_subject(world: &World) -> Option<(Entity, String, Vec<u64>)> {
    let selection = world.get_resource::<EditorSelection>()?;
    let elements = selection.elements();
    let entity = elements
        .element_owner()
        .or_else(|| selection.primary_entity())?;
    let element_ids = elements
        .elements()
        .iter()
        .map(|element| element.id)
        .collect::<Vec<u64>>();
    Some((entity, elements.kind().to_string(), element_ids))
}

/// Makes `tool_name` the active tool, or clears the active tool with `None`,
/// and puts the gizmo back on the space that tool was last on.
///
/// Choosing a tool is not a space change on its own: a tool nobody switched
/// leaves the gizmo where it is. A tool that was on a frame comes back on it
/// while it still offers that frame, so switching between two tools with their
/// own frames keeps each one's frame.
///
/// # Errors
///
/// Returns the registry's refusal when no tool has that name, and changes
/// nothing then.
pub fn activate_tool(world: &mut World, tool_name: Option<&str>) -> Result<(), String> {
    // Step 1: make the tool active, or refuse a name nobody registered.
    tool_registry_mut(world).set_active(tool_name)?;
    // Step 2: read the frames the new tool offers for the current selection.
    let offered_frames = collect_selection_frames(world);
    // Step 3: make sure the gizmo state and the per-tool memory exist.
    crate::commands::ensure_resource::<GizmoState>(world);
    crate::commands::ensure_resource::<ToolSpaceChoices>(world);
    // Step 4: put the gizmo back on the space this tool was last on.
    let space_choices = world
        .get_resource::<ToolSpaceChoices>()
        .cloned()
        .unwrap_or_default();
    if let Some(state) = world.get_resource_mut::<GizmoState>() {
        crate::gizmo::restore_tool_space(state, &space_choices, tool_name, offered_frames.len());
    }
    Ok(())
}

/// Returns the active tool's name, or `None` when no tool is active.
pub fn find_active_tool_name(engine: &Engine) -> Option<String> {
    engine
        .world()
        .get_resource::<ToolRegistry>()
        .and_then(|registry| registry.active_tool_name().map(str::to_string))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A tool that is not a built-in, the first half of the pair that proves
    /// the registry replaces rather than appends.
    struct ProbeTool;

    impl EditorTool for ProbeTool {
        fn name(&self) -> &'static str {
            "probe"
        }

        fn label(&self) -> &'static str {
            "Probe"
        }

        fn is_global(&self) -> bool {
            false
        }
    }

    /// A tool with the probe's name and another label: what a reloaded image
    /// reports, which must take the first one's slot.
    struct ReloadedProbeTool;

    impl EditorTool for ReloadedProbeTool {
        fn name(&self) -> &'static str {
            "probe"
        }

        fn label(&self) -> &'static str {
            "Probe reloaded"
        }

        fn is_global(&self) -> bool {
            false
        }
    }

    #[test]
    fn a_fresh_registry_lists_the_three_builtins_and_no_active_tool() {
        let registry = ToolRegistry::default();
        let tool_names: Vec<&str> = registry
            .tools()
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        assert_eq!(tool_names, ["translate", "rotate", "scale"]);
        assert_eq!(registry.active_tool_name(), None);
        assert!(registry.tools().iter().all(|tool| tool.is_global));
    }

    /// The registry keeps the last built-in that activated, so leaving a
    /// component tool knows which built-in to go back to.
    #[test]
    fn leaving_a_component_tool_returns_to_the_last_builtin() {
        let mut registry = ToolRegistry::default();
        assert_eq!(
            registry.last_builtin_tool(),
            BuiltinTool::Translate,
            "the default tool stands in until a built-in is chosen"
        );
        registry.set_active(Some("rotate")).unwrap();
        registry.register_tool(&ProbeTool);
        registry.set_active(Some("probe")).unwrap();
        assert_eq!(registry.active_tool_name(), Some("probe"));
        assert_eq!(
            registry.last_builtin_tool(),
            BuiltinTool::Rotate,
            "the built-in chosen before the component tool is the one kept"
        );
        registry.set_active(None).unwrap();
        assert_eq!(
            registry.last_builtin_tool(),
            BuiltinTool::Rotate,
            "clearing the active tool keeps the last built-in"
        );
    }

    /// A component tool over the engine's transform component, named by its
    /// `::` suffix - the spelling a crate uses without knowing the module path.
    struct TransformTool;

    impl EditorTool for TransformTool {
        fn name(&self) -> &'static str {
            "transform"
        }

        fn label(&self) -> &'static str {
            "Transform"
        }

        fn is_global(&self) -> bool {
            false
        }

        fn required_component_name(&self) -> Option<&'static str> {
            Some("TransformComponent")
        }
    }

    /// A world with one entity that carries a transform and one that carries
    /// nothing.
    fn component_tool_world() -> (World, Entity, Entity) {
        let mut world = World::default();
        world.register_component::<pill_engine::TransformComponent>();
        let carrier = world
            .create_entity()
            .with(pill_engine::TransformComponent::default())
            .build()
            .expect("the carrier builds");
        let plain_entity = world
            .create_entity()
            .build()
            .expect("the plain entity builds");
        (world, carrier, plain_entity)
    }

    /// A tool is offered only for an entity that carries the component it
    /// names, matched by the name's `::` suffix.
    #[test]
    fn a_component_tool_is_offered_only_for_an_entity_that_carries_its_component() {
        let (world, carrier, plain_entity) = component_tool_world();
        let mut registry = ToolRegistry::default();
        registry.register_tool(&TransformTool);
        registry.register_tool(&ProbeTool);

        let offered_tools = registry.collect_offered_component_tools(carrier, &world);
        let offered_tool_names: Vec<&str> = offered_tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        assert_eq!(
            offered_tool_names,
            ["transform"],
            "the suffix spelling matches the carrier's component"
        );
        assert!(
            registry
                .collect_offered_component_tools(plain_entity, &world)
                .is_empty(),
            "an entity that carries nothing is offered nothing"
        );
    }

    /// The name match reads a component's registered name in full and by its
    /// `::` suffix, and finds nothing for an entity that does not carry it.
    #[test]
    fn a_component_name_matches_in_full_and_by_its_suffix() {
        let (world, carrier, plain_entity) = component_tool_world();
        let registered_component_names = world
            .entity_component_names(carrier)
            .expect("the carrier is alive");
        assert_eq!(
            registered_component_names.len(),
            1,
            "one component, registered once"
        );
        let full_component_name = registered_component_names[0].as_str();
        assert!(
            has_component_named(&world, carrier, full_component_name),
            "{full_component_name} is the carrier's own name"
        );
        let name_suffix = full_component_name
            .rsplit("::")
            .next()
            .unwrap_or(full_component_name);
        assert!(
            has_component_named(&world, carrier, name_suffix),
            "{name_suffix} matches by suffix"
        );
        assert!(!has_component_named(&world, carrier, "Missing"));
        assert!(!has_component_named(&world, plain_entity, name_suffix));
    }

    /// A global tool and a tool that names no component are never offered:
    /// the built-ins need no row of their own and a fixture stays out of the
    /// viewport toolbar.
    #[test]
    fn globals_and_component_tools_without_a_component_are_never_offered() {
        let (world, carrier, _) = component_tool_world();
        let registry = ToolRegistry::default();
        assert!(
            registry
                .collect_offered_component_tools(carrier, &world)
                .is_empty(),
            "the three built-ins are global"
        );
        let mut probe_registry = ToolRegistry::default();
        probe_registry.register_tool(&ProbeTool);
        assert!(
            probe_registry
                .collect_offered_component_tools(carrier, &world)
                .is_empty(),
            "a non-global tool that names no component is offered nowhere"
        );
    }

    /// The record keeps the component declaration a tool names, which is what
    /// the offer rule reads.
    #[test]
    fn a_registered_tool_keeps_its_component_declaration() {
        let component_tool_record = RegisteredTool::from_tool(&TransformTool);
        assert_eq!(
            component_tool_record.required_component_name.as_deref(),
            Some("TransformComponent")
        );
        let bare_record = RegisteredTool::from_tool(&ProbeTool);
        assert_eq!(bare_record.required_component_name, None);
    }

    #[test]
    fn registering_a_name_twice_replaces_the_record_in_place() {
        let mut registry = ToolRegistry::default();
        registry.register_tool(&ProbeTool);
        registry.register_tool(&ReloadedProbeTool);
        let probe_tools: Vec<&RegisteredTool> = registry
            .tools()
            .iter()
            .filter(|tool| tool.name == "probe")
            .collect();
        assert_eq!(probe_tools.len(), 1, "a reload must not duplicate a row");
        assert_eq!(probe_tools[0].label, "Probe reloaded");
        assert!(!probe_tools[0].is_global, "a component tool is not global");
    }

    #[test]
    fn activating_a_tool_refuses_a_name_nobody_registered() {
        let mut registry = ToolRegistry::default();
        registry.set_active(Some("rotate")).expect("rotate exists");
        assert_eq!(registry.active_tool_name(), Some("rotate"));
        registry.set_active(None).expect("clearing always works");
        assert_eq!(registry.active_tool_name(), None);

        let refusal = registry
            .set_active(Some("nope"))
            .expect_err("an unregistered name is refused");
        assert!(
            refusal.contains("translate"),
            "the refusal names the tools that exist: {refusal}"
        );
        assert_eq!(
            registry.active_tool_name(),
            None,
            "a refused activation changes nothing"
        );
    }

    /// A tool that reports one kind and one element, as an extension's editor
    /// crate declares them: plain functions, so a reload swaps them.
    struct ElementProbeTool;

    impl EditorTool for ElementProbeTool {
        fn name(&self) -> &'static str {
            "elements_probe"
        }

        fn label(&self) -> &'static str {
            "Elements probe"
        }

        fn is_global(&self) -> bool {
            false
        }
    }

    fn probe_kinds(reported_kinds: &mut Vec<ElementKind>) {
        let mut kind = ElementKind::new("probe point");
        kind.allows_multi_select = false;
        reported_kinds.push(kind);
    }

    fn probe_elements(_entity: Entity, _world: &World, reported_elements: &mut Vec<ToolElement>) {
        reported_elements.push(ToolElement {
            id: 7,
            kind: "probe point".to_string(),
            transform: ElementTransform::from_translation([1.0, 2.0, 3.0]),
        });
    }

    fn element_probe_hooks() -> ToolElementHooks {
        ToolElementHooks {
            report_kinds: Some(probe_kinds),
            report_elements: Some(probe_elements),
            ..ToolElementHooks::default()
        }
    }

    /// The reporting half belongs to the active tool: it answers nothing
    /// without one, its kinds are found by name, and re-registering the tool
    /// without hooks drops them.
    #[test]
    fn a_plugin_tool_reports_elements_only_while_active() {
        let mut world = World::default();
        let entity = world.create_entity().build().expect("entity builds");
        let mut registry = ToolRegistry::default();
        registry.register_tool_with_hooks(&ElementProbeTool, element_probe_hooks());
        assert!(
            registry.collect_active_kinds(entity, &world).is_empty(),
            "no active tool reports nothing"
        );
        assert!(registry.collect_active_elements(entity, &world).is_empty());

        registry
            .set_active(Some("elements_probe"))
            .expect("the probe is registered");
        let kinds = registry.collect_active_kinds(entity, &world);
        assert_eq!(kinds.len(), 1);
        assert_eq!(kinds[0].name, "probe point");
        assert!(!kinds[0].allows_multi_select);
        assert_eq!(
            registry
                .find_active_kind("probe point")
                .map(|kind| kind.size_pixels),
            Some(9.0)
        );
        assert!(registry.find_active_kind("missing").is_none());
        let elements = registry.collect_active_elements(entity, &world);
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0].id, 7);
        assert_eq!(elements[0].transform.translation, [1.0, 2.0, 3.0]);

        registry.register_tool(&ElementProbeTool);
        assert!(
            registry.collect_active_kinds(entity, &world).is_empty(),
            "a record registered without hooks reports no elements"
        );
    }

    /// The two kinds a frame's test elements belong to.
    fn frame_kinds() -> Vec<ElementKind> {
        let mut point_kind = ElementKind::new("point");
        point_kind.color = [0.2, 0.4, 0.8, 1.0];
        let mut tangent_kind = ElementKind::new("tangent");
        tangent_kind.color = [0.2, 0.8, 0.4, 1.0];
        tangent_kind.allows_box_select = false;
        vec![point_kind, tangent_kind]
    }

    /// Three points on a line and a tangent above them, plus an element of a
    /// kind no kind describes, as a tool reports them for one entity.
    fn frame_report() -> Vec<ToolElement> {
        let point_element = |id: u64, x: f32| ToolElement {
            id,
            kind: "point".to_string(),
            transform: ElementTransform::from_translation([x, 0.0, 0.0]),
        };
        vec![
            point_element(0, 0.0),
            point_element(1, 1.0),
            point_element(2, 2.0),
            ToolElement {
                id: 10,
                kind: "tangent".to_string(),
                transform: ElementTransform::from_translation([0.0, 1.0, 0.0]),
            },
            ToolElement {
                id: 11,
                kind: "unknown".to_string(),
                transform: ElementTransform::from_translation([0.0, 0.0, 1.0]),
            },
        ]
    }

    /// A frame's handles carry the kind's look, the selection's colour and the
    /// hover style, and every one sits in the element band.
    #[test]
    fn element_handles_style_the_selection_and_the_hover() {
        let mut world = World::default();
        let entity = world.create_entity().build().expect("entity builds");
        let kinds = frame_kinds();
        let reported_elements = frame_report();
        let mut selected = ElementSelection::default();
        selected.set("point".to_string(), vec![ElementRef { entity, id: 1 }]);

        // A fresh build with nothing hovered: the second point is the only one
        // drawn as selected, and the rest keep their kind's colour.
        let (idle_handles, handle_map) = build_element_handles(
            &reported_elements,
            &kinds,
            entity,
            &selected,
            HandleStates::default(),
        );
        assert_eq!(idle_handles.len(), reported_elements.len());
        assert_eq!(idle_handles[1].color, SELECTED_ELEMENT_COLOR);
        assert!(idle_handles[1].selected);
        assert!(!idle_handles[0].selected);
        assert_eq!(idle_handles[0].color, kinds[0].color);
        assert_eq!(idle_handles[3].color, kinds[1].color);
        // A kind the tool does not describe still draws, with the defaults.
        assert_eq!(idle_handles[4].color, ElementKind::new("unknown").color);
        assert_eq!(idle_handles[4].shape, GizmoPointShape::Circle);

        // Every handle is in the element band, and the handle map answers what
        // the handle picks.
        for element_handle in &idle_handles {
            assert!(
                crate::gizmo::element_handle_slot(element_handle.handle_id).is_some(),
                "an element handle never reads as a gizmo handle"
            );
        }
        let tangent_target = handle_map
            .target(idle_handles[3].handle_id)
            .expect("the tangent is mapped");
        assert_eq!(tangent_target.entity, entity);
        assert_eq!(tangent_target.element_id, 10);
        assert_eq!(tangent_target.kind_name, "tangent");

        // Hovering the first point brightens it and leaves the selected point
        // alone.
        let handle_states = HandleStates {
            hovered_handle_id: Some(idle_handles[0].handle_id),
            active_handle_id: None,
        };
        let (hovered_handles, _) =
            build_element_handles(&reported_elements, &kinds, entity, &selected, handle_states);
        assert_ne!(hovered_handles[0].color, idle_handles[0].color);
        assert!(hovered_handles[0].color[0] > idle_handles[0].color[0]);
        assert_eq!(hovered_handles[1].color, SELECTED_ELEMENT_COLOR);
    }

    /// The hit test covers the square a drawn mark fills: a press inside it
    /// hits and a press past it misses, on either axis on its own.
    #[test]
    fn an_element_handle_covers_its_pick_square() {
        let mut world = World::default();
        let entity = world.create_entity().build().expect("entity builds");
        let (handles, _) = build_element_handles(
            &frame_report(),
            &frame_kinds(),
            entity,
            &ElementSelection::default(),
            HandleStates::default(),
        );
        let point_handle = &handles[0];
        let reach_pixels =
            point_handle.size_pixels * 0.5 + ELEMENT_PICK_SLACK_PIXELS + HANDLE_HIT_PADDING_PIXELS;
        assert!(point_handle.covers_pixel(100.0 + reach_pixels, 100.0, (100.0, 100.0)));
        assert!(point_handle.covers_pixel(100.0, 100.0 - reach_pixels, (100.0, 100.0)));
        assert!(!point_handle.covers_pixel(100.0 + reach_pixels + 0.5, 100.0, (100.0, 100.0)));
        assert!(!point_handle.covers_pixel(100.0, 100.0 + reach_pixels + 0.5, (100.0, 100.0)));
    }

    /// The hit box reaches past the drawn mark: a press four pixels outside
    /// the point's nine-pixel square still picks it.
    #[test]
    fn a_widened_hit_box_reaches_past_an_element_mark() {
        let mut world = World::default();
        let entity = world.create_entity().build().expect("entity builds");
        let (handles, _) = build_element_handles(
            &frame_report(),
            &frame_kinds(),
            entity,
            &ElementSelection::default(),
            HandleStates::default(),
        );
        let point_handle = &handles[0];
        let drawn_half_size_pixels = point_handle.size_pixels * 0.5;
        assert!(
            point_handle.covers_pixel(100.0 + drawn_half_size_pixels + 4.0, 100.0, (100.0, 100.0)),
            "a press four pixels past the drawn mark still picks the point"
        );
        assert!(
            point_handle.covers_pixel(100.0, 100.0 - drawn_half_size_pixels - 4.0, (100.0, 100.0)),
            "the widening reaches on every side"
        );
    }

    /// Where widened element pick squares overlap, the handle nearest the eye
    /// answers, the later reported handle winning a tie.
    #[test]
    fn a_widened_element_pick_square_loses_to_a_nearer_handle() {
        let mut world = World::default();
        let entity = world.create_entity().build().expect("entity builds");
        let (handles, _) = build_element_handles(
            &frame_report(),
            &frame_kinds(),
            entity,
            &ElementSelection::default(),
            HandleStates::default(),
        );
        // The three point elements sit at x=0, 1 and 2 and all project onto
        // the same pixel, so the widened squares cover it together.
        let handle_centres = vec![Some((100.0, 100.0)); handles.len()];
        assert_eq!(
            pick_element_handle(&handles, &handle_centres, [3.0, 0.0, 0.0], 100.0, 100.0),
            Some(handles[2].handle_id),
            "from the +X side the nearer element answers"
        );
        assert_eq!(
            pick_element_handle(&handles, &handle_centres, [-3.0, 0.0, 0.0], 100.0, 100.0),
            Some(handles[0].handle_id),
            "from the -X side the other element answers"
        );
        assert_eq!(
            pick_element_handle(&handles, &handle_centres, [0.5, 0.0, 0.0], 100.0, 100.0),
            Some(handles[1].handle_id),
            "an equal distance keeps the later reported handle"
        );
        assert_eq!(
            pick_element_handle(&handles, &handle_centres, [0.5, 0.0, 0.0], 5.0, 5.0),
            None,
            "a press far from every square picks nothing"
        );
    }

    /// A marquee takes the first kind it covers, in the tool's own order, and
    /// leaves every other kind alone even when the rectangle covers it too.
    #[test]
    fn a_marquee_takes_one_kind_in_report_order() {
        let mut world = World::default();
        let entity = world.create_entity().build().expect("entity builds");
        let projected_element = |id: u64, kind: &str, x: f32, y: f32| ProjectedElement {
            element: ElementRef { entity, id },
            kind: kind.to_string(),
            x,
            y,
        };
        let projected_elements = vec![
            projected_element(0, "point", 10.0, 10.0),
            projected_element(1, "point", 20.0, 12.0),
            projected_element(2, "point", 30.0, 14.0),
            projected_element(10, "tangent", 15.0, 11.0),
        ];
        let kinds = frame_kinds();
        let point_marquee_selection = build_marquee_selection(
            &projected_elements,
            MarqueeRect::from_corners((5.0, 5.0), (35.0, 20.0)),
            &kinds,
        );
        assert_eq!(point_marquee_selection.kind(), "point");
        assert_eq!(point_marquee_selection.elements().len(), 3);
        assert_eq!(
            point_marquee_selection.elements()[2],
            ElementRef { entity, id: 2 },
            "the report's order is the selection's order"
        );

        // A rectangle over the tangent only finds nothing: the tangent's kind
        // does not allow box select, so the marquee never takes it.
        let tangent_marquee_selection = build_marquee_selection(
            &projected_elements,
            MarqueeRect::from_corners((14.0, 10.0), (16.0, 12.0)),
            &kinds,
        );
        assert!(
            tangent_marquee_selection.is_empty(),
            "a kind without box select is never marquee-selected"
        );

        // A rectangle over nothing is an empty selection, which the caller
        // records as a clear.
        let empty_area_selection = build_marquee_selection(
            &projected_elements,
            MarqueeRect::from_corners((90.0, 90.0), (99.0, 99.0)),
            &kinds,
        );
        assert!(empty_area_selection.is_empty());
    }

    /// A rectangle built from corners in any direction keeps its edges ordered.
    #[test]
    fn marquee_rects_order_their_corners() {
        let rect = MarqueeRect::from_corners((40.0, 60.0), (10.0, 20.0));
        assert_eq!(rect.min_x, 10.0);
        assert_eq!(rect.min_y, 20.0);
        assert_eq!(rect.max_x, 40.0);
        assert_eq!(rect.max_y, 60.0);
        assert!(rect.contains(10.0, 20.0), "the edges are included");
        assert!(!rect.contains(9.0, 20.0));
    }

    /// The moves a probe tool's write-back was handed, so a test can read them
    /// back out of the world.
    #[derive(Clone, Debug, Default, PartialEq)]
    struct ProbeWrites(Vec<ElementMove>);

    impl pill_engine::Resource for ProbeWrites {}

    /// A tool that takes element moves and answers with one frame of its own.
    struct WritingProbeTool;

    impl EditorTool for WritingProbeTool {
        fn name(&self) -> &'static str {
            "writing_probe"
        }

        fn label(&self) -> &'static str {
            "Writing probe"
        }

        fn is_global(&self) -> bool {
            false
        }
    }

    fn probe_set_transforms(_entity: Entity, moves: &[ElementMove], world: &mut World) {
        if world.get_resource::<ProbeWrites>().is_none() {
            world.insert_resource(ProbeWrites::default());
        }
        if let Some(probe_writes) = world.get_resource_mut::<ProbeWrites>() {
            probe_writes.0.extend_from_slice(moves);
        }
    }

    fn probe_frames(
        _entity: Entity,
        _selected_element_ids: &[u64],
        _world: &World,
        offered_frames: &mut Vec<CoordinateFrame>,
    ) {
        offered_frames.push(CoordinateFrame {
            name: "probe frame".to_string(),
            rotation: [0.0, 0.0, 0.0, 1.0],
        });
    }

    /// The write-back and the frames report belong to the active tool: with no
    /// tool active nothing takes a move and nothing reports a frame.
    #[test]
    fn the_active_tool_takes_moves_and_reports_frames() {
        let mut world = World::default();
        let entity = world.create_entity().build().expect("entity builds");
        let mut registry = ToolRegistry::default();
        registry.register_tool_with_hooks(
            &WritingProbeTool,
            ToolElementHooks {
                set_transforms: Some(probe_set_transforms),
                report_frames: Some(probe_frames),
                ..ToolElementHooks::default()
            },
        );
        let moves = vec![ElementMove {
            element_id: 3,
            transform: ElementTransform::from_translation([4.0, 5.0, 6.0]),
        }];
        assert!(
            !registry.set_element_transforms(entity, &moves, &mut world),
            "no active tool takes a move"
        );
        assert!(registry
            .collect_active_frames(entity, &[3], &world)
            .is_empty());

        registry
            .set_active(Some("writing_probe"))
            .expect("the probe is registered");
        assert!(registry.set_element_transforms(entity, &moves, &mut world));
        let probe_writes = world
            .get_resource::<ProbeWrites>()
            .expect("the probe took the moves")
            .clone();
        assert_eq!(probe_writes.0, moves);
        let frames = registry.collect_active_frames(entity, &[3], &world);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].name, "probe frame");
    }

    /// A space choice belongs to the tool it was made under: another tool's
    /// choice leaves it alone, and choosing again replaces it.
    #[test]
    fn space_choices_remember_each_tool() {
        let mut space_choices = ToolSpaceChoices::default();
        assert!(space_choices.find_choice("fixture").is_none());
        space_choices.remember("fixture", GizmoSpace::Local, Some(1));
        space_choices.remember("other", GizmoSpace::Local, None);
        assert_eq!(
            space_choices.find_choice("fixture"),
            Some(SpaceChoice {
                space: GizmoSpace::Local,
                tool_frame: Some(1),
            })
        );
        assert_eq!(
            space_choices.find_choice("other"),
            Some(SpaceChoice {
                space: GizmoSpace::Local,
                tool_frame: None,
            })
        );
        space_choices.remember("fixture", GizmoSpace::World, None);
        assert_eq!(
            space_choices.find_choice("fixture"),
            Some(SpaceChoice {
                space: GizmoSpace::World,
                tool_frame: None,
            })
        );
    }

    /// A marker resource. While it is in the world, the probe's press hook
    /// answers with the editor's rule instead of its own. No test inserts it.
    #[derive(Clone, Debug, Default, PartialEq)]
    struct ProbeTrace {
        presses: Vec<(u64, bool)>,
        keys: Vec<String>,
        selection_changes: Vec<(usize, usize)>,
    }

    impl pill_engine::Resource for ProbeTrace {}

    /// A tool that overrides presses, takes keys, hears selection changes and
    /// edits its element set.
    struct OverridingProbeTool;

    impl EditorTool for OverridingProbeTool {
        fn name(&self) -> &'static str {
            "overriding_probe"
        }

        fn label(&self) -> &'static str {
            "Overriding probe"
        }

        fn is_global(&self) -> bool {
            false
        }
    }

    /// Fills the menu with one row per kind, so the test reads the kind and
    /// the selection count back out of the row.
    fn probe_menu(
        _entity: Entity,
        kind_name: &str,
        selected_element_ids: &[u64],
        _world: &World,
        menu_entries: &mut Vec<ElementMenuEntry>,
    ) {
        menu_entries.push(ElementMenuEntry {
            id: format!("{kind_name} row"),
            label: format!("{kind_name} row for {}", selected_element_ids.len()),
        });
    }

    fn probe_menu_run(
        _entity: Entity,
        kind_name: &str,
        _selected_element_ids: &[u64],
        row_id: &str,
        _world: &World,
    ) -> Result<Vec<EditorCommand>, String> {
        if row_id == "refuse" {
            return Err(format!("{kind_name} refuses {row_id}"));
        }
        Ok(Vec::new())
    }

    fn probe_insert(
        _entity: Entity,
        _kind_name: &str,
        requested_element_id: Option<u64>,
        _transform: ElementTransform,
        _world: &mut World,
    ) -> Option<u64> {
        // An id the caller asks for is honoured, which is what a restored
        // element needs; otherwise the tool chooses.
        Some(requested_element_id.unwrap_or(99))
    }

    fn probe_remove(
        _entity: Entity,
        _kind_name: &str,
        element_ids: &[u64],
        _world: &mut World,
    ) -> usize {
        element_ids.len()
    }

    fn probe_press(
        _entity: Entity,
        element_id: u64,
        click: SelectionClick,
        _selected_element_ids: &[u64],
        world: &World,
    ) -> PressResponse {
        // A world holding the marker resource asks for the editor's own rule.
        if world.get_resource::<ProbeTrace>().is_some() {
            return PressResponse::Default;
        }
        if click == SelectionClick::Add {
            PressResponse::Consume
        } else {
            PressResponse::Select(vec![element_id])
        }
    }

    fn probe_key(
        _entity: Entity,
        chord: &str,
        _selected_element_ids: &[u64],
        _world: &World,
    ) -> KeyResponse {
        match chord {
            "k" => KeyResponse::Consume,
            "i" => KeyResponse::Commands(Vec::new()),
            _ => KeyResponse::Default,
        }
    }

    fn probe_selection_changed(
        _entity: Entity,
        previous_element_ids: &[u64],
        current_element_ids: &[u64],
        world: &World,
    ) {
        let _ = (previous_element_ids, current_element_ids, world);
    }

    fn overriding_probe_hooks() -> ToolElementHooks {
        ToolElementHooks {
            report_menu_entries: Some(probe_menu),
            run_menu_entry: Some(probe_menu_run),
            insert_element: Some(probe_insert),
            remove_elements: Some(probe_remove),
            respond_to_press: Some(probe_press),
            respond_to_key: Some(probe_key),
            on_selection_changed: Some(probe_selection_changed),
            ..ToolElementHooks::default()
        }
    }

    /// Every override the registry offers answers the active tool's, and a
    /// registry with no tool active answers the editor's own defaults instead.
    #[test]
    fn the_active_tools_overrides_answer_and_leave_the_defaults_without_one() {
        let world = World::default();
        let entity = Entity::default();
        let mut registry = ToolRegistry::default();
        registry.register_tool_with_hooks(&OverridingProbeTool, overriding_probe_hooks());

        // No tool: the editor's own rules win everywhere.
        assert!(registry
            .collect_element_menu_entries(entity, "point", &[1], &world)
            .is_empty());
        assert!(registry
            .run_element_menu_entry(entity, "point", &[1], "point row", &world)
            .is_err());
        assert_eq!(
            registry.respond_to_element_press(
                entity,
                1,
                "point",
                SelectionClick::Reset,
                &[1],
                &world
            ),
            PressResponse::Default
        );
        assert_eq!(
            registry.respond_to_element_key(entity, "point", "k", &[1], &world),
            KeyResponse::Default
        );

        registry
            .set_active(Some("overriding_probe"))
            .expect("the probe is registered");
        let menu_entries = registry.collect_element_menu_entries(entity, "point", &[1, 2], &world);
        assert_eq!(menu_entries.len(), 1);
        assert_eq!(menu_entries[0].id, "point row");
        assert_eq!(menu_entries[0].label, "point row for 2");
        assert!(registry
            .run_element_menu_entry(entity, "point", &[1], "point row", &world)
            .is_ok());
        assert!(registry
            .run_element_menu_entry(entity, "point", &[1], "refuse", &world)
            .is_err());
        assert_eq!(
            registry.respond_to_element_press(
                entity,
                3,
                "point",
                SelectionClick::Reset,
                &[],
                &world
            ),
            PressResponse::Select(vec![3])
        );
        assert_eq!(
            registry.respond_to_element_press(entity, 3, "point", SelectionClick::Add, &[], &world),
            PressResponse::Consume
        );
        assert_eq!(
            registry.respond_to_element_key(entity, "point", "k", &[], &world),
            KeyResponse::Consume
        );
        assert_eq!(
            registry.respond_to_element_key(entity, "point", "i", &[], &world),
            KeyResponse::Commands(Vec::new())
        );
        assert_eq!(
            registry.respond_to_element_key(entity, "point", "q", &[], &world),
            KeyResponse::Default
        );
    }

    /// The edit hooks belong to the active tool too: inserting honours the id
    /// a caller asks for and removing reports how many went.
    #[test]
    fn the_active_tools_edit_hooks_insert_and_remove() {
        let mut world = World::default();
        let entity = world.create_entity().build().expect("entity builds");
        let mut registry = ToolRegistry::default();
        assert!(registry
            .insert_element(
                entity,
                "point",
                Some(4),
                ElementTransform::from_translation([0.0; 3]),
                &mut world
            )
            .is_none());
        assert!(registry
            .remove_elements(entity, "point", &[4], &mut world)
            .is_none());

        registry.register_tool_with_hooks(&OverridingProbeTool, overriding_probe_hooks());
        registry
            .set_active(Some("overriding_probe"))
            .expect("the probe is registered");
        assert_eq!(
            registry.insert_element(
                entity,
                "point",
                Some(4),
                ElementTransform::from_translation([0.0; 3]),
                &mut world
            ),
            Some(4),
            "an asked-for id is honoured"
        );
        assert_eq!(
            registry.insert_element(
                entity,
                "point",
                None,
                ElementTransform::from_translation([0.0; 3]),
                &mut world
            ),
            Some(99),
            "a free id is the tool's to choose"
        );
        assert_eq!(
            registry.remove_elements(entity, "point", &[4, 5], &mut world),
            Some(2)
        );
        // Inserting and removing elements adds no `ProbeTrace` to the world.
        assert!(world.get_resource::<ProbeTrace>().is_none());
    }

    /// The subject a tool is told about is the element selection's own entity,
    /// kind and ids; with nothing selected in the slot it is the primary
    /// entity.
    #[test]
    fn the_element_subject_names_the_owner_kind_and_ids() {
        let mut world = World::default();
        let entity = world.create_entity().build().expect("entity builds");
        assert!(find_element_selection_subject(&world).is_none());

        let mut selection = EditorSelection::default();
        selection.set_entities(vec![entity]);
        world.insert_resource(selection);
        let (element_owner, kind_name, element_ids) =
            find_element_selection_subject(&world).expect("the primary entity is a subject");
        assert_eq!(element_owner, entity);
        assert_eq!(kind_name, "");
        assert!(element_ids.is_empty());

        let mut selection = EditorSelection::default();
        selection.set_entities(vec![entity]);
        assert!(selection.set_elements(
            "point".to_string(),
            vec![ElementRef { entity, id: 2 }, ElementRef { entity, id: 5 },]
        ));
        world.insert_resource(selection);
        let (slot_owner, slot_kind_name, slot_element_ids) =
            find_element_selection_subject(&world).expect("the slot is a subject");
        assert_eq!(slot_owner, entity);
        assert_eq!(slot_kind_name, "point");
        assert_eq!(
            slot_element_ids,
            vec![2, 5],
            "ids keep the selection's own order"
        );
    }

    // -------------------------------------------------------------------------
    // Extensions
    // -------------------------------------------------------------------------

    /// The kind the probe tool reports and the extensions build on.
    const BASE_KIND: &str = "probe point";

    /// The kind the extensions add.
    const EXTENSION_ADDED_KIND: &str = "probe mark";

    /// The row the probe tool itself adds.
    const BASE_ROW_ID: &str = "base";

    /// The chord both key extensions bind.
    const SHARED_CHORD: &str = "n";

    /// The probe tool's kinds: one kind, named [`BASE_KIND`].
    fn report_base_kinds(reported_kinds: &mut Vec<ElementKind>) {
        reported_kinds.push(ElementKind::new(BASE_KIND));
    }

    /// The probe tool's menu: one row, [`BASE_ROW_ID`].
    fn report_base_menu_entries(
        _entity: Entity,
        _kind_name: &str,
        _selected_element_ids: &[u64],
        _world: &World,
        menu_entries: &mut Vec<ElementMenuEntry>,
    ) {
        menu_entries.push(ElementMenuEntry {
            id: BASE_ROW_ID.to_string(),
            label: "Base row".to_string(),
        });
    }

    /// The probe tool's menu run: it knows [`BASE_ROW_ID`] and nothing else.
    fn run_base_menu_entry(
        _entity: Entity,
        _kind_name: &str,
        _selected_element_ids: &[u64],
        row_id: &str,
        _world: &World,
    ) -> Result<Vec<EditorCommand>, String> {
        if row_id == BASE_ROW_ID {
            return Ok(Vec::new());
        }
        Err(format!("the probe tool adds no '{row_id}' row"))
    }

    /// The probe tool's press rule: a press on element 1 is taken, every other
    /// press is the editor's.
    fn respond_to_press_as_base(
        _entity: Entity,
        element_id: u64,
        _click: SelectionClick,
        _selected_element_ids: &[u64],
        _world: &World,
    ) -> PressResponse {
        if element_id == 1 {
            return PressResponse::Consume;
        }
        PressResponse::Default
    }

    /// The probe tool's key rule: it hears no chord.
    fn respond_to_key_as_base(
        _entity: Entity,
        _chord: &str,
        _selected_element_ids: &[u64],
        _world: &World,
    ) -> KeyResponse {
        KeyResponse::Default
    }

    /// The tool every extension below extends.
    struct ExtensionBaseTool;

    impl EditorTool for ExtensionBaseTool {
        fn name(&self) -> &'static str {
            "probe"
        }

        fn label(&self) -> &'static str {
            "Probe"
        }

        fn is_global(&self) -> bool {
            false
        }
    }

    /// The first extension: attached only to an entity carrying a transform,
    /// only for the base kind, first in the chain.
    struct FirstExtension;

    impl ToolExtension for FirstExtension {
        fn name() -> &'static str {
            "first extension"
        }

        fn base_tool_name() -> &'static str {
            "probe"
        }

        fn applicable_kinds() -> &'static [&'static str] {
            &[BASE_KIND]
        }

        fn required_component_name() -> Option<&'static str> {
            Some("TransformComponent")
        }

        fn order() -> i32 {
            10
        }

        fn keys() -> &'static [&'static str] {
            &[SHARED_CHORD]
        }

        fn hooks() -> ToolExtensionHooks {
            ToolExtensionHooks {
                report_kinds: Some(report_added_kind),
                report_elements: Some(report_added_element),
                report_menu_entries: Some(report_first_extension_menu_entries),
                run_menu_entry: Some(run_first_extension_menu_entry),
                respond_to_press: Some(respond_to_press_as_first_extension),
                respond_to_key: Some(respond_to_key_as_first_extension),
                ..ToolExtensionHooks::default()
            }
        }
    }

    /// The second extension: attached to every entity, second in the chain, and
    /// binding the same chord as the first.
    struct SecondExtension;

    impl ToolExtension for SecondExtension {
        fn name() -> &'static str {
            "second extension"
        }

        fn base_tool_name() -> &'static str {
            "probe"
        }

        fn order() -> i32 {
            20
        }

        fn keys() -> &'static [&'static str] {
            &[SHARED_CHORD]
        }

        fn hooks() -> ToolExtensionHooks {
            ToolExtensionHooks {
                report_menu_entries: Some(report_second_extension_menu_entries),
                run_menu_entry: Some(run_second_extension_menu_entry),
                respond_to_key: Some(respond_to_key_as_second_extension),
                ..ToolExtensionHooks::default()
            }
        }
    }

    /// A third extension, last in the chain, that re-declares the base's row id
    /// and re-declares the kind the first one added.
    struct LateExtension;

    impl ToolExtension for LateExtension {
        fn name() -> &'static str {
            "late extension"
        }

        fn base_tool_name() -> &'static str {
            "probe"
        }

        fn order() -> i32 {
            30
        }

        fn hooks() -> ToolExtensionHooks {
            ToolExtensionHooks {
                report_kinds: Some(report_duplicate_kind),
                report_menu_entries: Some(report_late_extension_menu_entries),
                run_menu_entry: Some(run_late_extension_menu_entry),
                ..ToolExtensionHooks::default()
            }
        }
    }

    /// The kind one extension adds.
    fn report_added_kind(reported_kinds: &mut Vec<ElementKind>) {
        reported_kinds.push(ElementKind::new(EXTENSION_ADDED_KIND));
    }

    /// The one element the first extension reports, of the kind it adds.
    fn report_added_element(
        entity: Entity,
        world: &World,
        reported_elements: &mut Vec<ToolElement>,
    ) {
        let translation = world
            .get_component::<pill_engine::TransformComponent>(entity)
            .map_or([0.0; 3], |transform| transform.translation);
        reported_elements.push(ToolElement {
            id: 40,
            kind: EXTENSION_ADDED_KIND.to_string(),
            transform: ElementTransform::from_translation(translation),
        });
    }

    /// The same kind name again, with a colour nothing else uses: a reader can
    /// tell which declaration survived by the colour.
    fn report_duplicate_kind(reported_kinds: &mut Vec<ElementKind>) {
        let mut duplicate_kind = ElementKind::new(EXTENSION_ADDED_KIND);
        duplicate_kind.color = [0.0, 1.0, 0.0, 1.0];
        reported_kinds.push(duplicate_kind);
    }

    /// The first extension's row.
    fn report_first_extension_menu_entries(
        _entity: Entity,
        kind_name: &str,
        _selected_element_ids: &[u64],
        _world: &World,
        menu_entries: &mut Vec<ElementMenuEntry>,
    ) {
        if kind_name != BASE_KIND {
            return;
        }
        menu_entries.push(ElementMenuEntry {
            id: "first".to_string(),
            label: "First".to_string(),
        });
    }

    /// Runs the first extension's row.
    fn run_first_extension_menu_entry(
        _entity: Entity,
        _kind_name: &str,
        _selected_element_ids: &[u64],
        row_id: &str,
        _world: &World,
    ) -> Result<Vec<EditorCommand>, String> {
        if row_id == "first" {
            return Ok(Vec::new());
        }
        Err(format!("the first extension adds no '{row_id}' row"))
    }

    /// The second extension's row, offered for every kind.
    fn report_second_extension_menu_entries(
        _entity: Entity,
        _kind_name: &str,
        _selected_element_ids: &[u64],
        _world: &World,
        menu_entries: &mut Vec<ElementMenuEntry>,
    ) {
        menu_entries.push(ElementMenuEntry {
            id: "second".to_string(),
            label: "Second".to_string(),
        });
    }

    /// Runs the second extension's row.
    fn run_second_extension_menu_entry(
        _entity: Entity,
        _kind_name: &str,
        _selected_element_ids: &[u64],
        row_id: &str,
        _world: &World,
    ) -> Result<Vec<EditorCommand>, String> {
        if row_id == "second" {
            return Ok(Vec::new());
        }
        Err(format!("the second extension adds no '{row_id}' row"))
    }

    /// The late extension's rows: one of its own, and one under the base's id,
    /// which must not replace the base's.
    fn report_late_extension_menu_entries(
        _entity: Entity,
        _kind_name: &str,
        _selected_element_ids: &[u64],
        _world: &World,
        menu_entries: &mut Vec<ElementMenuEntry>,
    ) {
        menu_entries.push(ElementMenuEntry {
            id: "late".to_string(),
            label: "Late".to_string(),
        });
        menu_entries.push(ElementMenuEntry {
            id: BASE_ROW_ID.to_string(),
            label: "Base row, replaced".to_string(),
        });
    }

    /// Runs the late extension's row.
    fn run_late_extension_menu_entry(
        _entity: Entity,
        _kind_name: &str,
        _selected_element_ids: &[u64],
        row_id: &str,
        _world: &World,
    ) -> Result<Vec<EditorCommand>, String> {
        if row_id == "late" {
            return Ok(Vec::new());
        }
        Err(format!("the late extension adds no '{row_id}' row"))
    }

    /// The first extension's press: it selects element 7.
    fn respond_to_press_as_first_extension(
        _entity: Entity,
        element_id: u64,
        _click: SelectionClick,
        _selected_element_ids: &[u64],
        _world: &World,
    ) -> PressResponse {
        if element_id == 7 {
            return PressResponse::Select(vec![7]);
        }
        PressResponse::Default
    }

    /// The first extension's key: it answers the shared chord with a command,
    /// which is what tells its answer from the second extension's.
    fn respond_to_key_as_first_extension(
        _entity: Entity,
        _chord: &str,
        _selected_element_ids: &[u64],
        _world: &World,
    ) -> KeyResponse {
        KeyResponse::Commands(Vec::new())
    }

    /// The second extension's key: it consumes the shared chord.
    fn respond_to_key_as_second_extension(
        _entity: Entity,
        _chord: &str,
        _selected_element_ids: &[u64],
        _world: &World,
    ) -> KeyResponse {
        KeyResponse::Consume
    }

    /// A world with a probe tool and the three extensions: one entity carries a
    /// transform, the other carries nothing.
    fn extension_world() -> (World, Entity, Entity) {
        let mut world = World::default();
        world.register_component::<pill_engine::TransformComponent>();
        let carrier = world
            .create_entity()
            .with(pill_engine::TransformComponent::default())
            .build()
            .expect("the carrier builds");
        let plain_entity = world
            .create_entity()
            .build()
            .expect("the plain entity builds");
        let mut registry = ToolRegistry::default();
        registry.register_tool_with_hooks(
            &ExtensionBaseTool,
            ToolElementHooks {
                report_kinds: Some(report_base_kinds),
                report_menu_entries: Some(report_base_menu_entries),
                run_menu_entry: Some(run_base_menu_entry),
                respond_to_press: Some(respond_to_press_as_base),
                respond_to_key: Some(respond_to_key_as_base),
                ..ToolElementHooks::default()
            },
        );
        registry.register_extension::<FirstExtension>();
        registry.register_extension::<SecondExtension>();
        registry.register_extension::<LateExtension>();
        registry
            .set_active(Some("probe"))
            .expect("the probe exists");
        world.insert_resource(registry);
        (world, carrier, plain_entity)
    }

    /// An extension is attached only while its base tool is active and the
    /// entity carries the component it requires.
    #[test]
    fn an_extension_is_attached_by_its_base_and_the_entitys_component() {
        let (mut world, carrier, plain_entity) = extension_world();
        let registry = world.get_resource::<ToolRegistry>().expect("registered");
        let attached_extension_names: Vec<&str> = registry
            .find_attached_extensions(carrier, &world)
            .iter()
            .map(|extension| extension.name.as_str())
            .collect();
        assert_eq!(
            attached_extension_names,
            ["first extension", "second extension", "late extension"],
            "every extension of the base, in order"
        );
        let plain_entity_extension_names: Vec<&str> = registry
            .find_attached_extensions(plain_entity, &world)
            .iter()
            .map(|extension| extension.name.as_str())
            .collect();
        assert_eq!(
            plain_entity_extension_names,
            ["second extension", "late extension"],
            "the one that requires a component is not attached without it"
        );

        let registry = world
            .get_resource_mut::<ToolRegistry>()
            .expect("registered");
        registry.set_active(None).expect("clearing works");
        let registry = world.get_resource::<ToolRegistry>().expect("registered");
        assert!(
            registry
                .find_attached_extensions(carrier, &world)
                .is_empty(),
            "no active tool means no extension"
        );
    }

    /// Kinds and elements are additive: the base's come first, an extension's
    /// follow, and a kind name declared twice keeps the first declaration.
    #[test]
    fn extension_kinds_are_added_after_the_base_tools() {
        let (world, carrier, plain_entity) = extension_world();
        let registry = world.get_resource::<ToolRegistry>().expect("registered");
        let kinds = registry.collect_active_kinds(carrier, &world);
        let kind_names: Vec<&str> = kinds.iter().map(|kind| kind.name.as_str()).collect();
        assert_eq!(
            kind_names,
            [BASE_KIND, EXTENSION_ADDED_KIND],
            "the base kind, then the kind an extension added"
        );
        assert_eq!(
            kinds[1].color,
            ElementKind::new(EXTENSION_ADDED_KIND).color,
            "the first declaration of a kind name is the one that survives"
        );
        // On the entity without the component the first extension is not
        // attached, so the late extension's declaration of the same kind is the
        // first one in the list, and its colour is the one a reader sees.
        let plain_kinds = registry.collect_active_kinds(plain_entity, &world);
        assert_eq!(
            plain_kinds
                .iter()
                .map(|kind| kind.name.as_str())
                .collect::<Vec<&str>>(),
            [BASE_KIND, EXTENSION_ADDED_KIND],
            "a kind an attached extension adds is still added"
        );
        assert_eq!(plain_kinds[1].color, [0.0, 1.0, 0.0, 1.0]);
        assert!(
            registry.active_tool_reports_elements(carrier, &world),
            "an extension's kinds and elements count as a report"
        );
        assert_eq!(
            registry
                .collect_active_elements(carrier, &world)
                .iter()
                .map(|element| element.id)
                .collect::<Vec<u64>>(),
            [40],
            "the base reports no elements, so the extension's are all there are"
        );
    }

    /// The menu keeps every base row, adds the extensions' rows after it in
    /// `order`, and never lets an extension take a base row's id.
    #[test]
    fn the_merged_menu_keeps_the_base_rows_and_orders_the_extensions() {
        let (world, carrier, plain_entity) = extension_world();
        let registry = world.get_resource::<ToolRegistry>().expect("registered");
        let menu_entries = registry.collect_element_menu_entries(carrier, BASE_KIND, &[], &world);
        let row_ids: Vec<&str> = menu_entries.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(
            row_ids,
            [BASE_ROW_ID, "first", "second", "late"],
            "the base's row first, then each extension's in order"
        );
        let base_label = menu_entries
            .iter()
            .find(|entry| entry.id == BASE_ROW_ID)
            .map(|entry| entry.label.as_str());
        assert_eq!(
            base_label,
            Some("Base row"),
            "the late extension's row under the base id is skipped"
        );

        let plain_entity_row_ids: Vec<String> = registry
            .collect_element_menu_entries(plain_entity, BASE_KIND, &[], &world)
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        assert_eq!(
            plain_entity_row_ids,
            [BASE_ROW_ID, "second", "late"],
            "an extension attached by a component adds nothing to an entity without it"
        );

        let other_kind_row_ids: Vec<String> = registry
            .collect_element_menu_entries(carrier, "another kind", &[], &world)
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        assert_eq!(
            other_kind_row_ids,
            [BASE_ROW_ID, "second", "late"],
            "an `applicable_kinds` extension stays out of the kinds it does not name"
        );
    }

    /// A row an extension added runs through the extension, and the base still
    /// answers its own.
    #[test]
    fn the_menu_run_reaches_an_extensions_row() {
        let (world, carrier, _plain_entity) = extension_world();
        let registry = world.get_resource::<ToolRegistry>().expect("registered");
        assert!(registry
            .run_element_menu_entry(carrier, BASE_KIND, &[], BASE_ROW_ID, &world)
            .is_ok());
        assert!(registry
            .run_element_menu_entry(carrier, BASE_KIND, &[], "first", &world)
            .is_ok());
        assert!(registry
            .run_element_menu_entry(carrier, BASE_KIND, &[], "late", &world)
            .is_ok());
        let refusal = registry
            .run_element_menu_entry(carrier, BASE_KIND, &[], "nobody", &world)
            .expect_err("a row nobody adds is refused");
        assert!(
            refusal.contains("the probe tool adds no"),
            "the refusal is the base tool's, which names what it adds: {refusal}"
        );
    }

    /// The press chain: the base answers first, and an extension only while the
    /// answer so far is the editor's own rule.
    #[test]
    fn a_press_chains_from_the_base_to_the_extensions() {
        let (world, carrier, _plain_entity) = extension_world();
        let registry = world.get_resource::<ToolRegistry>().expect("registered");
        assert_eq!(
            registry.respond_to_element_press(
                carrier,
                7,
                BASE_KIND,
                SelectionClick::Reset,
                &[],
                &world
            ),
            PressResponse::Select(vec![7]),
            "the base let it through, so the extension's answer wins"
        );
        assert_eq!(
            registry.respond_to_element_press(
                carrier,
                1,
                BASE_KIND,
                SelectionClick::Reset,
                &[],
                &world
            ),
            PressResponse::Consume,
            "a press the base claims never reaches an extension"
        );
    }

    /// A chord two extensions bind is answered by the lower `order`, and an
    /// extension hears only the chords it declares.
    #[test]
    fn a_key_bound_twice_is_answered_by_the_lower_order() {
        let (world, carrier, _plain_entity) = extension_world();
        let registry = world.get_resource::<ToolRegistry>().expect("registered");
        assert_eq!(
            registry.respond_to_element_key(carrier, BASE_KIND, SHARED_CHORD, &[], &world),
            KeyResponse::Commands(Vec::new()),
            "the first extension (order 10) answers, not the second (order 20)"
        );
        assert_eq!(
            registry.respond_to_element_key(carrier, BASE_KIND, "z", &[], &world),
            KeyResponse::Default,
            "a chord nobody declares falls through to the editor"
        );
        assert_eq!(
            registry.respond_to_element_key(carrier, "another kind", SHARED_CHORD, &[], &world),
            KeyResponse::Consume,
            "the first extension's `applicable_kinds` keeps it out, so the second answers"
        );
    }

    /// Registering an extension twice replaces its record, which is what a
    /// reload does, and the chain stays sorted by `(order, name)`.
    #[test]
    fn re_registering_an_extension_keeps_one_record_in_order() {
        let mut registry = ToolRegistry::default();
        registry.register_extension::<LateExtension>();
        registry.register_extension::<FirstExtension>();
        registry.register_extension::<SecondExtension>();
        registry.register_extension::<FirstExtension>();
        let extension_names: Vec<&str> = registry
            .extensions()
            .iter()
            .map(|extension| extension.name.as_str())
            .collect();
        assert_eq!(
            extension_names,
            ["first extension", "second extension", "late extension"]
        );
        registry.clear_extensions();
        assert!(registry.extensions().is_empty());
    }
}
