//! The editor UI debugger's shared model: the state the shell records into and
//! the tab, the menu and the scripted channel read.
//!
//! # Responsibilities
//!
//! - [`EditorUiDebugger`]: whether the debugger is on, whether it is picking,
//!   the pinned element and the elements the helpers recorded this frame.
//! - [`RecordedElement`], [`RecordedContainer`], [`ElementRole`],
//!   [`SourceLocation`] and [`HelperOrigin`]: what a helper records about one
//!   element it drew, the helper that drew it and the containers around it.
//! - [`UiStyleSnapshot`]: the egui style values in effect when an element was
//!   pinned.
//!
//! # Design
//!
//! The state is a plain value inside [`crate::session::EditorShellState`], the
//! shell's session resource: the reloadable shell module and the editor
//! executable both reach one copy, and a shell reload finds it where the last
//! generation left it. It starts off every session and is never saved, so while
//! it is off nothing records and nothing draws.

// Standard library
use std::cell::{Cell, RefCell};
use std::panic::Location;

// External crates
use egui::{Color32, Margin, Rect, Stroke, Vec2};

// =============================================================================
// Recording
// =============================================================================

thread_local! {
    /// Whether the pass on this thread records into the debugger.
    static IS_RECORDING: Cell<bool> = const { Cell::new(false) };
    /// Which editor window the pass on this thread draws: `0` is the main
    /// window, `1` the first pop-out window, `2` the second and so on.
    static CURRENT_VIEW_INDEX: Cell<u64> = const { Cell::new(0) };
    /// The elements recorded so far in this pass, in draw order.
    static RECORDED_ELEMENTS: RefCell<Vec<RecordedElement>> = const { RefCell::new(Vec::new()) };
    /// The containers this pass has opened and not yet closed, outermost first.
    static OPEN_CONTAINERS: RefCell<Vec<RecordedContainer>> = const { RefCell::new(Vec::new()) };
    /// The containers this pass closed, each as a record with the containers
    /// around it, so a click no recorded element covers can still pin one.
    static RECORDED_CONTAINERS: RefCell<Vec<RecordedElement>> = const { RefCell::new(Vec::new()) };
}

/// The handle [`end_container`] needs to close a container [`begin_container`]
/// opened.
#[derive(Clone, Copy, Debug)]
pub struct ContainerHandle {
    stack_index: usize,
    first_element_index: usize,
    first_container_index: usize,
}

/// Whether the pass on this thread is recording.
#[must_use]
pub fn is_recording() -> bool {
    IS_RECORDING.with(Cell::get)
}

/// Starts recording one egui pass into `debugger`.
///
/// The shell calls this before the pass draws and [`end_pass`] after it. While
/// `debugger` is off the pass records nothing: every recording call returns at
/// its first check, so a helper costs one thread-local read.
pub fn begin_pass(debugger: &EditorUiDebugger) {
    RECORDED_ELEMENTS.with(|elements| elements.borrow_mut().clear());
    RECORDED_CONTAINERS.with(|containers| containers.borrow_mut().clear());
    OPEN_CONTAINERS.with(|containers| containers.borrow_mut().clear());
    CURRENT_VIEW_INDEX.with(|view| view.set(0));
    IS_RECORDING.with(|recording| recording.set(debugger.enabled));
}

/// Sets which editor window the passes on this thread draw: `0` is the main
/// window, `1` the first pop-out window, `2` the second and so on.
///
/// Pop-out windows draw in their own egui context, after the main window's
/// pass and inside the same recording, so each element carries its window: the
/// picker and the overlay in one window never see another window's rectangles.
pub fn set_pass_view(view_index: u64) {
    CURRENT_VIEW_INDEX.with(|current| current.set(view_index));
}

/// Stops recording and moves this pass's elements and containers into
/// `debugger`.
pub fn end_pass(debugger: &mut EditorUiDebugger) {
    IS_RECORDING.with(|recording| recording.set(false));
    OPEN_CONTAINERS.with(|containers| containers.borrow_mut().clear());
    debugger.elements =
        RECORDED_ELEMENTS.with(|elements| std::mem::take(&mut *elements.borrow_mut()));
    debugger.containers =
        RECORDED_CONTAINERS.with(|containers| std::mem::take(&mut *containers.borrow_mut()));
}

/// Records one element a shell helper drew.
///
/// `caller` is the helper's [`Location::caller`], so a `#[track_caller]` helper
/// passes the line of the shell code that called it, and `drawn_by` names the
/// helper itself. The containers open at this moment become the element's
/// parents, innermost first.
pub fn record_element(
    role: ElementRole,
    label: Option<&str>,
    rect: Rect,
    caller: &'static Location<'static>,
    drawn_by: HelperOrigin,
) {
    record_element_with_origin(role, label, rect, caller, Some(drawn_by));
}

/// Records one widget the shell draws directly, with no shared helper.
///
/// `caller` is the line of the shell code that drew the widget; the element
/// names no helper.
pub fn record_widget(
    role: ElementRole,
    label: Option<&str>,
    rect: Rect,
    caller: &'static Location<'static>,
) {
    record_element_with_origin(role, label, rect, caller, None);
}

/// Records one element into this pass, with the helper `drawn_by` when a
/// shared helper drew it.
fn record_element_with_origin(
    role: ElementRole,
    label: Option<&str>,
    rect: Rect,
    caller: &'static Location<'static>,
    drawn_by: Option<HelperOrigin>,
) {
    if !is_recording() {
        return;
    }
    let parents = OPEN_CONTAINERS.with(|containers| {
        containers
            .borrow()
            .iter()
            .rev()
            .cloned()
            .collect::<Vec<RecordedContainer>>()
    });
    RECORDED_ELEMENTS.with(|elements| {
        elements.borrow_mut().push(RecordedElement {
            rect,
            role,
            label: label.map(ToOwned::to_owned),
            source: SourceLocation::from_caller(caller),
            drawn_by,
            parents,
            view_index: CURRENT_VIEW_INDEX.with(Cell::get),
        });
    });
}

/// Shows `frame` around `add_contents` and records it as a container with its
/// margins, fill and stroke for the editor UI debugger.
///
/// egui keeps no `Frame` once it has drawn its contents, so a frame the shell
/// wants the debugger to show the margins of goes through this helper.
#[track_caller]
pub fn show_frame<R>(
    ui: &mut egui::Ui,
    role: ElementRole,
    frame_name: &str,
    frame: egui::Frame,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    // A closure does not inherit `#[track_caller]`, so the caller is read
    // before the container is built and handed to the closure as `caller`.
    let caller = Location::caller();
    let container_handle = begin_container(|| {
        RecordedContainer::from_frame(
            role,
            frame_name.to_string(),
            Some(SourceLocation::from_caller(caller)),
            Some(HelperOrigin::new("show_frame", file!(), line!())),
            &frame,
        )
    });
    let response = frame.show(ui, add_contents);
    end_container(container_handle, response.response.rect);
    response
}

/// Opens the container `build_container` returns around every element recorded
/// until [`end_container`] closes it.
///
/// `build_container` runs only while this pass records, so while the debugger
/// is off a container costs one thread-local read and no allocation.
///
/// Returns `None` while nothing records.
pub fn begin_container(
    build_container: impl FnOnce() -> RecordedContainer,
) -> Option<ContainerHandle> {
    if !is_recording() {
        return None;
    }
    let container = build_container();
    let first_element_index = RECORDED_ELEMENTS.with(|elements| elements.borrow().len());
    let first_container_index = RECORDED_CONTAINERS.with(|containers| containers.borrow().len());
    OPEN_CONTAINERS.with(|containers| {
        let mut open_containers = containers.borrow_mut();
        open_containers.push(container);
        Some(ContainerHandle {
            stack_index: open_containers.len() - 1,
            first_element_index,
            first_container_index,
        })
    })
}

/// Closes the container `container_handle` names and fills in its `rect`.
///
/// The elements recorded while the container was open carry a copy of it made
/// before its size was known; this fills their copies in, so a picked element
/// shows every parent's rectangle. The closed container itself becomes a
/// record with the containers around it, so a click the pass recorded no
/// element for still pins the innermost container it is in.
pub fn end_container(container_handle: Option<ContainerHandle>, rect: Rect) {
    let Some(opened_handle) = container_handle else {
        return;
    };
    let closed_container = OPEN_CONTAINERS.with(|containers| {
        let mut open_containers = containers.borrow_mut();
        if open_containers.len() <= opened_handle.stack_index {
            return None;
        }
        open_containers.truncate(opened_handle.stack_index + 1);
        let mut finished_container = open_containers.pop()?;
        finished_container.rect = rect;
        let enclosing_containers = open_containers
            .iter()
            .rev()
            .cloned()
            .collect::<Vec<RecordedContainer>>();
        Some((finished_container, enclosing_containers))
    });
    let Some((finished_container, enclosing_containers)) = closed_container else {
        return;
    };
    RECORDED_CONTAINERS.with(|containers| {
        containers.borrow_mut().push(RecordedElement {
            rect: finished_container.rect,
            role: finished_container.role,
            label: Some(finished_container.name.clone()),
            source: finished_container
                .source
                .clone()
                .unwrap_or_else(SourceLocation::none),
            drawn_by: finished_container.drawn_by,
            parents: enclosing_containers,
            view_index: CURRENT_VIEW_INDEX.with(Cell::get),
        });
    });
    RECORDED_ELEMENTS.with(|elements| {
        fill_closed_container(
            &mut elements.borrow_mut()[opened_handle.first_element_index..],
            opened_handle.stack_index,
            &finished_container,
        );
    });
    RECORDED_CONTAINERS.with(|containers| {
        fill_closed_container(
            &mut containers.borrow_mut()[opened_handle.first_container_index..],
            opened_handle.stack_index,
            &finished_container,
        );
    });
}

/// Fills the closed container into the copies of it that the records made
/// while it was open.
fn fill_closed_container(
    records: &mut [RecordedElement],
    stack_index: usize,
    finished_container: &RecordedContainer,
) {
    for recorded_element in records.iter_mut() {
        let parent_index = recorded_element.parents.len().checked_sub(stack_index + 1);
        if let Some(parent_index) = parent_index {
            recorded_element.parents[parent_index] = finished_container.clone();
        }
    }
}

// =============================================================================
// Types
// =============================================================================

/// One place in the editor's source: a file and a 1-based line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceLocation {
    /// The file the compiler named for the call site.
    pub file: String,
    /// The 1-based line in that file.
    pub line: u32,
}

impl SourceLocation {
    /// Records the call site a `#[track_caller]` helper was called from.
    ///
    /// The location is the compiler's own, so the calling line is exact in any
    /// build and needs no debug symbols.
    #[must_use]
    pub fn from_caller(caller_location: &'static Location<'static>) -> Self {
        Self {
            file: caller_location.file().to_string(),
            line: caller_location.line(),
        }
    }

    /// The location as `file:line`, in the form a code editor's command line
    /// accepts.
    #[must_use]
    pub fn target(&self) -> String {
        format!("{}:{}", self.file, self.line)
    }

    /// A location that names no file, for a container recorded without a source.
    #[must_use]
    pub fn none() -> Self {
        Self {
            file: String::new(),
            line: 0,
        }
    }

    /// The last three path segments and the line, for the tab and the log.
    #[must_use]
    pub fn to_short_text(&self) -> String {
        let normalized = self.file.replace('\\', "/");
        let segments: Vec<&str> = normalized.split('/').collect();
        let first_segment_index = segments.len().saturating_sub(3);
        format!(
            "{}:{}",
            segments[first_segment_index..].join("/"),
            self.line
        )
    }
}

/// The shell helper that drew an element: its name and the line inside it that
/// recorded, so the debugger can name the helper that drew an element beside
/// the line that called it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HelperOrigin {
    /// The helper's function name, such as `row_in`.
    pub name: &'static str,
    /// The helper's file, as the compiler named it.
    pub file: &'static str,
    /// The 1-based line inside the helper that recorded the element.
    pub line: u32,
}

impl HelperOrigin {
    /// The helper that calls this, from its own `file!()` and `line!()`.
    #[must_use]
    pub const fn new(name: &'static str, file: &'static str, line: u32) -> Self {
        Self { name, file, line }
    }

    /// The helper's own line: the place to open to read how it lays out.
    #[must_use]
    pub fn location(&self) -> SourceLocation {
        SourceLocation {
            file: self.file.to_string(),
            line: self.line,
        }
    }
}

/// What kind of UI element a shell helper drew.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementRole {
    /// A label-and-control row.
    Row,
    /// A row's label cell, drawn on its own.
    LabelCell,
    /// A row's control column, drawn on its own.
    ControlColumn,
    /// An icon button.
    IconButton,
    /// An on/off switch.
    Switch,
    /// A vector field row.
    VectorRow,
    /// One asset-settings heading.
    SettingsHeading,
    /// A heading inside a section that names a group of rows, such as a run
    /// phase in the Systems tab.
    SectionHeading,
    /// One asset-settings section level.
    SettingsLevel,
    /// A frame around content.
    Frame,
    /// One dock tab's body.
    PanelBody,
    /// An Inspector section.
    Section,
    /// A button the shell draws directly.
    Button,
    /// One selectable list row the shell draws directly.
    ListRow,
    /// One asset tile.
    Tile,
    /// A slider.
    Slider,
    /// A text field.
    TextField,
    /// A checkbox.
    Checkbox,
    /// A tag: a short state word in a pill.
    Tag,
}

impl ElementRole {
    /// The lowercase name the log, the scripted dump and the tab print for this
    /// role.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Row => "row",
            Self::LabelCell => "label-cell",
            Self::ControlColumn => "control-column",
            Self::IconButton => "icon-button",
            Self::Switch => "switch",
            Self::VectorRow => "vector-row",
            Self::SettingsHeading => "settings-heading",
            Self::SectionHeading => "section-heading",
            Self::SettingsLevel => "settings-level",
            Self::Frame => "frame",
            Self::PanelBody => "panel-body",
            Self::Section => "section",
            Self::Button => "button",
            Self::ListRow => "list-row",
            Self::Tile => "tile",
            Self::Slider => "slider",
            Self::TextField => "text-field",
            Self::Checkbox => "checkbox",
            Self::Tag => "tag",
        }
    }
}

/// One container a recorded element sits in: a row, a section, a frame or a
/// tab body.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordedContainer {
    /// What kind of container it is.
    pub role: ElementRole,
    /// The container's name: a row's label, a frame's name, a section's
    /// heading.
    pub name: String,
    /// Where the helper that made the container was called from.
    pub source: Option<SourceLocation>,
    /// The helper that made the container.
    pub drawn_by: Option<HelperOrigin>,
    /// The container's rectangle once its contents are laid out.
    pub rect: Rect,
    /// The frame's inner margin; zero for a container that is not a frame.
    pub inner_margin: Margin,
    /// The frame's outer margin; zero for a container that is not a frame.
    pub outer_margin: Margin,
    /// The frame's fill colour; `None` for a container that is not a frame.
    pub fill: Option<Color32>,
    /// The frame's stroke; [`Stroke::NONE`] for a container that is not a
    /// frame.
    pub stroke: Stroke,
}

impl RecordedContainer {
    /// A container that is not a frame: no margins, no fill, no stroke.
    #[must_use]
    pub fn new(
        role: ElementRole,
        name: String,
        source: Option<SourceLocation>,
        drawn_by: Option<HelperOrigin>,
    ) -> Self {
        Self {
            role,
            name,
            source,
            drawn_by,
            rect: Rect::NOTHING,
            inner_margin: Margin::ZERO,
            outer_margin: Margin::ZERO,
            fill: None,
            stroke: Stroke::NONE,
        }
    }

    /// A container that frames its contents: it carries the frame's margins,
    /// fill and stroke, which the overlay draws as coloured bands around the
    /// element.
    #[must_use]
    pub fn from_frame(
        role: ElementRole,
        name: String,
        source: Option<SourceLocation>,
        drawn_by: Option<HelperOrigin>,
        frame: &egui::Frame,
    ) -> Self {
        Self {
            role,
            name,
            source,
            drawn_by,
            rect: Rect::NOTHING,
            inner_margin: frame.inner_margin,
            outer_margin: frame.outer_margin,
            fill: Some(frame.fill),
            stroke: frame.stroke,
        }
    }
}

/// One element a shell helper drew while the debugger was on.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordedElement {
    /// The element's rectangle, in the pass's logical points.
    pub rect: Rect,
    /// What kind of element it is.
    pub role: ElementRole,
    /// The label the element shows, when it shows one.
    pub label: Option<String>,
    /// The line of shell code that drew it.
    pub source: SourceLocation,
    /// The helper that drew it; `None` for a widget the shell drew directly.
    pub drawn_by: Option<HelperOrigin>,
    /// The containers around it, innermost first.
    pub parents: Vec<RecordedContainer>,
    /// Which editor window drew it: `0` is the main window, `1` the first
    /// pop-out window, `2` the second and so on.
    pub view_index: u64,
}

/// The egui style values in effect when an element was pinned.
///
/// The debugger shows them read-only: they are the values the theme resolved
/// to, so what the tab says cannot drift from what the pass drew with.
#[derive(Clone, Debug, PartialEq)]
pub struct UiStyleSnapshot {
    /// The spacing between items in a layout.
    pub item_spacing: Vec2,
    /// The minimum size of an interactive widget.
    pub interact_size: Vec2,
    /// The body text size.
    pub body_size: f32,
    /// The heading text size.
    pub heading_size: f32,
    /// The monospace text size.
    pub monospace_size: f32,
    /// The normal text colour.
    pub text_color: Color32,
    /// The muted text colour.
    pub weak_text_color: Color32,
    /// The panel background colour.
    pub panel_fill: Color32,
    /// The window background colour.
    pub window_fill: Color32,
    /// The selection background colour.
    pub selection_fill: Color32,
}

impl UiStyleSnapshot {
    /// Captures the values a pass is drawing with.
    #[must_use]
    pub fn capture(egui_style: &egui::Style) -> Self {
        let visuals = &egui_style.visuals;
        let read_text_size = |text_style: egui::TextStyle| {
            egui_style
                .text_styles
                .get(&text_style)
                .map_or(0.0, |font| font.size)
        };
        Self {
            item_spacing: egui_style.spacing.item_spacing,
            interact_size: egui_style.spacing.interact_size,
            body_size: read_text_size(egui::TextStyle::Body),
            heading_size: read_text_size(egui::TextStyle::Heading),
            monospace_size: read_text_size(egui::TextStyle::Monospace),
            text_color: visuals.text_color(),
            weak_text_color: visuals.weak_text_color(),
            panel_fill: visuals.panel_fill,
            window_fill: visuals.window_fill,
            selection_fill: visuals.selection.bg_fill,
        }
    }

    /// The sizes as the tab prints them: one `(label, text)` pair per value, in
    /// a fixed order.
    #[must_use]
    pub fn list_sizes(&self) -> Vec<(&'static str, String)> {
        vec![
            (
                "item_spacing",
                format!("{:.1} x {:.1}", self.item_spacing.x, self.item_spacing.y),
            ),
            (
                "interact_size",
                format!("{:.1} x {:.1}", self.interact_size.x, self.interact_size.y),
            ),
            ("body_size", format!("{:.1}", self.body_size)),
            ("heading_size", format!("{:.1}", self.heading_size)),
            ("monospace_size", format!("{:.1}", self.monospace_size)),
        ]
    }

    /// The colours the tab lists after the sizes: one `(label, colour)` pair
    /// per value, in a fixed order.
    #[must_use]
    pub fn list_colors(&self) -> [(&'static str, Color32); 5] {
        [
            ("text_color", self.text_color),
            ("weak_text_color", self.weak_text_color),
            ("panel_fill", self.panel_fill),
            ("window_fill", self.window_fill),
            ("selection_fill", self.selection_fill),
        ]
    }
}

/// `x, y  (width x height)` as the tab prints a rectangle.
#[must_use]
pub fn format_rect(rect: Rect) -> String {
    format!(
        "{:.0}, {:.0}  ({:.0} x {:.0})",
        rect.min.x,
        rect.min.y,
        rect.width(),
        rect.height()
    )
}

/// `width x height` as the tab prints a size.
#[must_use]
pub fn format_size(size: Vec2) -> String {
    format!("{:.0} x {:.0}", size.x, size.y)
}

/// `left right top bottom` as the tab prints a frame's margin.
#[must_use]
pub fn format_margin(margin: Margin) -> String {
    format!(
        "{} {} {} {}",
        margin.left, margin.right, margin.top, margin.bottom
    )
}

/// `#RRGGBB` as the tab prints a colour, with the alpha channel after it when
/// the colour is translucent.
#[must_use]
pub fn format_color_code(color: Color32) -> String {
    let [red, green, blue, alpha] = color.to_srgba_unmultiplied();
    if alpha == u8::MAX {
        format!("#{red:02X}{green:02X}{blue:02X}")
    } else {
        format!("#{red:02X}{green:02X}{blue:02X}{alpha:02X}")
    }
}

/// `x, y` as the tab prints a position.
#[must_use]
pub fn format_position(position: egui::Pos2) -> String {
    format!("{:.0}, {:.0}", position.x, position.y)
}

/// The editor UI debugger's state: on or off, picking, the pinned element and
/// the elements the helpers recorded in the last pass.
#[derive(Clone, Debug, Default)]
pub struct EditorUiDebugger {
    /// Whether the debugger is on. It starts off every session.
    pub enabled: bool,
    /// Whether the next click picks an element.
    pub picking: bool,
    /// The pinned element and its parent containers, when one is pinned.
    pub pinned_element: Option<RecordedElement>,
    /// Which entry the tab and the overlay present: `0` is the pinned element,
    /// `1` its innermost parent container, `2` the next one out and so on.
    pub selected_entry_index: usize,
    /// The egui style in effect when the element was pinned.
    pub style_snapshot: Option<UiStyleSnapshot>,
    /// The elements the helpers recorded in the last pass, in draw order.
    pub elements: Vec<RecordedElement>,
    /// The containers the helpers closed in the last pass, each with the
    /// containers around it, innermost first. A click the recorded elements
    /// do not cover pins the innermost container it is in.
    pub containers: Vec<RecordedElement>,
}
impl EditorUiDebugger {
    /// Turns the debugger on or off.
    ///
    /// Turning it off also leaves picking and forgets the pin and the frame's
    /// recorded elements, because nothing is recorded or drawn while it is off.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.picking = false;
            self.pinned_element = None;
            self.selected_entry_index = 0;
            self.style_snapshot = None;
            self.elements.clear();
            self.containers.clear();
        }
    }

    /// Flips the debugger on or off and reports the state it settled on.
    pub fn toggle(&mut self) -> bool {
        self.set_enabled(!self.enabled);
        self.enabled
    }

    /// The name every surface logs for the debugger's on/off state.
    #[must_use]
    pub fn state_name(&self) -> &'static str {
        if self.enabled {
            "on"
        } else {
            "off"
        }
    }

    /// Turns the debugger on with the picker armed: the next click pins an
    /// element.
    pub fn begin_pick(&mut self) {
        self.enabled = true;
        self.picking = true;
    }

    /// Leaves picker mode, keeping the debugger on.
    pub fn cancel_pick(&mut self) {
        self.picking = false;
    }

    /// Pins `recorded_element`, leaving picker mode.
    pub fn pin(&mut self, recorded_element: RecordedElement, style_snapshot: UiStyleSnapshot) {
        self.picking = false;
        self.pinned_element = Some(recorded_element);
        self.selected_entry_index = 0;
        self.style_snapshot = Some(style_snapshot);
    }

    /// How many entries the pinned element offers: the element and one per
    /// parent container. Zero when nothing is pinned.
    #[must_use]
    pub fn entry_count(&self) -> usize {
        self.pinned_element
            .as_ref()
            .map_or(0, |pinned| pinned.parents.len() + 1)
    }

    /// Selects one entry of the pinned element: `0` is the element itself, `1`
    /// its innermost parent, `2` the next one out and so on. An index past the
    /// end selects the last entry.
    pub fn select_entry(&mut self, entry_index: usize) {
        let count = self.entry_count();
        if count > 0 {
            self.selected_entry_index = entry_index.min(count - 1);
        }
    }

    /// The container the selected entry names, when a parent is selected;
    /// `None` when the element itself is selected or nothing is pinned.
    #[must_use]
    pub fn selected_parent(&self) -> Option<&RecordedContainer> {
        let pinned = self.pinned_element.as_ref()?;
        pinned
            .parents
            .get(self.selected_entry_index.checked_sub(1)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A synthetic source path: the tests never depend on where the checkout
    // sits.
    const ROWS_FILE: &str = "/repo/modules/editor/pill_editor_shell/src/shell/common/rows.rs";

    fn location() -> SourceLocation {
        SourceLocation {
            file: ROWS_FILE.to_string(),
            line: 165,
        }
    }

    fn recorded_row() -> RecordedElement {
        RecordedElement {
            rect: Rect::from_min_size(egui::Pos2::new(10.0, 20.0), egui::vec2(100.0, 24.0)),
            role: ElementRole::Row,
            label: Some("Strength".to_string()),
            source: location(),
            drawn_by: Some(row_in_origin()),
            parents: vec![
                RecordedContainer::new(ElementRole::Section, "Transform".to_string(), None, None),
                RecordedContainer::new(ElementRole::PanelBody, "inspector".to_string(), None, None),
            ],
            view_index: 0,
        }
    }

    fn row_in_origin() -> HelperOrigin {
        HelperOrigin::new("row_in", ROWS_FILE, 194)
    }

    fn style() -> UiStyleSnapshot {
        UiStyleSnapshot::capture(&egui::Style::default())
    }

    #[test]
    fn the_debugger_starts_off_and_off_forgets_picking_and_the_pin() {
        let mut debugger = EditorUiDebugger::default();
        assert!(!debugger.enabled);
        assert!(!debugger.picking);
        assert!(debugger.pinned_element.is_none());

        debugger.begin_pick();
        debugger.pin(recorded_row(), style());
        assert!(debugger.enabled);
        assert!(!debugger.picking, "a pin leaves picker mode");
        assert!(debugger.pinned_element.is_some());

        debugger.set_enabled(false);
        assert!(!debugger.enabled);
        assert!(!debugger.picking);
        assert!(debugger.pinned_element.is_none(), "off forgets the pin");
        assert!(
            debugger.style_snapshot.is_none(),
            "off forgets the style snapshot"
        );
        assert!(debugger.elements.is_empty());
    }

    #[test]
    fn toggling_flips_the_enabled_state_and_reports_it() {
        let mut debugger = EditorUiDebugger::default();
        assert!(debugger.toggle());
        assert!(debugger.enabled);
        assert!(!debugger.toggle());
        assert!(!debugger.enabled);
    }

    #[test]
    fn a_pick_selects_the_element_or_one_of_its_parents() {
        let mut debugger = EditorUiDebugger::default();
        debugger.begin_pick();
        debugger.pin(recorded_row(), style());
        assert_eq!(debugger.entry_count(), 3, "the element and its two parents");
        assert_eq!(debugger.selected_entry_index, 0);
        assert!(debugger.selected_parent().is_none());

        debugger.select_entry(1);
        assert_eq!(
            debugger
                .selected_parent()
                .map(|parent| parent.name.as_str()),
            Some("Transform")
        );
        debugger.select_entry(2);
        assert_eq!(
            debugger
                .selected_parent()
                .map(|parent| parent.name.as_str()),
            Some("inspector")
        );
        debugger.select_entry(99);
        assert_eq!(
            debugger.selected_entry_index, 2,
            "an index past the end selects the last entry"
        );
        assert!(
            debugger.style_snapshot.is_some(),
            "the pin captured the style"
        );
    }

    #[test]
    fn a_source_location_prints_a_target_and_a_short_form() {
        let source = location();
        assert_eq!(
            source.target(),
            "/repo/modules/editor/pill_editor_shell/src/shell/common/rows.rs:165"
        );
        assert_eq!(source.to_short_text(), "shell/common/rows.rs:165");
    }

    #[test]
    fn a_helper_origin_names_the_helper_and_its_own_line() {
        let origin = row_in_origin();
        assert_eq!(origin.name, "row_in");
        assert_eq!(
            origin.location().to_short_text(),
            "shell/common/rows.rs:194"
        );
        assert_eq!(origin.location().line, 194);
    }

    #[test]
    fn a_role_names_itself_for_the_log_and_the_tab() {
        assert_eq!(ElementRole::Row.name(), "row");
        assert_eq!(ElementRole::IconButton.name(), "icon-button");
        assert_eq!(ElementRole::Switch.name(), "switch");
        assert_eq!(ElementRole::PanelBody.name(), "panel-body");
    }

    fn build_container_rect(min_x: f32) -> Rect {
        Rect::from_min_size(egui::pos2(min_x, 0.0), egui::vec2(100.0, 50.0))
    }

    #[test]
    fn nothing_is_recorded_while_the_debugger_is_off() {
        let mut debugger = EditorUiDebugger::default();
        begin_pass(&debugger);
        record_element(
            ElementRole::Row,
            Some("Strength"),
            Rect::NOTHING,
            Location::caller(),
            row_in_origin(),
        );
        let mut open_handles = Vec::new();
        open_handles.push(begin_container(|| {
            RecordedContainer::new(ElementRole::Section, "Transform".to_string(), None, None)
        }));
        end_container(open_handles.pop().flatten(), build_container_rect(0.0));
        end_pass(&mut debugger);

        assert!(debugger.elements.is_empty());
        assert!(!is_recording(), "the pass ends recording");
    }

    #[test]
    fn an_off_pass_builds_no_container() {
        let mut debugger = EditorUiDebugger::default();
        begin_pass(&debugger);
        let container_handle =
            begin_container(|| panic!("a container is built while nothing records"));
        assert!(container_handle.is_none(), "an off pass opens no container");
        end_pass(&mut debugger);
    }

    #[test]
    fn a_recording_pass_builds_the_container_it_opens() {
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        begin_pass(&debugger);
        let container_handle = begin_container(|| {
            RecordedContainer::new(ElementRole::Row, "Strength".to_string(), None, None)
        });
        assert!(
            container_handle.is_some(),
            "a recording pass opens its container"
        );
        end_container(container_handle, build_container_rect(0.0));
        end_pass(&mut debugger);
    }

    #[test]
    fn a_closed_container_is_recorded_with_the_containers_around_it() {
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        begin_pass(&debugger);
        let mut open_handles = Vec::new();
        open_handles.push(begin_container(|| {
            RecordedContainer::new(ElementRole::PanelBody, "Assets".to_string(), None, None)
        }));
        open_handles.push(begin_container(|| {
            RecordedContainer::new(ElementRole::Row, "Strength".to_string(), None, None)
        }));
        end_container(open_handles.pop().flatten(), build_container_rect(10.0));
        end_container(open_handles.pop().flatten(), build_container_rect(0.0));
        end_pass(&mut debugger);

        assert_eq!(
            debugger.containers.len(),
            2,
            "both closed containers are recorded"
        );
        let closed_row = &debugger.containers[0];
        assert_eq!(closed_row.role, ElementRole::Row);
        assert_eq!(closed_row.label.as_deref(), Some("Strength"));
        assert_eq!(closed_row.rect, build_container_rect(10.0));
        assert_eq!(
            closed_row
                .parents
                .first()
                .map(|parent| parent.name.as_str()),
            Some("Assets"),
            "the tab body stands around the row"
        );
        assert_eq!(
            closed_row.parents[0].rect,
            build_container_rect(0.0),
            "the parent's rectangle is filled in when the tab body closes"
        );
        let closed_panel = &debugger.containers[1];
        assert_eq!(closed_panel.role, ElementRole::PanelBody);
        assert!(closed_panel.parents.is_empty());
    }

    #[test]
    fn a_recorded_element_carries_the_callers_line_and_its_parents_rectangle() {
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        begin_pass(&debugger);
        let mut open_handles = Vec::new();
        open_handles.push(begin_container(|| {
            RecordedContainer::new(ElementRole::Section, "Transform".to_string(), None, None)
        }));
        let caller_line = line!() + 1;
        record_element(
            ElementRole::Row,
            Some("Strength"),
            egui::Rect::from_min_size(egui::pos2(1.0, 2.0), egui::vec2(30.0, 4.0)),
            Location::caller(),
            row_in_origin(),
        );
        end_container(open_handles.pop().flatten(), build_container_rect(0.0));
        end_pass(&mut debugger);

        let recorded_element = debugger.elements.first().expect("one element is recorded");
        assert_eq!(recorded_element.source.line, caller_line + 4);
        assert_eq!(recorded_element.label.as_deref(), Some("Strength"));
        assert_eq!(
            recorded_element.drawn_by.map(|drawn_by| drawn_by.name),
            Some("row_in"),
            "the element names the helper that drew it"
        );
        let parent = recorded_element
            .parents
            .first()
            .expect("the open section is the parent");
        assert_eq!(parent.name, "Transform");
        assert_eq!(parent.rect, build_container_rect(0.0));
    }

    #[test]
    fn sibling_containers_fill_only_the_elements_recorded_inside_them() {
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        begin_pass(&debugger);
        for (index, min_x) in [0.0_f32, 200.0].into_iter().enumerate() {
            let mut open_handles = Vec::new();
            open_handles.push(begin_container(|| {
                RecordedContainer::new(ElementRole::Section, "Transform".to_string(), None, None)
            }));
            record_element(
                ElementRole::Row,
                Some(&index.to_string()),
                Rect::NOTHING,
                Location::caller(),
                row_in_origin(),
            );
            end_container(open_handles.pop().flatten(), build_container_rect(min_x));
        }
        end_pass(&mut debugger);

        assert_eq!(debugger.elements.len(), 2);
        assert_eq!(
            debugger.elements[0].parents[0].rect,
            build_container_rect(0.0),
            "the first section keeps its own rectangle"
        );
        assert_eq!(
            debugger.elements[1].parents[0].rect,
            build_container_rect(200.0)
        );
    }

    #[test]
    fn nested_containers_become_the_parents_from_innermost_outwards() {
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        begin_pass(&debugger);
        let mut open_handles = Vec::new();
        open_handles.push(begin_container(|| {
            RecordedContainer::new(ElementRole::PanelBody, "Inspector".to_string(), None, None)
        }));
        open_handles.push(begin_container(|| {
            RecordedContainer::new(ElementRole::Section, "Transform".to_string(), None, None)
        }));
        record_element(
            ElementRole::Row,
            Some("Strength"),
            Rect::NOTHING,
            Location::caller(),
            row_in_origin(),
        );
        end_container(open_handles.pop().flatten(), build_container_rect(10.0));
        end_container(open_handles.pop().flatten(), build_container_rect(0.0));
        end_pass(&mut debugger);

        let parent_titles: Vec<&str> = debugger.elements[0]
            .parents
            .iter()
            .map(|parent| parent.name.as_str())
            .collect();
        assert_eq!(parent_titles, ["Transform", "Inspector"]);
        assert_eq!(
            debugger.elements[0].parents[0].rect,
            build_container_rect(10.0)
        );
        assert_eq!(
            debugger.elements[0].parents[1].rect,
            build_container_rect(0.0)
        );
    }
}
