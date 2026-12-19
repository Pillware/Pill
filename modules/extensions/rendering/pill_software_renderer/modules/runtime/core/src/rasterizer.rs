//! The CPU rasterizer: turns a frame's mesh instances into framebuffer pixels.
//!
//! # Responsibilities
//!
//! - Transform each instance's vertices from object space into world and clip
//!   space once each, sharing them between the triangles that use them
//!   ([`SceneRasterizer::render`]).
//! - Clip a triangle at the camera's near side and drop the parts behind it.
//! - Fill the covered pixels with a flat-shaded, textured colour, keeping the
//!   nearest one wherever two triangles overlap, using a 16-bit depth buffer.
//! - Shade with the scene's declared lights, using the same light block the GPU
//!   renderer reads.
//!
//! # Design
//!
//! One pass draws every instance of the scene that its camera can see, bin by
//! bin, so a material is read once for all the instances that share it. The
//! depth buffer decides what is visible, so in a pass that writes depth the
//! order the instances arrive in changes nothing on screen.
//!
//! Shading is flat, per triangle, from the triangle's own face normal. That is
//! enough for the displays this renderer targets and costs one dot product per
//! triangle instead of one per pixel. The face is shaded from the side the
//! camera sees, so a mesh whose winding points inward still draws lit.
//!
//! The lights are the ones the frame carries, the same block the GPU renderer
//! reads: every directional light the scene declares, plus the summed ambient
//! term. Lambert alone, with no specular, keeps the inner loop small enough for
//! a device core that cannot afford much floating-point work.
//!
//! Nothing here allocates per triangle or per pixel. The depth buffer is sized
//! once, clipping a triangle uses a fixed four-corner array, and the pixel loop
//! writes straight into the framebuffer.
//!
//! The pixel loop of an untextured triangle does no floating-point work. On a
//! core without an FPU every float operation is a library call of about 340 ns,
//! so these two facts keep floats out of it.
//!
//! A triangle is convex, so the pixels it covers on a row are one unbroken run.
//! The row's span is worked out exactly from where the three edges cross it, and
//! every pixel inside it is drawn without testing the edges again. Depth
//! (`z / w` per corner) is a plane on the screen, so it changes by the same
//! amount from one pixel to the next. It is worked out once per triangle and
//! stepped along each span as a fixed-point integer.
//!
//! The rows are found the same way. Each edge of a triangle is a straight line,
//! so the place it meets one row differs from the next by a constant. The edges
//! are set up once per triangle and moved down the rows with one integer add
//! each ([`EDGE_WALKING_ROW_SETUP`] switches back to evaluating the three edge
//! functions on every row). What remains in floats is a few dozen operations
//! per triangle, and a texture's coordinates, which still need the per-pixel
//! weights.

// Standard library
use std::collections::BTreeSet;

// External crates
use pill_core::math::Matrix4f;
use pill_core::telemetry::telemetry_target;
use pill_core::warn;
use pill_engine::{Asset, AssetManager, Handle};
use pill_renderer_api::lights::LightBlock;
use pill_renderer_api::{
    AssetKey, CullMode, FogView, PixelByteOrder, RenderViewport, RendererError,
};
use pill_rendering::assets::Material;
use pill_rendering_core::scene::visibility::ViewFrustum;
use pill_rendering_core::scene::SceneData;
use pill_shader_generated::GeneratedShader;
use pill_shader_runtime::{GeneratedProjectShader, Vec2, Vec3, Vec4};
use pill_software_renderer_config::ShadingMethod;
use pill_software_renderer_config::{Filtering, SoftwareRendererConfig};

// Current crate
use crate::framebuffer::{pack_rgb565_linear, surface_allocation_failed, Framebuffer};
use crate::materials;
use crate::shaded;
use crate::texture_cache::{CachedTexture, TextureCache};

// =============================================================================
// Constants
// =============================================================================

/// The view-space distance from the camera below which a point counts as
/// behind it and is clipped away. The shared projection code uses the same
/// value for debug geometry.
pub(crate) const NEAR_CLIP_DEPTH: f32 = 1e-3;

/// A depth buffer value that no drawn pixel is behind.
pub(crate) const DEPTH_AT_FAR_PLANE: u16 = u16::MAX;

/// The fraction bits the pixel loop carries below a depth buffer step.
///
/// Depth is stepped across a span as a fixed-point integer, with the depth
/// buffer's 16 bits on top and these fraction bits below them. With these bits,
/// the far plane times this scale still fits an `i32`, and a step that rounds
/// down loses well under one buffer step across the widest span.
pub(crate) const DEPTH_FRACTION_BITS: u32 = 15;

/// Normalised depth `1.0` - the far plane - in the pixel loop's fixed point.
///
/// `65535 << 15`, which a float holds exactly, so converting a depth to fixed
/// point is one multiplication.
const DEPTH_FIXED_AT_FAR_PLANE: i64 = (DEPTH_AT_FAR_PLANE as i64) << DEPTH_FRACTION_BITS;

/// How each row's span of a triangle is found: by walking the triangle's edges
/// down the rows (`true`), or by evaluating its three edge functions on every
/// row (`false`).
///
/// Edge walking works out, once per triangle, where each edge meets its first
/// row and how far it moves from one row to the next. After that it moves the
/// edge with one integer add per row, so an untextured triangle does no float
/// work per row. The edge functions cost three evaluations and three float
/// divisions per row, about 14 us a row on a core without an FPU. On the
/// ESP32-C6 cube, edge walking takes the scene from about 8.6 ms to about
/// 4.4 ms a frame.
///
/// Both find the same pixels, except at a pixel centre that lies exactly on an
/// edge. The edge functions count that centre inside both triangles that share
/// the edge. Edge walking gives it to one of them, because a span holds the
/// centres from its left edge up to, not including, its right edge, and a
/// triangle holds the rows from its top up to, not including, its bottom.
const EDGE_WALKING_ROW_SETUP: bool = true;

/// The fraction bits of an edge's position on a row while it is walked.
///
/// Sixteen bits keep a row's step exact to a sixty-thousandth of a pixel, and
/// the position lives in an `i64`, so a corner projected far off the display
/// cannot overflow it.
const POSITION_FRACTION_BITS: u32 = 16;

/// One pixel in the walked edges' fixed point.
const POSITION_ONE: i64 = 1 << POSITION_FRACTION_BITS;

/// Half a pixel in the walked edges' fixed point: the offset of a pixel's
/// centre from its left side.
const POSITION_HALF: i64 = POSITION_ONE / 2;

// =============================================================================
// ScreenVertex
// =============================================================================

/// One triangle corner after projection: where it sits on the display, and what
/// the pixel loop interpolates from it.
#[derive(Clone, Copy)]
struct ScreenVertex {
    /// Horizontal position in display pixels.
    x: f32,
    /// Vertical position in display pixels, growing down.
    y: f32,
    /// Normalised depth: `0.0` at the near plane, `1.0` at the far one.
    depth: f32,
    /// `1 / w`, which turns the interpolated texture coordinates back into
    /// perspective-correct ones.
    inverse_w: f32,
    /// Texture coordinate `u` divided by `w`.
    u_over_w: f32,
    /// Texture coordinate `v` divided by `w`.
    v_over_w: f32,
}

impl ScreenVertex {
    /// Projects one clip-space corner into display pixels.
    fn from_clip(clip: [f32; 4], uv: [f32; 2], viewport: RenderViewport) -> Self {
        let inverse_w = 1.0 / clip[3];
        Self {
            x: viewport.x as f32 + (clip[0] * inverse_w * 0.5 + 0.5) * viewport.width as f32,
            y: viewport.y as f32 + (0.5 - clip[1] * inverse_w * 0.5) * viewport.height as f32,
            depth: (clip[2] * inverse_w).clamp(0.0, 1.0),
            inverse_w,
            u_over_w: uv[0] * inverse_w,
            v_over_w: uv[1] * inverse_w,
        }
    }
}

// =============================================================================
// ClipVertex
// =============================================================================

/// One triangle corner in clip space, with the texture coordinate it carries.
///
/// Clipping at the near plane adds corners where the triangle crosses it, so
/// each corner keeps its own texture coordinate for the blend once the shape is
/// drawn.
#[derive(Clone, Copy)]
struct ClipVertex {
    /// Position before the perspective divide.
    clip: [f32; 4],
    /// Texture coordinate at this corner.
    uv: [f32; 2],
}

// =============================================================================
// Triangle setup
// =============================================================================

/// The half-open pixel rectangle a triangle's rows are walked in: its bounding
/// box, clipped to the viewport and the framebuffer.
#[derive(Clone, Copy)]
struct PixelBox {
    /// First column.
    first_x: u32,
    /// One past the last column.
    last_x: u32,
    /// First row.
    first_y: u32,
    /// One past the last row.
    last_y: u32,
}

/// One row's run of covered pixels, `start..end` on row `y`.
#[derive(Clone, Copy)]
struct RowSpan {
    /// The row.
    y: u32,
    /// First covered column.
    start: u32,
    /// One past the last covered column.
    end: u32,
}

/// What the pixel loop needs about one triangle, worked out once before its
/// rows are walked.
struct TriangleSetup<'a> {
    /// The corners, wound so the three edge functions are positive inside.
    corners: [ScreenVertex; 3],
    /// `1 / area`, which turns an edge function into a corner weight.
    inverse_area: f32,
    /// What each edge function gains from one pixel to the next along a row.
    edge_steps_per_pixel: [f32; 3],
    /// The one colour of an untextured triangle, already in the
    /// framebuffer's byte order; `None` when a texture colours it.
    untextured_colour: Option<u16>,
    /// The order the framebuffer stores a pixel's bytes in, which a
    /// textured pixel is converted to as it is written.
    byte_order: PixelByteOrder,
    /// The texture a textured triangle samples.
    texture: Option<&'a CachedTexture>,
    /// The light on the face, per channel.
    shade: [f32; 3],
    /// The material's colour, per channel.
    base_colour: [f32; 3],
    /// The depth plane at the box's first pixel centre, in fixed point.
    depth_at_box_start: i64,
    /// What the depth plane gains from one pixel to the next along a row.
    depth_step_per_pixel: i64,
    /// What the depth plane gains from one row to the next.
    depth_step_per_row: i64,
    /// Where the rows are walked.
    pixel_box: PixelBox,
    /// The centre of the box's first column, where row values are measured
    /// from.
    first_pixel_x: f32,
    /// Whether a pixel that passes the depth test also stores its depth. A pass
    /// that reads depth without writing it still draws, and hides nothing from
    /// what comes after it.
    depth_write: bool,
    /// The mip level the triangle samples, chosen once from how many texels it
    /// covers per pixel.
    mip_level: u32,
    /// Whether the texture is filtered bilinearly rather than nearest, which is
    /// the config's choice.
    bilinear: bool,
}

impl TriangleSetup<'_> {
    /// The three edge functions at the first pixel of row `y`, in the order
    /// of the corner weights they become.
    #[inline]
    fn row_edges(&self, y: u32) -> [f32; 3] {
        let [first, second, third] = self.corners;
        let pixel_y = y as f32 + 0.5;
        [
            edge_function_of(second, third, self.first_pixel_x, pixel_y),
            edge_function_of(third, first, self.first_pixel_x, pixel_y),
            edge_function_of(first, second, self.first_pixel_x, pixel_y),
        ]
    }

    /// The depth plane at the first pixel of row `y`, which is at or below the
    /// box's first row.
    #[inline]
    fn depth_at_row(&self, y: u32) -> i64 {
        let rows_down = i64::from(y.saturating_sub(self.pixel_box.first_y));
        self.depth_at_box_start
            .saturating_add(self.depth_step_per_row.saturating_mul(rows_down))
    }
}

/// One triangle edge followed down the rows it crosses.
///
/// `x` is where the edge meets the current row's line of pixel centres, in
/// fixed point, and `step` is how far it moves from one row to the next. A
/// straight edge moves the same amount on every row. Both values are worked out
/// from the edge's own two corners, top to bottom, at the edge's own first row,
/// so two triangles that share an edge get the same value on every row. That
/// leaves no gap along the shared edge and no pixel drawn twice.
#[derive(Clone, Copy)]
struct WalkedEdge {
    /// Where the edge meets the current row's pixel centres.
    x: i64,
    /// What `x` gains from one row to the next.
    step: i64,
}

impl WalkedEdge {
    /// The edge from `top` to `bottom`, placed on row `row`'s pixel centres.
    ///
    /// The caller passes a row whose centre lies at or below `top` and above
    /// `bottom`, so the edge has height there. A height too small to divide by
    /// can cross only that one row, and leaves the edge upright at `top`.
    fn starting_at(top: ScreenVertex, bottom: ScreenVertex, row: u32) -> Self {
        let slope = (bottom.x - top.x) / (bottom.y - top.y);
        let slope = if slope.is_finite() { slope } else { 0.0 };
        let x = top.x + slope * (row as f32 + 0.5 - top.y);
        Self {
            x: position_to_fixed(x),
            step: position_to_fixed(slope),
        }
    }

    /// Moves the edge down one row.
    #[inline]
    fn advance(&mut self) {
        self.x = self.x.saturating_add(self.step);
    }
}

// =============================================================================
// SceneRasterizer
// =============================================================================

/// What one scene pass draws: the draw list, the camera it is seen through, and
/// the asset store that holds what the draw list names.
///
/// It exists so [`SceneRasterizer::render`] takes the pass as one value instead
/// of eight arguments that always travel together.
pub struct ScenePass<'a> {
    /// Matrix every vertex is projected through.
    pub view_projection: &'a Matrix4f,
    /// Drawing happens inside this rectangle of the framebuffer.
    pub viewport: RenderViewport,
    /// Where the camera is, which decides which side of a face is shaded.
    pub camera_position: [f32; 3],
    /// The lights the scene declares, as the GPU rendering chains read them.
    pub lights: &'a LightBlock,
    /// The fog the scene draws, its colour already resolved. A zero density
    /// draws none.
    pub fog: FogView,
    /// x = seconds since the frame loop started, y = this frame's duration,
    /// z = the frame's sequence number, which a project shader reads.
    pub time: [f32; 4],
    pub scene: &'a SceneData,
    /// The store the meshes and materials are read from.
    pub assets: &'a AssetManager,
    /// Which faces the pass drops. A material that draws both sides overrides
    /// it with [`CullMode::None`], which is what the GPU path does with a
    /// double-sided material.
    pub cull: CullMode,
    /// Whether the pass writes depth. A pass that does not still reads it, so
    /// what is drawn before it hides what it draws.
    pub depth_write: bool,
}

/// What a scene pass looked at and wrote, so a reader can tell work that drew
/// from work that was thrown away.
///
/// The counters are the reason the pixel loop can be judged without a
/// profiler: a pass that visits four times the pixels it writes is spending
/// its time on depth-rejected overdraw rather than on the picture.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RasterStats {
    /// Triangles the pixel loop took.
    pub triangles: u32,
    /// Pixels the loop looked at: each row's span of a triangle, clipped to the
    /// viewport.
    pub pixels_visited: u32,
    /// Pixels inside a triangle. The spans are exact, so this rasterizer covers
    /// every pixel it visits and the two counts match; a looser pixel loop
    /// would show its waste as the difference.
    pub pixels_covered: u32,
    /// Pixels that passed the depth test and reached the framebuffer.
    pub pixels_written: u32,
    /// Vertices the pass transformed: one per unique vertex per instance, which
    /// is the work a GPU's vertex stage does. A mesh drawn with six corners per
    /// triangle would report three times the corners it does here.
    pub vertex_transforms: u32,
}

/// Draws a frame's mesh instances into a [`Framebuffer`] on the CPU.
///
/// The framebuffer belongs to the caller, so one rasterizer can draw into
/// several of them. Its per-frame state is the depth buffer, which is sized to
/// the framebuffer it last drew into, and the counters of the last pass.
pub struct SceneRasterizer {
    /// Depth of the nearest pixel written so far, one entry per framebuffer
    /// pixel. A larger value is further away.
    depth: Vec<u16>,
    /// What the last [`Self::render`] pass looked at and wrote.
    stats: RasterStats,
    /// Whether rows are found by walking the triangles' edges: always
    /// [`EDGE_WALKING_ROW_SETUP`], except in a test that checks the other way.
    walks_edges: bool,
    /// The world position of every vertex of the instance being drawn, by
    /// vertex index.
    ///
    /// A vertex stage on a GPU runs once per unique vertex per instance; this
    /// cache is that stage. It is cleared per instance and grown, never
    /// rebuilt, so a frame allocates nothing.
    world_positions: Vec<[f32; 3]>,
    /// The clip position of every vertex of the instance being drawn, by
    /// vertex index.
    clip_positions: Vec<[f32; 4]>,
    /// The shading method the frame is drawn at: flat by default, per pixel when a caller
    /// asks for it.
    shading_method: ShadingMethod,
    /// The config the frame draws under, taken from the plan a target
    /// produced.
    config: Option<SoftwareRendererConfig>,
    /// The shading method the plan gives each material, by the asset name the plan and
    /// the material share.
    planned_shading_methods: Vec<(String, ShadingMethod)>,
    /// The materials already reported as having no generated shader, so the
    /// fallback is stated once per material rather than every frame.
    fallen_back: BTreeSet<String>,
    /// The shaders this rasterizer has interpreted from their own text, so a
    /// built-in whose text was edited draws that text instead of the code it no
    /// longer matches. Only a build with the `interpreter` feature has one.
    #[cfg(feature = "interpreter")]
    interpreters: crate::interpret::InterpretedShaders,
    /// The materials already reported as drawing an interpreted shader, so the
    /// line is said once per material rather than every frame.
    #[cfg(feature = "interpreter")]
    interpreted_reported: BTreeSet<String>,
    /// The project shaders the build generated code for, which a bundle hands
    /// over at start. Empty in a build that generated none.
    project_shaders: &'static [GeneratedProjectShader],
}

impl Default for SceneRasterizer {
    fn default() -> Self {
        Self {
            depth: Vec::new(),
            stats: RasterStats::default(),
            walks_edges: EDGE_WALKING_ROW_SETUP,
            world_positions: Vec::new(),
            clip_positions: Vec::new(),
            shading_method: ShadingMethod::Flat,
            config: None,
            planned_shading_methods: Vec::new(),
            fallen_back: BTreeSet::new(),
            #[cfg(feature = "interpreter")]
            interpreters: crate::interpret::InterpretedShaders::default(),
            #[cfg(feature = "interpreter")]
            interpreted_reported: BTreeSet::new(),
            project_shaders: &[],
        }
    }
}

impl SceneRasterizer {
    /// Creates a rasterizer with no depth buffer yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Draws the next frames through the code a bundle generated for `shaders`,
    /// which it looks up by the name each shader asset carries.
    pub fn set_project_shaders(&mut self, shaders: &'static [GeneratedProjectShader]) {
        self.project_shaders = shaders;
    }

    /// Creates a rasterizer that draws the frame at the given shading method.
    pub fn with_shading_method(shading_method: ShadingMethod) -> Self {
        Self {
            shading_method,
            ..Self::default()
        }
    }

    /// The shading method this rasterizer draws at.
    pub fn shading_method(&self) -> ShadingMethod {
        self.shading_method
    }

    /// Draws the next frames at `shading method`, keeping the depth buffer it holds.
    pub fn set_shading_method(&mut self, shading_method: ShadingMethod) {
        self.shading_method = shading_method;
    }

    /// Draws the next frames under `plan`, which a target's capability check
    /// produced.
    ///
    /// The plan decides two things the renderer must not decide for itself:
    /// the config the target offered, which caps every shading method request, and the
    /// shading method each material draws at. The config arrives with the target's own
    /// limits already applied, so an embedded device config's override is followed instead of the
    /// config as shipped. A renderer given no plan keeps drawing at its own
    /// shading method, which is what a host without a target does.
    pub fn set_plan(&mut self, plan: &pill_software_renderer_config::ResolvedPlan) {
        self.planned_shading_methods.clear();
        self.planned_shading_methods.extend(
            plan.materials
                .iter()
                .map(|material| (material.asset.clone(), material.shading_method)),
        );
        self.config = Some(plan.software_renderer_config.clone());
    }

    /// The config the frame draws under, when a plan named one.
    pub fn config(&self) -> Option<&SoftwareRendererConfig> {
        self.config.as_ref()
    }

    /// Draws the next frames under `config`, which is the target's built-in
    /// config with the project's overrides already applied.
    ///
    /// A target whose bundle names a config sets it here even when no
    /// capability check produced a plan, so a material with no shading method of its own
    /// still draws at the shading method the embedded device config declares.
    pub fn set_config(&mut self, config: SoftwareRendererConfig) {
        self.config = Some(config);
    }

    /// The shading method `material` draws at: the plan's answer when it has one, else
    /// the material's own request, else the renderer's shading method - and never finer
    /// than the config allows or the renderer offers.
    fn shading_method_of(&self, material: Option<&Material>) -> ShadingMethod {
        let planned_shading_method = material.and_then(|material| {
            self.planned_shading_methods
                .iter()
                .find(|(asset, _)| *asset == material.name)
                .map(|(_, shading_method)| *shading_method)
        });
        // A planned shading method is the check's answer for this material, so the
        // renderer's own shading method does not lower it again. That is what lets an
        // embedded device whose default is flat draw, say, Gouraud for the one material
        // the check planned higher.
        if let Some(planned_shading_method) = planned_shading_method {
            return match &self.config {
                Some(config) => config.method_within_limit(planned_shading_method),
                None => planned_shading_method,
            };
        }
        match material.and_then(materials::softest_shading_method) {
            Some(requested_shading_method) => {
                let allowed_shading_method = match &self.config {
                    Some(config) => config.method_within_limit(requested_shading_method),
                    None => requested_shading_method,
                };
                self.shading_method.min(allowed_shading_method)
            }
            None => self.shading_method,
        }
    }

    /// Creates a rasterizer that finds rows the given way, whatever
    /// [`EDGE_WALKING_ROW_SETUP`] says, so a test can check both.
    #[cfg(test)]
    fn with_row_setup(walks_edges: bool) -> Self {
        Self {
            walks_edges,
            ..Self::default()
        }
    }

    /// Creates a rasterizer whose depth buffer is already sized to
    /// `framebuffer`.
    ///
    /// On a device the depth buffer is one of the two largest allocations the
    /// process makes. Taking it right after the framebuffer, before the first
    /// frame scatters small allocations through the heap, is what leaves a
    /// free block long enough for it.
    ///
    /// # Panics
    ///
    /// Panics when the depth buffer cannot be allocated.
    /// [`Self::try_for_framebuffer`] returns the failure instead.
    pub fn for_framebuffer(framebuffer: &Framebuffer) -> Self {
        Self::try_for_framebuffer(framebuffer).unwrap_or_else(|error| panic!("{error}"))
    }

    /// Builds a rasterizer whose depth buffer matches `framebuffer`, or reports
    /// the failure of the depth buffer's allocation.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::Other`] naming the depth buffer and the surface
    /// size when the allocation fails; no rasterizer is built.
    pub fn try_for_framebuffer(framebuffer: &Framebuffer) -> Result<Self, RendererError> {
        let mut rasterizer = Self::new();
        rasterizer.try_ensure_depth(framebuffer)?;
        Ok(rasterizer)
    }

    /// Draws `pass`'s instances into `framebuffer`.
    ///
    /// Returns whether any triangle reached the framebuffer, which is what the
    /// renderer reports as a pass with draws.
    pub fn render(
        &mut self,
        framebuffer: &mut Framebuffer,
        textures: &mut TextureCache,
        pass: &ScenePass<'_>,
    ) -> bool {
        let ScenePass {
            view_projection,
            viewport,
            camera_position,
            lights,
            fog,
            time,
            scene,
            assets,
            cull,
            depth_write,
        } = *pass;
        if viewport.width == 0 || viewport.height == 0 {
            return false;
        }
        self.ensure_depth(framebuffer);
        crate::framebuffer::fill_halfwords(&mut self.depth, DEPTH_AT_FAR_PLANE);
        self.stats = RasterStats::default();
        // The surface's size, which a project shader reads from the engine
        // block. It is the target this pass draws into, not the viewport inside
        // it.
        let frame_size = [framebuffer.width() as f32, framebuffer.height() as f32];

        let mut drew = false;
        // One four-wide value per material slot, which a generated project shader
        // reads. Cleared per bin, so it only allocates while it grows.
        let mut slot_values: Vec<[f32; 4]> = Vec::new();
        let frustum = ViewFrustum::from_view_projection(view_projection);
        for bin in scene.bins() {
            let mut visible_slots = scene
                .bin_slots(bin)
                .into_iter()
                .flatten()
                .filter(|slot| frustum.intersects(&scene.bounds()[*slot as usize]))
                .peekable();
            if visible_slots.peek().is_none() {
                continue;
            }
            let Some(mesh) = assets.get(bin.mesh) else {
                continue;
            };
            let material = assets.get(bin.material);
            // A material colour is authored as sRGB, like a texture, and the
            // shading multiplies in linear light: decode it once per bin.
            let base_colour = material
                .map(materials::base_colour)
                .unwrap_or([1.0; 3])
                .map(pill_rendering::color_space::srgb_to_linear);
            // The pass says which faces it drops; a material that draws both
            // sides overrides it, which is how the GPU path treats a
            // double-sided material.
            let cull = if material.map(materials::double_sided) == Some(true) {
                CullMode::None
            } else {
                cull
            };
            let texture_index = material
                .and_then(materials::base_colour_texture)
                .and_then(|handle| textures.ensure(assets, handle));

            // The shader asset the material names, which carries both the text a
            // draw interprets and the slots a build-generated shader reads.
            let shader_asset = material.and_then(|material| assets.get(material.shader));
            // The shader the material names, when the translator generated code
            // for it. The shading methods finer than flat draw with it; a shader with no
            // generated code draws flat instead.
            let shader = shader_asset.and_then(|shader| GeneratedShader::named(&shader.name));
            // A material can name the cheapest shading method it still looks right at, so
            // a plain colour is not shaded per pixel for nothing, and the plan a
            // target produced names the shading method it draws at. Either way it can only
            // ask for less than the renderer gives: a request above the
            // config's limit is capped to it, and the renderer's own shading method is
            // the ceiling.
            let shading_method = self.shading_method_of(material);
            // An edited built-in, or a project shader whose vertex stage is the
            // shared one, draws its own text. The shader's content version says
            // whether the text changed, and the program stays loaded for as long
            // as this bin is drawn.
            #[cfg(feature = "interpreter")]
            let interpreted = match (shading_method == ShadingMethod::Flat, material) {
                (false, Some(material)) => self.interpreters.program(
                    assets,
                    pill_renderer_api::AssetKey(pill_rendering::assets::asset_key(material.shader)),
                ),
                _ => None,
            };
            // Say once per material that a shader runs from its own text: that
            // line is what a person sees in the host's log when an edit reached
            // a frame.
            #[cfg(feature = "interpreter")]
            if interpreted.is_some() {
                if let Some(material) = material {
                    if self.interpreted_reported.insert(material.name.clone()) {
                        warn!(
                            target: telemetry_target::RENDERING,
                            material = material.name.as_str(),
                            "material shader is interpreted from its own text"
                        );
                    }
                }
            }
            let shaded_shader = if shading_method == ShadingMethod::Flat {
                None
            } else {
                shader
            };
            #[cfg(feature = "interpreter")]
            let interpreted_any = interpreted.is_some();
            #[cfg(not(feature = "interpreter"))]
            let interpreted_any = false;
            // The code the build generated for this shader, when the bundle
            // carried some and one of them names it. A generated project shader
            // draws from its own code, so it needs no interpreter.
            let project_shader = if shading_method == ShadingMethod::Flat {
                None
            } else {
                shader_asset.and_then(|shader| {
                    self.project_shaders
                        .iter()
                        .find(|entry| entry.info.name == shader.name)
                })
            };
            // The material's slots, packed the way a shader reads them: in the
            // order its asset declares them, one four-wide value each.
            slot_values.clear();
            if let (Some(shader), Some(material), Some(_)) =
                (shader_asset, material, project_shader)
            {
                slot_values.extend(
                    shader
                        .parameter_slots
                        .keys()
                        .map(|slot| slot_quad(material, slot)),
                );
            }
            let slots: &[[f32; 4]] = &slot_values;
            let draws_shader =
                shaded_shader.is_some() || project_shader.is_some() || interpreted_any;
            // A material whose shader no generated code answers draws flat
            // instead. The line is only worth writing when the shading method asked for a
            // shader and nothing ran its text, and only once per material.
            if !draws_shader && shading_method != ShadingMethod::Flat {
                let material_name = material
                    .map(|material| material.name.clone())
                    .unwrap_or_default();
                if self.fallen_back.insert(material_name.clone()) {
                    warn!(
                        target: telemetry_target::RENDERING,
                        material = material_name.as_str(),
                        shading_method = ?shading_method,
                        "material has no generated shader; drawing it flat"
                    );
                }
            }
            // A simple-lit material samples a normal map too, which is data
            // rather than colour, so its texels are not sRGB-decoded.
            let normal_index = material
                .and_then(|material| materials::texture(material, materials::NORMAL_TEXTURE_SLOT))
                .and_then(|handle| textures.ensure(assets, handle));
            let per_pixel_texture = texture_index.and_then(|index| textures.entry(index));
            let per_pixel_normal = normal_index.and_then(|index| textures.entry(index));

            for slot in visible_slots {
                let model_matrix_rows = scene.matrices()[slot as usize];
                // Step 1: Transform the instance's vertices once each, the way a
                // GPU's vertex stage does. A mesh's triangles share vertices, so
                // the cache turns every shared corner into one world position and
                // one clip position instead of one pair per triangle.
                self.world_positions.clear();
                self.world_positions.extend(
                    mesh.vertices
                        .iter()
                        .map(|vertex| world_position(&model_matrix_rows, vertex.position)),
                );
                self.clip_positions.clear();
                self.clip_positions.extend(
                    self.world_positions
                        .iter()
                        .map(|position| clip_position(view_projection, *position)),
                );
                self.stats.vertex_transforms += mesh.vertices.len() as u32;

                // Step 2: Draw each triangle. A mesh's index list is one triangle
                // per three entries; an entry past the vertex list is skipped
                // rather than read out of bounds.
                for triangle in mesh.indices.as_chunks::<3>().0 {
                    let [first_index, second_index, third_index] =
                        [triangle[0], triangle[1], triangle[2]];
                    let (Some(first), Some(second), Some(third)) = (
                        mesh.vertices.get(first_index as usize).copied(),
                        mesh.vertices.get(second_index as usize).copied(),
                        mesh.vertices.get(third_index as usize).copied(),
                    ) else {
                        continue;
                    };
                    let world_corners = [first_index, second_index, third_index]
                        .map(|index| self.world_positions[index as usize]);
                    let clip = [first_index, second_index, third_index]
                        .map(|index| self.clip_positions[index as usize]);
                    let shade = shade_face(world_corners, camera_position, lights);
                    // A shading method finer than flat places each corner with the shader's
                    // own vertex stage and shades the triangle with its fragment
                    // stage: per corner for Gouraud, per pixel for the finest shading method,
                    // while the flat shading method shades the face once. A project shader is
                    // placed by the shared default vertex stage, which every
                    // built-in also draws with.
                    if draws_shader {
                        let placer = shaded_shader.unwrap_or(GeneratedShader::Unlit);
                        let texture = match per_pixel_texture {
                            Some(texture) => texture.as_texture(),
                            None => shaded::white_texture(),
                        };
                        let normal_texture = match per_pixel_normal {
                            Some(texture) => texture.as_data_texture(),
                            None => shaded::neutral_normal_texture(),
                        };
                        let draw = shaded::Draw {
                            camera_position: Vec3::new(
                                camera_position[0],
                                camera_position[1],
                                camera_position[2],
                            ),
                            view_projection: shaded::view_projection(view_projection),
                            tint: Vec4::new(base_colour[0], base_colour[1], base_colour[2], 1.0),
                            specularity: material.map(materials::roughness).unwrap_or(0.0),
                            material,
                            slots,
                            lights,
                            texture,
                            normal_texture,
                            frame_size,
                            time,
                            fog_colour: Vec3::new(fog.color[0], fog.color[1], fog.color[2]),
                            fog_density: fog.density,
                        };
                        // The shader's own text when the processor runs it, and the
                        // generated code otherwise; an interpreted draw fills its
                        // uniforms once here, not once per pixel.
                        #[cfg(feature = "interpreter")]
                        let interpreted_draw =
                            interpreted
                                .as_ref()
                                .and_then(|program| match shaded_shader {
                                    Some(layout) => {
                                        Some(shaded::InterpretedDraw::new(layout, program, &draw))
                                    }
                                    None => shaded::InterpretedDraw::project(program, &draw),
                                });
                        // A project shader whose blocks this renderer cannot fill
                        // and whose build generated no code draws nothing rather
                        // than drawing as a built-in it is not.
                        #[cfg(feature = "interpreter")]
                        if shaded_shader.is_none()
                            && project_shader.is_none()
                            && interpreted_draw.is_none()
                        {
                            continue;
                        }
                        let corners = [first, second, third].map(|vertex| {
                            shaded::place(
                                placer,
                                &draw,
                                &model_matrix_rows,
                                &shaded::VertexIn {
                                    position: vertex.position,
                                    texture_coords: vertex.texture_coordinates,
                                    normal: vertex.normal,
                                    tangent: vertex.tangent,
                                    bitangent: vertex.bitangent,
                                },
                            )
                        });
                        // The shader's own text when the processor runs it, the code
                        // the build generated for it when a bundle carries one, and
                        // the built-in's generated code otherwise.
                        #[cfg(feature = "interpreter")]
                        let shading = match (project_shader, &interpreted_draw) {
                            (Some(generated), _) => shaded::Shading::GeneratedProject(generated),
                            (None, Some(interpreted_draw)) => {
                                shaded::Shading::Interpreted(interpreted_draw)
                            }
                            (None, None) => shaded::Shading::generated(placer),
                        };
                        #[cfg(not(feature = "interpreter"))]
                        let shading = match project_shader {
                            Some(generated) => shaded::Shading::GeneratedProject(generated),
                            None => shaded::Shading::generated(placer),
                        };
                        drew |= shaded::draw_triangle(
                            framebuffer,
                            &mut self.depth,
                            viewport,
                            corners,
                            cull,
                            depth_write,
                            shading,
                            shading_method,
                            &draw,
                        ) > 0;
                        continue;
                    }
                    let vertices = [
                        ClipVertex {
                            clip: clip[0],
                            uv: first.texture_coordinates,
                        },
                        ClipVertex {
                            clip: clip[1],
                            uv: second.texture_coordinates,
                        },
                        ClipVertex {
                            clip: clip[2],
                            uv: third.texture_coordinates,
                        },
                    ];

                    // Step 3: Clip the triangle at the camera's near side, then
                    // draw the resulting shape as a fan of triangles.
                    let (corner_count, clipped_corners) = clip_triangle_to_near(vertices);
                    let texture = texture_index.and_then(|index| textures.entry(index));
                    for corner in 1..corner_count.saturating_sub(1) {
                        let screen = [
                            clipped_corners[0],
                            clipped_corners[corner],
                            clipped_corners[corner + 1],
                        ]
                        .map(|vertex| ScreenVertex::from_clip(vertex.clip, vertex.uv, viewport));
                        drew |= self.rasterize(
                            framebuffer,
                            viewport,
                            screen,
                            shade,
                            base_colour,
                            texture,
                            cull,
                            depth_write,
                        );
                    }
                }
            }
        }
        drew
    }

    /// Draws one fullscreen pass over `framebuffer`, returning how many pixels
    /// it wrote.
    ///
    /// The pass draws a single triangle that covers the whole picture, with its
    /// texture coordinates running from `(0, 0)` at the top-left corner to
    /// `(1, 1)` at the bottom-right one, so a post-processing shader's fragment
    /// stage runs once for every pixel of the target. Depth plays no part: the
    /// triangle sits at the near plane and writes no depth, because a fullscreen
    /// pass replaces what its target holds rather than hiding something behind
    /// it.
    pub fn render_fullscreen(
        &mut self,
        framebuffer: &mut Framebuffer,
        shader: GeneratedShader,
        draw: &shaded::Draw<'_>,
    ) -> u32 {
        self.ensure_depth(framebuffer);
        crate::framebuffer::fill_halfwords(&mut self.depth, DEPTH_AT_FAR_PLANE);
        self.stats = RasterStats::default();
        let viewport = RenderViewport::full(framebuffer.width(), framebuffer.height());
        let written = shaded::draw_triangle(
            framebuffer,
            &mut self.depth,
            viewport,
            fullscreen_corners(),
            CullMode::None,
            false,
            shaded::Shading::generated(shader),
            ShadingMethod::PerPixel,
            draw,
        );
        // The triangle covers the picture, so the loop visits exactly the pixels
        // it writes.
        self.stats.triangles = u32::from(written > 0);
        self.stats.vertex_transforms = 3;
        self.stats.pixels_visited = written;
        self.stats.pixels_covered = written;
        self.stats.pixels_written = written;
        written
    }

    /// The depth buffer of the frame last drawn: one entry per framebuffer
    /// pixel, a larger value further away.
    ///
    /// The debug pass reads it to hide a line the scene covers.
    pub fn depth(&self) -> &[u16] {
        &self.depth
    }

    /// What the frame last drawn looked at and wrote.
    ///
    /// A rasterizer that has drawn nothing reports zeros.
    pub fn stats(&self) -> RasterStats {
        self.stats
    }

    /// The materials whose shader no generated code answers, which are drawn
    /// flat instead.
    ///
    /// Each name is here once: the first frame that drew the material said so in
    /// the log, and the ones after it did not repeat it.
    pub fn fallen_back_materials(&self) -> impl Iterator<Item = &str> {
        self.fallen_back.iter().map(String::as_str)
    }

    /// Sizes the depth buffer to a framebuffer, reallocating only when the
    /// size changed.
    ///
    /// The new buffer is reserved before the old one is dropped, so a failure
    /// leaves the depth buffer as it was.
    fn try_ensure_depth(&mut self, framebuffer: &Framebuffer) -> Result<(), RendererError> {
        let width = framebuffer.width();
        let height = framebuffer.height();
        let pixel_count = width as usize * height as usize;
        if self.depth.len() != pixel_count {
            self.depth
                .try_reserve_exact(pixel_count)
                .map_err(|error| surface_allocation_failed("depth buffer", width, height, error))?;
            self.depth.clear();
            self.depth.resize(pixel_count, DEPTH_AT_FAR_PLANE);
        }
        Ok(())
    }

    /// Sizes the depth buffer to a framebuffer, reallocating only when the
    /// size changed.
    ///
    /// # Panics
    ///
    /// Panics when the depth buffer cannot be allocated. The draw paths call
    /// this after construction or a resize made the two sizes agree, so it only
    /// allocates if that invariant broke; [`Self::try_ensure_depth`] is the
    /// reporting form.
    fn ensure_depth(&mut self, framebuffer: &Framebuffer) {
        self.try_ensure_depth(framebuffer)
            .unwrap_or_else(|error| panic!("{error}"));
    }

    /// Fills one projected triangle, keeping the nearer pixel wherever two
    /// triangles overlap.
    ///
    /// Returns whether any pixel passed the depth test.
    #[allow(clippy::too_many_arguments)]
    fn rasterize(
        &mut self,
        framebuffer: &mut Framebuffer,
        viewport: RenderViewport,
        mut triangle: [ScreenVertex; 3],
        shade: [f32; 3],
        base_colour: [f32; 3],
        texture: Option<&CachedTexture>,
        cull: CullMode,
        depth_write: bool,
    ) -> bool {
        // Step 1: Give the triangle one winding, so its three edge tests share
        // one sign. A triangle with no area covers no pixel.
        //
        // The projection puts the face the camera sees on the negative side: a
        // mesh wound counter-clockwise as seen from outside, drawn with `y`
        // growing down the display, comes out that way. A positive area is
        // therefore a face turned away, and a pass that culls back faces skips
        // it here, before walking pixels the depth test would only reject. A
        // pass that culls front faces drops the face the camera sees instead,
        // which is how the inside of a shape is drawn.
        self.ensure_depth(framebuffer);
        let mut area = edge_function(triangle[0], triangle[1], triangle[2]);
        if !area.is_finite() || area == 0.0 {
            return false;
        }
        if area < 0.0 {
            if cull == CullMode::Front {
                return false;
            }
            triangle.swap(1, 2);
            area = -area;
        } else if cull == CullMode::Back {
            return false;
        }
        let [first, second, third] = triangle;

        // Step 2: Walk only the rows inside the triangle's bounding box, the
        // viewport and the framebuffer. The framebuffer bound matters because
        // the loop writes rows of both buffers directly: a viewport reaching
        // past the frame must not wrap a span onto the next row.
        let viewport_right = (viewport.x + viewport.width).min(framebuffer.width());
        let viewport_bottom = (viewport.y + viewport.height).min(framebuffer.height());
        let minimum_x = triangle_min(first.x, second.x, third.x)
            .floor()
            .max(viewport.x as f32)
            .max(0.0);
        let maximum_x = triangle_max(first.x, second.x, third.x)
            .ceil()
            .min(viewport_right as f32);
        let minimum_y = triangle_min(first.y, second.y, third.y)
            .floor()
            .max(viewport.y as f32)
            .max(0.0);
        let maximum_y = triangle_max(first.y, second.y, third.y)
            .ceil()
            .min(viewport_bottom as f32);
        let first_x = minimum_x as u32;
        let last_x = maximum_x as u32;
        let first_y = minimum_y as u32;
        let last_y = maximum_y as u32;
        // A box that holds no pixel is one the loop would not walk, so the
        // triangle never reaches it.
        if first_x >= last_x || first_y >= last_y {
            return false;
        }
        let pixel_box = PixelBox {
            first_x,
            last_x,
            first_y,
            last_y,
        };
        let first_pixel_x = first_x as f32 + 0.5;
        let first_pixel_y = first_y as f32 + 0.5;

        // Step 3: Work done once per triangle rather than once per pixel. On a
        // core without a floating-point unit every float operation is a library
        // call, so each one taken out of the pixel loop counts. The area is
        // inverted once, each edge value gains a constant from one pixel to the
        // next along a row, and an untextured triangle's one colour is converted
        // to the framebuffer's byte order here rather than per pixel.
        let inverse_area = 1.0 / area;
        let edge_steps_per_pixel = [second.y - third.y, third.y - first.y, first.y - second.y];
        let [first_edge_step, second_edge_step, third_edge_step] = edge_steps_per_pixel;
        let byte_order = framebuffer.byte_order();
        let untextured_colour = texture.is_none().then(|| {
            byte_order.to_stored(pack_rgb565_linear(
                base_colour[0] * shade[0],
                base_colour[1] * shade[1],
                base_colour[2] * shade[2],
            ))
        });

        // Step 4: Depth is a plane on the screen. Each corner weight is an edge
        // function divided by the area, and every edge function moves by a
        // constant per pixel and per row, so the depth they mix does too. The
        // plane is evaluated once at the box's first pixel and turned into fixed
        // point. From there, a row adds one constant and a pixel adds another.
        let depth_step_per_pixel = inverse_area
            * (first_edge_step * first.depth
                + second_edge_step * second.depth
                + third_edge_step * third.depth);
        let depth_step_per_row = inverse_area
            * ((third.x - second.x) * first.depth
                + (first.x - third.x) * second.depth
                + (second.x - first.x) * third.depth);
        let depth_at_first_pixel = inverse_area
            * (edge_function_of(second, third, first_pixel_x, first_pixel_y) * first.depth
                + edge_function_of(third, first, first_pixel_x, first_pixel_y) * second.depth
                + edge_function_of(first, second, first_pixel_x, first_pixel_y) * third.depth);
        // Step 5: The mip level the triangle samples. Its UVs cover some part of
        // the texture and its pixels cover some part of the screen, so the ratio
        // says how many texels a pixel covers. A triangle seen from far away
        // covers more texels per pixel and so reads a coarser level. A bilinear
        // config reads that level; a config that filters nearest stays at the
        // base level, because a coarse level would only make its steps bigger.
        let bilinear = texture.is_some_and(|texture| texture.levels() > 1)
            && self
                .config
                .as_ref()
                .is_some_and(|config| config.filtering == Filtering::Bilinear);
        let mip_level = match (texture, bilinear) {
            (Some(texture), true) => mip_level_of([first, second, third], area, texture),
            _ => 0,
        };
        let setup = TriangleSetup {
            corners: [first, second, third],
            inverse_area,
            edge_steps_per_pixel,
            untextured_colour,
            byte_order,
            texture,
            shade,
            base_colour,
            depth_at_box_start: depth_to_fixed(depth_at_first_pixel),
            depth_step_per_pixel: depth_to_fixed(depth_step_per_pixel),
            depth_step_per_row: depth_to_fixed(depth_step_per_row),
            pixel_box,
            first_pixel_x,
            depth_write,
            mip_level,
            bilinear,
        };

        // Step 6: Find each row's span and draw it, the way the rasterizer is
        // set to find rows.
        self.stats.triangles = self.stats.triangles.saturating_add(1);
        let (visited_pixels, written_pixels) = if self.walks_edges {
            self.walk_rows_along_edges(framebuffer, &setup)
        } else {
            self.walk_rows_by_edge_functions(framebuffer, &setup)
        };
        // Every pixel of an exact span lies inside the triangle, so the loop
        // covered exactly what it visited.
        self.stats.pixels_visited = self.stats.pixels_visited.saturating_add(visited_pixels);
        self.stats.pixels_covered = self.stats.pixels_covered.saturating_add(visited_pixels);
        self.stats.pixels_written = self.stats.pixels_written.saturating_add(written_pixels);
        written_pixels > 0
    }

    /// Draws a triangle's rows, finding each row's span from the three edge
    /// functions evaluated at the row's first pixel.
    ///
    /// Returns the pixels visited and the pixels written. Every row costs
    /// three edge functions and, in [`row_span`], three float divisions; the
    /// textured pixel loop reuses the edge functions as its starting weights.
    fn walk_rows_by_edge_functions(
        &mut self,
        framebuffer: &mut Framebuffer,
        setup: &TriangleSetup<'_>,
    ) -> (u32, u32) {
        let PixelBox {
            first_x,
            last_x,
            first_y,
            last_y,
        } = setup.pixel_box;
        let [first_edge_step, second_edge_step, third_edge_step] = setup.edge_steps_per_pixel;
        // Counted in locals and added to the stats once per triangle: a field
        // store per pixel would cost more than the counters are worth.
        let mut visited_pixels: u32 = 0;
        let mut written_pixels: u32 = 0;
        let mut row_depth = setup.depth_at_box_start;
        for y in first_y..last_y {
            // The plane's depth at this row's first pixel; the next row's is
            // one step on, whether or not this row covers anything.
            let depth_at_row_start = row_depth;
            row_depth = row_depth.saturating_add(setup.depth_step_per_row);

            // The three edge functions at the row's first pixel. Divided by
            // the triangle's area they are the corner weights: the weight of a
            // corner is the area of the triangle the pixel makes with the
            // other two.
            let row_edges = setup.row_edges(y);
            let [row_first_edge, row_second_edge, row_third_edge] = row_edges;

            // The exact run of pixels this row covers. Each edge rules out a
            // stretch of the row on one side, so the three of them leave one
            // span, and every pixel in it is inside the triangle.
            let Some((start, end)) = row_span(
                first_x,
                last_x,
                [
                    (row_first_edge, first_edge_step),
                    (row_second_edge, second_edge_step),
                    (row_third_edge, third_edge_step),
                ],
            ) else {
                continue;
            };
            visited_pixels = visited_pixels.saturating_add(end - start);
            written_pixels += self.draw_span(
                framebuffer,
                setup,
                RowSpan { y, start, end },
                depth_at_row_start,
                Some(row_edges),
            );
        }
        (visited_pixels, written_pixels)
    }

    /// Draws a triangle's rows, finding each row's span by walking the
    /// triangle's edges down from its top corner.
    ///
    /// Returns the pixels visited and the pixels written. The corners are
    /// sorted top to bottom: the long edge runs from the top corner to the
    /// bottom one on one side, and the two short edges meet at the middle
    /// corner on the other. Each edge is set up once, at its own first row, and
    /// then moves to the next row with one integer add, so a row costs no
    /// float work unless the triangle is textured.
    ///
    /// A row holds the pixel centres from its left edge up to, but not
    /// including, its right edge, and the triangle holds the rows whose centres
    /// lie from its top corner up to, but not including, its bottom one. That
    /// rule gives a centre on an edge two triangles share to exactly one of
    /// them.
    fn walk_rows_along_edges(
        &mut self,
        framebuffer: &mut Framebuffer,
        setup: &TriangleSetup<'_>,
    ) -> (u32, u32) {
        // Step 1: The corners top to bottom, and the row each one starts.
        let pixel_box = setup.pixel_box;
        let [top, middle, bottom] = corners_from_top(setup.corners);
        let top_row = first_row_at_or_below(top.y, pixel_box);
        let middle_row = first_row_at_or_below(middle.y, pixel_box);
        let bottom_row = first_row_at_or_below(bottom.y, pixel_box);
        if top_row >= bottom_row {
            return (0, 0);
        }

        // Step 2: The long edge, and the short edge the first row meets: the
        // upper one, unless the middle corner is already at or above that row.
        let mut long_edge = WalkedEdge::starting_at(top, bottom, top_row);
        let mut short_edge = if top_row < middle_row {
            WalkedEdge::starting_at(top, middle, top_row)
        } else {
            WalkedEdge::starting_at(middle, bottom, top_row)
        };

        // Step 3: Walk the rows. The long edge and the short edge bound each
        // row; which of them is the left one depends on the triangle, so each
        // row takes the smaller as its start.
        let first_x = i64::from(pixel_box.first_x);
        let last_x = i64::from(pixel_box.last_x);
        // Counted in locals and added to the stats once per triangle: a field
        // store per pixel would cost more than the counters are worth.
        let mut visited_pixels: u32 = 0;
        let mut written_pixels: u32 = 0;
        let mut row_depth = setup.depth_at_row(top_row);
        for y in top_row..bottom_row {
            if y == middle_row && middle_row > top_row {
                short_edge = WalkedEdge::starting_at(middle, bottom, y);
            }
            let depth_at_row_start = row_depth;
            row_depth = row_depth.saturating_add(setup.depth_step_per_row);
            let (left, right) = if long_edge.x <= short_edge.x {
                (long_edge.x, short_edge.x)
            } else {
                (short_edge.x, long_edge.x)
            };
            long_edge.advance();
            short_edge.advance();

            let start = first_pixel_at_or_right_of(left).clamp(first_x, last_x) as u32;
            let end = first_pixel_at_or_right_of(right).clamp(first_x, last_x) as u32;
            if start >= end {
                continue;
            }
            visited_pixels = visited_pixels.saturating_add(end - start);
            written_pixels += self.draw_span(
                framebuffer,
                setup,
                RowSpan { y, start, end },
                depth_at_row_start,
                None,
            );
        }
        (visited_pixels, written_pixels)
    }

    /// Draws one row's span of a triangle, keeping the nearer pixel wherever
    /// the depth buffer already holds one.
    ///
    /// `depth_at_row_start` is the depth plane at the row's first pixel.
    /// `row_edges` are the edge functions there, when the caller already has
    /// them; a textured triangle needs them for its weights and works them out
    /// itself otherwise. Returns how many pixels were written.
    #[inline]
    fn draw_span(
        &mut self,
        framebuffer: &mut Framebuffer,
        setup: &TriangleSetup<'_>,
        span: RowSpan,
        depth_at_row_start: i64,
        row_edges: Option<[f32; 3]>,
    ) -> u32 {
        // Step 1: The span's depth, and the two rows of buffer it writes.
        let RowSpan { y, start, end } = span;
        let (span_start_depth, span_depth_step) = span_depth(
            depth_at_row_start,
            setup.depth_step_per_pixel,
            start - setup.pixel_box.first_x,
            end - start,
        );
        let row_start = y as usize * framebuffer.width() as usize;
        let depth_range = row_start + start as usize..row_start + end as usize;
        let (Some(depth_row), Some(pixel_row)) = (
            self.depth.get_mut(depth_range),
            framebuffer.span_mut(y, start, end),
        ) else {
            return 0;
        };
        let mut written_pixels: u32 = 0;

        // Step 2: An untextured triangle has one colour, so its pixels need
        // only the depth test: integer work alone.
        if let Some(colour) = setup.untextured_colour {
            let writes_depth = setup.depth_write;
            let mut depth = span_start_depth;
            for (stored_depth, pixel) in depth_row.iter_mut().zip(pixel_row.iter_mut()) {
                let pixel_depth = (depth >> DEPTH_FRACTION_BITS) as u16;
                if pixel_depth < *stored_depth {
                    if writes_depth {
                        *stored_depth = pixel_depth;
                    }
                    *pixel = colour;
                    written_pixels += 1;
                }
                // The step after the span's last pixel can leave the depth
                // range; that value is never read, so it may wrap.
                depth = depth.wrapping_add(span_depth_step);
            }
            return written_pixels;
        }

        // Step 3: A textured triangle still needs the corner weights at each
        // pixel, to blend its texture coordinates. They continue from the
        // span's first pixel.
        let [row_first_edge, row_second_edge, row_third_edge] =
            row_edges.unwrap_or_else(|| setup.row_edges(y));
        let [first_edge_step, second_edge_step, third_edge_step] = setup.edge_steps_per_pixel;
        let [first, second, third] = setup.corners;
        let writes_depth = setup.depth_write;
        let TriangleSetup {
            inverse_area,
            byte_order,
            texture,
            shade,
            base_colour,
            mip_level,
            bilinear,
            ..
        } = *setup;
        let skipped_pixels = (start - setup.pixel_box.first_x) as f32;
        let mut first_edge = row_first_edge + first_edge_step * skipped_pixels;
        let mut second_edge = row_second_edge + second_edge_step * skipped_pixels;
        let mut third_edge = row_third_edge + third_edge_step * skipped_pixels;
        let mut depth = span_start_depth;
        for (stored_depth, pixel) in depth_row.iter_mut().zip(pixel_row.iter_mut()) {
            let pixel_depth = (depth >> DEPTH_FRACTION_BITS) as u16;
            depth = depth.wrapping_add(span_depth_step);
            let (weight_first, weight_second, weight_third) = (
                first_edge * inverse_area,
                second_edge * inverse_area,
                third_edge * inverse_area,
            );
            first_edge += first_edge_step;
            second_edge += second_edge_step;
            third_edge += third_edge_step;
            if pixel_depth >= *stored_depth {
                continue;
            }
            if writes_depth {
                *stored_depth = pixel_depth;
            }
            written_pixels += 1;

            // Blend the texture and the material's tint, then the light, into
            // one pixel. Texture coordinates are interpolated
            // perspective-correctly: the weights mix `u / w`, `v / w` and
            // `1 / w`, and the division puts the perspective back.
            let inverse_w = interpolate(
                weight_first,
                weight_second,
                weight_third,
                first.inverse_w,
                second.inverse_w,
                third.inverse_w,
            );
            let texel = match texture {
                Some(texture) if inverse_w != 0.0 => {
                    let u = interpolate(
                        weight_first,
                        weight_second,
                        weight_third,
                        first.u_over_w,
                        second.u_over_w,
                        third.u_over_w,
                    ) / inverse_w;
                    let v = interpolate(
                        weight_first,
                        weight_second,
                        weight_third,
                        first.v_over_w,
                        second.v_over_w,
                        third.v_over_w,
                    ) / inverse_w;
                    if bilinear {
                        texture.sample_bilinear(u, v, mip_level)
                    } else {
                        texture.sample_nearest(u, v)
                    }
                }
                _ => [1.0, 1.0, 1.0],
            };
            *pixel = byte_order.to_stored(pack_rgb565_linear(
                texel[0] * base_colour[0] * shade[0],
                texel[1] * base_colour[1] * shade[1],
                texel[2] * base_colour[2] * shade[2],
            ));
        }
        written_pixels
    }
}

// =============================================================================
// Geometry
// =============================================================================

/// The mip level a triangle samples: how many texels of `texture` one screen
/// pixel covers, given as a power of two.
///
/// `screen` are the triangle's corners on the display and `area` is its area in
/// pixels; their UVs say which part of the texture it spans. A triangle that
/// covers one texel per pixel reads level 0, and one that covers four reads
/// level 1. A triangle that magnifies the texture also reads level 0, because
/// the base level is the sharpest there is.
fn mip_level_of(screen: [ScreenVertex; 3], area: f32, texture: &CachedTexture) -> u32 {
    if !area.is_finite() || area <= 0.0 {
        return 0;
    }
    // A corner's perspective-correct texture coordinate is its `u / w` back
    // through `1 / w`, which is what the pixel loop interpolates.
    let uv = |corner: &ScreenVertex| {
        if corner.inverse_w == 0.0 {
            [0.0, 0.0]
        } else {
            [
                corner.u_over_w / corner.inverse_w,
                corner.v_over_w / corner.inverse_w,
            ]
        }
    };
    let [first, second, third] = screen.map(|corner| uv(&corner));
    let uv_area = ((second[0] - first[0]) * (third[1] - first[1])
        - (second[1] - first[1]) * (third[0] - first[0]))
        .abs();
    // Texels the triangle spans, over the pixels it covers. The square root of
    // that ratio is how many texels one pixel holds, and rounding its base-2
    // logarithm down gives the level whose texels are about the size of a pixel.
    let texels_per_pixel_squared =
        uv_area * (texture.width() as f32 * texture.height() as f32) / area;
    if !texels_per_pixel_squared.is_finite() || texels_per_pixel_squared <= 1.0 {
        return 0;
    }
    let level = texels_per_pixel_squared.log2() / 2.0;
    (level.floor().max(0.0) as u32).min(texture.levels() as u32 - 1)
}

/// The three corners of the triangle a fullscreen pass draws.
///
/// The projection clips what reaches outside the picture, and the texture
/// coordinates run from `(0, 0)` at the top-left corner to `(1, 1)` at the
/// bottom-right one, so a shader samples the picture it reads over exactly the
/// pixels it writes.
fn fullscreen_corners() -> [shaded::Placed; 3] {
    let corner = |clip: [f32; 4], u: f32, v: f32| shaded::Placed {
        clip,
        varyings: shaded::Varyings {
            world_position: Vec3::new(0.0, 0.0, 0.0),
            tangent_space_position: Vec3::new(0.0, 0.0, 0.0),
            texture_coords: Vec2::new(u, v),
            tangent: Vec3::new(1.0, 0.0, 0.0),
            bitangent: Vec3::new(0.0, 1.0, 0.0),
            normal: Vec3::new(0.0, 0.0, 1.0),
        },
    };
    [
        corner([-1.0, 1.0, 0.0, 1.0], 0.0, 0.0),
        corner([3.0, 1.0, 0.0, 1.0], 2.0, 0.0),
        corner([-1.0, -3.0, 0.0, 1.0], 0.0, 2.0),
    ]
}

/// Turns an instance's transform into the world position of one of its
/// vertices.
///
/// The model matrix's rows are what the shared instance code builds, so this
/// uses the same transform the GPU rendering chain's vertex shader applies.
#[inline]
fn world_position(model_matrix_rows: &[[f32; 4]; 3], position: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|row| {
        model_matrix_rows[row][0] * position[0]
            + model_matrix_rows[row][1] * position[1]
            + model_matrix_rows[row][2] * position[2]
            + model_matrix_rows[row][3]
    })
}

/// Applies the view-projection matrix to a world position.
#[inline]
fn clip_position(view_projection: &Matrix4f, position: [f32; 3]) -> [f32; 4] {
    (*view_projection * glam::Vec4::new(position[0], position[1], position[2], 1.0)).to_array()
}

/// The direction a triangle faces, from its three world positions.
///
/// A triangle with no area has no direction; it is dropped by the pixel loop
/// anyway, so the face takes only the ambient term.
fn face_normal(world_corners: [[f32; 3]; 3]) -> Option<glam::Vec3> {
    let [first, second, third] = world_corners.map(glam::Vec3::from_array);
    let normal = (second - first).cross(third - first);
    (normal.length_squared() > f32::EPSILON).then(|| normal.normalize())
}

/// Shades a triangle with the scene's declared lights.
///
/// The normal is turned toward the camera first, so the visible side is the one
/// lit and a mesh whose winding points inward still draws lit. Every
/// directional light the scene declares adds its Lambert term, and the ambient
/// term is added once. A scene that declares no light leaves the face black.
fn shade_face(
    world_corners: [[f32; 3]; 3],
    camera_position: [f32; 3],
    lights: &LightBlock,
) -> [f32; 3] {
    let ambient = [lights.ambient[0], lights.ambient[1], lights.ambient[2]];
    let Some(mut normal) = face_normal(world_corners) else {
        return ambient;
    };
    let centre = (glam::Vec3::from_array(world_corners[0])
        + glam::Vec3::from_array(world_corners[1])
        + glam::Vec3::from_array(world_corners[2]))
        / 3.0;
    if normal.dot(glam::Vec3::from_array(camera_position) - centre) < 0.0 {
        normal = -normal;
    }
    let mut shade = ambient;
    for light in &lights.directional[..lights.directional_count()] {
        let lambert =
            normal.dot(glam::Vec3::from_array(light.direction)).max(0.0) * light.intensity;
        for channel in 0..3 {
            shade[channel] += light.colour[channel] * lambert;
        }
    }
    shade
}

/// Clips a triangle at the camera's near side.
///
/// Returns how many corners the clipped polygon has, and the corners
/// themselves. A triangle fully in front keeps its three corners unchanged; one
/// that crosses the plane gains one; one fully behind the camera has none.
/// The corners live in a fixed array, so the clip allocates nothing.
fn clip_triangle_to_near(vertices: [ClipVertex; 3]) -> (usize, [ClipVertex; 4]) {
    let mut clipped_corners = [vertices[0]; 4];
    let mut corner_count = 0;
    for index in 0..3 {
        let current = vertices[index];
        let next = vertices[(index + 1) % 3];
        let current_inside = current.clip[3] >= NEAR_CLIP_DEPTH;
        let next_inside = next.clip[3] >= NEAR_CLIP_DEPTH;
        if current_inside {
            clipped_corners[corner_count] = current;
            corner_count += 1;
        }
        if current_inside != next_inside {
            let crossing = (NEAR_CLIP_DEPTH - current.clip[3]) / (next.clip[3] - current.clip[3]);
            clipped_corners[corner_count] = ClipVertex {
                clip: std::array::from_fn(|component| {
                    current.clip[component]
                        + (next.clip[component] - current.clip[component]) * crossing
                }),
                uv: std::array::from_fn(|component| {
                    current.uv[component] + (next.uv[component] - current.uv[component]) * crossing
                }),
            };
            // The crossing lies on the plane by construction; rounding can put
            // its `w` a hair below the plane, so it is written exactly.
            clipped_corners[corner_count].clip[3] = NEAR_CLIP_DEPTH;
            corner_count += 1;
        }
    }
    (corner_count, clipped_corners)
}

/// Twice the signed area of the triangle the three corners form.
#[inline]
fn edge_function(first: ScreenVertex, second: ScreenVertex, third: ScreenVertex) -> f32 {
    edge_function_of(first, second, third.x, third.y)
}

/// Twice the signed area of the triangle `from`, `to` and the point
/// `(x, y)`.
///
/// This is the one edge test the rasterizer uses: the triangle's own area is
/// this function at the third corner, and each corner weight is the same
/// function at the pixel, divided by that area.
#[inline]
fn edge_function_of(from: ScreenVertex, to: ScreenVertex, x: f32, y: f32) -> f32 {
    (to.x - from.x) * (y - from.y) - (to.y - from.y) * (x - from.x)
}

/// The half-open `x` range in `first_x..last_x` where all three edge functions
/// of one row are at or above zero, or `None` when the row lies outside the
/// triangle.
///
/// Each edge is given as its value at `first_x` and the constant it adds per
/// pixel, so an edge that rises with `x` rules out a stretch on the left and one
/// that falls rules out a stretch on the right; the three of them leave one
/// span, because a triangle is convex.
///
/// The span is exact: the caller fills every pixel in it without testing the
/// edges again. Where an edge crosses the row comes from one float division, so
/// a pixel centre within rounding distance of an edge - a few millionths of a
/// pixel - can fall on either side of it. A per-pixel `>= 0` test on stepped
/// edge values has the same tolerance, and for the same reason.
fn row_span(first_x: u32, last_x: u32, edges: [(f32, f32); 3]) -> Option<(u32, u32)> {
    let range_start = i64::from(first_x);
    let range_end = i64::from(last_x);
    let mut start = range_start;
    let mut end = range_end;
    for (edge_value, edge_step) in edges {
        if edge_step == 0.0 {
            // A constant edge either rules the whole row out or says nothing.
            if edge_value < 0.0 {
                return None;
            }
            continue;
        }
        let crossing = -edge_value / edge_step;
        if !crossing.is_finite() {
            // A step too small to divide by: across one row the edge is as good
            // as constant, so its value at the first pixel decides. A NaN fails
            // the test and rules the row out.
            if edge_value >= 0.0 {
                continue;
            }
            return None;
        }
        if edge_step > 0.0 {
            start = start.max(range_start.saturating_add(crossing.ceil() as i64));
        } else {
            // At or before the crossing, and the range is half-open.
            end = end.min(
                range_start
                    .saturating_add(crossing.floor() as i64)
                    .saturating_add(1),
            );
        }
    }
    let start = start.clamp(range_start, range_end) as u32;
    let end = end.clamp(range_start, range_end) as u32;
    (start < end).then_some((start, end))
}

/// The three corners ordered from the top of the display down.
///
/// Corners at the same height keep their order; the edge between them is
/// level, crosses no row's centres and is never walked.
#[inline]
fn corners_from_top(corners: [ScreenVertex; 3]) -> [ScreenVertex; 3] {
    let mut sorted = corners;
    if sorted[1].y < sorted[0].y {
        sorted.swap(0, 1);
    }
    if sorted[2].y < sorted[1].y {
        sorted.swap(1, 2);
    }
    if sorted[1].y < sorted[0].y {
        sorted.swap(0, 1);
    }
    sorted
}

/// The first row whose pixel centre lies at or below `y`, kept inside the
/// box's rows.
///
/// A triangle walks the rows from its top corner's row up to, not including,
/// its bottom corner's, so a centre on a level edge two triangles share belongs
/// to the lower one. The box only ever clips at the viewport and the
/// framebuffer, never inside a triangle, so every triangle that shares a
/// corner agrees on its row.
#[inline]
fn first_row_at_or_below(y: f32, pixel_box: PixelBox) -> u32 {
    (y - 0.5)
        .ceil()
        .max(pixel_box.first_y as f32)
        .min(pixel_box.last_y as f32) as u32
}

/// The first pixel whose centre lies at or right of the fixed-point position
/// `x`: the ceiling of `x - 0.5`, worked out with an integer shift.
#[inline]
fn first_pixel_at_or_right_of(x: i64) -> i64 {
    x.saturating_add(POSITION_HALF - 1) >> POSITION_FRACTION_BITS
}

/// Converts a display position, or a change of one, to the walked edges' fixed
/// point. The cast saturates, so a corner projected absurdly far off the display
/// pins at the limit instead of wrapping.
#[inline]
fn position_to_fixed(position: f32) -> i64 {
    (position * POSITION_ONE as f32) as i64
}

/// Converts a normalised depth, or a change of one, to the pixel loop's fixed
/// point.
///
/// The cast saturates, so a plane steep enough to leave the `i64` range - a
/// triangle seen almost edge-on - pins at the limit instead of wrapping, and
/// [`span_depth`] clamps what reaches a pixel.
#[inline]
fn depth_to_fixed(depth: f32) -> i64 {
    (depth * DEPTH_FIXED_AT_FAR_PLANE as f32) as i64
}

/// The fixed-point depth at a span's first pixel, and the step from one pixel
/// to the next.
///
/// `row_depth` is the plane's depth at the row's first pixel, `offset` how many
/// pixels the span starts after it, and `length` how many it holds (at least
/// one). Inside a triangle the plane stays between the near and far planes, but
/// rounding can carry its ends a hair outside them. So both ends are clamped
/// into the depth buffer's range and the step is the one that joins them: the
/// pixel loop then never leaves that range, needs no clamp of its own, and
/// cannot overflow its `i32`.
#[inline]
fn span_depth(row_depth: i64, depth_step_per_pixel: i64, offset: u32, length: u32) -> (i32, i32) {
    let first = row_depth.saturating_add(depth_step_per_pixel.saturating_mul(i64::from(offset)));
    let last = first.saturating_add(depth_step_per_pixel.saturating_mul(i64::from(length - 1)));
    // Both ends are in `0..=DEPTH_FIXED_AT_FAR_PLANE`, which an `i32` holds,
    // and so does their difference.
    let first = first.clamp(0, DEPTH_FIXED_AT_FAR_PLANE) as i32;
    let last = last.clamp(0, DEPTH_FIXED_AT_FAR_PLANE) as i32;
    let step = if length > 1 {
        (last - first) / (length - 1) as i32
    } else {
        0
    };
    (first, step)
}

/// Mixes three corner values with the weights the pixel loop computed.
#[inline]
fn interpolate(
    first_weight: f32,
    second_weight: f32,
    third_weight: f32,
    first_value: f32,
    second_value: f32,
    third_value: f32,
) -> f32 {
    first_weight * first_value + second_weight * second_value + third_weight * third_value
}

/// The smallest of three screen coordinates.
#[inline]
fn triangle_min(a: f32, b: f32, c: f32) -> f32 {
    a.min(b).min(c)
}

/// The largest of three screen coordinates.
#[inline]
fn triangle_max(a: f32, b: f32, c: f32) -> f32 {
    a.max(b).max(c)
}

/// The asset handle the frame's key was built from.
///
/// A frame carries asset keys rather than handles, because it crosses the
/// artifact boundary; the key packs the handle's index and generation, so the
/// handle is rebuilt here.
pub(crate) fn handle_from_key<T: Asset>(key: AssetKey) -> Handle<T> {
    Handle::from_raw(key.0 as u32, (key.0 >> 32) as u32)
}

/// The material's value for `slot`, packed the way a shader reads a parameter:
/// a colour in the first three channels and a number in the first.
fn slot_quad(material: &Material, slot: &str) -> [f32; 4] {
    use pill_renderer_api::frame::MaterialParameter;
    match materials::parameter(material, slot) {
        Some(MaterialParameter::Color(colour)) => [colour[0], colour[1], colour[2], 0.0],
        Some(MaterialParameter::Scalar(value)) => [*value, 0.0, 0.0, 0.0],
        Some(MaterialParameter::Bool(value)) => [f32::from(u8::from(*value)), 0.0, 0.0, 0.0],
        None => [0.0; 4],
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    use crate::framebuffer::unpack_rgb565;

    /// Both ways of finding a triangle's rows, each with the name an assertion
    /// reports it by.
    const ROW_SETUPS: [(bool, &str); 2] = [(true, "edge walking"), (false, "edge functions")];

    /// How far the point `(x, y)` is from the nearest side of the closed
    /// polygon `corners`, measured in f64.
    fn distance_to_outline(corners: &[(f32, f32)], x: f64, y: f64) -> f64 {
        (0..corners.len())
            .map(|index| {
                let (from_x, from_y) = corners[index];
                let (to_x, to_y) = corners[(index + 1) % corners.len()];
                let (from_x, from_y, to_x, to_y) =
                    (from_x as f64, from_y as f64, to_x as f64, to_y as f64);
                let length = (to_x - from_x).hypot(to_y - from_y);
                (((to_x - from_x) * (y - from_y) - (to_y - from_y) * (x - from_x)) / length).abs()
            })
            .fold(f64::INFINITY, f64::min)
    }

    /// A triangle whose winding makes it face the camera: the negative side,
    /// which is what the renderer's projection gives a face wound
    /// counter-clockwise seen from outside.
    fn facing_the_camera() -> [ScreenVertex; 3] {
        corner_triangle([(1.0, 1.0), (3.0, 5.0), (5.0, 1.0)])
    }

    /// The same triangle wound the other way: a face turned away from the
    /// camera.
    fn facing_away() -> [ScreenVertex; 3] {
        corner_triangle([(1.0, 1.0), (5.0, 1.0), (3.0, 5.0)])
    }

    /// Three screen corners, in the order they are given.
    fn corner_triangle(corners: [(f32, f32); 3]) -> [ScreenVertex; 3] {
        corners.map(|(x, y)| ScreenVertex {
            x,
            y,
            depth: 0.5,
            inverse_w: 1.0,
            u_over_w: 0.0,
            v_over_w: 0.0,
        })
    }

    /// A triangle built from these corners, with `(u, v)` at each one.
    fn uv_triangle(corners: [(f32, f32, f32, f32); 3]) -> [ScreenVertex; 3] {
        corners.map(|(x, y, u, v)| ScreenVertex {
            x,
            y,
            depth: 0.5,
            inverse_w: 1.0,
            u_over_w: u,
            v_over_w: v,
        })
    }

    /// A triangle blocks the pixels inside it and leaves the others alone.
    #[test]
    fn a_triangle_fills_only_the_pixels_it_covers() {
        let mut rasterizer = SceneRasterizer::new();
        let mut framebuffer = Framebuffer::new(8, 8);
        let viewport = RenderViewport::full(8, 8);

        let drew = rasterizer.rasterize(
            &mut framebuffer,
            viewport,
            facing_the_camera(),
            [1.0; 3],
            [1.0; 3],
            None,
            CullMode::Back,
            true,
        );

        assert!(drew);
        // Inside: the middle of the triangle's covered area.
        assert_eq!(framebuffer.pixel(3, 2), Some(0xFFFF));
        // Outside: beside it, and above it.
        assert_eq!(framebuffer.pixel(0, 0), Some(0x0000));
        assert_eq!(framebuffer.pixel(7, 7), Some(0x0000));
    }

    /// A face turned away is skipped before the pixel loop, unless its material
    /// draws both sides - in which case the loop gives it the other winding and
    /// draws it.
    #[test]
    fn a_triangle_turned_away_is_culled_unless_the_material_draws_both_sides() {
        let mut culled = SceneRasterizer::new();
        let mut framebuffer = Framebuffer::new(8, 8);
        let drew = culled.rasterize(
            &mut framebuffer,
            RenderViewport::full(8, 8),
            facing_away(),
            [1.0; 3],
            [1.0; 3],
            None,
            CullMode::Back,
            true,
        );

        assert!(!drew, "a face turned away draws nothing");
        assert_eq!(framebuffer.pixel(3, 2), Some(0x0000));
        assert_eq!(
            culled.stats(),
            RasterStats::default(),
            "a culled triangle never reaches the pixel loop, so it costs no counters"
        );

        let mut double_sided = SceneRasterizer::new();
        let drew = double_sided.rasterize(
            &mut framebuffer,
            RenderViewport::full(8, 8),
            facing_away(),
            [1.0; 3],
            [1.0; 3],
            None,
            CullMode::None,
            true,
        );

        assert!(drew, "a material that draws both sides keeps the triangle");
        assert_eq!(framebuffer.pixel(3, 2), Some(0xFFFF));
    }

    /// A pass that culls the faces the camera sees draws the ones turned away
    /// from it instead, which is how the inside of a shape is drawn.
    #[test]
    fn a_pass_that_culls_front_faces_draws_the_one_turned_away() {
        let mut rasterizer = SceneRasterizer::new();
        let mut framebuffer = Framebuffer::new(8, 8);

        let facing_camera = rasterizer.rasterize(
            &mut framebuffer,
            RenderViewport::full(8, 8),
            facing_the_camera(),
            [1.0; 3],
            [1.0; 3],
            None,
            CullMode::Front,
            true,
        );
        assert!(!facing_camera, "the face the camera sees was drawn");

        let turned_away = rasterizer.rasterize(
            &mut framebuffer,
            RenderViewport::full(8, 8),
            facing_away(),
            [1.0; 3],
            [1.0; 3],
            None,
            CullMode::Front,
            true,
        );
        assert!(turned_away, "the face turned away was culled");
        assert_eq!(framebuffer.pixel(3, 2), Some(0xFFFF));
    }

    /// A pass that reads depth without writing it still draws, and leaves the
    /// buffer as it found it, so what comes after it is not hidden by it.
    #[test]
    fn a_pass_that_does_not_write_depth_leaves_the_buffer_alone() {
        let mut rasterizer = SceneRasterizer::new();
        let mut framebuffer = Framebuffer::new(8, 8);

        let drew = rasterizer.rasterize(
            &mut framebuffer,
            RenderViewport::full(8, 8),
            facing_the_camera(),
            [1.0; 3],
            [1.0; 3],
            None,
            CullMode::Back,
            false,
        );

        assert!(drew, "the colours were not written");
        assert_eq!(framebuffer.pixel(3, 2), Some(0xFFFF));
        assert!(
            rasterizer
                .depth()
                .iter()
                .all(|depth| *depth == DEPTH_AT_FAR_PLANE),
            "a pass that does not write depth changed the buffer"
        );
    }

    /// The counters say what the loop looked at and what it wrote, so the
    /// renderer can report how much of the pixel loop's work reached the display.
    #[test]
    fn the_stats_count_the_pixels_the_loop_visited_covered_and_wrote() {
        for (walks_edges, setup) in ROW_SETUPS {
            let mut rasterizer = SceneRasterizer::with_row_setup(walks_edges);
            let mut framebuffer = Framebuffer::new(8, 8);

            rasterizer.rasterize(
                &mut framebuffer,
                RenderViewport::full(8, 8),
                facing_the_camera(),
                [1.0; 3],
                [1.0; 3],
                None,
                CullMode::Back,
                true,
            );

            let stats = rasterizer.stats();
            assert_eq!(stats.triangles, 1, "{setup}");
            // The triangle spans x 1..5 and y 1..5, so its bounding box holds
            // 16 pixels. Its pixel centres fill 4 on the first row, 2 on each
            // of the next two and none on the last, where the apex lies between
            // centres. The spans are exact, so those 8 are all the loop visits.
            assert_eq!(stats.pixels_visited, 8, "{setup}");
            assert_eq!(stats.pixels_covered, stats.pixels_visited, "{setup}");
            // Nothing overlaps it, so every pixel inside the triangle was
            // written, and no pixel outside it was.
            assert_eq!(stats.pixels_written, stats.pixels_covered, "{setup}");
            let drawn = framebuffer
                .pixels()
                .iter()
                .filter(|pixel| **pixel == 0xFFFF)
                .count() as u32;
            assert_eq!(stats.pixels_written, drawn, "{setup}");
        }
    }

    /// A pass that draws nothing counts nothing, whatever it was handed.
    #[test]
    fn the_stats_are_empty_for_a_pass_that_draws_nothing() {
        let mut rasterizer = SceneRasterizer::new();
        let mut framebuffer = Framebuffer::new(8, 8);

        rasterizer.rasterize(
            &mut framebuffer,
            RenderViewport::new(20, 20, 8, 8),
            facing_the_camera(),
            [1.0; 3],
            [1.0; 3],
            None,
            CullMode::Back,
            true,
        );

        assert_eq!(rasterizer.stats(), RasterStats::default());
    }

    /// A triangle that is not in the viewport draws nothing, whatever its
    /// size.
    #[test]
    fn a_viewport_outside_the_frame_draws_nothing() {
        let mut rasterizer = SceneRasterizer::new();
        let mut framebuffer = Framebuffer::new(8, 8);

        let drew = rasterizer.rasterize(
            &mut framebuffer,
            RenderViewport::new(20, 20, 8, 8),
            facing_the_camera(),
            [1.0; 3],
            [1.0; 3],
            None,
            CullMode::Back,
            true,
        );

        assert!(!drew);
        assert_eq!(framebuffer.pixel(3, 2), Some(0x0000));
    }

    /// A row is walked as exactly the span it covers, not as its whole bounding
    /// box.
    ///
    /// The triangle here is half of a square, so its bounding box holds about
    /// twice the pixels it covers; the counters show that the loop visited the
    /// triangle's pixels and nothing else.
    #[test]
    fn the_span_loop_visits_only_what_it_covers() {
        let corner = |x: f32, y: f32| ScreenVertex {
            x,
            y,
            depth: 0.5,
            inverse_w: 1.0,
            u_over_w: 0.0,
            v_over_w: 0.0,
        };
        // The corners go round so the face turns towards the camera; the
        // counters below would be zero for a face culled before the loop.
        let triangle = [corner(1.0, 1.0), corner(31.0, 31.0), corner(31.0, 1.0)];
        for (walks_edges, setup) in ROW_SETUPS {
            let mut rasterizer = SceneRasterizer::with_row_setup(walks_edges);
            let mut framebuffer = Framebuffer::new(32, 32);

            rasterizer.rasterize(
                &mut framebuffer,
                RenderViewport::full(32, 32),
                triangle,
                [1.0; 3],
                [1.0; 3],
                None,
                CullMode::Back,
                true,
            );

            let stats = rasterizer.stats();
            // Row `y` (1 to 30) covers the centres from the diagonal at `x = y`
            // to the right edge at 31: `31 - y` pixels, 465 over the triangle.
            // The centres on the diagonal lie exactly on its left edge, which
            // both ways of finding rows count as inside.
            assert_eq!(stats.pixels_covered, 465, "{setup}");
            assert_eq!(
                stats.pixels_visited, stats.pixels_covered,
                "{setup}: an exact span visits nothing it does not cover"
            );
            assert_eq!(stats.pixels_written, stats.pixels_covered, "{setup}");
        }
    }

    /// Two triangles that share an edge fill the shape they make with no gap
    /// along that edge.
    ///
    /// The quad's corners sit off the pixel grid, so the shared diagonal
    /// crosses rows at fractional positions and each triangle rounds its own
    /// crossing. Every pixel centre clearly inside the quad must be drawn and
    /// every one clearly outside must not; centres within a hair of the quad's
    /// outline may go either way. Edge walking also draws no pixel twice.
    #[test]
    fn two_triangles_sharing_an_edge_leave_no_gap() {
        let corners = [(0.3, 0.7), (15.6, 2.1), (14.2, 15.9), (1.1, 13.4)];
        for (walks_edges, setup) in ROW_SETUPS {
            let mut rasterizer = SceneRasterizer::with_row_setup(walks_edges);
            let mut framebuffer = Framebuffer::new(16, 16);
            let viewport = RenderViewport::full(16, 16);
            for triangle in [
                [corners[0], corners[1], corners[2]],
                [corners[0], corners[2], corners[3]],
            ] {
                rasterizer.rasterize(
                    &mut framebuffer,
                    viewport,
                    corner_triangle(triangle),
                    [1.0; 3],
                    [1.0; 3],
                    None,
                    CullMode::None,
                    true,
                );
            }
            // The pass's counters add up over its triangles.
            let covered = rasterizer.stats().pixels_covered;

            // The quad's outline, measured in f64, decides what is inside.
            let mut checked_pixel_count = 0;
            for y in 0..16 {
                for x in 0..16 {
                    let (centre_x, centre_y) = (x as f64 + 0.5, y as f64 + 0.5);
                    if distance_to_outline(&corners, centre_x, centre_y) < 1e-3 {
                        continue;
                    }
                    let signs: [bool; 4] = std::array::from_fn(|index| {
                        let (from_x, from_y) = corners[index];
                        let (to_x, to_y) = corners[(index + 1) % 4];
                        (to_x as f64 - from_x as f64) * (centre_y - from_y as f64)
                            - (to_y as f64 - from_y as f64) * (centre_x - from_x as f64)
                            > 0.0
                    });
                    let inside = signs.iter().all(|sign| *sign) || signs.iter().all(|sign| !sign);
                    let drawn = framebuffer.pixel(x, y) == Some(0xFFFF);
                    assert_eq!(drawn, inside, "{setup}: pixel ({x}, {y})");
                    checked_pixel_count += 1;
                }
            }
            assert!(
                checked_pixel_count > 200,
                "the test should look at most of the frame"
            );
            if walks_edges {
                let drawn = framebuffer
                    .pixels()
                    .iter()
                    .filter(|pixel| **pixel == 0xFFFF)
                    .count() as u32;
                assert_eq!(covered, drawn, "edge walking covers each pixel once");
            }
        }
    }

    /// A pixel centre exactly on an edge two triangles share belongs to one of
    /// them when edges are walked, and to both when the edge functions decide.
    ///
    /// The square's diagonal runs through sixteen pixel centres. Both ways fill
    /// every pixel of the square once on screen, because the second triangle's
    /// copy of a diagonal pixel fails the depth test at the same depth; the
    /// counters show the work the edge functions do twice.
    #[test]
    fn edge_walking_gives_a_shared_edge_to_one_triangle() {
        let corners = [(0.0, 0.0), (16.0, 0.0), (16.0, 16.0), (0.0, 16.0)];
        for (walks_edges, setup) in ROW_SETUPS {
            let mut rasterizer = SceneRasterizer::with_row_setup(walks_edges);
            let mut framebuffer = Framebuffer::new(16, 16);
            for triangle in [
                [corners[0], corners[1], corners[2]],
                [corners[0], corners[2], corners[3]],
            ] {
                rasterizer.rasterize(
                    &mut framebuffer,
                    RenderViewport::full(16, 16),
                    corner_triangle(triangle),
                    [1.0; 3],
                    [1.0; 3],
                    None,
                    CullMode::None,
                    true,
                );
            }
            // The pass's counters add up over its triangles.
            let RasterStats {
                pixels_covered: covered,
                pixels_written: written,
                ..
            } = rasterizer.stats();

            assert!(
                framebuffer.pixels().iter().all(|pixel| *pixel == 0xFFFF),
                "{setup}: the square is filled"
            );
            assert_eq!(written, 256, "{setup}");
            let expected_covered = if walks_edges { 256 } else { 256 + 16 };
            assert_eq!(covered, expected_covered, "{setup}");
        }
    }

    /// The level a triangle reads follows how many texels it covers per pixel:
    /// a picture drawn at its own size reads the base level, and the same UVs
    /// over fewer pixels read coarser ones.
    #[test]
    fn a_mip_level_is_selected_from_the_triangles_screen_scale() {
        let mut assets = AssetManager::new();
        let rgba: Vec<u8> = (0..16_u16)
            .flat_map(|texel| {
                let level = texel as u8 * 16;
                [level, 255 - level, 128, 255]
            })
            .collect();
        let texture_handle = assets
            .add_named(
                "four",
                pill_rendering::assets::Texture::from_rgba(
                    "four",
                    pill_rendering::assets::TextureType::Color,
                    rgba,
                    4,
                    4,
                )
                .expect("a 4x4 RGBA texture"),
            )
            .expect("a free name");
        let mut cache = crate::texture_cache::TextureCache::with_settings(None, true);
        let index = cache
            .ensure(&assets, texture_handle)
            .expect("a colour texture");
        let texture = cache.entry(index).expect("the entry just added");
        assert_eq!(texture.levels(), 3, "4x4 halves to 2x2 and then to 1x1");

        // Four screen pixels across the picture: one texel per pixel.
        let at_scale = uv_triangle([
            (0.0, 0.0, 0.0, 0.0),
            (4.0, 0.0, 1.0, 0.0),
            (0.0, 4.0, 0.0, 1.0),
        ]);
        assert_eq!(mip_level_of(at_scale, 8.0, texture), 0);

        // The same picture over two pixels: each pixel holds four texels.
        let quarter_size = uv_triangle([
            (0.0, 0.0, 0.0, 0.0),
            (2.0, 0.0, 1.0, 0.0),
            (0.0, 2.0, 0.0, 1.0),
        ]);
        assert_eq!(mip_level_of(quarter_size, 2.0, texture), 1);

        // And over half a pixel: sixteen texels a pixel, the coarsest level.
        let tiny = uv_triangle([
            (0.0, 0.0, 0.0, 0.0),
            (1.0, 0.0, 1.0, 0.0),
            (0.0, 1.0, 0.0, 1.0),
        ]);
        assert_eq!(mip_level_of(tiny, 0.5, texture), 2);
    }

    /// Edge walking and the edge functions draw the same pixels, inside a
    /// viewport smaller than the frame and for triangles that reach past it;
    /// only a pixel centre within a hair of an edge may differ between them.
    #[test]
    fn both_row_setups_draw_the_same_pixels() {
        let triangles = [
            [(0.3, 0.7), (15.6, 2.1), (14.2, 15.9)],
            [(-5.2, 3.3), (20.7, -4.1), (9.9, 24.6)],
            [(1.1, 1.3), (14.7, 13.9), (14.9, 14.2)],
            [(3.7, 12.2), (12.1, 4.4), (8.3, 14.8)],
            [(7.2, -10.0), (7.9, 30.0), (8.6, 0.5)],
            [(2.0, 9.25), (15.0, 9.75), (4.0, 9.5)],
        ];
        let viewport = RenderViewport::new(2, 3, 11, 10);
        for corners in triangles {
            let draw = |walks_edges: bool| {
                let mut rasterizer = SceneRasterizer::with_row_setup(walks_edges);
                let mut framebuffer = Framebuffer::new(16, 16);
                rasterizer.rasterize(
                    &mut framebuffer,
                    viewport,
                    corner_triangle(corners),
                    [1.0; 3],
                    [1.0; 3],
                    None,
                    CullMode::None,
                    true,
                );
                framebuffer
            };
            let walked = draw(true);
            let evaluated = draw(false);
            for y in 0..16 {
                for x in 0..16 {
                    let in_viewport = (2..13).contains(&x) && (3..13).contains(&y);
                    if !in_viewport {
                        assert_eq!(walked.pixel(x, y), Some(0), "{corners:?}: ({x}, {y})");
                        assert_eq!(evaluated.pixel(x, y), Some(0), "{corners:?}: ({x}, {y})");
                        continue;
                    }
                    if distance_to_outline(&corners, x as f64 + 0.5, y as f64 + 0.5) < 1e-3 {
                        continue;
                    }
                    assert_eq!(
                        walked.pixel(x, y),
                        evaluated.pixel(x, y),
                        "{corners:?}: pixel ({x}, {y})"
                    );
                }
            }
        }
    }

    /// The depth the loop steps along a span is the depth the corners' plane
    /// gives each pixel centre, to within one depth buffer step.
    #[test]
    fn the_stepped_depth_follows_the_triangles_plane() {
        // Depth rises from 0 on the left edge to 1 at the right corner, so the
        // plane is `x / 32`.
        let corner = |x: f32, y: f32, depth: f32| ScreenVertex {
            x,
            y,
            depth,
            inverse_w: 1.0,
            u_over_w: 0.0,
            v_over_w: 0.0,
        };
        let triangle = [
            corner(0.0, 0.0, 0.0),
            corner(32.0, 0.0, 1.0),
            corner(0.0, 32.0, 0.0),
        ];
        for (walks_edges, setup) in ROW_SETUPS {
            let mut rasterizer = SceneRasterizer::with_row_setup(walks_edges);
            let mut framebuffer = Framebuffer::new(32, 32);

            rasterizer.rasterize(
                &mut framebuffer,
                RenderViewport::full(32, 32),
                triangle,
                [1.0; 3],
                [1.0; 3],
                None,
                CullMode::None,
                true,
            );

            let mut checked_pixel_count = 0;
            for y in 0..32u32 {
                for x in 0..32u32 {
                    if framebuffer.pixel(x, y) != Some(0xFFFF) {
                        continue;
                    }
                    let expected = ((x as f64 + 0.5) / 32.0 * f64::from(DEPTH_AT_FAR_PLANE)) as i64;
                    let stored = i64::from(rasterizer.depth()[(y * 32 + x) as usize]);
                    assert!(
                        (stored - expected).abs() <= 1,
                        "{setup}: pixel ({x}, {y}): stored depth {stored}, plane {expected}"
                    );
                    checked_pixel_count += 1;
                }
            }
            assert_eq!(
                checked_pixel_count,
                rasterizer.stats().pixels_written,
                "{setup}"
            );
            assert!(checked_pixel_count > 400, "{setup}");
        }
    }

    /// A walked edge's position picks the first pixel whose centre is at or
    /// right of it, on either side of zero.
    #[test]
    fn a_walked_position_rounds_to_the_first_centre_at_or_right_of_it() {
        for (position, first_pixel) in [
            (1.25, 1),
            (1.5, 1),
            (1.5001, 2),
            (2.0, 2),
            (0.0, 0),
            (-0.3, 0),
            (-0.6, -1),
        ] {
            assert_eq!(
                first_pixel_at_or_right_of(position_to_fixed(position)),
                first_pixel,
                "position {position}"
            );
        }
    }

    /// An edge is placed on a row's pixel centres from its own corners, and
    /// one step later sits where the next row's centres meet it.
    #[test]
    fn a_walked_edge_moves_by_its_slope_from_row_to_row() {
        let corner = |x: f32, y: f32| ScreenVertex {
            x,
            y,
            depth: 0.5,
            inverse_w: 1.0,
            u_over_w: 0.0,
            v_over_w: 0.0,
        };
        // Two pixels right for every row down, starting at (1, 0.5).
        let mut edge = WalkedEdge::starting_at(corner(1.0, 0.5), corner(9.0, 4.5), 2);
        assert_eq!(edge.x, position_to_fixed(1.0 + 2.0 * 2.0));
        edge.advance();
        assert_eq!(edge.x, position_to_fixed(1.0 + 2.0 * 3.0));

        // An edge too flat to divide by stays upright at its top corner.
        let flat = WalkedEdge::starting_at(corner(3.0, 2.0), corner(9.0, 2.0 + 1e-40), 1);
        assert_eq!((flat.x, flat.step), (position_to_fixed(3.0), 0));
    }

    /// An edge whose step is too small to divide by decides the row from its
    /// value alone: inside keeps the whole row, outside rules it out.
    #[test]
    fn a_nearly_constant_edge_decides_the_row_from_its_value() {
        let tiny_step = f32::MIN_POSITIVE / 1024.0;
        let inside_edge = (1.0, 0.0);
        assert_eq!(
            row_span(0, 10, [(1.0, tiny_step), inside_edge, inside_edge]),
            Some((0, 10))
        );
        assert_eq!(
            row_span(0, 10, [(-1.0, tiny_step), inside_edge, inside_edge]),
            None
        );
        assert_eq!(
            row_span(0, 10, [(f32::NAN, 1.0), inside_edge, inside_edge]),
            None
        );
    }

    /// A span's depth never leaves the depth buffer's range, however steep the
    /// plane, so the pixel loop's integer cannot overflow.
    #[test]
    fn a_span_depth_stays_inside_the_depth_range() {
        for (row_depth, step, offset, length) in [
            (0, 0, 0, 1),
            (-5_000, 100, 0, 10),
            (DEPTH_FIXED_AT_FAR_PLANE + 9, 1, 3, 4),
            (i64::MAX, i64::MAX, 200, 240),
            (i64::MIN, i64::MIN, 200, 240),
            (DEPTH_FIXED_AT_FAR_PLANE / 2, -i64::MAX, 0, 240),
        ] {
            let (first, step_per_pixel) = span_depth(row_depth, step, offset, length);
            let mut depth = i64::from(first);
            for _ in 0..length {
                assert!(
                    (0..=DEPTH_FIXED_AT_FAR_PLANE).contains(&depth),
                    "depth {depth} left the range for {row_depth}, {step}, {offset}, {length}"
                );
                depth += i64::from(step_per_pixel);
            }
        }
    }

    /// The nearer of two triangles keeps its pixels, whichever is drawn last.
    #[test]
    fn the_depth_buffer_keeps_the_nearer_triangle() {
        for near_first in [true, false] {
            let mut rasterizer = SceneRasterizer::new();
            let mut framebuffer = Framebuffer::new(8, 8);
            let viewport = RenderViewport::full(8, 8);
            let mut near = facing_the_camera();
            let mut far = facing_the_camera();
            for corner in near.iter_mut() {
                corner.depth = 0.25;
            }
            for corner in far.iter_mut() {
                corner.depth = 0.75;
            }
            let order = if near_first {
                [(near, 1.0), (far, 0.25)]
            } else {
                [(far, 0.25), (near, 1.0)]
            };

            for (triangle, brightness) in order {
                rasterizer.rasterize(
                    &mut framebuffer,
                    viewport,
                    triangle,
                    [brightness; 3],
                    [1.0; 3],
                    None,
                    CullMode::Back,
                    true,
                );
            }

            let (red, _, _) = unpack_rgb565(framebuffer.pixel(3, 2).expect("in bounds"));
            assert!(
                red > 0.75,
                "the near triangle should stay on top (near_first={near_first}, red={red})"
            );
        }
    }

    /// A triangle behind the camera is clipped away instead of wrapping across
    /// the display.
    #[test]
    fn a_triangle_behind_the_camera_is_clipped_away() {
        let behind = [ClipVertex {
            clip: [-1.0, -1.0, 0.0, -1.0],
            uv: [0.0; 2],
        }; 3];
        let (corner_count, _) = clip_triangle_to_near(behind);

        assert_eq!(corner_count, 0);
    }

    /// A triangle crossing the near plane keeps the part in front and gains
    /// the corners the cut adds.
    #[test]
    fn a_triangle_across_the_near_plane_keeps_its_front_part() {
        let vertices = [
            ClipVertex {
                clip: [-1.0, -1.0, 0.0, 2.0],
                uv: [0.0, 0.0],
            },
            ClipVertex {
                clip: [1.0, -1.0, 0.0, 2.0],
                uv: [1.0, 0.0],
            },
            ClipVertex {
                clip: [0.0, 1.0, 0.0, -2.0],
                uv: [0.5, 1.0],
            },
        ];

        let (corner_count, clipped_corners) = clip_triangle_to_near(vertices);

        assert_eq!(corner_count, 4);
        assert!(clipped_corners[..corner_count]
            .iter()
            .all(|corner| corner.clip[3] >= NEAR_CLIP_DEPTH));
    }

    /// A face turned toward the light is brighter than one turned away from it.
    /// The lights a shading test uses: a key light and a small ambient term.
    fn test_lights() -> LightBlock {
        let mut lights = LightBlock::new();
        lights.add_ambient([0.05; 3], 1.0);
        // Toward the light: the direction from the surface to the light.
        let direction = glam::Vec3::new(0.5, 0.6, 1.0).normalize().to_array();
        lights.push_directional(pill_renderer_api::DirectionalLightBlock {
            direction,
            intensity: 3.0,
            colour: [1.0, 0.97, 0.92],
            casts_shadows: 1.0,
        });
        lights
    }

    #[test]
    fn the_key_light_brightens_the_face_it_reaches() {
        let camera = [0.0, 0.0, 3.0];
        let lights = test_lights();
        let toward_light = [[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]];
        // The same triangle in the XZ plane, whose normal points away from the
        // light.
        let sideways = [[-1.0, 0.0, -1.0], [1.0, 0.0, -1.0], [0.0, 0.0, 1.0]];

        let lit = shade_face(toward_light, camera, &lights);
        let dim = shade_face(sideways, camera, &lights);

        let brightness = |shade: [f32; 3]| shade[0] + shade[1] + shade[2];
        assert!(
            brightness(lit) > brightness(dim),
            "lit {lit:?} should be brighter than dim {dim:?}"
        );
        assert!(brightness(dim) > 0.0, "the ambient term still lights it");
    }

    /// A scene is lit only by what it declares: with no light component the
    /// block is empty and every face comes out black, as it does on the GPU.
    #[test]
    fn a_scene_with_no_light_is_black() {
        let camera = [0.0, 0.0, 3.0];
        let face = [[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]];

        assert_eq!(
            shade_face(face, camera, &LightBlock::new()),
            [0.0, 0.0, 0.0]
        );
    }

    /// The ambient term lights a face no directional light reaches, which is
    /// what a scene with only an ambient light looks like.
    #[test]
    fn the_ambient_light_lights_a_face_away_from_every_light() {
        let camera = [0.0, 0.0, 3.0];
        let face = [[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]];
        let mut lights = LightBlock::new();
        lights.add_ambient([0.25, 0.5, 1.0], 0.4);

        assert_eq!(shade_face(face, camera, &lights), [0.1, 0.2, 0.4]);
    }

    /// A face is shaded from the side the camera sees, so a mesh whose winding
    /// points away from the camera draws as brightly as one facing it.
    #[test]
    fn a_face_is_shaded_from_the_side_the_camera_sees() {
        let camera = [0.0, 0.0, 3.0];
        let facing = [[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]];
        let reversed = [facing[0], facing[2], facing[1]];
        let lights = test_lights();

        assert_eq!(
            shade_face(facing, camera, &lights),
            shade_face(reversed, camera, &lights)
        );
    }

    /// A material's slot is packed the way a shader reads it: a colour in the
    /// first three channels and a number in the first.
    #[test]
    fn a_material_slot_is_packed_the_way_a_shader_reads_it() {
        let material = Material::builder("packed")
            .color_parameter("tint", [0.25, 0.5, 0.75])
            .scalar_parameter("roughness", 0.5)
            .build();

        assert_eq!(slot_quad(&material, "tint"), [0.25, 0.5, 0.75, 0.0]);
        assert_eq!(slot_quad(&material, "roughness"), [0.5, 0.0, 0.0, 0.0]);
        assert_eq!(slot_quad(&material, "absent"), [0.0, 0.0, 0.0, 0.0]);
    }
}
