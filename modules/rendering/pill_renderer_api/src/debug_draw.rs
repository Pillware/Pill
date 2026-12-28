//! Debug drawing that any system can use: lines, shapes and text labels, plus
//! the gizmo handles that an editor tool draws on top.
//!
//! # Responsibilities
//!
//! - Keep what systems ask to see in [`DebugDraw`], a world resource. A
//!   drawing is a line segment, a shape (stored as line segments), a text
//!   label placed in the world or on the screen, or gizmo geometry: a line, a
//!   triangle, or a point that either carries a handle id or only marks a
//!   position. A gizmo line or triangle can name the one surface that
//!   draws it, so an editor can size a gizmo for each view's own camera.
//! - Keep each drawing as long as its caller asked: one frame, or a set number
//!   of seconds. Gizmo geometry always lasts one frame.
//! - Count the times down and return one frame of plain data for the renderer.
//!   [`DebugDraw::collect_frame`] builds a [`DebugFrame`].
//! - Turn everything off. While drawing is disabled, no drawing call records
//!   anything, so nothing reaches the renderer.
//!
//! # Design
//!
//! The resource holds plain data and names no renderer, so a game, an
//! extension or an editor crate can draw without depending on one. It lives in
//! this contract crate because a renderer draws it, and the engine has no
//! drawing vocabulary of its own. Every renderer receives the same frame.
//! By the time shapes leave here they are line segments, so a renderer needs to
//! draw only lines, triangles, points and text labels. Label text is owned
//! (`String`) rather than borrowed from the module that drew it, so a reload
//! cannot leave a label pointing into memory that was unloaded.

// External crates
use pill_engine::Resource;

// Current crate
use crate::SurfaceId;

// =============================================================================
// Constants
// =============================================================================

/// The number of segments a circle is drawn with.
const CIRCLE_SEGMENT_COUNT: usize = 32;

// =============================================================================
// DebugColor
// =============================================================================

/// A colour in linear RGBA, with one value per channel in `0..=1`.
pub type DebugColor = [f32; 4];

// =============================================================================
// DebugDepth
// =============================================================================

/// How a drawn item relates to the scene's depth.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum DebugDepth {
    /// Scene geometry in front of it hides it. This is the default, and it
    /// suits a drawing that marks a position in the world.
    #[default]
    Hidden,
    /// Drawn over everything, whatever is in front of it.
    OnTop,
    /// Drawn like [`Self::Hidden`], and the part the scene covers is drawn
    /// again in a [`HiddenLook`]. A position the scene hides stays readable,
    /// and still looks hidden.
    Dimmed {
        /// The look the part behind the geometry is drawn in.
        hidden: HiddenLook,
    },
}

impl DebugDepth {
    /// The muted look of the part of a drawing that geometry hides, when this
    /// depth asks for one.
    pub fn hidden_look(self) -> Option<HiddenLook> {
        match self {
            Self::OnTop | Self::Hidden => None,
            Self::Dimmed { hidden } => Some(hidden),
        }
    }
}

// =============================================================================
// HiddenLook
// =============================================================================

/// The look a drawing has where scene geometry hides it.
///
/// A drawing that asks to be seen through geometry ([`DebugDepth::Dimmed`])
/// has to look like it is behind the geometry, or it seems to float in front.
/// Muting its colour and dropping every other pixel does that.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HiddenLook {
    /// How much of the drawing's colour it keeps, from `0` to `1`.
    pub brightness: f32,
    /// Whether every other pixel is dropped, so the drawing reads as a
    /// dotted line behind the geometry.
    pub checker: bool,
}

impl Default for HiddenLook {
    /// The look [`DebugDepth::Dimmed`] uses when the caller names none: a
    /// drawing at about a third of its brightness with every other pixel
    /// dropped.
    fn default() -> Self {
        Self {
            brightness: 0.35,
            checker: true,
        }
    }
}

// =============================================================================
// DebugLifetime
// =============================================================================

/// How long one drawn item stays.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum DebugLifetime {
    /// Drawn in the next frame only, then dropped - the default.
    #[default]
    OneFrame,
    /// Drawn every frame for this many seconds.
    Seconds(f32),
}

// =============================================================================
// LabelAlign
// =============================================================================

/// Where a label's text sits relative to its anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LabelAlign {
    /// The anchor is the text's left edge, level with its top row - the
    /// default.
    #[default]
    Left,
    /// The anchor is the middle of the text's width.
    Center,
    /// The anchor is the text's right edge.
    Right,
}

// =============================================================================
// DebugStyle
// =============================================================================

/// How one drawn item looks and lasts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DebugStyle {
    /// Its colour.
    pub color: DebugColor,
    /// How the drawing meets scene geometry. It is hidden behind it, drawn
    /// over everything, or shown through in a muted look.
    pub depth: DebugDepth,
    /// Whether this is the editor's own drawing, such as a drag guide or a
    /// constraint line, rather than the game's. An editor view draws it and a
    /// game surface does not.
    pub editor_only: bool,
    /// How long it stays.
    pub lifetime: DebugLifetime,
    /// How large a label draws, as a multiple of the font's own size. Labels
    /// only.
    pub scale: f32,
    /// Where a label's text sits relative to its anchor. Labels only.
    pub align: LabelAlign,
    /// The plate drawn behind a label's text, or `None` for text over
    /// whatever is already there. Labels only.
    pub background: Option<DebugColor>,
}

impl DebugStyle {
    /// Returns the default style in `color`.
    pub fn colored(color: DebugColor) -> Self {
        Self {
            color,
            ..Self::default()
        }
    }
}

impl Default for DebugStyle {
    fn default() -> Self {
        Self {
            color: [1.0, 1.0, 1.0, 1.0],
            depth: DebugDepth::Hidden,
            editor_only: false,
            lifetime: DebugLifetime::OneFrame,
            scale: 1.0,
            align: LabelAlign::Left,
            background: None,
        }
    }
}

// =============================================================================
// LabelAnchor
// =============================================================================

/// Where a text label is placed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LabelAnchor {
    /// A world position, projected by each surface's camera.
    World([f32; 3]),
    /// Physical pixels from a surface's top-left corner.
    Screen {
        /// Pixels from the left edge.
        x: f32,
        /// Pixels from the top edge.
        y: f32,
    },
}

// =============================================================================
// DebugLine
// =============================================================================

/// One line segment of a frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DebugLine {
    /// Where it starts, in world space.
    pub start: [f32; 3],
    /// Where it ends, in world space.
    pub end: [f32; 3],
    /// Its colour.
    pub color: DebugColor,
    /// How it relates to the scene's depth.
    pub depth: DebugDepth,
    /// Whether only an editor view draws it.
    pub editor_only: bool,
}

// =============================================================================
// DebugLabel
// =============================================================================

/// One text label of a frame.
#[derive(Debug, Clone, PartialEq)]
pub struct DebugLabel {
    /// Where it is placed.
    pub anchor: LabelAnchor,
    /// What it says. The bitmap font draws it in uppercase. A character the
    /// font has no glyph for draws as `?` in the GPU renderer and is skipped
    /// by the software renderer.
    pub text: String,
    /// Its colour.
    pub color: DebugColor,
    /// How it relates to the scene's depth, tested at its anchor.
    pub depth: DebugDepth,
    /// Whether only an editor view draws it.
    pub editor_only: bool,
    /// How large it draws, as a multiple of the font's own size.
    pub scale: f32,
    /// Where its text sits relative to its anchor.
    pub align: LabelAlign,
    /// The plate drawn behind its text, or `None`.
    pub background: Option<DebugColor>,
}

// =============================================================================
// GizmoLine
// =============================================================================

/// One gizmo line, drawn on top of everything and pickable by its handle id.
/// Only an editor view draws it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GizmoLine {
    /// Where it starts, in world space.
    pub start: [f32; 3],
    /// Where it ends, in world space.
    pub end: [f32; 3],
    /// Its colour.
    pub color: DebugColor,
    /// The id a pick of this line reports. It must fit in the low 31 bits,
    /// because a pick sets the top bit to mark a handle.
    pub handle: u32,
    /// The one surface that draws it, or `None` for every editor view.
    pub surface: Option<SurfaceId>,
}

impl GizmoLine {
    /// Whether the editor view drawn through `surface` draws this line.
    pub fn is_drawn_on(&self, surface: SurfaceId) -> bool {
        self.surface
            .is_none_or(|own_surface| own_surface == surface)
    }
}

// =============================================================================
// GizmoTriangle
// =============================================================================

/// One gizmo triangle, drawn on top of everything and pickable by its handle
/// id. Only an editor view draws it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GizmoTriangle {
    /// Its corners, in world space.
    pub corners: [[f32; 3]; 3],
    /// Its colour.
    pub color: DebugColor,
    /// The id a pick of this triangle reports. It must fit in the low 31 bits,
    /// because a pick sets the top bit to mark a handle.
    pub handle: u32,
    /// The one surface that draws it, or `None` for every editor view.
    pub surface: Option<SurfaceId>,
}

impl GizmoTriangle {
    /// Whether the editor view drawn through `surface` draws this triangle.
    pub fn is_drawn_on(&self, surface: SurfaceId) -> bool {
        self.surface
            .is_none_or(|own_surface| own_surface == surface)
    }
}

// =============================================================================
// GizmoPointShape
// =============================================================================

/// The silhouette a [`GizmoPoint`] is drawn as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GizmoPointShape {
    /// A filled circle - the default, for a round handle.
    #[default]
    Circle,
    /// A filled square, its sides level with the view.
    Square,
    /// A filled diamond, a square turned a quarter turn.
    Diamond,
}

// =============================================================================
// GizmoPoint
// =============================================================================

/// One gizmo point: a mark drawn on top of everything, sized in pixels rather
/// than in world units. Only an editor view draws it.
///
/// A size in pixels keeps a mark as easy to hit in a small viewport as in a
/// large one. A mark that can be picked reports its [`Self::handle`]. A mark
/// that only shows a position, such as a control point that cannot be grabbed,
/// sets [`Self::pickable`] to `false`, and a pick passes through it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GizmoPoint {
    /// Where it sits, in world space.
    pub position: [f32; 3],
    /// How wide it draws, in pixels, in every view.
    pub size_pixels: f32,
    /// The silhouette it draws as.
    pub shape: GizmoPointShape,
    /// Its colour.
    pub color: DebugColor,
    /// The id a pick of this point reports. It must fit in the low 31 bits,
    /// because a pick sets the top bit to mark a handle.
    pub handle: u32,
    /// Whether a pick ray reports it. A mark that only shows a position sets
    /// this `false`, so a click on it reaches whatever is behind.
    pub pickable: bool,
}

// =============================================================================
// DebugFrame
// =============================================================================

/// Everything debug-drawn for one frame, in the form the renderer receives it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DebugFrame {
    /// Line segments, including the ones shapes were turned into.
    pub lines: Vec<DebugLine>,
    /// Text labels.
    pub labels: Vec<DebugLabel>,
    /// Gizmo handle lines.
    pub gizmo_lines: Vec<GizmoLine>,
    /// Gizmo handle triangles.
    pub gizmo_triangles: Vec<GizmoTriangle>,
    /// Gizmo points: pickable handles and marks that only show a position.
    pub gizmo_points: Vec<GizmoPoint>,
}

impl DebugFrame {
    /// Whether there is nothing to draw.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
            && self.labels.is_empty()
            && self.gizmo_lines.is_empty()
            && self.gizmo_triangles.is_empty()
            && self.gizmo_points.is_empty()
    }

    /// The lines a surface draws. That is everything the game drew, plus the
    /// editor-only lines when the surface is an editor view.
    ///
    /// Every renderer filters through here, so the rule for which surface
    /// shows an editor's own drawing lives in one place.
    pub fn visible_lines(&self, editor_view: bool) -> impl Iterator<Item = &DebugLine> {
        self.lines
            .iter()
            .filter(move |line| editor_view || !line.editor_only)
    }

    /// The labels a surface draws, by the same rule as [`Self::visible_lines`].
    pub fn visible_labels(&self, editor_view: bool) -> impl Iterator<Item = &DebugLabel> {
        self.labels
            .iter()
            .filter(move |label| editor_view || !label.editor_only)
    }
}

// =============================================================================
// TimedDrawing
// =============================================================================

/// One drawing and the lifetime it has left.
#[derive(Debug, Clone)]
struct TimedDrawing<T> {
    drawing: T,
    lifetime: DebugLifetime,
}

// =============================================================================
// DebugDraw
// =============================================================================

/// The debug drawing of a world.
///
/// It is a world resource that systems draw into, and the renderer collects it
/// once a frame. A development host and an editor switch it on when a renderer
/// attaches, so drawings made with no renderer never pile up. A shipping or web
/// build starts from the project's `engine.debug_draw` setting.
/// [`Self::set_enabled`] switches it at any time.
#[derive(Debug, Clone)]
pub struct DebugDraw {
    enabled: bool,
    lines: Vec<TimedDrawing<DebugLine>>,
    labels: Vec<TimedDrawing<DebugLabel>>,
    gizmo_lines: Vec<GizmoLine>,
    gizmo_triangles: Vec<GizmoTriangle>,
    gizmo_points: Vec<GizmoPoint>,
}

impl DebugDraw {
    /// Creates an empty debug drawing in the requested state.
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            lines: Vec::new(),
            labels: Vec::new(),
            gizmo_lines: Vec::new(),
            gizmo_triangles: Vec::new(),
            gizmo_points: Vec::new(),
        }
    }

    /// Whether drawing calls record anything.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Turns debug drawing on or off.
    ///
    /// Turning it off also forgets every item still waiting to be drawn.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.clear();
        }
    }

    /// Forgets every item still waiting to be drawn.
    pub fn clear(&mut self) {
        self.lines.clear();
        self.labels.clear();
        self.gizmo_lines.clear();
        self.gizmo_triangles.clear();
        self.gizmo_points.clear();
    }

    /// Draws a line segment from `start` to `end`.
    pub fn line(&mut self, start: [f32; 3], end: [f32; 3], style: DebugStyle) -> &mut Self {
        if self.enabled {
            self.lines.push(TimedDrawing {
                drawing: DebugLine {
                    start,
                    end,
                    color: style.color,
                    depth: style.depth,
                    editor_only: style.editor_only,
                },
                lifetime: style.lifetime,
            });
        }
        self
    }

    /// Draws an axis-aligned box around `center`, `half_extents` from it on
    /// each axis.
    pub fn aabb(
        &mut self,
        center: [f32; 3],
        half_extents: [f32; 3],
        style: DebugStyle,
    ) -> &mut Self {
        if !self.enabled {
            return self;
        }
        let corner = |x: f32, y: f32, z: f32| {
            [
                center[0] + x * half_extents[0],
                center[1] + y * half_extents[1],
                center[2] + z * half_extents[2],
            ]
        };
        // Step 1: work out where the eight corners are.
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
        // Step 2: draw the near face, the far face, and the four edges
        // joining them.
        for (from, to) in [
            (0, 1),
            (1, 2),
            (2, 3),
            (3, 0),
            (4, 5),
            (5, 6),
            (6, 7),
            (7, 4),
            (0, 4),
            (1, 5),
            (2, 6),
            (3, 7),
        ] {
            self.line(corners[from], corners[to], style);
        }
        self
    }

    /// Draws a circle around `center` in the plane whose normal is `normal`.
    pub fn circle(
        &mut self,
        center: [f32; 3],
        normal: [f32; 3],
        radius: f32,
        style: DebugStyle,
    ) -> &mut Self {
        if !self.enabled {
            return self;
        }
        // Step 1: find the two axes that span the plane the circle lies in.
        let (plane_axis_u, plane_axis_v) = plane_axes(normal);
        let point = |index: usize| {
            let angle = index as f32 / CIRCLE_SEGMENT_COUNT as f32 * std::f32::consts::TAU;
            let (sin, cos) = angle.sin_cos();
            [
                center[0] + radius * (cos * plane_axis_u[0] + sin * plane_axis_v[0]),
                center[1] + radius * (cos * plane_axis_u[1] + sin * plane_axis_v[1]),
                center[2] + radius * (cos * plane_axis_u[2] + sin * plane_axis_v[2]),
            ]
        };
        // Step 2: draw one segment for each step around the circle.
        for index in 0..CIRCLE_SEGMENT_COUNT {
            self.line(point(index), point(index + 1), style);
        }
        self
    }

    /// Draws a sphere around `center` as its three great circles.
    pub fn sphere(&mut self, center: [f32; 3], radius: f32, style: DebugStyle) -> &mut Self {
        for normal in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] {
            self.circle(center, normal, radius, style);
        }
        self
    }

    /// Draws an arrow from `start` to `end`, with a head a fifth of its
    /// length.
    pub fn arrow(&mut self, start: [f32; 3], end: [f32; 3], style: DebugStyle) -> &mut Self {
        if !self.enabled {
            return self;
        }
        // Step 1: draw the shaft, and measure it.
        self.line(start, end, style);
        let direction = subtract_vectors(end, start);
        let shaft_length = vector_length(direction);
        if shaft_length <= f32::EPSILON {
            return self;
        }
        // Step 2: find the two axes the head's barbs spread along.
        let forward = scale_vector(direction, 1.0 / shaft_length);
        let (side_axis, up_axis) = plane_axes(forward);
        // Step 3: draw the four barbs, from the tip back to the head's base.
        let head_length = shaft_length * 0.2;
        let head_base = subtract_vectors(end, scale_vector(forward, head_length));
        for offset in [
            side_axis,
            scale_vector(side_axis, -1.0),
            up_axis,
            scale_vector(up_axis, -1.0),
        ] {
            self.line(
                end,
                add_vectors(head_base, scale_vector(offset, head_length * 0.5)),
                style,
            );
        }
        self
    }

    /// Draws a text label at a world position.
    pub fn label_world(&mut self, position: [f32; 3], text: &str, style: DebugStyle) -> &mut Self {
        self.label(LabelAnchor::World(position), text, style)
    }

    /// Draws a text label at physical pixels from a surface's top-left corner.
    pub fn label_screen(&mut self, x: f32, y: f32, text: &str, style: DebugStyle) -> &mut Self {
        self.label(LabelAnchor::Screen { x, y }, text, style)
    }

    /// Draws a text label at `anchor`.
    pub fn label(&mut self, anchor: LabelAnchor, text: &str, style: DebugStyle) -> &mut Self {
        if self.enabled {
            self.labels.push(TimedDrawing {
                drawing: DebugLabel {
                    anchor,
                    text: text.to_owned(),
                    color: style.color,
                    depth: style.depth,
                    editor_only: style.editor_only,
                    scale: style.scale,
                    align: style.align,
                    background: style.background,
                },
                lifetime: style.lifetime,
            });
        }
        self
    }

    /// Draws a gizmo line on top of every editor view for the next frame,
    /// pickable by `handle`.
    pub fn gizmo_line(
        &mut self,
        start: [f32; 3],
        end: [f32; 3],
        color: DebugColor,
        handle: u32,
    ) -> &mut Self {
        self.push_gizmo_line(GizmoLine {
            start,
            end,
            color,
            handle,
            surface: None,
        })
    }

    /// Draws a gizmo triangle on top of every editor view for the next frame,
    /// pickable by `handle`.
    pub fn gizmo_triangle(
        &mut self,
        corners: [[f32; 3]; 3],
        color: DebugColor,
        handle: u32,
    ) -> &mut Self {
        self.push_gizmo_triangle(GizmoTriangle {
            corners,
            color,
            handle,
            surface: None,
        })
    }

    /// Draws `gizmo_line` for the next frame, on the surface it names or on
    /// every editor view.
    ///
    /// A gizmo kept at one size on screen has a different length in the world
    /// in each view, so an editor draws one copy per view, each on its own
    /// surface.
    pub fn push_gizmo_line(&mut self, gizmo_line: GizmoLine) -> &mut Self {
        if self.enabled {
            self.gizmo_lines.push(gizmo_line);
        }
        self
    }

    /// Draws `gizmo_triangle` for the next frame, on the surface it names or
    /// on every editor view, as [`Self::push_gizmo_line`] does for a line.
    pub fn push_gizmo_triangle(&mut self, gizmo_triangle: GizmoTriangle) -> &mut Self {
        if self.enabled {
            self.gizmo_triangles.push(gizmo_triangle);
        }
        self
    }

    /// Draws a gizmo point on top for the next frame, pickable by `handle`.
    ///
    /// `size_pixels` is the point's width on screen, the same in every view.
    pub fn gizmo_point(
        &mut self,
        position: [f32; 3],
        size_pixels: f32,
        shape: GizmoPointShape,
        color: DebugColor,
        handle: u32,
    ) -> &mut Self {
        if self.enabled {
            self.gizmo_points.push(GizmoPoint {
                position,
                size_pixels,
                shape,
                color,
                handle,
                pickable: true,
            });
        }
        self
    }

    /// Draws a gizmo mark on top for the next frame. A pick ray passes through
    /// it.
    ///
    /// A mark has the same shapes as [`Self::gizmo_point`]. Use it for a
    /// position worth showing rather than a handle worth grabbing, such as a
    /// control point while its tool is idle. A click on a mark reaches whatever
    /// is behind it.
    pub fn gizmo_mark(
        &mut self,
        position: [f32; 3],
        size_pixels: f32,
        shape: GizmoPointShape,
        color: DebugColor,
    ) -> &mut Self {
        if self.enabled {
            self.gizmo_points.push(GizmoPoint {
                position,
                size_pixels,
                shape,
                color,
                handle: 0,
                pickable: false,
            });
        }
        self
    }

    /// Returns the items to draw this frame, and reduces the lifetime of the
    /// items that stay by `delta_seconds`.
    ///
    /// Items that last one frame, and all gizmo geometry, are returned once
    /// and then dropped. Items with a timed lifetime are copied out and kept
    /// until their time runs out. A disabled drawing returns an empty frame.
    pub fn collect_frame(&mut self, delta_seconds: f32) -> DebugFrame {
        if !self.enabled {
            return DebugFrame::default();
        }
        // Step 1: build the frame from the items waiting to be drawn.
        let frame = DebugFrame {
            lines: self.lines.iter().map(|timed| timed.drawing).collect(),
            labels: self
                .labels
                .iter()
                .map(|timed| timed.drawing.clone())
                .collect(),
            gizmo_lines: std::mem::take(&mut self.gizmo_lines),
            gizmo_triangles: std::mem::take(&mut self.gizmo_triangles),
            gizmo_points: std::mem::take(&mut self.gizmo_points),
        };
        // Step 2: count down the items that stay, which drops the one-frame ones.
        age_timed_items(&mut self.lines, delta_seconds);
        age_timed_items(&mut self.labels, delta_seconds);
        frame
    }
}

impl Default for DebugDraw {
    /// Creates an enabled drawing.
    fn default() -> Self {
        Self::new(true)
    }
}

impl Resource for DebugDraw {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::PlayState {
        pill_engine::PlayState::Keep
    }

    fn shared_name() -> Option<&'static str> {
        Some("pill_renderer_api::DebugDraw")
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Drops the items whose time ran out and counts the rest down.
fn age_timed_items<T>(timed_items: &mut Vec<TimedDrawing<T>>, delta_seconds: f32) {
    timed_items.retain_mut(|timed| match &mut timed.lifetime {
        DebugLifetime::OneFrame => false,
        DebugLifetime::Seconds(remaining) => {
            *remaining -= delta_seconds;
            *remaining > 0.0
        }
    });
}

/// Returns two unit-length axes that span the plane whose normal is `normal`.
/// A `normal` of zero length counts as the Y axis.
fn plane_axes(normal: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let normal_length = vector_length(normal);
    let unit_normal = if normal_length > f32::EPSILON {
        scale_vector(normal, 1.0 / normal_length)
    } else {
        [0.0, 1.0, 0.0]
    };
    // The reference axis must not be parallel to the normal, or the cross
    // product would be zero. The X axis works unless the normal points mostly
    // along X.
    let reference_axis = if unit_normal[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let plane_axis_u = normalize_vector(cross_vectors(unit_normal, reference_axis));
    let plane_axis_v = cross_vectors(unit_normal, plane_axis_u);
    (plane_axis_u, plane_axis_v)
}

fn add_vectors(left: [f32; 3], right: [f32; 3]) -> [f32; 3] {
    [left[0] + right[0], left[1] + right[1], left[2] + right[2]]
}

fn subtract_vectors(left: [f32; 3], right: [f32; 3]) -> [f32; 3] {
    [left[0] - right[0], left[1] - right[1], left[2] - right[2]]
}

fn scale_vector(vector: [f32; 3], factor: f32) -> [f32; 3] {
    [vector[0] * factor, vector[1] * factor, vector[2] * factor]
}

fn cross_vectors(left: [f32; 3], right: [f32; 3]) -> [f32; 3] {
    [
        left[1] * right[2] - left[2] * right[1],
        left[2] * right[0] - left[0] * right[2],
        left[0] * right[1] - left[1] * right[0],
    ]
}

fn vector_length(vector: [f32; 3]) -> f32 {
    (vector[0] * vector[0] + vector[1] * vector[1] + vector[2] * vector[2]).sqrt()
}

fn normalize_vector(vector: [f32; 3]) -> [f32; 3] {
    let length = vector_length(vector);
    if length > f32::EPSILON {
        scale_vector(vector, 1.0 / length)
    } else {
        vector
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A disabled drawing records nothing and returns an empty frame.
    #[test]
    fn a_disabled_drawing_records_nothing() {
        let mut draw = DebugDraw::new(false);
        draw.line([0.0; 3], [1.0; 3], DebugStyle::default())
            .label_world([0.0; 3], "x", DebugStyle::default())
            .gizmo_line([0.0; 3], [1.0; 3], [1.0; 4], 1)
            .gizmo_point([0.0; 3], 8.0, GizmoPointShape::Circle, [1.0; 4], 2);
        assert!(draw.collect_frame(0.016).is_empty());
    }

    /// A gizmo point keeps its pixel size and its handle, and is drawn once.
    #[test]
    fn a_gizmo_point_carries_its_size_and_handle() {
        let mut draw = DebugDraw::new(true);
        draw.gizmo_point([1.0, 2.0, 3.0], 9.0, GizmoPointShape::Diamond, [0.5; 4], 12);
        let frame = draw.collect_frame(0.0);
        assert_eq!(frame.gizmo_points.len(), 1);
        let point = frame.gizmo_points[0];
        assert_eq!(point.position, [1.0, 2.0, 3.0]);
        assert_eq!(point.size_pixels, 9.0);
        assert_eq!(point.shape, GizmoPointShape::Diamond);
        assert_eq!(point.handle, 12);
        assert!(draw.collect_frame(0.0).is_empty());
    }

    /// A gizmo mark is drawn like a point and takes no pick handle.
    #[test]
    fn a_gizmo_mark_is_drawn_but_not_pickable() {
        let mut draw = DebugDraw::new(true);
        draw.gizmo_mark([1.0, 2.0, 3.0], 9.0, GizmoPointShape::Square, [0.5; 4]);
        let frame = draw.collect_frame(0.0);
        assert_eq!(frame.gizmo_points.len(), 1);
        let mark = frame.gizmo_points[0];
        assert_eq!(mark.position, [1.0, 2.0, 3.0]);
        assert_eq!(mark.size_pixels, 9.0);
        assert_eq!(mark.shape, GizmoPointShape::Square);
        assert!(!mark.pickable, "a pick passes through a mark");
    }

    /// A game surface leaves out the editor's own drawings, and an editor view
    /// shows them, for lines and labels alike.
    #[test]
    fn editor_only_drawings_reach_an_editor_view_only() {
        let mut draw = DebugDraw::new(true);
        let editor_style = DebugStyle {
            editor_only: true,
            ..DebugStyle::default()
        };
        draw.line([0.0; 3], [1.0; 3], editor_style)
            .line([0.0; 3], [1.0; 3], DebugStyle::default())
            .label_world([0.0; 3], "guide", editor_style)
            .label_world([0.0; 3], "game", DebugStyle::default());
        let frame = draw.collect_frame(0.0);
        assert_eq!(frame.visible_lines(false).count(), 1);
        assert_eq!(frame.visible_labels(false).count(), 1);
        assert_eq!(frame.visible_lines(true).count(), 2);
        assert_eq!(frame.visible_labels(true).count(), 2);
        let game_label_texts: Vec<&str> = frame
            .visible_labels(false)
            .map(|label| label.text.as_str())
            .collect();
        assert_eq!(
            game_label_texts,
            ["game"],
            "the editor's label stays off it"
        );
    }

    /// The hidden look a dimmed drawing gets by default is muted and checkered.
    #[test]
    fn the_default_hidden_look_is_muted_and_checkered() {
        let look = HiddenLook::default();
        assert!((look.brightness - 0.35).abs() < 1e-6, "about a third");
        assert!(look.checker);
        assert_eq!(
            DebugDepth::OnTop.hidden_look(),
            None,
            "drawn over everything, nothing is hidden"
        );
        assert_eq!(DebugDepth::Hidden.hidden_look(), None);
        assert_eq!(
            DebugDepth::Dimmed { hidden: look }.hidden_look(),
            Some(look)
        );
    }

    /// A label carries the style it was drawn with, so a renderer can place and
    /// size it without guessing.
    #[test]
    fn a_label_carries_its_placement_style() {
        let mut draw = DebugDraw::new(true);
        draw.label_world(
            [1.0, 2.0, 3.0],
            "text",
            DebugStyle {
                depth: DebugDepth::Dimmed {
                    hidden: HiddenLook::default(),
                },
                editor_only: true,
                scale: 2.0,
                align: LabelAlign::Center,
                background: Some([0.0, 0.0, 0.0, 0.5]),
                ..DebugStyle::default()
            },
        );
        let label = &draw.collect_frame(0.0).labels[0];
        assert_eq!(label.anchor, LabelAnchor::World([1.0, 2.0, 3.0]));
        assert_eq!(label.scale, 2.0);
        assert_eq!(label.align, LabelAlign::Center);
        assert_eq!(label.background, Some([0.0, 0.0, 0.0, 0.5]));
        assert!(label.editor_only);
        assert_eq!(
            label.depth,
            DebugDepth::Dimmed {
                hidden: HiddenLook::default()
            }
        );
    }

    /// One-frame items are drawn once, timed ones until their time runs out.
    #[test]
    fn items_live_as_long_as_their_lifetime() {
        let mut draw = DebugDraw::new(true);
        draw.line([0.0; 3], [1.0; 3], DebugStyle::default());
        draw.line(
            [0.0; 3],
            [2.0; 3],
            DebugStyle {
                lifetime: DebugLifetime::Seconds(0.05),
                ..DebugStyle::default()
            },
        );
        assert_eq!(draw.collect_frame(0.02).lines.len(), 2);
        assert_eq!(draw.collect_frame(0.02).lines.len(), 1);
        assert_eq!(draw.collect_frame(0.02).lines.len(), 1);
        assert!(draw.collect_frame(0.02).lines.is_empty());
    }

    /// The shapes come out as line segments. A box is twelve edges and a
    /// sphere is three circles.
    #[test]
    fn shapes_are_tessellated_into_lines() {
        let mut draw = DebugDraw::new(true);
        draw.aabb([0.0; 3], [1.0; 3], DebugStyle::default());
        assert_eq!(draw.collect_frame(0.0).lines.len(), 12);
        draw.sphere([0.0; 3], 1.0, DebugStyle::default());
        assert_eq!(
            draw.collect_frame(0.0).lines.len(),
            3 * CIRCLE_SEGMENT_COUNT
        );
        draw.arrow([0.0; 3], [0.0, 0.0, 1.0], DebugStyle::default());
        assert_eq!(draw.collect_frame(0.0).lines.len(), 5);
    }

    /// Every point of a circle lies at its radius from its center.
    #[test]
    fn a_circle_keeps_its_radius() {
        let mut draw = DebugDraw::new(true);
        draw.circle([1.0, 2.0, 3.0], [0.3, 0.9, 0.1], 2.0, DebugStyle::default());
        for line in draw.collect_frame(0.0).lines {
            let distance = vector_length(subtract_vectors(line.start, [1.0, 2.0, 3.0]));
            assert!((distance - 2.0).abs() < 1e-4, "{distance}");
        }
    }

    /// Switching off forgets what was waiting, and gizmo geometry lasts one
    /// frame.
    #[test]
    fn switching_off_forgets_waiting_items() {
        let mut draw = DebugDraw::new(true);
        draw.gizmo_triangle([[0.0; 3]; 3], [1.0; 4], 7);
        let frame = draw.collect_frame(0.0);
        assert_eq!(frame.gizmo_triangles[0].handle, 7);
        assert!(draw.collect_frame(0.0).gizmo_triangles.is_empty());

        draw.line(
            [0.0; 3],
            [1.0; 3],
            DebugStyle {
                lifetime: DebugLifetime::Seconds(10.0),
                ..DebugStyle::default()
            },
        );
        draw.set_enabled(false);
        draw.set_enabled(true);
        assert!(draw.collect_frame(0.0).is_empty());
    }
}
