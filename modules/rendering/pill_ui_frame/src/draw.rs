//! What a UI wants drawn, as plain data.
//!
//! # Responsibilities
//!
//! - Defines the data a backend draws: [`DrawList`] with its vertices, its
//!   indices and the commands that use them (clip changes and draws), plus
//!   the values those commands use ([`UiVertex`], [`Color`], [`Rect`],
//!   [`TextureId`]).
//! - Joins consecutive quads that use one texture into a single draw command
//!   when no clip change sits between them, so a run of glyph quads costs one
//!   draw.
//!
//! # Design
//!
//! The list only grows while a frame is built. The owner clears it before it
//! builds the next frame. Positions are in logical pixels, the size before the
//! display scale factor is applied. The origin is at the UI's top-left corner
//! and y grows down. When it draws, the backend multiplies each position by
//! the scale factor of the monitor the list was built for.
//!
//! Clips nest. The backend intersects each [`DrawList::push_clip`] rectangle
//! with the clip that is already active, so every draw between a push and its
//! matching [`DrawList::pop_clip`] is cut to that overlap.
//!
//! Every draw samples a texture that the UI code put in the frame's texture
//! set. A solid fill samples a white texel (one pixel of an all-white
//! texture), because a draw command can only sample a texture and has no
//! separate fill mode.

// External crates
use pill_core::math::Vector2f;

// =============================================================================
// Color
// =============================================================================

/// A colour in sRGB. Each channel is an `f32` in `0.0..=1.0`.
///
/// Alpha is straight, so it is stored on its own and is not multiplied into
/// the colour channels.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Color {
    /// Red channel.
    pub r: f32,
    /// Green channel.
    pub g: f32,
    /// Blue channel.
    pub b: f32,
    /// Alpha channel. `0.0` is fully transparent and `1.0` is opaque.
    pub a: f32,
}

impl Color {
    /// Opaque white.
    pub const WHITE: Color = Color::rgba(1.0, 1.0, 1.0, 1.0);

    /// A colour from four channel values in `0.0..=1.0` (red, green, blue, alpha).
    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Color {
        Color { r, g, b, a }
    }

    /// A colour from four 8-bit sRGB channel values (red, green, blue, alpha).
    pub fn from_rgba8(rgba: [u8; 4]) -> Color {
        Color {
            r: rgba[0] as f32 / 255.0,
            g: rgba[1] as f32 / 255.0,
            b: rgba[2] as f32 / 255.0,
            a: rgba[3] as f32 / 255.0,
        }
    }
}

impl Default for Color {
    fn default() -> Color {
        Color::WHITE
    }
}

// =============================================================================
// Rect
// =============================================================================

/// An axis-aligned rectangle in logical pixels.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Rect {
    /// The corner with the smaller x and y.
    pub min: Vector2f,
    /// The corner with the larger x and y.
    pub max: Vector2f,
}

impl Rect {
    /// A rectangle from its two corners, given in either order.
    pub fn new(min: Vector2f, max: Vector2f) -> Rect {
        Rect {
            min: Vector2f::new(min.x.min(max.x), min.y.min(max.y)),
            max: Vector2f::new(min.x.max(max.x), min.y.max(max.y)),
        }
    }

    /// A rectangle from its top-left corner and its width and height.
    pub fn from_min_size(min: Vector2f, size: Vector2f) -> Rect {
        Rect {
            min,
            max: min + size,
        }
    }

    /// The width, along the x axis.
    pub fn width(&self) -> f32 {
        self.max.x - self.min.x
    }

    /// The height, along the y axis.
    pub fn height(&self) -> f32 {
        self.max.y - self.min.y
    }

    /// The overlap of two rectangles, or `None` when they do not overlap.
    pub fn intersection(&self, other: &Rect) -> Option<Rect> {
        let intersection_min =
            Vector2f::new(self.min.x.max(other.min.x), self.min.y.max(other.min.y));
        let intersection_max =
            Vector2f::new(self.max.x.min(other.max.x), self.max.y.min(other.max.y));
        (intersection_min.x <= intersection_max.x && intersection_min.y <= intersection_max.y)
            .then_some(Rect {
                min: intersection_min,
                max: intersection_max,
            })
    }
}

// =============================================================================
// TextureId
// =============================================================================

/// Identifies the texture a draw samples.
///
/// The frame's texture set uses the same value as the id of that texture.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct TextureId(pub u64);

// =============================================================================
// UiVertex
// =============================================================================

/// One vertex of a UI triangle.
///
/// `position` is in logical pixels, `uv` is a texture coordinate in
/// `0.0..=1.0`, and `color` is multiplied into the colour of the texel the
/// draw samples.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct UiVertex {
    /// Position in logical pixels, y down.
    pub position: Vector2f,
    /// Texture coordinate. `(0.0, 0.0)` is the texture's top-left corner.
    pub uv: Vector2f,
    /// The vertex colour.
    pub color: Color,
}

// =============================================================================
// DrawCommand
// =============================================================================

/// One entry in a [`DrawList`]'s command list. It opens a clip, closes a
/// clip, or draws an index range from one texture.
#[derive(Clone, Debug, PartialEq)]
pub enum DrawCommand {
    /// Clips every draw after this one to `rect`. The backend also applies the
    /// clip that is already active, so a draw is cut to the overlap of the
    /// two.
    PushClip(Rect),
    /// Return to the clip that was active before the matching push.
    PopClip,
    /// Draw the given index range from `texture`.
    Draw {
        /// The texture to sample.
        texture: TextureId,
        /// The first index into [`DrawList::indices`].
        first_index: u32,
        /// How many indices to draw.
        index_count: u32,
    },
}

// =============================================================================
// DrawList
// =============================================================================

/// Everything one surface's UI asks a backend to draw in one frame.
///
/// It holds the vertices, the indices and the commands that use them, in the
/// order they were added. The owner clears and rebuilds it every frame. The
/// list owns no GPU resources, so any backend can read it as plain data.
#[derive(Clone, Debug, Default)]
pub struct DrawList {
    /// The list's vertices, referenced by index.
    pub vertices: Vec<UiVertex>,
    /// The list's indices, in draw order.
    pub indices: Vec<u32>,
    /// Clip changes and draws, in the order they were added.
    pub commands: Vec<DrawCommand>,
    /// How many clips are open right now. A pop checks it, so an extra pop is
    /// caught in debug builds.
    open_clip_count: u32,
}

impl DrawList {
    /// An empty list, ready for a frame.
    pub fn new() -> DrawList {
        DrawList::default()
    }

    /// Returns `true` when there are no vertices and no commands, so nothing
    /// would be drawn.
    pub fn is_empty(&self) -> bool {
        self.vertices.is_empty() && self.commands.is_empty()
    }

    /// Empties the list for the next frame, keeping the memory the vectors
    /// already allocated.
    pub fn clear(&mut self) {
        self.vertices.clear();
        self.indices.clear();
        self.commands.clear();
        self.open_clip_count = 0;
    }

    /// Clips every following draw to `rect` until the matching
    /// [`Self::pop_clip`].
    ///
    /// Clips nest, and the backend intersects this one with the clip that is
    /// already active.
    pub fn push_clip(&mut self, rect: Rect) {
        self.open_clip_count += 1;
        self.commands.push(DrawCommand::PushClip(rect));
    }

    /// Closes the most recent [`Self::push_clip`].
    ///
    /// # Panics
    ///
    /// Panics in debug builds when no clip is open, which means there is one
    /// more pop than push. A release build still records the pop as a
    /// [`DrawCommand::PopClip`].
    pub fn pop_clip(&mut self) {
        debug_assert!(
            self.open_clip_count > 0,
            "pop_clip without a matching push_clip"
        );
        self.open_clip_count = self.open_clip_count.saturating_sub(1);
        self.commands.push(DrawCommand::PopClip);
    }

    /// Appends a rectangle that samples the rectangular part of `texture_id`
    /// between `uv_min` and `uv_max`.
    ///
    /// The four vertices are added in top-left, top-right, bottom-right,
    /// bottom-left order, so `uv_min` sits on the rectangle's top-left corner
    /// and `uv_max` on its bottom-right corner. All four corners get `color`.
    pub fn push_quad(
        &mut self,
        texture_id: TextureId,
        rect: Rect,
        uv_min: Vector2f,
        uv_max: Vector2f,
        color: Color,
    ) {
        // Step 1: Add the four corner vertices, in top-left, top-right,
        // bottom-right, bottom-left order.
        let base_vertex_index = self.vertices.len() as u32;
        let corner_positions_and_uvs = [
            (rect.min.x, rect.min.y, uv_min.x, uv_min.y),
            (rect.max.x, rect.min.y, uv_max.x, uv_min.y),
            (rect.max.x, rect.max.y, uv_max.x, uv_max.y),
            (rect.min.x, rect.max.y, uv_min.x, uv_max.y),
        ];
        for (x, y, u, v) in corner_positions_and_uvs {
            self.vertices.push(UiVertex {
                position: Vector2f::new(x, y),
                uv: Vector2f::new(u, v),
                color,
            });
        }

        // Step 2: Add the six indices of the quad's two triangles.
        let first_index = self.indices.len() as u32;
        self.indices.extend_from_slice(&[
            base_vertex_index,
            base_vertex_index + 1,
            base_vertex_index + 2,
            base_vertex_index,
            base_vertex_index + 2,
            base_vertex_index + 3,
        ]);

        // Step 3: Record a draw for those six indices, or extend the draw
        // command just before it.
        self.append_draw(texture_id, first_index, 6);
    }

    /// Extends the last draw command when it samples the same texture and the
    /// new indices start where that command's indices end. Otherwise it adds a
    /// new draw command.
    fn append_draw(&mut self, texture_id: TextureId, first_index: u32, index_count: u32) {
        if let Some(DrawCommand::Draw {
            texture: previous_texture_id,
            first_index: previous_first_index,
            index_count: previous_index_count,
        }) = self.commands.last_mut()
        {
            if *previous_texture_id == texture_id
                && previous_first_index.saturating_add(*previous_index_count) == first_index
            {
                *previous_index_count += index_count;
                return;
            }
        }
        self.commands.push(DrawCommand::Draw {
            texture: texture_id,
            first_index,
            index_count,
        });
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn quad_rect(min_x: f32, min_y: f32, side_length: f32) -> Rect {
        Rect::from_min_size(
            Vector2f::new(min_x, min_y),
            Vector2f::new(side_length, side_length),
        )
    }

    /// Pushes one white quad onto `draw_list`, sampling the whole texture.
    fn push_white_quad(draw_list: &mut DrawList, texture_id: u64, rect: Rect) {
        draw_list.push_quad(
            TextureId(texture_id),
            rect,
            Vector2f::ZERO,
            Vector2f::new(1.0, 1.0),
            Color::WHITE,
        );
    }

    #[test]
    fn a_quad_adds_four_vertices_and_six_indices() {
        let mut draw_list = DrawList::new();
        push_white_quad(&mut draw_list, 1, quad_rect(0.0, 0.0, 10.0));
        assert_eq!(draw_list.vertices.len(), 4);
        assert_eq!(draw_list.indices, [0, 1, 2, 0, 2, 3]);
        assert_eq!(draw_list.vertices[2].uv, Vector2f::new(1.0, 1.0));
        assert_eq!(
            draw_list.commands,
            [DrawCommand::Draw {
                texture: TextureId(1),
                first_index: 0,
                index_count: 6,
            }]
        );
        assert!(!draw_list.is_empty());
    }

    #[test]
    fn consecutive_quads_of_one_texture_share_a_command() {
        let mut draw_list = DrawList::new();
        push_white_quad(&mut draw_list, 3, quad_rect(0.0, 0.0, 8.0));
        push_white_quad(&mut draw_list, 3, quad_rect(8.0, 0.0, 8.0));
        assert_eq!(draw_list.vertices.len(), 8);
        assert_eq!(
            draw_list.commands,
            [DrawCommand::Draw {
                texture: TextureId(3),
                first_index: 0,
                index_count: 12,
            }]
        );
    }

    #[test]
    fn a_texture_change_or_a_clip_change_starts_a_new_command() {
        let mut draw_list = DrawList::new();
        push_white_quad(&mut draw_list, 1, quad_rect(0.0, 0.0, 8.0));
        push_white_quad(&mut draw_list, 7, quad_rect(8.0, 0.0, 8.0));
        draw_list.push_clip(quad_rect(0.0, 0.0, 100.0));
        push_white_quad(&mut draw_list, 7, quad_rect(16.0, 0.0, 8.0));
        assert_eq!(draw_list.commands.len(), 4);
        assert!(matches!(draw_list.commands[2], DrawCommand::PushClip(_)));
        assert!(matches!(
            draw_list.commands[3],
            DrawCommand::Draw {
                first_index: 12,
                index_count: 6,
                ..
            }
        ));
    }

    #[test]
    fn clip_pushes_and_pops_stay_balanced_across_clear() {
        let mut draw_list = DrawList::new();
        draw_list.push_clip(quad_rect(0.0, 0.0, 10.0));
        draw_list.pop_clip();
        draw_list.clear();
        assert!(draw_list.is_empty());
        assert_eq!(draw_list.commands.len(), 0);
        // `clear` resets the open clip count, so a new frame can push a clip
        // without the debug assertion failing.
        draw_list.push_clip(quad_rect(0.0, 0.0, 10.0));
        draw_list.pop_clip();
    }

    #[test]
    fn rectangles_normalize_and_intersect() {
        let normalized_rect = Rect::new(Vector2f::new(10.0, 10.0), Vector2f::new(0.0, 0.0));
        assert_eq!(normalized_rect.min, Vector2f::ZERO);
        assert_eq!(normalized_rect.max, Vector2f::new(10.0, 10.0));

        let overlapping_rect =
            Rect::from_min_size(Vector2f::new(5.0, 5.0), Vector2f::new(10.0, 10.0));
        assert_eq!(
            normalized_rect.intersection(&overlapping_rect),
            Some(Rect::from_min_size(
                Vector2f::new(5.0, 5.0),
                Vector2f::new(5.0, 5.0)
            ))
        );
        let disjoint_rect = Rect::from_min_size(Vector2f::new(50.0, 50.0), Vector2f::new(1.0, 1.0));
        assert_eq!(normalized_rect.intersection(&disjoint_rect), None);
    }
}
