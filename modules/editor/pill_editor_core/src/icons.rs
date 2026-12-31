//! Phosphor icons for the editor's chrome: single glyphs from the regular
//! face and duotone icons drawn as a fill under the line art.
//!
//! # Responsibilities
//!
//! - [`append_font_definitions`]: the two vendored Phosphor families, added to
//!   the font definitions that [`crate::style::apply_theme`] installs through
//!   the UI kit.
//! - [`Icon`]: the icons the editor uses, with their codepoints in the fonts.
//! - [`build_icon_label_text`]: an icon and a label as one text run.
//! - [`paint_duotone`] and [`IconButton`]: Phosphor's duotone form, a fill
//!   under the line art, for the editor's buttons, menus and tool rows.
//! - [`add_icon_button`] and [`add_icon_button_enabled`]: adding an icon
//!   button from the shell, recorded for the editor UI debugger.
//!
//! # Design
//!
//! The vendored `Phosphor.ttf` (regular) and `Phosphor-Duotone.ttf` come from
//! the `@phosphor-icons/web` package. The duotone font holds each icon twice:
//! the fill shape at the codepoint and the line art one codepoint further.
//! The package's stylesheet overlays the pair at one fifth of the opacity;
//! [`paint_duotone`] draws the fill at the theme's
//! `editor.icons.duotone_fill_alpha` from the same origin as the line art and
//! gets the same look with no image atlas. The icons take the theme's colour
//! and need no texture of their own.
//!
//! Both icon families list their Phosphor face first. The UI fonts also map
//! this private-use range, so an icon listed behind them would draw as a
//! stray letter. [`build_icon_label_text`] explains how to mix an icon with
//! letters.

// Standard library
use std::sync::Arc;

// External crates
use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Painter, Rect, Response,
    Sense, StrokeKind, TextStyle, Ui, Vec2, Widget,
};

// Current crate
use crate::preview::PreviewState;
use crate::ui_debugger::{record_element, ElementRole, HelperOrigin};

// =============================================================================
// Constants
// =============================================================================

/// The family of the regular-weight icons, falling back to the UI font.
pub const REGULAR_FAMILY: &str = "phosphor";

/// The family of the duotone icons, falling back to the UI font.
pub const DUOTONE_FAMILY: &str = "phosphor.duotone";

/// The regular-weight font, as the package shipped it.
pub(crate) const REGULAR_FONT: &[u8] = include_bytes!("../assets/Phosphor.ttf");

/// The duotone font, as the package shipped it.
pub(crate) const DUOTONE_FONT: &[u8] = include_bytes!("../assets/Phosphor-Duotone.ttf");

/// The key the regular face is registered under.
pub const REGULAR_FONT_KEY: &str = "phosphor";
/// The key the duotone face is registered under.
pub const DUOTONE_FONT_KEY: &str = "phosphor.duotone";

// =============================================================================
// Icon
// =============================================================================

/// One Phosphor icon, named the way the package names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    /// A solid cube: a mesh or a model.
    Cube,
    /// A wireframe cube: a collider.
    CubeTransparent,
    /// A display with a play mark: the project's own view.
    MonitorPlay,
    /// A hierarchy of nodes: a reference to an entity.
    TreeStructure,
    /// A cog: the settings tabs, and the engine's own log lines.
    Gear,
    /// Three sliders: the selected entity's detail.
    SlidersHorizontal,
    /// An open folder: the asset browser.
    FolderOpen,
    /// A bank of faders: a post-process profile.
    Faders,
    /// Arrows out of a centre: the translate tool.
    ArrowsOutCardinal,
    /// The clockwise arc: the rotate tool.
    ArrowsClockwise,
    /// Arrows out of a box: the scale tool.
    ArrowsOut,
    /// A globe: world space.
    GlobeHemisphereWest,
    /// A map pin: local space.
    MapPin,
    /// A horseshoe magnet: snapping.
    Magnet,
    /// A four-cell grid: a scene view's tab, and the orthographic projection of
    /// the navigation gizmo's projection row.
    GridFour,
    /// A plus: create.
    Plus,
    /// A bin: delete.
    Trash,
    /// A pencil: rename.
    PencilSimple,
    /// A file with a down arrow: write metadata.
    FileArrowDown,
    /// The power symbol: a light component's icon.
    Power,
    /// A sun: a directional light.
    Sun,
    /// Two bars: pause the project.
    Pause,
    /// A triangle: resume the project.
    Play,
    /// A bar and a triangle: advance one frame.
    SkipForward,
    /// A circled plus: add a component.
    PlusCircle,
    /// A circled minus: remove a component.
    MinusCircle,
    /// A tick: a menu row that is switched on.
    Check,
    /// A circled tick: a success, or a list with no problems.
    CheckCircle,
    /// A circled cross: a problem or an error.
    XCircle,
    /// A floppy disk: save.
    FloppyDisk,
    /// A box with an arrow leaving it: pop a tab out into its own window.
    ArrowSquareOut,
    /// A box with an arrow entering it: move a popped-out tab back into the
    /// dock.
    ArrowSquareIn,
    /// A closed folder: a folder row of the project browser.
    Folder,
    /// A right-pointing chevron: a closed tree row.
    CaretRight,
    /// A down-pointing chevron: an open tree row.
    CaretDown,
    /// A blank sheet: a file with no more specific kind.
    File,
    /// A framed picture: a texture or an image file.
    Image,
    /// A shaded ball: a material.
    Sphere,
    /// Angle brackets: a shader or another source file.
    Code,
    /// A plain ring: the entity the Inspector describes.
    Circle,
    /// A magnifier: the navigation gizmo's zoom row.
    MagnifyingGlass,
    /// A trapezoid grid: the perspective projection of the navigation gizmo's
    /// projection row.
    Perspective,
    /// A square: stop the running session.
    Stop,
    /// A left-turning arc: reset a stored value to its default.
    ArrowArcLeft,
    /// A sheet with a magnifier: show the referenced asset in the Assets
    /// panel.
    FileMagnifyingGlass,
    /// A cross: clear a reference.
    X,
    /// An eye: the read access of a system.
    Eye,
    /// A warning triangle: the Console's warning-level toggle.
    Warning,
    /// A circled `i`: the Console's info-level toggle.
    Info,
    /// A bug: the Console's debug-level toggle.
    Bug,
    /// Two arrows pointing out of two horizontal lines: the Console's wrap
    /// toggle.
    ArrowsOutLineHorizontal,
    /// A broom: the Console's clear button.
    Broom,
    /// Two rays meeting at a marked angle: the viewport toolbar's angle
    /// snapping.
    Angle,
    /// A mouse pointer: picking an element of the editor's UI.
    Cursor,
    /// Stacked sheets: an element and the containers around it.
    Stack,
    /// A motor: the engine's own systems.
    Engine,
    /// A box with corner handles: one element's rectangle.
    BoundingBox,
    /// A processor chip: the system list, the host, and an embedded device's own
    /// values.
    Cpu,
    /// Rings with a marked middle: a build target.
    Target,
    /// A window with a title bar: the editor's own settings.
    AppWindow,
    /// A closed padlock: a vector whose components are linked.
    LockSimple,
    /// An open padlock: a vector whose components are edited one by one.
    LockSimpleOpen,
    /// A photo camera: a camera component.
    Camera,
    /// A line graph over two axes: the statistics.
    ChartLine,
    /// Indented rows joined by branches: the entity list.
    TreeView,
    /// Two overlapping sheets: put a text on the clipboard.
    Copy,
    /// A painter's palette: a theme.
    Palette,
    /// A card in front of another: a render pass.
    Cards,
    /// Lines of text behind bullets: show the entries as a list.
    ListBullets,
}

impl Icon {
    /// Every icon, in declaration order.
    pub const ALL: [Icon; 69] = [
        Icon::Cube,
        Icon::CubeTransparent,
        Icon::MonitorPlay,
        Icon::TreeStructure,
        Icon::Gear,
        Icon::SlidersHorizontal,
        Icon::FolderOpen,
        Icon::Faders,
        Icon::ArrowsOutCardinal,
        Icon::ArrowsClockwise,
        Icon::ArrowsOut,
        Icon::GlobeHemisphereWest,
        Icon::MapPin,
        Icon::Magnet,
        Icon::GridFour,
        Icon::Plus,
        Icon::Trash,
        Icon::PencilSimple,
        Icon::FileArrowDown,
        Icon::Power,
        Icon::Sun,
        Icon::Pause,
        Icon::Play,
        Icon::SkipForward,
        Icon::PlusCircle,
        Icon::MinusCircle,
        Icon::Check,
        Icon::CheckCircle,
        Icon::XCircle,
        Icon::FloppyDisk,
        Icon::ArrowSquareOut,
        Icon::ArrowSquareIn,
        Icon::Folder,
        Icon::CaretRight,
        Icon::CaretDown,
        Icon::File,
        Icon::Image,
        Icon::Sphere,
        Icon::Code,
        Icon::Circle,
        Icon::MagnifyingGlass,
        Icon::Perspective,
        Icon::Stop,
        Icon::ArrowArcLeft,
        Icon::FileMagnifyingGlass,
        Icon::X,
        Icon::Eye,
        Icon::Warning,
        Icon::Info,
        Icon::Bug,
        Icon::ArrowsOutLineHorizontal,
        Icon::Broom,
        Icon::Angle,
        Icon::Cursor,
        Icon::Stack,
        Icon::Engine,
        Icon::BoundingBox,
        Icon::Cpu,
        Icon::Target,
        Icon::AppWindow,
        Icon::LockSimple,
        Icon::LockSimpleOpen,
        Icon::Camera,
        Icon::ChartLine,
        Icon::TreeView,
        Icon::Copy,
        Icon::Palette,
        Icon::Cards,
        Icon::ListBullets,
    ];

    /// The icon's codepoint in the vendored fonts: the regular font draws
    /// its line art there, and the duotone font its fill.
    pub fn codepoint(self) -> u32 {
        match self {
            Icon::Cube => 0xe1da,
            Icon::CubeTransparent => 0xec7c,
            Icon::MonitorPlay => 0xe58c,
            Icon::TreeStructure => 0xe67c,
            Icon::Gear => 0xe270,
            Icon::SlidersHorizontal => 0xe434,
            Icon::FolderOpen => 0xe256,
            Icon::Faders => 0xe228,
            Icon::ArrowsOutCardinal => 0xe0a4,
            Icon::ArrowsClockwise => 0xe094,
            Icon::ArrowsOut => 0xe0a2,
            Icon::GlobeHemisphereWest => 0xe28c,
            Icon::MapPin => 0xe316,
            Icon::Magnet => 0xe680,
            Icon::GridFour => 0xe296,
            Icon::Plus => 0xe3d4,
            Icon::Trash => 0xe4a6,
            Icon::PencilSimple => 0xe3b4,
            Icon::FileArrowDown => 0xe232,
            Icon::Power => 0xe3da,
            Icon::Sun => 0xe472,
            Icon::Pause => 0xe39e,
            Icon::Play => 0xe3d0,
            Icon::SkipForward => 0xe5a6,
            Icon::PlusCircle => 0xe3d6,
            Icon::MinusCircle => 0xe32c,
            Icon::Check => 0xe182,
            Icon::CheckCircle => 0xe184,
            Icon::XCircle => 0xe4f8,
            Icon::FloppyDisk => 0xe248,
            Icon::ArrowSquareOut => 0xe5de,
            Icon::ArrowSquareIn => 0xe5dc,
            Icon::Folder => 0xe24a,
            Icon::CaretRight => 0xe13a,
            Icon::CaretDown => 0xe136,
            Icon::File => 0xe230,
            Icon::Image => 0xe2ca,
            Icon::Sphere => 0xee66,
            Icon::Code => 0xe1bc,
            Icon::Circle => 0xe18a,
            Icon::MagnifyingGlass => 0xe30c,
            Icon::Perspective => 0xebe6,
            Icon::Stop => 0xe46c,
            Icon::ArrowArcLeft => 0xe014,
            Icon::FileMagnifyingGlass => 0xe238,
            Icon::X => 0xe4f6,
            Icon::Eye => 0xe220,
            Icon::Warning => 0xe4e0,
            Icon::Info => 0xe2ce,
            Icon::Bug => 0xe5f4,
            Icon::ArrowsOutLineHorizontal => 0xe534,
            Icon::Broom => 0xec54,
            Icon::Angle => 0xe7bc,
            Icon::Cursor => 0xe1dc,
            Icon::Stack => 0xe466,
            Icon::Engine => 0xea80,
            Icon::BoundingBox => 0xe6ce,
            Icon::Cpu => 0xe610,
            Icon::Target => 0xe47c,
            Icon::AppWindow => 0xe5da,
            Icon::LockSimple => 0xe308,
            Icon::LockSimpleOpen => 0xe30a,
            Icon::Camera => 0xe10e,
            Icon::ChartLine => 0xe154,
            Icon::TreeView => 0xee48,
            Icon::Copy => 0xe1ca,
            Icon::Palette => 0xe6c8,
            Icon::Cards => 0xe0f8,
            Icon::ListBullets => 0xe2f2,
        }
    }

    /// The icon's Phosphor name, as the package spells it.
    pub fn name(self) -> &'static str {
        match self {
            Icon::Cube => "cube",
            Icon::CubeTransparent => "cube-transparent",
            Icon::MonitorPlay => "monitor-play",
            Icon::TreeStructure => "tree-structure",
            Icon::Gear => "gear",
            Icon::SlidersHorizontal => "sliders-horizontal",
            Icon::FolderOpen => "folder-open",
            Icon::Faders => "faders",
            Icon::ArrowsOutCardinal => "arrows-out-cardinal",
            Icon::ArrowsClockwise => "arrows-clockwise",
            Icon::ArrowsOut => "arrows-out",
            Icon::GlobeHemisphereWest => "globe-hemisphere-west",
            Icon::MapPin => "map-pin",
            Icon::Magnet => "magnet",
            Icon::GridFour => "grid-four",
            Icon::Plus => "plus",
            Icon::Trash => "trash",
            Icon::PencilSimple => "pencil-simple",
            Icon::FileArrowDown => "file-arrow-down",
            Icon::Power => "power",
            Icon::Sun => "sun",
            Icon::Pause => "pause",
            Icon::Play => "play",
            Icon::SkipForward => "skip-forward",
            Icon::PlusCircle => "plus-circle",
            Icon::MinusCircle => "minus-circle",
            Icon::Check => "check",
            Icon::CheckCircle => "check-circle",
            Icon::XCircle => "x-circle",
            Icon::FloppyDisk => "floppy-disk",
            Icon::ArrowSquareOut => "arrow-square-out",
            Icon::ArrowSquareIn => "arrow-square-in",
            Icon::Folder => "folder",
            Icon::CaretRight => "caret-right",
            Icon::CaretDown => "caret-down",
            Icon::File => "file",
            Icon::Image => "image",
            Icon::Sphere => "sphere",
            Icon::Code => "code",
            Icon::Circle => "circle",
            Icon::MagnifyingGlass => "magnifying-glass",
            Icon::Perspective => "perspective",
            Icon::Stop => "stop",
            Icon::ArrowArcLeft => "arrow-arc-left",
            Icon::FileMagnifyingGlass => "file-magnifying-glass",
            Icon::X => "x",
            Icon::Eye => "eye",
            Icon::Warning => "warning",
            Icon::Info => "info",
            Icon::Bug => "bug",
            Icon::ArrowsOutLineHorizontal => "arrows-out-line-horizontal",
            Icon::Broom => "broom",
            Icon::Angle => "angle",
            Icon::Cursor => "cursor",
            Icon::Stack => "stack",
            Icon::Engine => "engine",
            Icon::BoundingBox => "bounding-box",
            Icon::Cpu => "cpu",
            Icon::Target => "target",
            Icon::AppWindow => "app-window",
            Icon::LockSimple => "lock-simple",
            Icon::LockSimpleOpen => "lock-simple-open",
            Icon::Camera => "camera",
            Icon::ChartLine => "chart-line",
            Icon::TreeView => "tree-view",
            Icon::Copy => "copy",
            Icon::Palette => "palette",
            Icon::Cards => "cards",
            Icon::ListBullets => "list-bullets",
        }
    }

    /// The glyph the regular font draws for the icon.
    pub fn glyph(self) -> char {
        decode_codepoint(self.codepoint())
    }

    /// The glyphs the duotone font draws for the icon: its fill shape, and
    /// the line art one codepoint further.
    pub fn duotone_glyphs(self) -> (char, char) {
        (
            decode_codepoint(self.codepoint()),
            decode_codepoint(self.codepoint() + 1),
        )
    }

    /// The icon's position in [`Self::ALL`].
    ///
    /// The icon sheet lays its cells out in that order, so an icon's cell is
    /// found by this number instead of by a table of its own.
    pub fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|icon| *icon == self)
            .expect("every icon is in ALL")
    }
}

// =============================================================================
// IconButton
// =============================================================================

/// A button carrying a duotone icon and a label, drawn across the editor's
/// panels, toolbars and popups.
///
/// A button with a label uses the theme's button visuals: the hover and press
/// feedback, and the selected fill that marks the current choice. A button
/// with no label is an icon button (`editor.icon_button`): it has no fill
/// until the pointer is over it or it is on, and its icon is muted at rest and
/// strong in those two states. The icon sits before the label. A caller that
/// has already decided the button's size sets it through
/// [`IconButton::fixed_size`].
pub struct IconButton<'a> {
    icon: Icon,
    label: &'a str,
    active: bool,
    is_filled_at_rest: bool,
    fill_override: Option<Color32>,
    hover_fill_override: Option<Color32>,
    active_fill_override: Option<Color32>,
    fixed_size: Option<Vec2>,
    fixed_height: Option<f32>,
    small_framed: bool,
    count: Option<usize>,
    corner_radius_override: Option<CornerRadius>,
    icon_size_override: Option<f32>,
    rest_color_override: Option<Color32>,
    icon_offset: Vec2,
    preview_state: Option<PreviewState>,
}

impl<'a> IconButton<'a> {
    /// Creates a button for `icon` and `label`. An empty `label` shows the
    /// icon on its own.
    pub fn new(icon: Icon, label: &'a str) -> Self {
        Self {
            icon,
            label,
            active: false,
            is_filled_at_rest: false,
            fill_override: None,
            hover_fill_override: None,
            active_fill_override: None,
            fixed_size: None,
            fixed_height: None,
            small_framed: false,
            count: None,
            corner_radius_override: None,
            icon_size_override: None,
            rest_color_override: None,
            icon_offset: Vec2::ZERO,
            preview_state: None,
        }
    }

    /// Draws the button in the fixed `preview_state` instead of from the
    /// pointer: `Hovered` shows the hover look, `Active` the pressed look and
    /// `On` the selected look.
    pub fn with_preview_state(mut self, preview_state: PreviewState) -> Self {
        self.preview_state = Some(preview_state);
        self
    }

    /// Marks the button as the current choice: a checked menu item or a tool
    /// that is on.
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// Shows `count` after the label in the muted colour, as a filter's tally.
    /// A zero count is shown too: "none match" is a count a reader wants.
    pub fn count(mut self, count: usize) -> Self {
        self.count = Some(count);
        self
    }

    /// Draws the button as a small framed button with the theme's button
    /// corners. A button with a label has no vertical padding, like egui's
    /// [`egui::Button::small`], so it is one text line tall. A button with no
    /// label is a square of `editor.icon_button.row_size`. A button with a
    /// label, or one [`Self::filled_at_rest`], also takes the small button's
    /// fill and outline; an icon button keeps its own fill.
    pub fn small_framed(mut self) -> Self {
        self.small_framed = true;
        self
    }

    /// Gives a button with no label the theme's button fill at rest, as a
    /// button with a label has: an icon that stands on its own as a panel's
    /// main action, such as the Inspector's Add Component button.
    pub fn filled_at_rest(mut self) -> Self {
        self.is_filled_at_rest = true;
        self
    }

    /// Uses `fill` instead of the theme's button fill, so a panel floating
    /// over the scene can keep its own palette.
    pub fn fill(mut self, fill: Color32) -> Self {
        self.fill_override = Some(fill);
        self
    }

    /// Fills an icon button with `hover_fill` under the pointer instead of
    /// `editor.icon_button.fill_hover`, so a cell over the scene can take the
    /// overlay's hover colour.
    pub fn hover_fill(mut self, hover_fill: Color32) -> Self {
        self.hover_fill_override = Some(hover_fill);
        self
    }

    /// Fills the button with `active_fill` while it is on instead of the
    /// selection's fill, so a chevron over the scene can show its open popup
    /// in the overlay's colours.
    pub fn active_fill(mut self, active_fill: Color32) -> Self {
        self.active_fill_override = Some(active_fill);
        self
    }

    /// Gives the button exactly `fixed_size` instead of the size its icon and
    /// label need.
    pub fn fixed_size(mut self, fixed_size: Vec2) -> Self {
        self.fixed_size = Some(fixed_size);
        self
    }

    /// Makes the button `fixed_height` points tall and as wide as its icon and
    /// label need, so it lines up with the fields beside it.
    /// [`Self::fixed_size`] wins over it.
    pub fn fixed_height(mut self, fixed_height: f32) -> Self {
        self.fixed_height = Some(fixed_height);
        self
    }

    /// Rounds the button's corners by `corner_radius` instead of the theme's
    /// button corners, so two buttons drawn edge to edge can square the side
    /// they share (`crate::combo_button`).
    pub fn corner_radius(mut self, corner_radius: CornerRadius) -> Self {
        self.corner_radius_override = Some(corner_radius);
        self
    }

    /// Draws the icon `icon_size` points tall instead of in proportion to the
    /// button text (`editor.icons.text_ratio`), for a surface whose icons
    /// have a size of their own, such as the viewport toolbar's.
    pub fn icon_size(mut self, icon_size: f32) -> Self {
        self.icon_size_override = Some(icon_size);
        self
    }

    /// Paints the icon `icon_offset` points away from its centred place, for an
    /// icon whose shape looks off centre there.
    pub fn with_icon_offset(mut self, icon_offset: Vec2) -> Self {
        self.icon_offset = icon_offset;
        self
    }

    /// Paints an icon button's icon with `rest_color` instead of the muted
    /// text colour while it is off and the pointer is elsewhere, for a surface
    /// whose icons stand over a picture.
    pub fn rest_color(mut self, rest_color: Color32) -> Self {
        self.rest_color_override = Some(rest_color);
        self
    }

    /// Returns the label the button shows, empty for an icon on its own.
    pub fn label_text(&self) -> &'a str {
        self.label
    }

    /// Works out the fill, border, corners and icon and text colour the
    /// button paints with in the state `response` reports.
    ///
    /// A button that is on takes the selection's fill, and its hover fill
    /// under the pointer. A disabled button with a label takes the disabled
    /// control fill and text; a disabled icon button keeps no fill and takes
    /// the disabled icon colour.
    fn resolve_look(&self, ui: &Ui, response: &Response) -> IconButtonLook {
        let is_active = self.active || self.preview_state.is_some_and(PreviewState::is_on);
        let visuals = ui.style().interact_selectable(response, is_active);
        let is_hovered_or_pressed = response.hovered() || response.is_pointer_button_down_on();
        let has_icon_button_look = self.label.is_empty() && !self.is_filled_at_rest;
        let icon_button_style = crate::style::editor_tokens().icon_button;
        let mut look = IconButtonLook {
            fill: visuals.weak_bg_fill,
            border: visuals.bg_stroke,
            corner_radius: match self.corner_radius_override {
                Some(override_radius) => override_radius,
                None if self.small_framed => visuals.corner_radius,
                None if has_icon_button_look => CornerRadius::same(icon_button_style.corner_radius),
                None => ui.style().visuals.widgets.inactive.corner_radius,
            },
            content_color: visuals.fg_stroke.color,
        };
        // Step 1: The fill, from the most specific source: a floating panel's
        // own fill, then the on state, then the icon button's.
        if let Some(override_fill) = self.fill_override {
            look.fill = if response.hovered() {
                brighten(
                    override_fill,
                    crate::style::editor_tokens().icons.hover_brighten,
                )
            } else {
                override_fill
            };
        } else if let (true, Some(active_fill)) = (is_active, self.active_fill_override) {
            look.fill = active_fill;
        } else if is_active {
            look.fill = if is_hovered_or_pressed {
                crate::style::selection_hover()
            } else {
                crate::style::selection()
            };
        } else if has_icon_button_look {
            look.fill = if is_hovered_or_pressed {
                self.hover_fill_override
                    .unwrap_or_else(|| crate::style::to_egui_color(icon_button_style.fill_hover))
            } else {
                Color32::TRANSPARENT
            };
            look.border = egui::Stroke::NONE;
        }
        // Step 2: The icon and text colour, and the disabled look.
        if has_icon_button_look {
            look.content_color = if is_active || is_hovered_or_pressed {
                crate::style::text_strong()
            } else {
                self.rest_color_override
                    .unwrap_or_else(crate::style::text_muted)
            };
        } else if is_active {
            look.content_color = crate::style::text_strong();
        }
        if !ui.is_enabled() {
            if has_icon_button_look {
                look.fill = Color32::TRANSPARENT;
                look.content_color = crate::style::icon_disabled();
            } else {
                look.fill = crate::style::control_disabled();
                look.content_color = crate::style::line_hover();
            }
            look.border = egui::Stroke::NONE;
        }
        look
    }
}

/// What one [`IconButton`] paints with in one state.
struct IconButtonLook {
    fill: Color32,
    border: egui::Stroke,
    corner_radius: CornerRadius,
    /// The icon's and the label's colour.
    content_color: Color32,
}

impl Widget for IconButton<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        // Step 1: Read the theme's text font, padding and colour, and lay out
        // the label and the count.
        let style = ui.style();
        let font = style
            .text_styles
            .get(&TextStyle::Button)
            .cloned()
            .unwrap_or_else(|| {
                FontId::proportional(crate::style::editor_metrics().fallback_text_size)
            });
        let padding = style.spacing.button_padding;
        let text_color = style.visuals.text_color();
        let editor_tokens = crate::style::editor_tokens();
        let icon_size = self
            .icon_size_override
            .unwrap_or(font.size * editor_tokens.icons.text_ratio);
        let label_galley =
            ui.painter()
                .layout_no_wrap(self.label.to_owned(), font.clone(), text_color);
        let label_width = label_galley.size().x;
        let count_galley = self.count.map(|count| {
            ui.painter()
                .layout_no_wrap(count.to_string(), font, text_color)
        });
        let count_width = count_galley.as_ref().map_or(0.0, |galley| {
            editor_tokens.metrics.icon_count_gap + galley.size().x
        });
        let icon_label_gap = if self.label.is_empty() {
            0.0
        } else {
            editor_tokens.metrics.icon_label_gap
        };
        // Step 2: Work out the button's size from the icon, label and count.
        let content_size = Vec2::new(
            icon_size + icon_label_gap + label_width + count_width,
            label_galley.size().y.max(icon_size),
        );
        let button_padding = if self.small_framed {
            Vec2::new(padding.x, 0.0)
        } else {
            padding
        };
        // An icon with no label or count is a square of the icon button's
        // side - the row size inside a field or a row, the plain size
        // elsewhere - or of the icon, when the icon is larger.
        let is_icon_only = self.label.is_empty() && self.count.is_none();
        let minimum_side = if self.small_framed {
            editor_tokens.icon_button.row_size
        } else {
            editor_tokens.icon_button.size
        };
        let button_size = self.fixed_size.unwrap_or_else(|| {
            let needed_size = if is_icon_only {
                content_size.max(Vec2::splat(minimum_side))
            } else {
                content_size + button_padding * 2.0
            };
            Vec2::new(needed_size.x, self.fixed_height.unwrap_or(needed_size.y))
        });
        // Step 3: Allocate the rectangle and draw the button when it is visible.
        let (rect, mut response) = ui.allocate_exact_size(button_size, Sense::click());
        if let Some(preview_state) = self.preview_state {
            crate::preview::apply_preview_state(&mut response, preview_state);
        }
        if ui.is_rect_visible(rect) {
            let look = self.resolve_look(ui, &response);
            // egui fades a disabled widget's whole painter; the disabled look
            // carries its own colours, so it is painted at full strength.
            let mut painter = ui.painter().clone();
            if !ui.is_enabled() {
                painter.set_opacity(
                    painter.opacity() / ui.visuals().disabled_alpha().max(f32::EPSILON),
                );
            }
            painter.rect(
                rect,
                look.corner_radius,
                look.fill,
                look.border,
                StrokeKind::Inside,
            );
            let icon_rect = Rect::from_center_size(
                egui::pos2(
                    rect.center().x - content_size.x * 0.5 + icon_size * 0.5,
                    rect.center().y,
                ),
                Vec2::splat(icon_size),
            );
            paint_duotone(
                &painter,
                icon_rect.translate(self.icon_offset),
                self.icon,
                look.content_color,
            );
            let text_left = icon_rect.right() + icon_label_gap;
            if !self.label.is_empty() {
                painter.galley(
                    egui::pos2(text_left, rect.center().y - label_galley.size().y * 0.5),
                    label_galley,
                    look.content_color,
                );
            }
            if let Some(count_galley) = count_galley {
                painter.galley(
                    egui::pos2(
                        text_left + label_width + editor_tokens.metrics.icon_count_gap,
                        rect.center().y - count_galley.size().y * 0.5,
                    ),
                    count_galley,
                    crate::style::text_muted(),
                );
            }
        }
        response
    }
}

/// Adds `button` to `ui` and records the button it drew for the editor UI
/// debugger.
///
/// [`egui::Ui::add`] is not `#[track_caller]`, so the caller line recorded
/// inside a [`Widget::ui`] implementation is egui's own line. Only a call
/// made straight from the shell names the shell line that drew the button,
/// so the shell adds icon buttons through this helper and
/// [`add_icon_button_enabled`].
#[track_caller]
pub fn add_icon_button(ui: &mut Ui, button: IconButton<'_>) -> Response {
    let label = button.label.to_owned();
    let response = ui.add(button);
    record_element(
        ElementRole::IconButton,
        Some(&label),
        response.rect,
        std::panic::Location::caller(),
        HelperOrigin::new("add_icon_button", file!(), line!()),
    );
    response
}

/// Adds `button` to `ui` disabled while `enabled` is false, and records the
/// button it drew for the editor UI debugger. See [`add_icon_button`].
#[track_caller]
pub fn add_icon_button_enabled(ui: &mut Ui, enabled: bool, button: IconButton<'_>) -> Response {
    let label = button.label.to_owned();
    let response = ui.add_enabled(enabled, button);
    record_element(
        ElementRole::IconButton,
        Some(&label),
        response.rect,
        std::panic::Location::caller(),
        HelperOrigin::new("add_icon_button_enabled", file!(), line!()),
    );
    response
}

// =============================================================================
// Free Functions
// =============================================================================

/// Appends the Phosphor fonts to `fonts` as the [`REGULAR_FAMILY`] and
/// [`DUOTONE_FAMILY`] families.
///
/// Each family lists its icon face first and then every font of the
/// proportional family already built, so a label beside an icon still draws.
/// The icon face goes first because the UI fonts also map the icon range, so
/// a UI font listed first would draw an icon as a letter. The regular face
/// cannot lead a mixed run because it maps the lowercase letters with blank
/// glyphs, so [`build_icon_label_text`] takes its icon from the duotone face
/// instead.
pub fn append_font_definitions(fonts: &mut FontDefinitions) {
    // Step 1: Register both font files under their keys.
    fonts.font_data.insert(
        REGULAR_FONT_KEY.to_owned(),
        Arc::new(FontData::from_static(REGULAR_FONT)),
    );
    fonts.font_data.insert(
        DUOTONE_FONT_KEY.to_owned(),
        Arc::new(FontData::from_static(DUOTONE_FONT)),
    );
    // Step 2: Build each icon family from its face and the proportional
    // fallbacks.
    let fallback_font_names = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let build_family_font_names = |icon_font_key: &str| {
        let mut font_names = Vec::with_capacity(fallback_font_names.len() + 1);
        font_names.push(icon_font_key.to_owned());
        font_names.extend(fallback_font_names.iter().cloned());
        font_names
    };
    fonts.families.insert(
        FontFamily::Name(REGULAR_FAMILY.into()),
        build_family_font_names(REGULAR_FONT_KEY),
    );
    fonts.families.insert(
        FontFamily::Name(DUOTONE_FAMILY.into()),
        build_family_font_names(DUOTONE_FONT_KEY),
    );
}

/// The character at `codepoint`.
///
/// # Panics
///
/// Panics if `codepoint` is not a Unicode scalar value. Every Phosphor
/// codepoint is one, so the calls in this file cannot panic.
fn decode_codepoint(codepoint: u32) -> char {
    char::from_u32(codepoint).expect("a Phosphor codepoint is a scalar value")
}

/// Combines `icon` and `label` into one text run. The icon's line art comes
/// from the duotone face and the letters from the UI fonts behind it.
///
/// The duotone face leads its family and maps no ASCII letter, so a label's
/// letters reach the UI font. Its line art at `codepoint + 1` has the same
/// outline as the regular face for most icons. The regular face cannot carry a
/// mixed run because it maps the lowercase letters with blank glyphs.
pub fn build_icon_label_text(icon: Icon, label: &str) -> egui::RichText {
    let (_, line_glyph) = icon.duotone_glyphs();
    egui::RichText::new(format!("{line_glyph}  {label}"))
        .family(FontFamily::Name(DUOTONE_FAMILY.into()))
}

/// Lays out `icon` and `label` as one line whose icon is drawn larger than its
/// letters. The label is drawn at `label_size` points and the icon
/// `icon_size_increase` points larger, with `gap` points between them and
/// `side_padding` points of empty space before the icon and after the label.
///
/// The side padding is part of the layout's width, so a widget that sizes
/// itself to its text (a dock tab) grows by twice the padding and keeps the
/// text centred.
///
/// Use it instead of [`build_icon_label_text`] where the icon should stand out
/// from short text, such as a dock tab's title. The icon draws in the duotone
/// family and the label in the UI's proportional family, so the label's spaces
/// take the UI font's width. The duotone face's own space is half an em. Both
/// runs are centred on one line. The label's colour is
/// [`Color32::PLACEHOLDER`], so the widget that draws the layout still tints it
/// with its own text colour. The icon takes `icon_color`, and without one it
/// follows the label.
pub fn build_icon_label_layout(
    icon: Icon,
    label: &str,
    label_size: f32,
    icon_size_increase: f32,
    gap: f32,
    side_padding: f32,
    icon_color: Option<Color32>,
) -> egui::text::LayoutJob {
    let (_, line_glyph) = icon.duotone_glyphs();
    let build_text_format = |size: f32, family: FontFamily| egui::text::TextFormat {
        font_id: FontId::new(size, family),
        color: Color32::PLACEHOLDER,
        valign: egui::Align::Center,
        ..Default::default()
    };
    let icon_format = egui::text::TextFormat {
        color: icon_color.unwrap_or(Color32::PLACEHOLDER),
        ..build_text_format(
            label_size + icon_size_increase,
            FontFamily::Name(DUOTONE_FAMILY.into()),
        )
    };
    let mut layout = egui::text::LayoutJob::default();
    layout.append(&line_glyph.to_string(), side_padding, icon_format);
    layout.append(
        label,
        gap,
        build_text_format(label_size, FontFamily::Proportional),
    );
    // An empty run's leading space still moves the text cursor, and the line
    // is as wide as the cursor ends, so this run is the padding after the label.
    if side_padding > 0.0 {
        layout.append(
            "",
            side_padding,
            build_text_format(label_size, FontFamily::Proportional),
        );
    }
    layout
}

/// Returns `color` with its alpha channel scaled by `opacity_factor`.
///
/// The factor is clamped between 0 and 1.
pub fn scale_alpha(color: Color32, opacity_factor: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        color.r(),
        color.g(),
        color.b(),
        (color.a() as f32 * opacity_factor.clamp(0.0, 1.0)) as u8,
    )
}

/// Paints `icon`'s duotone form centred in `rect`, tinted `color`. The fill
/// shape is drawn at the theme's `editor.icons.duotone_fill_alpha` with the
/// line art over it.
///
/// The icon is centred by the pixels it draws, not by its glyph box: several
/// icons, such as the magnet and the angle, sit off the middle of their box.
pub fn paint_duotone(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let icon_size = rect.width().min(rect.height());
    if icon_size <= 0.0 {
        return;
    }
    let font = FontId::new(icon_size, FontFamily::Name(DUOTONE_FAMILY.into()));
    let (fill_glyph, line_glyph) = icon.duotone_glyphs();
    // Lay out the line art first and use its drawn bounds for both layers. The
    // two glyphs share a baseline, so one origin keeps the fill directly under
    // the line, whatever shape each glyph has.
    let line_galley = painter.layout_no_wrap(line_glyph.to_string(), font.clone(), color);
    let glyph_centre = if line_galley.mesh_bounds.is_positive() {
        line_galley.mesh_bounds.center()
    } else {
        line_galley.rect.center()
    };
    let origin = rect.center() - glyph_centre.to_vec2();
    let duotone_fill_alpha = crate::style::icon_metrics().duotone_fill_alpha;
    let fill_color = scale_alpha(color, duotone_fill_alpha);
    let fill_galley = painter.layout_no_wrap(fill_glyph.to_string(), font, fill_color);
    painter.galley(origin, fill_galley, fill_color);
    painter.galley(origin, line_galley, color);
}

/// Returns `color` with every RGB channel raised by `channel_increase`,
/// stopping at 255. The alpha channel is unchanged.
fn brighten(color: Color32, channel_increase: u8) -> Color32 {
    let raise_channel = |channel: u8| channel.saturating_add(channel_increase);
    Color32::from_rgba_unmultiplied(
        raise_channel(color.r()),
        raise_channel(color.g()),
        raise_channel(color.b()),
        color.a(),
    )
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Every duotone icon's line art is centred in its rectangle, whatever
    /// side of its glyph box the shape leans to.
    #[test]
    fn a_duotone_icon_is_centred_by_its_drawn_shape() {
        let egui_context = egui::Context::default();
        crate::style::apply_current_theme(&egui_context);
        let icon_rect = Rect::from_center_size(egui::pos2(40.0, 40.0), Vec2::splat(15.0));
        for icon in Icon::ALL {
            let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
                paint_duotone(ui.painter(), icon_rect, icon, crate::style::text());
            });
            frame_output.textures_delta.clear();
            let line_bounds = frame_output
                .shapes
                .iter()
                .rev()
                .find_map(|clipped_shape| match &clipped_shape.shape {
                    egui::Shape::Text(text_shape) => Some(
                        text_shape
                            .galley
                            .mesh_bounds
                            .translate(text_shape.pos.to_vec2()),
                    ),
                    _ => None,
                })
                .expect("the icon draws its line art");
            let offset = line_bounds.center() - icon_rect.center();
            assert!(
                offset.length() < 0.01,
                "{} is drawn {offset:?} off the centre",
                icon.name()
            );
        }
    }

    /// The active state paints the theme's selected fill, so a selected tool
    /// button reads differently from an idle one.
    #[test]
    fn an_active_icon_button_paints_the_selected_fill() {
        let egui_context = egui::Context::default();
        crate::style::apply_current_theme(&egui_context);
        let mut painted_buttons: Vec<(bool, egui::Rect)> = Vec::new();
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            for active in [false, true] {
                let response =
                    add_icon_button(ui, IconButton::new(Icon::Magnet, "snap").active(active));
                painted_buttons.push((active, response.rect));
            }
        });
        frame_output.textures_delta.clear();
        let mut painted_idle_fill = None;
        let mut painted_active_fill = None;
        for clipped_shape in &frame_output.shapes {
            let egui::Shape::Rect(rect_shape) = &clipped_shape.shape else {
                continue;
            };
            for (active, rect) in &painted_buttons {
                if rect_shape.rect != *rect {
                    continue;
                }
                if *active {
                    painted_active_fill = Some(rect_shape.fill);
                } else {
                    painted_idle_fill = Some(rect_shape.fill);
                }
            }
        }
        let idle_fill = painted_idle_fill.expect("the idle button painted a rectangle");
        let active_fill = painted_active_fill.expect("the active button painted a rectangle");
        assert_ne!(
            idle_fill, active_fill,
            "an active button wears the selected fill"
        );
    }

    /// The preview states select the same looks the live pointer does: a
    /// labelled button under `Hovered` takes the hovered fill, under `Active`
    /// the pressed fill, and `On` takes the selected fill without a pointer.
    #[test]
    fn the_preview_states_pick_the_icon_button_looks() {
        let egui_context = egui::Context::default();
        crate::style::apply_current_theme(&egui_context);
        let mut painted_buttons = Vec::new();
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            for preview_state in [
                PreviewState::Idle,
                PreviewState::Hovered,
                PreviewState::Active,
                PreviewState::On,
            ] {
                let response = add_icon_button(
                    ui,
                    IconButton::new(Icon::Magnet, "snap").with_preview_state(preview_state),
                );
                painted_buttons.push((preview_state, response.rect));
            }
        });
        frame_output.textures_delta.clear();
        let find_fill_at = |button_rect: egui::Rect| {
            frame_output
                .shapes
                .iter()
                .find_map(|clipped_shape| match &clipped_shape.shape {
                    egui::Shape::Rect(rect_shape) if rect_shape.rect == button_rect => {
                        Some(rect_shape.fill)
                    }
                    _ => None,
                })
        };
        let style = egui_context.global_style();
        let widget_visuals = &style.visuals.widgets;
        assert_eq!(
            find_fill_at(painted_buttons[0].1),
            Some(widget_visuals.inactive.weak_bg_fill)
        );
        assert_eq!(
            find_fill_at(painted_buttons[1].1),
            Some(widget_visuals.hovered.weak_bg_fill)
        );
        assert_eq!(
            find_fill_at(painted_buttons[2].1),
            Some(widget_visuals.active.weak_bg_fill)
        );
        assert_eq!(
            find_fill_at(painted_buttons[3].1),
            Some(style.visuals.selection.bg_fill)
        );
    }

    /// The eye a system's read access shows, pinned to the number and the
    /// package name the Phosphor stylesheets give it: an edit to either is a
    /// deliberate one, and `every_icon_is_in_the_vendored_fonts` proves both
    /// faces carry the pair.
    #[test]
    fn the_eye_is_the_packages_eye() {
        assert_eq!(Icon::Eye.name(), "eye");
        assert_eq!(Icon::Eye.codepoint(), 0xe220);
        assert_eq!(Icon::Eye.duotone_glyphs(), ('\u{e220}', '\u{e221}'));
    }

    /// The Console's five icons and the angle snapping icon, pinned to the
    /// numbers and names the Phosphor stylesheet gives them;
    /// `every_icon_is_in_the_vendored_fonts` proves both faces carry the pairs.
    #[test]
    fn the_console_icons_are_the_packages_icons() {
        for (icon, name, codepoint) in [
            (Icon::Warning, "warning", 0xe4e0),
            (Icon::Info, "info", 0xe2ce),
            (Icon::Bug, "bug", 0xe5f4),
            (
                Icon::ArrowsOutLineHorizontal,
                "arrows-out-line-horizontal",
                0xe534,
            ),
            (Icon::Broom, "broom", 0xec54),
            (Icon::Angle, "angle", 0xe7bc),
            (Icon::Cursor, "cursor", 0xe1dc),
            (Icon::Stack, "stack", 0xe466),
            (Icon::Engine, "engine", 0xea80),
            (Icon::BoundingBox, "bounding-box", 0xe6ce),
            (Icon::Cpu, "cpu", 0xe610),
            (Icon::Target, "target", 0xe47c),
            (Icon::AppWindow, "app-window", 0xe5da),
            (Icon::LockSimple, "lock-simple", 0xe308),
            (Icon::LockSimpleOpen, "lock-simple-open", 0xe30a),
            (Icon::Camera, "camera", 0xe10e),
            (Icon::ChartLine, "chart-line", 0xe154),
            (Icon::TreeView, "tree-view", 0xee48),
            (Icon::Copy, "copy", 0xe1ca),
            (Icon::Palette, "palette", 0xe6c8),
            (Icon::Cards, "cards", 0xe0f8),
            (Icon::ListBullets, "list-bullets", 0xe2f2),
        ] {
            assert_eq!(icon.name(), name);
            assert_eq!(icon.codepoint(), codepoint);
        }
    }

    /// Checks that both vendored fonts map every icon's codepoint and that the
    /// duotone font also maps the line art one codepoint further. A typo or a
    /// package change then fails here instead of drawing a blank glyph.
    #[test]
    fn every_icon_is_in_the_vendored_fonts() {
        let regular_codepoints = read_font_codepoints(REGULAR_FONT);
        let duotone_codepoints = read_font_codepoints(DUOTONE_FONT);
        for icon in Icon::ALL {
            assert!(
                regular_codepoints.contains(&icon.codepoint()),
                "the regular font has no glyph for {} (U+{:04X})",
                icon.name(),
                icon.codepoint()
            );
            assert!(
                duotone_codepoints.contains(&icon.codepoint()),
                "the duotone font has no fill glyph for {} (U+{:04X})",
                icon.name(),
                icon.codepoint()
            );
            assert!(
                duotone_codepoints.contains(&(icon.codepoint() + 1)),
                "the duotone font has no line glyph for {} (U+{:04X})",
                icon.name(),
                icon.codepoint() + 1
            );
        }
    }

    /// The plain ring the Inspector's header draws, pinned to the number and
    /// the package name the Phosphor stylesheets give it: an edit to either is
    /// a deliberate one, and `every_icon_is_in_the_vendored_fonts` proves both
    /// faces carry the pair.
    #[test]
    fn the_circle_is_the_packages_circle() {
        assert_eq!(Icon::Circle.name(), "circle");
        assert_eq!(Icon::Circle.codepoint(), 0xe18a);
        assert_eq!(Icon::Circle.duotone_glyphs(), ('\u{e18a}', '\u{e18b}'));
    }

    /// The sun a directional light shows, pinned to the number and the package
    /// name the Phosphor stylesheets give it: an edit to either is a deliberate
    /// one, and `every_icon_is_in_the_vendored_fonts` proves both faces carry
    /// the pair.
    #[test]
    fn the_sun_is_the_packages_sun() {
        assert_eq!(Icon::Sun.name(), "sun");
        assert_eq!(Icon::Sun.codepoint(), 0xe472);
        assert_eq!(Icon::Sun.duotone_glyphs(), ('\u{e472}', '\u{e473}'));
    }

    /// The navigation gizmo's two icons, pinned to the numbers and names the
    /// Phosphor stylesheet gives them; `every_icon_is_in_the_vendored_fonts`
    /// proves both faces carry the pairs.
    #[test]
    fn the_navigation_icons_are_the_packages_icons() {
        assert_eq!(Icon::MagnifyingGlass.name(), "magnifying-glass");
        assert_eq!(Icon::MagnifyingGlass.codepoint(), 0xe30c);
        assert_eq!(
            Icon::MagnifyingGlass.duotone_glyphs(),
            ('\u{e30c}', '\u{e30d}')
        );
        assert_eq!(Icon::Perspective.name(), "perspective");
        assert_eq!(Icon::Perspective.codepoint(), 0xebe6);
        assert_eq!(Icon::Perspective.duotone_glyphs(), ('\u{ebe6}', '\u{ebe7}'));
    }

    /// The stop icon the play control shows while a session runs, pinned to
    /// the number and name the Phosphor stylesheet gives it;
    /// `every_icon_is_in_the_vendored_fonts` proves both faces carry the pair.
    #[test]
    fn the_stop_icon_is_the_packages_stop() {
        assert_eq!(Icon::Stop.name(), "stop");
        assert_eq!(Icon::Stop.codepoint(), 0xe46c);
        assert_eq!(Icon::Stop.duotone_glyphs(), ('\u{e46c}', '\u{e46d}'));
    }

    /// The reset arc the stored value row's reset button shows, pinned to the
    /// number and name the Phosphor stylesheet gives it;
    /// `every_icon_is_in_the_vendored_fonts` proves both faces carry the pair.
    #[test]
    fn the_reset_icon_is_the_packages_arrow_arc_left() {
        assert_eq!(Icon::ArrowArcLeft.name(), "arrow-arc-left");
        assert_eq!(Icon::ArrowArcLeft.codepoint(), 0xe014);
        assert_eq!(
            Icon::ArrowArcLeft.duotone_glyphs(),
            ('\u{e014}', '\u{e015}')
        );
    }

    /// A small framed icon button, the one a field or a row holds, is the
    /// icon button's row size on each side. A plain icon button is its
    /// standalone size. With no label it has no fill at rest, as every icon
    /// button; filled at rest it takes the small button's fill.
    #[test]
    fn a_small_framed_icon_button_is_the_row_size() {
        let egui_context = egui::Context::default();
        crate::style::apply_current_theme(&egui_context);
        let mut small_rect = Rect::NOTHING;
        let mut framed_rect = Rect::NOTHING;
        let mut filled_rect = Rect::NOTHING;
        let mut standalone_rect = Rect::NOTHING;
        let mut frame_output = egui_context.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(400.0, 200.0),
                )),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    small_rect = ui.add(egui::Button::new("reset").small()).rect;
                    framed_rect = ui
                        .add(IconButton::new(Icon::ArrowArcLeft, "").small_framed())
                        .rect;
                    filled_rect = ui
                        .add(
                            IconButton::new(Icon::ArrowArcLeft, "")
                                .small_framed()
                                .filled_at_rest(),
                        )
                        .rect;
                    standalone_rect = ui.add(IconButton::new(Icon::ArrowArcLeft, "")).rect;
                });
            },
        );
        frame_output.textures_delta.clear();
        let icon_button_style = crate::style::editor_tokens().icon_button;
        assert_eq!(
            framed_rect.size(),
            Vec2::splat(icon_button_style.row_size),
            "a framed icon button inside a row"
        );
        assert_eq!(
            standalone_rect.size(),
            Vec2::splat(icon_button_style.size),
            "an icon button on its own"
        );
        assert_eq!(
            find_painted_rect_fill(&frame_output.shapes, framed_rect),
            Some(Color32::TRANSPARENT),
            "an icon button has no fill at rest"
        );
        assert_eq!(
            find_painted_rect_fill(&frame_output.shapes, filled_rect),
            find_painted_rect_fill(&frame_output.shapes, small_rect),
            "the filled icon button does not take the small button's fill"
        );
    }

    /// A disabled button with a label paints the disabled control fill at
    /// full strength, not egui's faded rest fill; a disabled icon button
    /// paints no fill.
    #[test]
    fn a_disabled_button_paints_the_disabled_look() {
        let egui_context = egui::Context::default();
        crate::style::apply_current_theme(&egui_context);
        let mut labeled_rect = Rect::NOTHING;
        let mut icon_only_rect = Rect::NOTHING;
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            labeled_rect = ui
                .add_enabled(false, IconButton::new(Icon::Trash, "Delete"))
                .rect;
            icon_only_rect = ui.add_enabled(false, IconButton::new(Icon::Trash, "")).rect;
        });
        frame_output.textures_delta.clear();
        assert_eq!(
            find_painted_rect_fill(&frame_output.shapes, labeled_rect),
            Some(crate::style::control_disabled())
        );
        assert_eq!(
            find_painted_rect_fill(&frame_output.shapes, icon_only_rect),
            Some(Color32::TRANSPARENT)
        );
    }

    /// A button that is on paints its active fill override instead of the
    /// selection's fill, the way a toolbar chevron shows its open popup.
    #[test]
    fn an_active_fill_replaces_the_selection_fill() {
        let egui_context = egui::Context::default();
        crate::style::apply_current_theme(&egui_context);
        let mut open_rect = Rect::NOTHING;
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            open_rect = ui
                .add(
                    IconButton::new(Icon::CaretDown, "")
                        .active(true)
                        .active_fill(crate::style::overlay_open()),
                )
                .rect;
        });
        frame_output.textures_delta.clear();
        assert_eq!(
            find_painted_rect_fill(&frame_output.shapes, open_rect),
            Some(crate::style::overlay_open())
        );
    }

    /// The fill of the first rectangle shape painted exactly at `rect`.
    fn find_painted_rect_fill(
        shapes: &[egui::epaint::ClippedShape],
        rect: Rect,
    ) -> Option<Color32> {
        fn find_rect_fill(shape: &egui::epaint::Shape, rect: Rect) -> Option<Color32> {
            match shape {
                egui::epaint::Shape::Rect(rect_shape) if rect_shape.rect == rect => {
                    Some(rect_shape.fill)
                }
                egui::epaint::Shape::Vec(children) => children
                    .iter()
                    .find_map(|child| find_rect_fill(child, rect)),
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|clipped_shape| find_rect_fill(&clipped_shape.shape, rect))
    }

    /// Checks that the inline form starts with the icon's line art and ends
    /// with the label.
    #[test]
    fn a_rich_label_starts_with_its_icon() {
        let grid_text = build_icon_label_text(Icon::GridFour, "Grid");
        let (_, grid_line) = Icon::GridFour.duotone_glyphs();
        assert!(grid_text.text().starts_with(grid_line));
        assert!(grid_text.text().ends_with("Grid"));
        let magnet_text = build_icon_label_text(Icon::Magnet, "Grid");
        let (_, magnet_line) = Icon::Magnet.duotone_glyphs();
        assert!(magnet_text.text().starts_with(magnet_line));
        assert_ne!(grid_text.text(), magnet_text.text());
    }

    /// Checks the icon-and-label layout: the icon in the duotone family at its
    /// larger size, the label in the UI's proportional family (whose spaces
    /// are narrower than the duotone face's), and the side padding on both
    /// ends.
    #[test]
    fn an_icon_label_layout_draws_the_label_in_the_ui_family() {
        let layout = build_icon_label_layout(
            Icon::Gear,
            "Project Settings",
            11.5,
            3.0,
            4.0,
            2.0,
            Some(crate::style::text_muted()),
        );
        let (_, gear_line) = Icon::Gear.duotone_glyphs();
        assert_eq!(layout.text, format!("{gear_line}Project Settings"));
        assert_eq!(
            layout.sections.len(),
            3,
            "the icon, the label and the trailing padding"
        );
        let icon_section = &layout.sections[0];
        assert_eq!(
            icon_section.format.font_id,
            FontId::new(14.5, FontFamily::Name(DUOTONE_FAMILY.into()))
        );
        assert_eq!(icon_section.leading_space, 2.0);
        assert_eq!(icon_section.format.color, crate::style::text_muted());
        assert_eq!(layout.sections[1].format.color, Color32::PLACEHOLDER);
        let label_section = &layout.sections[1];
        assert_eq!(
            label_section.format.font_id,
            FontId::new(11.5, FontFamily::Proportional)
        );
        assert_eq!(label_section.leading_space, 4.0);
        assert_eq!(layout.sections[2].leading_space, 2.0);
        assert!(layout.sections[2].byte_range.is_empty());
    }

    /// Checks that an icon's codepoint is answered by its Phosphor face, not
    /// by the UI font that the family lists as a fallback. Inter maps many
    /// private-use codepoints, so the two layouts differ and a stray UI glyph
    /// would be visible.
    #[test]
    fn an_icon_is_drawn_by_its_phosphor_face() {
        let mut font_definitions = pill_ui_kit::style::font_definitions(
            &pill_ui_kit::style::ThemeFonts::default(),
            crate::style::append_editor_fonts,
        );
        font_definitions.families.insert(
            FontFamily::Name("test.phosphor".into()),
            vec![REGULAR_FONT_KEY.to_owned()],
        );
        let mut fonts = egui::epaint::text::Fonts::new(
            egui::epaint::text::TextOptions::default(),
            font_definitions,
        );

        for icon in [Icon::Cube, Icon::Image, Icon::File, Icon::FolderOpen] {
            let glyph_text = icon.glyph().to_string();
            let phosphor_ink_bounds = measure_ink_bounds(
                &mut fonts,
                &glyph_text,
                FontFamily::Name("test.phosphor".into()),
            );
            let icon_family_ink_bounds = measure_ink_bounds(
                &mut fonts,
                &glyph_text,
                FontFamily::Name(REGULAR_FAMILY.into()),
            );
            let ui_font_ink_bounds =
                measure_ink_bounds(&mut fonts, &glyph_text, FontFamily::Proportional);
            assert_eq!(
                icon_family_ink_bounds,
                phosphor_ink_bounds,
                "{} came from the UI font",
                icon.name()
            );
            assert_ne!(
                ui_font_ink_bounds,
                phosphor_ink_bounds,
                "the UI font does not claim {}",
                icon.name()
            );
        }
    }

    /// Returns the rectangle `text` covers in `family`. Layout measures only
    /// the glyph, so the colour can come from the editor palette.
    fn measure_ink_bounds(
        fonts: &mut egui::epaint::text::Fonts,
        text: &str,
        family: FontFamily,
    ) -> Rect {
        let color = crate::style::palette().text;
        fonts
            .with_pixels_per_point(1.0)
            .layout_no_wrap(text.to_owned(), FontId::new(24.0, family), color)
            .rect
    }

    /// Checks that both icon families list their Phosphor face first. The UI
    /// fonts they fall back to map the same private-use codepoints (Inter
    /// carries alternates there), so an icon listed behind them would draw as
    /// a stray letter.
    #[test]
    fn the_icon_families_lead_with_their_phosphor_face() {
        let mut fonts = FontDefinitions::default();
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "ui".to_owned());
        append_font_definitions(&mut fonts);
        for (family, key) in [
            (REGULAR_FAMILY, REGULAR_FONT_KEY),
            (DUOTONE_FAMILY, DUOTONE_FONT_KEY),
        ] {
            let font_names = &fonts.families[&FontFamily::Name(family.into())];
            assert_eq!(
                font_names.first().map(String::as_str),
                Some(key),
                "{family}"
            );
            assert!(
                font_names.iter().any(|name| name == "ui"),
                "{family} lost its UI fallback"
            );
        }
    }

    /// Checks that the fade scales the colour's alpha and leaves a fully
    /// opaque colour unchanged.
    #[test]
    fn the_fill_fades_the_colour() {
        let solid_color = scale_alpha(Color32::from_rgb(200, 100, 50), 1.0);
        assert_eq!(solid_color, Color32::from_rgb(200, 100, 50));
        let faded_color = scale_alpha(Color32::from_rgb(200, 100, 50), 0.5);
        assert!(
            (faded_color.a() as i32 - 128).abs() <= 1,
            "half opacity gave {}",
            faded_color.a()
        );
        assert_ne!(faded_color, solid_color);
    }

    /// Returns every codepoint a font maps, read from its `cmap` table. Only
    /// the format 4 and format 12 subtables a TrueType font carries are read.
    fn read_font_codepoints(font_bytes: &[u8]) -> std::collections::HashSet<u32> {
        let mut found_codepoints = std::collections::HashSet::new();
        let table_count = read_u16(font_bytes, 4) as usize;
        for table_index in 0..table_count {
            let table_record_offset = 12 + table_index * 16;
            if &font_bytes[table_record_offset..table_record_offset + 4] != b"cmap" {
                continue;
            }
            let cmap_offset = read_u32(font_bytes, table_record_offset + 8) as usize;
            for subtable_index in 0..read_u16(font_bytes, cmap_offset + 2) as usize {
                let encoding_record_offset = cmap_offset + 4 + subtable_index * 8;
                let subtable_offset =
                    cmap_offset + read_u32(font_bytes, encoding_record_offset + 4) as usize;
                match read_u16(font_bytes, subtable_offset) {
                    4 => {
                        read_format_4_codepoints(font_bytes, subtable_offset, &mut found_codepoints)
                    }
                    12 => read_format_12_codepoints(
                        font_bytes,
                        subtable_offset,
                        &mut found_codepoints,
                    ),
                    _ => {}
                }
            }
        }
        found_codepoints
    }

    /// Adds the codepoints of the `cmap` format 4 segments: one run of
    /// codepoints per segment.
    fn read_format_4_codepoints(
        font_bytes: &[u8],
        subtable_offset: usize,
        found_codepoints: &mut std::collections::HashSet<u32>,
    ) {
        let segment_count = read_u16(font_bytes, subtable_offset + 6) as usize / 2;
        let end_codepoints_offset = subtable_offset + 14;
        let start_codepoints_offset = end_codepoints_offset + segment_count * 2 + 2;
        for segment_index in 0..segment_count {
            let end_codepoint = read_u16(font_bytes, end_codepoints_offset + segment_index * 2);
            let start_codepoint = read_u16(font_bytes, start_codepoints_offset + segment_index * 2);
            found_codepoints.extend((start_codepoint..=end_codepoint).map(u32::from));
        }
    }

    /// Adds the codepoints of the `cmap` format 12 groups: one run of
    /// codepoints per group.
    fn read_format_12_codepoints(
        font_bytes: &[u8],
        subtable_offset: usize,
        found_codepoints: &mut std::collections::HashSet<u32>,
    ) {
        for group_index in 0..read_u32(font_bytes, subtable_offset + 12) as usize {
            let group_offset = subtable_offset + 16 + group_index * 12;
            let start_codepoint = read_u32(font_bytes, group_offset);
            let end_codepoint = read_u32(font_bytes, group_offset + 4);
            found_codepoints.extend(start_codepoint..=end_codepoint);
        }
    }

    /// Reads the big-endian `u16` at `offset` in `font_bytes`.
    fn read_u16(font_bytes: &[u8], offset: usize) -> u16 {
        u16::from_be_bytes([font_bytes[offset], font_bytes[offset + 1]])
    }

    /// Reads the big-endian `u32` at `offset` in `font_bytes`.
    fn read_u32(font_bytes: &[u8], offset: usize) -> u32 {
        u32::from_be_bytes([
            font_bytes[offset],
            font_bytes[offset + 1],
            font_bytes[offset + 2],
            font_bytes[offset + 3],
        ])
    }
}
