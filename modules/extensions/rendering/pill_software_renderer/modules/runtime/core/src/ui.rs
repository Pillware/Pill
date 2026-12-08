//! Drawing the frame's UI into the display.
//!
//! # Responsibilities
//!
//! - Keep the UI textures a frame carries, one per texture id, at the revision
//!   that was applied ([`UiRasterizer::apply_textures`]).
//! - Draw a surface's draw list ([`DrawList`]) into the framebuffer: textured,
//!   vertex-coloured triangles, clipped by the list's own clip commands.
//! - Blend the UI's straight alpha (each colour carries its own opacity) over
//!   what the scene already drew.
//!
//! # Design
//!
//! The lists are plain data from `pill_ui_frame`, the same lists the GPU
//! renderer paints, so a game builds its UI once and either renderer draws it.
//! The list's positions are in logical pixels. They are mapped onto the display
//! with one factor per surface, `scale_factor * display_width / window_width`,
//! so a layout built for a window keeps its shape on a 240-pixel display, only
//! smaller.
//!
//! The cache keeps each texture as the shared [`Arc`] the producer built, and
//! it replaces a texture only when the frame carries a revision the cache does
//! not hold. Applying a texture set therefore allocates nothing for a texture
//! that did not change.
//!
//! The clip stack is a vector that is reused between frames, and the pixel
//! loop writes straight into the framebuffer. After the first frame, drawing a
//! UI that does not change allocates nothing.

// Standard library
use std::sync::Arc;

// External crates
use pill_renderer_api::RenderViewport;
use pill_ui_frame::{
    Color, DrawCommand, DrawList, TextureId, UiDraw, UiTextureFilter, UiTextureSet,
};

// Current crate
use crate::framebuffer::Framebuffer;

// =============================================================================
// CachedUiTexture
// =============================================================================

/// One UI texture at the revision the cache last applied.
struct CachedUiTexture {
    /// The id the draw lists use to sample this texture.
    id: TextureId,
    /// The revision of the image held here.
    revision: u64,
    /// The image's width in texels.
    width: u32,
    /// The image's height in texel rows.
    height: u32,
    /// Whether the image is sampled with interpolation.
    filter: UiTextureFilter,
    /// The whole image as straight-alpha RGBA8 rows.
    pixels: Arc<[u8]>,
}

impl CachedUiTexture {
    /// Reads the colour at a texture coordinate.
    ///
    /// `u` and `v` run from 0 to 1 across the image; a value outside that
    /// reads the edge texel. With `Nearest` the coordinate reads the one texel
    /// it falls inside. With `Linear` it reads a mix of the four texels around
    /// it, which keeps a scaled or rotated drawing smooth.
    fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        if self.width == 0 || self.height == 0 {
            return [0.0; 4];
        }
        let texel = |x: u32, y: u32| -> [f32; 4] {
            let x = x.min(self.width - 1);
            let y = y.min(self.height - 1);
            let offset = (y as usize * self.width as usize + x as usize) * 4;
            let channel = |index: usize| self.pixels[offset + index] as f32 / 255.0;
            [channel(0), channel(1), channel(2), channel(3)]
        };
        let texel_x = (u.clamp(0.0, 1.0) * self.width as f32 - 0.5).max(0.0);
        let texel_y = (v.clamp(0.0, 1.0) * self.height as f32 - 0.5).max(0.0);
        match self.filter {
            UiTextureFilter::Nearest => texel(texel_x as u32, texel_y as u32),
            UiTextureFilter::Linear => {
                let (column, row) = (texel_x.floor() as u32, texel_y.floor() as u32);
                let (column_fraction, row_fraction) =
                    (texel_x - column as f32, texel_y - row as f32);
                let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
                let top = texel(column, row);
                let top_right = texel(column + 1, row);
                let bottom = texel(column, row + 1);
                let bottom_right = texel(column + 1, row + 1);
                std::array::from_fn(|channel| {
                    mix(
                        mix(top[channel], top_right[channel], column_fraction),
                        mix(bottom[channel], bottom_right[channel], column_fraction),
                        row_fraction,
                    )
                })
            }
        }
    }
}

// =============================================================================
// UiRasterizer
// =============================================================================

/// Draws the frame's UI draw lists into the display.
#[derive(Default)]
pub struct UiRasterizer {
    /// The textures the draw lists sample.
    textures: Vec<CachedUiTexture>,
    /// The clip rectangles that are open, innermost last.
    clips: Vec<[f32; 4]>,
}

impl UiRasterizer {
    /// An empty rasterizer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies the textures a frame carries. A texture at a new revision
    /// replaces the one held, and a freed texture is dropped.
    pub fn apply_textures(&mut self, texture_set: &UiTextureSet) {
        for texture in &texture_set.textures {
            match self
                .textures
                .iter_mut()
                .find(|cached| cached.id == texture.id)
            {
                Some(cached) => {
                    if cached.revision == texture.revision {
                        continue;
                    }
                    cached.revision = texture.revision;
                    cached.width = texture.width;
                    cached.height = texture.height;
                    cached.filter = texture.filter;
                    cached.pixels = Arc::clone(&texture.pixels);
                }
                None => self.textures.push(CachedUiTexture {
                    id: texture.id,
                    revision: texture.revision,
                    width: texture.width,
                    height: texture.height,
                    filter: texture.filter,
                    pixels: Arc::clone(&texture.pixels),
                }),
            }
        }
        for freed_texture_id in &texture_set.frees {
            self.textures
                .retain(|cached| cached.id != *freed_texture_id);
        }
    }

    /// Draws one surface's list into `framebuffer`.
    ///
    /// `window_size` is the surface's size in physical pixels, which is what
    /// turns the list's logical pixels into display pixels; only its width is
    /// read, since one scale is used on both axes. Returns whether any pixel
    /// reached the framebuffer.
    pub fn render(
        &mut self,
        framebuffer: &mut Framebuffer,
        draw: &UiDraw,
        viewport: RenderViewport,
        window_size: (u32, u32),
    ) -> bool {
        if window_size.0 == 0 || viewport.width == 0 || viewport.height == 0 {
            return false;
        }
        let scale = draw.scale_factor * viewport.width as f32 / window_size.0 as f32;

        // Step 1: The clip starts as the whole drawing area.
        self.clips.clear();
        self.clips.push([
            viewport.x as f32,
            viewport.y as f32,
            (viewport.x + viewport.width) as f32,
            (viewport.y + viewport.height) as f32,
        ]);

        // Step 2: Read the commands in order. A clip change moves the stack,
        // and a draw fills the range of indices it names.
        let list: &DrawList = &draw.list;
        let mut drew = false;
        for command in &list.commands {
            match command {
                DrawCommand::PushClip(rect) => {
                    let current_clip = self.clips.last().copied().unwrap_or([
                        0.0,
                        0.0,
                        framebuffer.width() as f32,
                        framebuffer.height() as f32,
                    ]);
                    let min_x = current_clip[0].max(viewport.x as f32 + rect.min.x * scale);
                    let min_y = current_clip[1].max(viewport.y as f32 + rect.min.y * scale);
                    let max_x = current_clip[2].min(viewport.x as f32 + rect.max.x * scale);
                    let max_y = current_clip[3].min(viewport.y as f32 + rect.max.y * scale);
                    self.clips
                        .push([min_x, min_y, max_x.max(min_x), max_y.max(min_y)]);
                }
                DrawCommand::PopClip => {
                    // The outermost clip is never popped, so a list that has
                    // one pop too many keeps drawing inside the drawing area.
                    if self.clips.len() > 1 {
                        self.clips.pop();
                    }
                }
                DrawCommand::Draw {
                    texture: texture_id,
                    first_index,
                    index_count,
                } => {
                    let Some(texture) =
                        self.textures.iter().find(|cached| cached.id == *texture_id)
                    else {
                        continue;
                    };
                    let clip_rect = self.clips.last().copied().unwrap_or([0.0; 4]);
                    let index_start = *first_index as usize;
                    let index_end = index_start.saturating_add(*index_count as usize);
                    for triangle in list.indices
                        [index_start.min(list.indices.len())..index_end.min(list.indices.len())]
                        .as_chunks::<3>()
                        .0
                    {
                        let corners = [
                            list.vertices.get(triangle[0] as usize),
                            list.vertices.get(triangle[1] as usize),
                            list.vertices.get(triangle[2] as usize),
                        ];
                        let [Some(first), Some(second), Some(third)] = corners else {
                            continue;
                        };
                        let screen = [first, second, third].map(|vertex| ScreenVertex {
                            x: viewport.x as f32 + vertex.position.x * scale,
                            y: viewport.y as f32 + vertex.position.y * scale,
                            u: vertex.uv.x,
                            v: vertex.uv.y,
                            color: vertex.color,
                        });
                        drew |= rasterize_ui_triangle(framebuffer, clip_rect, screen, texture);
                    }
                }
            }
        }
        drew
    }

    /// How many textures the cache holds.
    pub fn texture_count(&self) -> usize {
        self.textures.len()
    }

    /// The capacity of the clip stack, which the renderer reuses between
    /// frames.
    pub fn clip_capacity(&self) -> usize {
        self.clips.capacity()
    }
}

// =============================================================================
// ScreenVertex
// =============================================================================

/// One UI triangle corner in display pixels.
#[derive(Clone, Copy)]
struct ScreenVertex {
    /// Horizontal position in display pixels.
    x: f32,
    /// Vertical position in display pixels, growing down.
    y: f32,
    /// Texture coordinate across the image, 0 at the left edge.
    u: f32,
    /// Texture coordinate down the image, 0 at the top edge.
    v: f32,
    /// The vertex colour, multiplied into the sampled texel.
    color: Color,
}

// =============================================================================
// Rasterizing
// =============================================================================

/// Fills one UI triangle, blended over the framebuffer and cut to `clip_rect`.
///
/// `clip_rect` is `[min_x, min_y, max_x, max_y]` in display pixels. UI geometry
/// is flat, so the vertex values interpolate in screen space with no
/// perspective division. Returns whether any pixel was written.
fn rasterize_ui_triangle(
    framebuffer: &mut Framebuffer,
    clip_rect: [f32; 4],
    mut screen_triangle: [ScreenVertex; 3],
    texture: &CachedUiTexture,
) -> bool {
    // Step 1: Give the triangle one winding, so one sign test covers all
    // three edges.
    let mut area = edge_function(screen_triangle[0], screen_triangle[1], screen_triangle[2]);
    if !area.is_finite() || area == 0.0 {
        return false;
    }
    if area < 0.0 {
        screen_triangle.swap(1, 2);
        area = -area;
    }
    let [first, second, third] = screen_triangle;

    // Step 2: Find the box of pixels the triangle, the clip and the display all
    // allow.
    let minimum_x = first
        .x
        .min(second.x)
        .min(third.x)
        .floor()
        .max(clip_rect[0])
        .max(0.0);
    let maximum_x = first
        .x
        .max(second.x)
        .max(third.x)
        .ceil()
        .min(clip_rect[2])
        .min(framebuffer.width() as f32);
    let minimum_y = first
        .y
        .min(second.y)
        .min(third.y)
        .floor()
        .max(clip_rect[1])
        .max(0.0);
    let maximum_y = first
        .y
        .max(second.y)
        .max(third.y)
        .ceil()
        .min(clip_rect[3])
        .min(framebuffer.height() as f32);

    let mut drew = false;
    for y in minimum_y as u32..maximum_y as u32 {
        let pixel_y = y as f32 + 0.5;
        for x in minimum_x as u32..maximum_x as u32 {
            let pixel_x = x as f32 + 0.5;
            let weight_first = edge_function_of(second, third, pixel_x, pixel_y) / area;
            let weight_second = edge_function_of(third, first, pixel_x, pixel_y) / area;
            let weight_third = edge_function_of(first, second, pixel_x, pixel_y) / area;
            if weight_first < 0.0 || weight_second < 0.0 || weight_third < 0.0 {
                continue;
            }

            // Step 3: Mix the sampled texel with the vertex colour and blend
            // the result over the display.
            let u = weight_first * first.u + weight_second * second.u + weight_third * third.u;
            let v = weight_first * first.v + weight_second * second.v + weight_third * third.v;
            let mut texel = texture.sample(u, v);
            let corner_colors = [first.color, second.color, third.color];
            for (index, texel_channel) in texel.iter_mut().enumerate() {
                let vertex_channel: f32 = weight_first * channel(corner_colors[0], index)
                    + weight_second * channel(corner_colors[1], index)
                    + weight_third * channel(corner_colors[2], index);
                *texel_channel *= vertex_channel;
            }
            if texel[3] > 0.0 {
                framebuffer.blend_pixel(x, y, texel);
                drew = true;
            }
        }
    }
    drew
}

/// Twice the signed area of the triangle the three corners form.
#[inline]
fn edge_function(first: ScreenVertex, second: ScreenVertex, third: ScreenVertex) -> f32 {
    edge_function_of(first, second, third.x, third.y)
}

/// The edge function from `from` to `to` at pixel `(x, y)`.
///
/// The corner weights are three of these divided by the triangle's edge
/// function, which is twice its area.
#[inline]
fn edge_function_of(from: ScreenVertex, to: ScreenVertex, x: f32, y: f32) -> f32 {
    (to.x - from.x) * (y - from.y) - (to.y - from.y) * (x - from.x)
}

/// One channel of a colour, `0` red, `1` green, `2` blue and `3` alpha.
#[inline]
fn channel(color: Color, index: usize) -> f32 {
    match index {
        0 => color.r,
        1 => color.g,
        2 => color.b,
        _ => color.a,
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    use pill_ui_frame::{Rect, UiVertex};

    /// A white 1x1 texture, the texel a solid fill samples.
    fn white_texture() -> UiTextureSet {
        let mut texture_set = UiTextureSet::new();
        texture_set.push_full(
            TextureId(1),
            1,
            1,
            1,
            UiTextureFilter::Nearest,
            Arc::from(vec![255u8, 255, 255, 255]),
        );
        texture_set
    }

    /// A quad from `min` to `max` in logical pixels, sampling the whole
    /// texture, tinted `color`.
    fn quad_list(min: [f32; 2], max: [f32; 2], color: Color) -> DrawList {
        let mut list = DrawList::new();
        for (position, uv) in [
            ([min[0], min[1]], [0.0, 0.0]),
            ([max[0], min[1]], [1.0, 0.0]),
            ([max[0], max[1]], [1.0, 1.0]),
            ([min[0], max[1]], [0.0, 1.0]),
        ] {
            list.vertices.push(UiVertex {
                position: pill_core::math::Vector2f::new(position[0], position[1]),
                uv: pill_core::math::Vector2f::new(uv[0], uv[1]),
                color,
            });
        }
        list.indices.extend([0, 1, 2, 0, 2, 3]);
        list.commands.push(DrawCommand::Draw {
            texture: TextureId(1),
            first_index: 0,
            index_count: 6,
        });
        list
    }

    fn ui_draw(list: DrawList) -> UiDraw {
        UiDraw {
            surface: 0,
            scale_factor: 1.0,
            list,
        }
    }

    /// A red quad in the top-left quarter fills only that quarter.
    #[test]
    fn a_quad_fills_the_pixels_it_covers() {
        let mut rasterizer = UiRasterizer::new();
        rasterizer.apply_textures(&white_texture());
        let mut framebuffer = Framebuffer::new(40, 40);
        let draw = ui_draw(quad_list(
            [0.0, 0.0],
            [20.0, 20.0],
            Color::rgba(1.0, 0.0, 0.0, 1.0),
        ));

        let drew = rasterizer.render(
            &mut framebuffer,
            &draw,
            RenderViewport::full(40, 40),
            (40, 40),
        );

        assert!(drew);
        let inside = crate::framebuffer::unpack_rgb565(framebuffer.pixel(10, 10).expect("inside"));
        assert!(
            inside.0 > 0.9 && inside.1 < 0.1,
            "the quad is red: {inside:?}"
        );
        assert_eq!(framebuffer.pixel(30, 30), Some(0x0000));
    }

    /// A clip rectangle cuts the quad down to the part inside it.
    #[test]
    fn a_clip_command_cuts_the_drawing() {
        let mut rasterizer = UiRasterizer::new();
        rasterizer.apply_textures(&white_texture());
        let mut framebuffer = Framebuffer::new(40, 40);
        let mut list = quad_list([0.0, 0.0], [40.0, 40.0], Color::rgba(0.0, 1.0, 0.0, 1.0));
        list.commands.insert(
            0,
            DrawCommand::PushClip(Rect::new(
                pill_core::math::Vector2f::new(0.0, 0.0),
                pill_core::math::Vector2f::new(10.0, 10.0),
            )),
        );
        list.commands.push(DrawCommand::PopClip);
        let draw = ui_draw(list);

        rasterizer.render(
            &mut framebuffer,
            &draw,
            RenderViewport::full(40, 40),
            (40, 40),
        );

        let inside = crate::framebuffer::unpack_rgb565(framebuffer.pixel(5, 5).expect("inside"));
        assert!(inside.1 > 0.9, "inside the clip the quad drew: {inside:?}");
        assert_eq!(
            framebuffer.pixel(20, 20),
            Some(0x0000),
            "outside the clip it did not"
        );
    }

    /// A half-transparent quad blends with what was already there.
    #[test]
    fn a_translucent_quad_blends_over_the_scene() {
        let mut rasterizer = UiRasterizer::new();
        rasterizer.apply_textures(&white_texture());
        let mut framebuffer = Framebuffer::new(8, 8);
        framebuffer.clear(crate::framebuffer::pack_rgb565(0.0, 0.0, 1.0));
        let draw = ui_draw(quad_list(
            [0.0, 0.0],
            [8.0, 8.0],
            Color::rgba(1.0, 0.0, 0.0, 0.5),
        ));

        rasterizer.render(&mut framebuffer, &draw, RenderViewport::full(8, 8), (8, 8));

        // The pixel read here is off the quad's diagonal, where its two
        // triangles meet, because on the diagonal both triangles would blend
        // into the same pixel twice. The blend happens in linear light, so
        // half red over blue is half the light of each, stored as its sRGB
        // encoding (about 0.735, not 0.5).
        let expected = pill_rendering::color_space::linear_to_srgb(0.5);
        let (red, green, blue) =
            crate::framebuffer::unpack_rgb565(framebuffer.pixel(2, 5).expect("inside"));
        assert!(
            (red - expected).abs() < 0.1 && (blue - expected).abs() < 0.1 && green < 0.1,
            "half red over blue is purple: ({red}, {green}, {blue}), expected {expected}"
        );
    }

    /// The texture the list samples decides the colour on the display: the left
    /// half of a two-coloured image draws red, the right half green.
    #[test]
    fn a_textured_quad_samples_the_cached_image() {
        let mut texture_set = UiTextureSet::new();
        texture_set.push_full(
            TextureId(7),
            2,
            1,
            1,
            UiTextureFilter::Nearest,
            Arc::from(vec![255u8, 0, 0, 255, 0, 255, 0, 255]),
        );
        let mut rasterizer = UiRasterizer::new();
        rasterizer.apply_textures(&texture_set);
        let mut framebuffer = Framebuffer::new(20, 8);
        let mut list = quad_list([0.0, 0.0], [20.0, 8.0], Color::WHITE);
        list.commands[0] = DrawCommand::Draw {
            texture: TextureId(7),
            first_index: 0,
            index_count: 6,
        };

        rasterizer.render(
            &mut framebuffer,
            &ui_draw(list),
            RenderViewport::full(20, 8),
            (20, 8),
        );

        let left = crate::framebuffer::unpack_rgb565(framebuffer.pixel(2, 4).expect("inside"));
        let right = crate::framebuffer::unpack_rgb565(framebuffer.pixel(17, 4).expect("inside"));
        assert!(
            left.0 > 0.9 && left.1 < 0.1,
            "left is the red texel: {left:?}"
        );
        assert!(
            right.1 > 0.9 && right.0 < 0.1,
            "right is the green texel: {right:?}"
        );
    }

    /// A list that samples a texture the frame never carried draws nothing for
    /// that command instead of the wrong image.
    #[test]
    fn a_missing_texture_draws_nothing() {
        let mut rasterizer = UiRasterizer::new();
        let mut framebuffer = Framebuffer::new(8, 8);
        let draw = ui_draw(quad_list([0.0, 0.0], [8.0, 8.0], Color::WHITE));

        let drew = rasterizer.render(&mut framebuffer, &draw, RenderViewport::full(8, 8), (8, 8));

        assert!(!drew);
    }

    /// Applying the same texture set twice keeps one entry and its revision.
    #[test]
    fn a_texture_is_cached_once_per_revision() {
        let mut rasterizer = UiRasterizer::new();
        let texture_set = white_texture();

        rasterizer.apply_textures(&texture_set);
        rasterizer.apply_textures(&texture_set);

        assert_eq!(rasterizer.texture_count(), 1);
    }

    /// A freed texture leaves the cache.
    #[test]
    fn a_freed_texture_is_dropped() {
        let mut rasterizer = UiRasterizer::new();
        rasterizer.apply_textures(&white_texture());
        let mut freed_textures = UiTextureSet::new();
        freed_textures.push_free(TextureId(1));

        rasterizer.apply_textures(&freed_textures);

        assert_eq!(rasterizer.texture_count(), 0);
    }

    /// A second frame of the same list reuses the room the clip stack already
    /// has, so the stack is not allocated again.
    #[test]
    fn an_unchanged_second_frame_keeps_the_clip_stack() {
        let mut rasterizer = UiRasterizer::new();
        rasterizer.apply_textures(&white_texture());
        let mut framebuffer = Framebuffer::new(40, 40);
        let mut list = quad_list([0.0, 0.0], [40.0, 40.0], Color::WHITE);
        list.commands.insert(
            0,
            DrawCommand::PushClip(Rect::new(
                pill_core::math::Vector2f::new(0.0, 0.0),
                pill_core::math::Vector2f::new(30.0, 30.0),
            )),
        );
        list.commands.push(DrawCommand::PopClip);
        let draw = ui_draw(list);
        let viewport = RenderViewport::full(40, 40);

        rasterizer.render(&mut framebuffer, &draw, viewport, (40, 40));
        let clip_capacity = rasterizer.clip_capacity();
        rasterizer.render(&mut framebuffer, &draw, viewport, (40, 40));

        assert_eq!(rasterizer.clip_capacity(), clip_capacity);
    }
}
