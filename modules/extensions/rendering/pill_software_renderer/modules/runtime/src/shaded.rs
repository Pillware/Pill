//! The tiers finer than flat: a material's generated vertex and fragment
//! stages, run on the processor.
//!
//! # Responsibilities
//!
//! - Place a triangle's three corners with the shader's vertex stage and
//!   interpolate the varyings it produced, perspective-correctly, across the
//!   triangle's pixels ([`draw_triangle`]).
//! - Call the shader's fragment stage once per covered pixel, or once per corner
//!   when the tier interpolates colours instead, and write what it returns
//!   behind the same depth test the flat tier uses.
//! - Build the uniform blocks the generated code reads from the frame's own
//!   data: the camera, the material's tint and the light rig ([`Draw`]).
//!
//! # Design
//!
//! The flat tier shades a triangle once, from its face normal. These tiers shade
//! it with the material's own shader: per pixel, which is what a normal map, a
//! quantised ramp or a specular highlight needs, or per corner with the colours
//! blended across the face, which is what the Gouraud tier did before every GPU
//! shaded per pixel. The work the pixel loop repeats is the same work the flat
//! tier already does for a textured triangle - three edge functions, one
//! reciprocal for the perspective divide, and the interpolation that division
//! corrects - so the cost is the fragment stage's own arithmetic on top of that.
//!
//! A shader that reads derivatives cannot be shaded one pixel at a time: `dpdx`
//! is a difference to the pixel beside it. [`draw_quads`] is that path: it walks
//! the same triangle in 2x2 blocks and hands the fragment a [`QuadPixel`] holding
//! its four pixels' inputs, so every lane of a block is shaded with its
//! neighbours' values available. A lane outside the triangle repeats the
//! neighbour's inputs, which is the "helper" pixel a GPU shades and throws away.
//!
//! The fragment stage is reached through the shader's own generated module, so
//! nothing here names a shader: [`draw_triangle`] takes a [`GeneratedShader`]
//! and hands it to [`shade`], which is the one place that knows which uniforms
//! each generated fragment takes. A shader the translator has not generated code
//! for has no [`GeneratedShader`], and the caller falls back to the flat tier
//! instead of reaching this module.

// External crates
use pill_core::math::Matrix4f;
#[cfg(feature = "interpreter")]
use pill_dev_interpreter::{Globals, Program, Resource, Value};
use pill_renderer_api::lights::LightBlock;
use pill_renderer_api::{CullMode, RenderViewport};
#[cfg(feature = "interpreter")]
use pill_rendering_core::materials;
use pill_shader_generated::{lambert, simple_lit, toon, unlit, GeneratedShader};
use pill_shader_runtime::{
    FragmentInput, GeneratedProjectShader, Lane, Mat4, Quad, Texture2d, Vec2, Vec3, Vec4,
    QUAD_LANES,
};
use pill_software_renderer_profile::ShadingTier;

// Current crate
use crate::framebuffer::{pack_rgb565_linear, Framebuffer};
use crate::rasterizer::{DEPTH_AT_FAR_PLANE, DEPTH_FRACTION_BITS, NEAR_CLIP_DEPTH};
// =============================================================================
// Placed
// =============================================================================

/// One triangle corner in clip space, with the varyings the vertex stage gave
/// it.
///
/// Clipping happens before the perspective divide, so a corner keeps its clip
/// position until the visible part of the triangle is known; [`project`] turns
/// one into a [`Corner`] once it is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Placed {
    /// The position before the perspective divide.
    pub clip: [f32; 4],
    /// What the fragment stage reads, before interpolation.
    pub varyings: Varyings,
}

// =============================================================================
// Varyings
// =============================================================================

/// What the vertex stage hands the fragment stage, one set per corner.
///
/// The four built-in shaders share one vertex stage, so one set of varyings
/// serves all of them; a shader that declared different ones would carry its own
/// type here the way its module already carries its own structs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Varyings {
    /// The corner's position in the world.
    pub world_position: Vec3,
    /// Its position in the tangent space the lighting works in.
    pub tangent_space_position: Vec3,
    /// Its texture coordinate.
    pub texture_coords: Vec2,
    /// The tangent frame's three axes in world space.
    pub tangent: Vec3,
    /// The tangent frame's bitangent.
    pub bitangent: Vec3,
    /// The tangent frame's normal.
    pub normal: Vec3,
}

/// How a corner lands on the panel, which is what the pixel loop interpolates
/// its position and depth from.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Screen {
    /// Horizontal position in panel pixels.
    pub x: f32,
    /// Vertical position in panel pixels, growing down.
    pub y: f32,
    /// Normalised depth: `0.0` at the near plane, `1.0` at the far one.
    pub depth: f32,
    /// `1 / w`, which turns an interpolated attribute back into a
    /// perspective-correct one.
    pub inv_w: f32,
}

/// One triangle corner: where it lands on the panel and what it carries.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Corner {
    /// The projected position and depth.
    pub screen: Screen,
    /// The varyings the fragment stage reads, perspective-corrected per pixel.
    pub varyings: Varyings,
}

// =============================================================================
// Draw
// =============================================================================

/// Everything the fragment stages read besides the varyings.
pub struct Draw<'a> {
    /// Where the camera is, which fog and specular light measure from.
    pub camera_position: Vec3,
    /// The view-projection matrix the vertex stage places corners with.
    pub view_projection: Mat4,
    /// The material's tint, already in linear light.
    pub tint: Vec4,
    /// The material's specularity, which only the simple-lit shader reads.
    pub specularity: f32,
    /// The material the instance draws with, whose own parameters a project's
    /// shader reads by slot name. `None` when the draw has no material.
    pub material: Option<&'a pill_rendering::assets::Material>,
    /// The material's parameter slots as its shader declares them, one
    /// four-wide value each, which is what a generated project shader reads.
    pub slots: &'a [[f32; 4]],
    /// The light rig the frame carries.
    pub lights: &'a LightBlock,
    /// The material's base colour map.
    pub texture: Texture2d<'a>,
    /// The material's normal map, whose texels are numbers rather than colour.
    /// A shader that reads none gets a map pointing straight out.
    pub normal_texture: Texture2d<'a>,
    /// The fog colour, in linear light; the frame gives none today.
    pub fog_colour: Vec3,
    /// How quickly fog thickens with distance; zero draws no fog.
    pub fog_density: f32,
}

// =============================================================================
// Placing
// =============================================================================

/// One mesh corner as the vertex stage takes it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VertexIn {
    /// The corner's position in the mesh.
    pub position: [f32; 3],
    /// Its texture coordinate.
    pub texture_coords: [f32; 2],
    /// Its normal.
    pub normal: [f32; 3],
    /// Its tangent.
    pub tangent: [f32; 3],
    /// Its bitangent.
    pub bitangent: [f32; 3],
}

/// Runs `shader`'s vertex stage on one corner and returns it in clip space.
///
/// `model` is the instance's model matrix as its three rows, which is the form
/// the vertex stage's inputs take.
pub fn place(
    shader: GeneratedShader,
    draw: &Draw<'_>,
    model: &[[f32; 4]; 3],
    corner: &VertexIn,
) -> Placed {
    let (clip, varyings) = place_with(shader, draw, model, corner);
    Placed { clip, varyings }
}

/// Projects a placed corner onto the panel.
pub fn project(placed: Placed, viewport: RenderViewport) -> Corner {
    let clip = placed.clip;
    let inverse_w = 1.0 / clip[3];
    Corner {
        screen: Screen {
            x: viewport.x as f32 + (clip[0] * inverse_w * 0.5 + 0.5) * viewport.width as f32,
            y: viewport.y as f32 + (0.5 - clip[1] * inverse_w * 0.5) * viewport.height as f32,
            depth: (clip[2] * inverse_w).clamp(0.0, 1.0),
            inv_w: inverse_w,
        },
        varyings: placed.varyings,
    }
}

/// Cuts a triangle against the camera's near plane, returning the corners of the
/// polygon to draw and how many of them there are.
///
/// A corner behind the camera has a `w` at or below zero, and dividing by it
/// would put the corner on the wrong side of the panel, so the triangle is cut
/// at the plane and the piece the camera can see is drawn. The varyings are
/// mixed along the cut edge, in clip space, which is where they are linear.
fn clip_to_near(corners: [Placed; 3]) -> (usize, [Placed; 4]) {
    let mut clipped = [corners[0]; 4];
    let mut count = 0;
    for index in 0..3 {
        let current = corners[index];
        let next = corners[(index + 1) % 3];
        let current_inside = current.clip[3] >= NEAR_CLIP_DEPTH;
        let next_inside = next.clip[3] >= NEAR_CLIP_DEPTH;
        if current_inside {
            clipped[count] = current;
            count += 1;
        }
        if current_inside != next_inside {
            let crossing = (NEAR_CLIP_DEPTH - current.clip[3]) / (next.clip[3] - current.clip[3]);
            let mut cut = Placed {
                clip: std::array::from_fn(|component| {
                    current.clip[component]
                        + (next.clip[component] - current.clip[component]) * crossing
                }),
                varyings: mix_varyings(current.varyings, next.varyings, crossing),
            };
            // The crossing lies on the plane by construction; rounding can put
            // its `w` a hair below, so it is written exactly.
            cut.clip[3] = NEAR_CLIP_DEPTH;
            clipped[count] = cut;
            count += 1;
        }
    }
    (count, clipped)
}

/// One varying set mixed towards another, for a corner created on a cut edge.
fn mix_varyings(from: Varyings, to: Varyings, weight: f32) -> Varyings {
    let mix = |start: f32, end: f32| start + (end - start) * weight;
    Varyings {
        world_position: Vec3::new(
            mix(from.world_position.x, to.world_position.x),
            mix(from.world_position.y, to.world_position.y),
            mix(from.world_position.z, to.world_position.z),
        ),
        tangent_space_position: Vec3::new(
            mix(from.tangent_space_position.x, to.tangent_space_position.x),
            mix(from.tangent_space_position.y, to.tangent_space_position.y),
            mix(from.tangent_space_position.z, to.tangent_space_position.z),
        ),
        texture_coords: Vec2::new(
            mix(from.texture_coords.x, to.texture_coords.x),
            mix(from.texture_coords.y, to.texture_coords.y),
        ),
        tangent: Vec3::new(
            mix(from.tangent.x, to.tangent.x),
            mix(from.tangent.y, to.tangent.y),
            mix(from.tangent.z, to.tangent.z),
        ),
        bitangent: Vec3::new(
            mix(from.bitangent.x, to.bitangent.x),
            mix(from.bitangent.y, to.bitangent.y),
            mix(from.bitangent.z, to.bitangent.z),
        ),
        normal: Vec3::new(
            mix(from.normal.x, to.normal.x),
            mix(from.normal.y, to.normal.y),
            mix(from.normal.z, to.normal.z),
        ),
    }
}

/// The clip position and the varyings one corner leaves the vertex stage with.
fn place_with(
    shader: GeneratedShader,
    draw: &Draw<'_>,
    model: &[[f32; 4]; 3],
    corner: &VertexIn,
) -> ([f32; 4], Varyings) {
    let rows = model.map(|row| Vec4::new(row[0], row[1], row[2], row[3]));
    let position = Vec3::new(corner.position[0], corner.position[1], corner.position[2]);
    let texture_coords = Vec2::new(corner.texture_coords[0], corner.texture_coords[1]);
    let normal = Vec3::new(corner.normal[0], corner.normal[1], corner.normal[2]);
    let tangent = Vec3::new(corner.tangent[0], corner.tangent[1], corner.tangent[2]);
    let bitangent = Vec3::new(
        corner.bitangent[0],
        corner.bitangent[1],
        corner.bitangent[2],
    );
    match shader {
        GeneratedShader::Unlit => {
            let out = unlit::vertex(
                &unlit::vertexInput_0 {
                    vertex_position_0: position,
                    vertex_texture_coords_1: texture_coords,
                    vertex_normal_0: normal,
                    vertex_tangent_0: tangent,
                    vertex_bitangent_0: bitangent,
                    model_row_0_0: rows[0],
                    model_row_1_0: rows[1],
                    model_row_2_0: rows[2],
                },
                &camera(draw),
            );
            (
                into_array(out.sv_position_0),
                Varyings {
                    world_position: out.world_position_0,
                    tangent_space_position: out.tangent_space_position_0,
                    texture_coords: out.vertex_texture_coords_0,
                    tangent: out.TBN_tangent_0,
                    bitangent: out.TBN_bitangent_0,
                    normal: out.TBN_normal_0,
                },
            )
        }
        GeneratedShader::Lambert => {
            let out = lambert::vertex(
                &lambert::vertexInput_0 {
                    vertex_position_0: position,
                    vertex_texture_coords_1: texture_coords,
                    vertex_normal_0: normal,
                    vertex_tangent_0: tangent,
                    vertex_bitangent_0: bitangent,
                    model_row_0_0: rows[0],
                    model_row_1_0: rows[1],
                    model_row_2_0: rows[2],
                },
                &camera_lambert(draw),
            );
            (
                into_array(out.sv_position_0),
                Varyings {
                    world_position: out.world_position_0,
                    tangent_space_position: out.tangent_space_position_0,
                    texture_coords: out.vertex_texture_coords_0,
                    tangent: out.TBN_tangent_0,
                    bitangent: out.TBN_bitangent_0,
                    normal: out.TBN_normal_0,
                },
            )
        }
        GeneratedShader::Toon => {
            let out = toon::vertex(
                &toon::vertexInput_0 {
                    vertex_position_0: position,
                    vertex_texture_coords_1: texture_coords,
                    vertex_normal_0: normal,
                    vertex_tangent_0: tangent,
                    vertex_bitangent_0: bitangent,
                    model_row_0_0: rows[0],
                    model_row_1_0: rows[1],
                    model_row_2_0: rows[2],
                },
                &camera_toon(draw),
            );
            (
                into_array(out.sv_position_0),
                Varyings {
                    world_position: out.world_position_0,
                    tangent_space_position: out.tangent_space_position_0,
                    texture_coords: out.vertex_texture_coords_0,
                    tangent: out.TBN_tangent_0,
                    bitangent: out.TBN_bitangent_0,
                    normal: out.TBN_normal_0,
                },
            )
        }
        GeneratedShader::SimpleLit => {
            let out = simple_lit::vertex(
                &simple_lit::vertexInput_0 {
                    vertex_position_0: position,
                    vertex_texture_coords_1: texture_coords,
                    vertex_normal_0: normal,
                    vertex_tangent_0: tangent,
                    vertex_bitangent_0: bitangent,
                    model_row_0_0: rows[0],
                    model_row_1_0: rows[1],
                    model_row_2_0: rows[2],
                },
                &camera_simple_lit(draw),
            );
            (
                into_array(out.sv_position_0),
                Varyings {
                    world_position: out.world_position_0,
                    tangent_space_position: out.tangent_space_position_0,
                    texture_coords: out.vertex_texture_coords_0,
                    tangent: out.TBN_tangent_0,
                    bitangent: out.TBN_bitangent_0,
                    normal: out.TBN_normal_0,
                },
            )
        }
    }
}

/// A vector as the four numbers the projection works in.
#[inline]
fn into_array(vector: Vec4) -> [f32; 4] {
    [vector.x, vector.y, vector.z, vector.w]
}

/// A frame's view-projection matrix in the form the generated camera block
/// holds, which is its columns in order.
pub fn view_projection(matrix: &Matrix4f) -> Mat4 {
    let columns = matrix.to_cols_array();
    Mat4::from_columns([
        Vec4::new(columns[0], columns[1], columns[2], columns[3]),
        Vec4::new(columns[4], columns[5], columns[6], columns[7]),
        Vec4::new(columns[8], columns[9], columns[10], columns[11]),
        Vec4::new(columns[12], columns[13], columns[14], columns[15]),
    ])
}

/// A one-texel white colour texture, which a material with no base colour map
/// samples so the shaders multiply by nothing.
pub fn white_texture() -> Texture2d<'static> {
    const WHITE: [u16; 1] = [u16::MAX];
    Texture2d::new(1, 1, &WHITE)
}

/// A one-texel normal map pointing straight out of the surface, which a
/// material with none samples.
///
/// The shaders turn a normal map's texel into a direction as `2 * texel - 1`, so
/// the texel that means "straight out" is half red, half green and full blue.
pub fn neutral_normal_texture() -> Texture2d<'static> {
    const NEUTRAL: [u16; 1] = [0x7BFF];
    Texture2d::data(1, 1, &NEUTRAL)
}

// =============================================================================
// Drawing
// =============================================================================

/// Draws one triangle through `shader`, returning how many pixels it wrote.
///
/// `corners` are the triangle's corners as the vertex stage placed them. A
/// triangle crossing the camera's near plane is cut first and the piece the
/// camera can see is drawn; one with no area, or one whose side the pass's
/// `cull` drops, writes nothing.
///
/// `depth_write` says whether a pixel that passes the depth test also writes
/// it: a pass that reads depth without writing it draws over what is there
/// without hiding what comes after it.
///
/// `tier` is how often the fragment stage runs: [`ShadingTier::PerPixel`] calls
/// it for every covered pixel, and [`ShadingTier::Gouraud`] calls it once per
/// corner and interpolates the colours it returns. Any other tier reaches here
/// only as the flat loop for a triangle whose corners carry the same inputs,
/// which [`ShadingTier::Flat`] and the finer tiers share.
#[allow(clippy::too_many_arguments)]
pub fn draw_triangle(
    framebuffer: &mut Framebuffer,
    depth: &mut [u16],
    viewport: RenderViewport,
    corners: [Placed; 3],
    cull: CullMode,
    depth_write: bool,
    shading: Shading<'_>,
    tier: ShadingTier,
    draw: &Draw<'_>,
) -> u32 {
    // Step 1: Cut the triangle at the near plane, then draw the visible part as
    // a fan, which is what the flat tier does with its own clipped polygon.
    let (count, clipped) = clip_to_near(corners);
    let mut written = 0;
    for index in 1..count.saturating_sub(1) {
        let triangle = [clipped[0], clipped[index], clipped[index + 1]]
            .map(|placed| project(placed, viewport));
        written += fill(
            framebuffer,
            depth,
            viewport,
            triangle,
            cull,
            depth_write,
            shading,
            tier,
            draw,
        );
    }
    written
}

/// Fills one projected triangle, one pixel at a time.
#[allow(clippy::too_many_arguments)]
fn fill(
    framebuffer: &mut Framebuffer,
    depth: &mut [u16],
    viewport: RenderViewport,
    mut corners: [Corner; 3],
    cull: CullMode,
    depth_write: bool,
    shading: Shading<'_>,
    tier: ShadingTier,
    draw: &Draw<'_>,
) -> u32 {
    // Step 1: One winding, so the three edge tests share a sign, and no pixels
    // for a triangle with no area.
    let mut area = area_of(corners.map(|corner| corner.screen));
    if !area.is_finite() || area == 0.0 {
        return 0;
    }
    if area < 0.0 {
        if cull == CullMode::Front {
            return 0;
        }
        corners.swap(1, 2);
        area = -area;
    } else if cull == CullMode::Back {
        return 0;
    }
    let [first, second, third] = corners;
    let inverse_area = 1.0 / area;

    // Step 2: A triangle whose corners carry the same inputs has one colour, so
    // the flat loop shades it once and the pixels only need the depth test. A
    // shader that reads its own position is exempt: it would give every pixel a
    // different colour whatever the varyings say.
    let flat_colour = (!shading.reads_position()
        && first.varyings == second.varyings
        && second.varyings == third.varyings)
        .then(|| {
            shade(
                shading,
                draw,
                &first.varyings,
                Vec4::new(0.0, 0.0, 0.0, 1.0),
            )
        });
    // The Gouraud tier runs the fragment stage at each corner and blends the
    // three colours it returns. A shader that reads its own position cannot be
    // shaded per corner, so it stays per pixel.
    let corner_colours = (tier == ShadingTier::Gouraud
        && flat_colour.is_none()
        && !shading.reads_position())
    .then(|| {
        corners.map(|corner| {
            let position = Vec4::new(corner.screen.x, corner.screen.y, corner.screen.depth, 1.0);
            shade(shading, draw, &corner.varyings, position)
        })
    });

    // Step 2: The pixel box, clipped to the viewport and the framebuffer.
    let right = (viewport.x + viewport.width).min(framebuffer.width());
    let bottom = (viewport.y + viewport.height).min(framebuffer.height());
    let first_x = triangle_min(first.screen.x, second.screen.x, third.screen.x)
        .floor()
        .max(viewport.x as f32)
        .max(0.0) as u32;
    let last_x = triangle_max(first.screen.x, second.screen.x, third.screen.x)
        .ceil()
        .min(right as f32) as u32;
    let first_y = triangle_min(first.screen.y, second.screen.y, third.screen.y)
        .floor()
        .max(viewport.y as f32)
        .max(0.0) as u32;
    let last_y = triangle_max(first.screen.y, second.screen.y, third.screen.y)
        .ceil()
        .min(bottom as f32) as u32;
    if first_x >= last_x || first_y >= last_y {
        return 0;
    }

    // Step 3: Walk the box, keep the nearer pixel, and shade the ones that pass.
    let byte_order = framebuffer.byte_order();
    let width = framebuffer.width();
    let mut written: u32 = 0;
    for y in first_y..last_y {
        let row_start = y as usize * width as usize;
        let Some(depth_row) =
            depth.get_mut(row_start + first_x as usize..row_start + last_x as usize)
        else {
            continue;
        };
        let Some(pixel_row) = framebuffer.span_mut(y, first_x, last_x) else {
            continue;
        };
        let centre_y = y as f32 + 0.5;
        for (column, (stored_depth, pixel)) in
            depth_row.iter_mut().zip(pixel_row.iter_mut()).enumerate()
        {
            let x = first_x + column as u32;
            let centre_x = x as f32 + 0.5;
            let weights = [
                edge_function_of(second.screen, third.screen, centre_x, centre_y) * inverse_area,
                edge_function_of(third.screen, first.screen, centre_x, centre_y) * inverse_area,
                edge_function_of(first.screen, second.screen, centre_x, centre_y) * inverse_area,
            ];
            if weights[0] < 0.0 || weights[1] < 0.0 || weights[2] < 0.0 {
                continue;
            }
            let pixel_depth = depth_of(weights, [first.screen, second.screen, third.screen]);
            if pixel_depth >= *stored_depth {
                continue;
            }
            if depth_write {
                *stored_depth = pixel_depth;
            }
            written += 1;
            // A uniform triangle writes the one colour its corners share; a
            // Gouraud triangle blends the colours its corners were shaded to;
            // any other interpolates the varyings and shades the pixel.
            let colour = match (flat_colour, corner_colours) {
                (Some(colour), _) => colour,
                (None, Some(colours)) => mix_colours(weights, colours),
                (None, None) => {
                    let varyings = blend(weights, [first, second, third]);
                    let position = Vec4::new(centre_x, centre_y, f32::from(pixel_depth), 1.0);
                    shade(shading, draw, &varyings, position)
                }
            };
            *pixel = byte_order.to_stored(pack_rgb565_linear(colour.x, colour.y, colour.z));
        }
    }
    written
}

// =============================================================================
// Quads
// =============================================================================

/// The 2x2 block a derivative-reading fragment is shaded in.
///
/// A shader that calls `dpdx` or `dpdy` is asking what changed between this pixel
/// and its neighbour, so it cannot be shaded a pixel at a time. This is what such
/// a fragment is handed instead: the four pixels' inputs, the lane it is running
/// for, and the two derivatives it can take of any number an input carries.
#[derive(Clone, Copy)]
pub struct QuadPixel {
    /// Each lane's interpolated inputs. A lane outside the triangle repeats its
    /// neighbour's, which is the helper pixel a GPU shades and discards.
    pub inputs: Quad<Varyings>,
    /// The lane this call is for.
    pub lane: Lane,
    /// The screen position of this lane's pixel, as a fragment that reads its
    /// own position sees it.
    pub position: Vec4,
}

impl QuadPixel {
    /// One number of an input at this lane.
    pub fn input(&self, extract: impl Fn(&Varyings) -> f32) -> f32 {
        extract(self.inputs.value(self.lane))
    }

    /// `dpdx` of one number of an input: how much it changes from one pixel to
    /// the next across the picture.
    pub fn dpdx(&self, extract: impl Fn(&Varyings) -> f32) -> f32 {
        self.inputs
            .map(|varyings, _lane| extract(varyings))
            .dpdx(self.lane)
    }

    /// `dpdy` of one number of an input: how much it changes from one row to the
    /// next down the picture.
    pub fn dpdy(&self, extract: impl Fn(&Varyings) -> f32) -> f32 {
        self.inputs
            .map(|varyings, _lane| extract(varyings))
            .dpdy(self.lane)
    }
}

/// Draws one triangle with `fragment` run over 2x2 quads, returning how many
/// pixels it wrote.
///
/// The fragment runs once for each of a quad's four lanes, so the block costs
/// four calls whatever the triangle covers; only the lanes inside the triangle
/// are written. That is the price of a derivative: the pixel beside an edge pixel
/// has to be shaded for the difference to exist, even though its colour is thrown
/// away.
///
/// This path writes one pixel at a time rather than walking runs, because a quad
/// is the unit of work here and a block straddling a triangle's edge covers
/// pixels on both sides of it. It is used only by a shader that reads
/// derivatives, so the tiers that do not read any keep the span loops.
#[allow(clippy::too_many_arguments)]
pub fn draw_quads<F>(
    framebuffer: &mut Framebuffer,
    depth: &mut [u16],
    viewport: RenderViewport,
    corners: [Placed; 3],
    cull: CullMode,
    depth_write: bool,
    mut fragment: F,
) -> u32
where
    F: FnMut(&QuadPixel) -> Vec4,
{
    // Step 1: Cut the triangle at the near plane, then draw the visible part as
    // a fan, as every other path here does.
    let (count, clipped) = clip_to_near(corners);
    let mut written = 0;
    for index in 1..count.saturating_sub(1) {
        let triangle = [clipped[0], clipped[index], clipped[index + 1]]
            .map(|placed| project(placed, viewport));
        written += fill_quads(
            framebuffer,
            depth,
            viewport,
            triangle,
            cull,
            depth_write,
            &mut fragment,
        );
    }
    written
}

/// Shades one projected triangle in 2x2 blocks.
#[allow(clippy::too_many_arguments)]
fn fill_quads<F>(
    framebuffer: &mut Framebuffer,
    depth: &mut [u16],
    viewport: RenderViewport,
    mut corners: [Corner; 3],
    cull: CullMode,
    depth_write: bool,
    fragment: &mut F,
) -> u32
where
    F: FnMut(&QuadPixel) -> Vec4,
{
    // Step 1: One winding, and no pixels for a triangle with no area.
    let mut area = area_of(corners.map(|corner| corner.screen));
    if !area.is_finite() || area == 0.0 {
        return 0;
    }
    if area < 0.0 {
        if cull == CullMode::Front {
            return 0;
        }
        corners.swap(1, 2);
        area = -area;
    } else if cull == CullMode::Back {
        return 0;
    }
    let [first, second, third] = corners;
    let inverse_area = 1.0 / area;

    // Step 2: The box the triangle covers, clipped to the viewport and the
    // picture. Blocks are aligned to even coordinates, so a quad is the same
    // block whichever triangle reaches it.
    let right = (viewport.x + viewport.width).min(framebuffer.width());
    let bottom = (viewport.y + viewport.height).min(framebuffer.height());
    let first_x = triangle_min(first.screen.x, second.screen.x, third.screen.x)
        .floor()
        .max(viewport.x as f32)
        .max(0.0) as u32;
    let last_x = triangle_max(first.screen.x, second.screen.x, third.screen.x)
        .ceil()
        .min(right as f32) as u32;
    let first_y = triangle_min(first.screen.y, second.screen.y, third.screen.y)
        .floor()
        .max(viewport.y as f32)
        .max(0.0) as u32;
    let last_y = triangle_max(first.screen.y, second.screen.y, third.screen.y)
        .ceil()
        .min(bottom as f32) as u32;
    if first_x >= last_x || first_y >= last_y {
        return 0;
    }
    let width = framebuffer.width() as usize;
    let byte_order = framebuffer.byte_order();
    let mut written: u32 = 0;

    let mut top = first_y - first_y % 2;
    while top < last_y {
        let mut left = first_x - first_x % 2;
        while left < last_x {
            // Step 3: Each lane's weights, whether the triangle covers it, and
            // its depth.
            let mut weights: [Option<[f32; 3]>; 4] = [None; 4];
            let mut depths = [0_u16; 4];
            for index in 0..4 {
                let (x, y) = lane_position(QUAD_LANES[index], left, top);
                if x >= framebuffer.width() || y >= framebuffer.height() {
                    continue;
                }
                let (centre_x, centre_y) = (x as f32 + 0.5, y as f32 + 0.5);
                let lane_weights = [
                    edge_function_of(second.screen, third.screen, centre_x, centre_y)
                        * inverse_area,
                    edge_function_of(third.screen, first.screen, centre_x, centre_y) * inverse_area,
                    edge_function_of(first.screen, second.screen, centre_x, centre_y)
                        * inverse_area,
                ];
                if lane_weights.iter().any(|weight| *weight < 0.0) {
                    continue;
                }
                weights[index] = Some(lane_weights);
                depths[index] = depth_of(lane_weights, [first.screen, second.screen, third.screen]);
            }
            if weights.iter().all(Option::is_none) {
                left += 2;
                continue;
            }

            // Step 4: Every lane's inputs, with a lane outside the triangle
            // taking a neighbour's. The colour a helper lane is shaded to is
            // thrown away; its inputs are what a derivative needs.
            let mut inputs = [Varyings::default(); 4];
            for index in 0..4 {
                let lane_weights = weights[index].or_else(|| neighbour_weights(index, &weights));
                inputs[index] = lane_weights
                    .map(|lane_weights| blend(lane_weights, corners))
                    .unwrap_or_default();
            }
            let quad = Quad {
                upper_left: inputs[0],
                upper_right: inputs[1],
                lower_left: inputs[2],
                lower_right: inputs[3],
            };

            // Step 5: Shade all four lanes and keep only the ones the triangle
            // covers, each behind the same depth test the per-pixel path uses.
            for index in 0..4 {
                let lane = QUAD_LANES[index];
                let (x, y) = lane_position(lane, left, top);
                if x >= framebuffer.width() || y >= framebuffer.height() {
                    continue;
                }
                let depth_fraction = f32::from(depths[index]) / f32::from(DEPTH_AT_FAR_PLANE);
                let colour = fragment(&QuadPixel {
                    inputs: quad,
                    lane,
                    position: Vec4::new(x as f32 + 0.5, y as f32 + 0.5, depth_fraction, 1.0),
                });
                if weights[index].is_none() {
                    continue;
                }
                let Some(stored_depth) = depth.get_mut(y as usize * width + x as usize) else {
                    continue;
                };
                if depths[index] >= *stored_depth {
                    continue;
                }
                if depth_write {
                    *stored_depth = depths[index];
                }
                framebuffer.write_pixel(
                    x,
                    y,
                    byte_order.to_stored(pack_rgb565_linear(colour.x, colour.y, colour.z)),
                );
                written += 1;
            }
            left += 2;
        }
        top += 2;
    }
    written
}

/// The pixel a lane names in the block whose top-left corner is `left`, `top`.
fn lane_position(lane: Lane, left: u32, top: u32) -> (u32, u32) {
    match lane {
        Lane::UpperLeft => (left, top),
        Lane::UpperRight => (left + 1, top),
        Lane::LowerLeft => (left, top + 1),
        Lane::LowerRight => (left + 1, top + 1),
    }
}

/// The weights a lane outside the triangle borrows: those of the nearest lane
/// inside it, preferring the one across the edge the lane lies beyond.
fn neighbour_weights(index: usize, weights: &[Option<[f32; 3]>; 4]) -> Option<[f32; 3]> {
    // The order each lane looks in: across, then along, then diagonal.
    let order: [[usize; 3]; 4] = [[1, 2, 3], [0, 3, 2], [0, 3, 1], [2, 1, 0]];
    order[index]
        .into_iter()
        .find_map(|neighbour| weights[neighbour])
}

/// The depth a pixel sits at, from the three corner weights.
fn depth_of(weights: [f32; 3], corners: [Screen; 3]) -> u16 {
    let depth = weights[0] * corners[0].depth
        + weights[1] * corners[1].depth
        + weights[2] * corners[2].depth;
    let fixed = (depth.clamp(0.0, 1.0) * f32::from(DEPTH_AT_FAR_PLANE) * 32768.0) as i64;
    (fixed >> DEPTH_FRACTION_BITS).clamp(0, i64::from(DEPTH_AT_FAR_PLANE)) as u16
}

/// The colour a Gouraud-shaded triangle puts at one pixel: its three corner
/// colours mixed by the pixel's weights.
///
/// The mix is linear in screen space, which is what a fixed-function Gouraud
/// pipeline did: it blended the colours it had, not the inputs behind them, so a
/// colour that changes fast in depth is not corrected the way a per-pixel
/// varying is.
fn mix_colours(weights: [f32; 3], colours: [Vec4; 3]) -> Vec4 {
    let mix = |channel: fn(&Vec4) -> f32| {
        weights[0] * channel(&colours[0])
            + weights[1] * channel(&colours[1])
            + weights[2] * channel(&colours[2])
    };
    Vec4::new(
        mix(|colour| colour.x),
        mix(|colour| colour.y),
        mix(|colour| colour.z),
        1.0,
    )
}

/// The varyings at one pixel, perspective-corrected: each attribute is mixed as
/// `attribute / w` and the mixed `1 / w` divides the perspective back in.
fn blend(weights: [f32; 3], corners: [Corner; 3]) -> Varyings {
    let inverse_ws = corners.map(|corner| corner.screen.inv_w);
    let inverse_w = weighted(weights, inverse_ws);
    let divide = if inverse_w == 0.0 { 1.0 } else { inverse_w };
    let vectors = corners.map(|corner| corner.varyings);
    Varyings {
        world_position: correct(
            weights,
            inverse_ws,
            divide,
            vectors.map(|v| v.world_position),
        ),
        tangent_space_position: correct(
            weights,
            inverse_ws,
            divide,
            vectors.map(|v| v.tangent_space_position),
        ),
        texture_coords: Vec2::new(
            correct_scalar(
                weights,
                inverse_ws,
                divide,
                vectors.map(|v| v.texture_coords.x),
            ),
            correct_scalar(
                weights,
                inverse_ws,
                divide,
                vectors.map(|v| v.texture_coords.y),
            ),
        ),
        tangent: correct(weights, inverse_ws, divide, vectors.map(|v| v.tangent)),
        bitangent: correct(weights, inverse_ws, divide, vectors.map(|v| v.bitangent)),
        normal: correct(weights, inverse_ws, divide, vectors.map(|v| v.normal)),
    }
}

/// One vector attribute, mixed and corrected.
fn correct(weights: [f32; 3], inverse_ws: [f32; 3], divide: f32, values: [Vec3; 3]) -> Vec3 {
    Vec3::new(
        correct_scalar(weights, inverse_ws, divide, values.map(|value| value.x)),
        correct_scalar(weights, inverse_ws, divide, values.map(|value| value.y)),
        correct_scalar(weights, inverse_ws, divide, values.map(|value| value.z)),
    )
}

/// One number of an attribute, mixed and corrected.
fn correct_scalar(weights: [f32; 3], inverse_ws: [f32; 3], divide: f32, values: [f32; 3]) -> f32 {
    (weights[0] * values[0] * inverse_ws[0]
        + weights[1] * values[1] * inverse_ws[1]
        + weights[2] * values[2] * inverse_ws[2])
        / divide
}

/// One attribute mixed across the triangle by the corner weights.
fn weighted(weights: [f32; 3], values: [f32; 3]) -> f32 {
    weights[0] * values[0] + weights[1] * values[1] + weights[2] * values[2]
}

// =============================================================================
// Shading choice
// =============================================================================

/// What runs a triangle's fragment stage: the code generated for its shader, or
/// a program interpreted from the shader's own text.
#[derive(Clone, Copy)]
pub enum Shading<'a> {
    /// The stage the translator generated.
    Generated {
        /// The built-in whose generated stage draws the triangle.
        shader: GeneratedShader,
        /// Nothing, so the lifetime the interpreted variant uses is one the type
        /// carries in a build that cannot interpret anything.
        marker: std::marker::PhantomData<&'a ()>,
    },
    /// The shader's own text, interpreted.
    #[cfg(feature = "interpreter")]
    Interpreted(&'a InterpretedDraw<'a>),
    /// Code the build generated into the bundle for a project's own shader.
    GeneratedProject(&'static GeneratedProjectShader),
}

impl<'a> Shading<'a> {
    /// The stage the translator generated for `shader`.
    pub fn generated(shader: GeneratedShader) -> Self {
        Shading::Generated {
            shader,
            marker: std::marker::PhantomData,
        }
    }

    /// Whether the fragment stage reads the pixel's own position.
    ///
    /// An interpreted shader is taken to read it: the text is the person's, and
    /// nothing here can prove it does not, so the tiers that would shade a
    /// triangle once or per corner leave it per pixel.
    fn reads_position(&self) -> bool {
        match self {
            Shading::Generated { shader, .. } => shader.reads_fragment_position(),
            #[cfg(feature = "interpreter")]
            Shading::Interpreted(_) => true,
            Shading::GeneratedProject(shader) => shader.info.reads_fragment_position,
        }
    }
}

/// One interpreted draw: the program to run and the uniform blocks it reads,
/// built once for a triangle rather than once per pixel.
#[cfg(feature = "interpreter")]
pub struct InterpretedDraw<'a> {
    /// The built-in whose uniform blocks the text declares, when what is
    /// interpreted is an edited built-in. A project's own shader declares its
    /// own blocks and has no generated code to fall back to, so it is `None`.
    layout: Option<GeneratedShader>,
    /// The program to run.
    program: &'a Program,
    /// The location each of the stage's inputs arrives at, in the order the
    /// entry point takes them.
    locations: Vec<u32>,
    /// The uniform blocks, by the name the shader binds each under.
    blocks: Vec<(String, Value)>,
    /// What a draw shows when the program cannot run: the material's own
    /// colour, which is the flat tier's answer.
    fallback: Vec4,
}

// =============================================================================
// Shading
// =============================================================================

/// Runs `shader`'s fragment stage for one pixel and returns its colour in linear
/// light.
fn shade(shading: Shading<'_>, draw: &Draw<'_>, varyings: &Varyings, position: Vec4) -> Vec4 {
    match shading {
        Shading::Generated { shader, .. } => shade_generated(shader, draw, varyings, position),
        // A shader that asks for something the interpreter does not cover keeps
        // the picture it drew before the person edited it: the generated stage
        // for a built-in, and the material's own colour for a project's shader,
        // which has no generated stage to keep.
        #[cfg(feature = "interpreter")]
        Shading::Interpreted(interpreted) => interpreted
            .colour(draw, varyings, position)
            .unwrap_or_else(|| match interpreted.layout {
                Some(layout) => shade_generated(layout, draw, varyings, position),
                None => interpreted.fallback,
            }),
        Shading::GeneratedProject(shader) => shade_project(shader, draw, varyings, position),
    }
}

/// Runs the code the build generated for a project's own shader, for one pixel.
fn shade_project(
    shader: &'static GeneratedProjectShader,
    draw: &Draw<'_>,
    varyings: &Varyings,
    position: Vec4,
) -> Vec4 {
    let input = FragmentInput {
        tangent_space_position: varyings.tangent_space_position,
        texture_coords: varyings.texture_coords,
        tangent: varyings.tangent,
        bitangent: varyings.bitangent,
        normal: varyings.normal,
        world_position: varyings.world_position,
        position,
        camera_position: draw.camera_position,
        view_projection: draw.view_projection,
        inverse_view_projection: invert(draw.view_projection),
        fog_colour: draw.fog_colour,
        fog_density: draw.fog_density,
        slots: draw.slots,
        texture: draw.texture,
    };
    (shader.fragment)(&input)
}

#[cfg(feature = "interpreter")]
impl<'a> InterpretedDraw<'a> {
    /// The draw for `program`, whose text declares `layout`'s uniform blocks,
    /// with the uniforms filled from the frame's own data.
    pub fn new(layout: GeneratedShader, program: &'a Program, draw: &Draw<'_>) -> Self {
        let material = Value::Struct(match layout {
            GeneratedShader::SimpleLit => vec![
                Value::Vector(vec![draw.tint.x, draw.tint.y, draw.tint.z, 1.0]),
                Value::Vector(vec![draw.specularity, 0.0, 0.0, 0.0]),
            ],
            GeneratedShader::Unlit => vec![Value::Vector(vec![
                draw.tint.x,
                draw.tint.y,
                draw.tint.z,
                draw.tint.w,
            ])],
            GeneratedShader::Lambert | GeneratedShader::Toon => vec![Value::Vector(vec![
                draw.tint.x,
                draw.tint.y,
                draw.tint.z,
                1.0,
            ])],
        });
        let blocks = vec![
            ("camera_0".to_string(), camera_struct(draw)),
            ("engine_0".to_string(), engine_struct(draw)),
            ("material_0".to_string(), material),
            ("lights_0".to_string(), lights_value(draw.lights)),
        ];
        Self {
            layout: Some(layout),
            ..Self::with_blocks(program, blocks, draw)
        }
    }

    /// The draw for a project's own shader: its text declares its own uniform
    /// blocks, so each is filled by the name the shader binds it under.
    ///
    /// Answers `None` when the shader asks for a block this renderer has no
    /// value for, which leaves the material drawing flat.
    pub fn project(program: &'a Program, draw: &Draw<'_>) -> Option<Self> {
        let blocks = project_blocks(program, draw)?;
        Some(Self::with_blocks(program, blocks, draw))
    }

    /// The draw for `program`, reading `blocks` and the pixel's own inputs.
    fn with_blocks(program: &'a Program, blocks: Vec<(String, Value)>, draw: &Draw<'_>) -> Self {
        Self {
            layout: None,
            program,
            locations: program.input_locations(),
            blocks,
            fallback: Vec4::new(draw.tint.x, draw.tint.y, draw.tint.z, 1.0),
        }
    }

    /// Runs the shader for one pixel, or answers `None` when it cannot be run.
    fn colour(&self, draw: &Draw<'_>, varyings: &Varyings, position: Vec4) -> Option<Vec4> {
        let mut globals = Globals::new();
        for (name, value) in &self.blocks {
            globals = globals.with(name.as_str(), Resource::Value(value));
        }
        let globals = globals
            .with("color_texture_0", Resource::Texture(draw.texture))
            .with("diffuse_texture_0", Resource::Texture(draw.texture))
            .with("normal_texture_0", Resource::Texture(draw.normal_texture))
            .with("color_sampler_0", Resource::Sampler)
            .with("normal_sampler_0", Resource::Sampler);
        let inputs = if self.locations.is_empty() {
            Vec::new()
        } else {
            let mut members = Vec::with_capacity(self.locations.len());
            for location in &self.locations {
                members.push(varying_at(*location, varyings)?);
            }
            vec![
                Value::Struct(members),
                Value::Vector(vec![position.x, position.y, position.z, position.w]),
            ]
        };
        let output = self.program.run(&globals, &inputs).ok()?;
        let Value::Struct(members) = &output else {
            return None;
        };
        let numbers = members.first()?.numbers()?;
        Some(Vec4::new(
            *numbers.first()?,
            *numbers.get(1)?,
            *numbers.get(2)?,
            *numbers.get(3).unwrap_or(&1.0),
        ))
    }
}

/// The value a shader reads for the input bound at `location`, or `None` for a
/// location this renderer has nothing to put there.
///
/// The engine's shaders give the varyings fixed locations: the position in the
/// tangent space, the texture coordinate, the tangent frame and the world
/// position, in that order.
#[cfg(feature = "interpreter")]
fn varying_at(location: u32, varyings: &Varyings) -> Option<Value> {
    let vector = |value: Vec3| Value::Vector(vec![value.x, value.y, value.z]);
    match location {
        0 => Some(vector(varyings.tangent_space_position)),
        1 => Some(Value::Vector(vec![
            varyings.texture_coords.x,
            varyings.texture_coords.y,
        ])),
        2 => Some(vector(varyings.tangent)),
        3 => Some(vector(varyings.bitangent)),
        4 => Some(vector(varyings.normal)),
        5 => Some(vector(varyings.world_position)),
        _ => None,
    }
}

/// Every uniform block `program` declares, filled from the frame's own data and
/// the material's parameters, or `None` for a block nothing here fills.
#[cfg(feature = "interpreter")]
fn project_blocks(program: &Program, draw: &Draw<'_>) -> Option<Vec<(String, Value)>> {
    let declared = program.uniform_blocks().ok()?;
    let mut blocks = Vec::with_capacity(declared.len());
    for block in &declared {
        let value = if block.name.starts_with("camera") {
            camera_struct(draw)
        } else if block.name.starts_with("engine") {
            engine_struct(draw)
        } else if block.name.starts_with("lights") {
            lights_value(draw.lights)
        } else if block.name.starts_with("material") {
            let members = block
                .members
                .iter()
                .map(|member| slot_value(draw.material, slot_name(&member.name)))
                .collect();
            Value::Struct(members)
        } else {
            return None;
        };
        blocks.push((block.name.clone(), value));
    }
    Some(blocks)
}

/// The value the material brings for `slot`: a colour in the first three
/// channels, and a number in the first, which is how the packer lays a parameter
/// out.
#[cfg(feature = "interpreter")]
fn slot_value(material: Option<&pill_rendering::assets::Material>, slot: &str) -> Value {
    use pill_renderer_api::frame::MaterialParameter;
    match material.and_then(|material| materials::parameter(material, slot)) {
        Some(MaterialParameter::Color(colour)) => {
            Value::Vector(vec![colour[0], colour[1], colour[2], 0.0])
        }
        Some(MaterialParameter::Scalar(value)) => Value::Vector(vec![*value, 0.0, 0.0, 0.0]),
        Some(MaterialParameter::Bool(value)) => {
            Value::Vector(vec![f32::from(u8::from(*value)), 0.0, 0.0, 0.0])
        }
        None => Value::Vector(vec![0.0; 4]),
    }
}

/// A member's name without the counter the cooker appends: `tint_0` names the
/// slot `tint`.
#[cfg(feature = "interpreter")]
fn slot_name(member: &str) -> &str {
    match member.rsplit_once('_') {
        Some((stem, counter)) if !stem.is_empty() && counter.parse::<u32>().is_ok() => stem,
        _ => member,
    }
}

/// The camera block, as the shaders read it: where the camera is, in front of
/// the view-projection matrix and its inverse.
#[cfg(feature = "interpreter")]
fn camera_struct(draw: &Draw<'_>) -> Value {
    Value::Struct(vec![
        Value::Vector(vec![
            draw.camera_position.x,
            draw.camera_position.y,
            draw.camera_position.z,
        ]),
        matrix_value(draw.view_projection),
        matrix_value(invert(draw.view_projection)),
    ])
}

/// The engine block, which carries the fog.
#[cfg(feature = "interpreter")]
fn engine_struct(draw: &Draw<'_>) -> Value {
    Value::Struct(vec![
        Value::Vector(vec![
            draw.fog_colour.x,
            draw.fog_colour.y,
            draw.fog_colour.z,
        ]),
        Value::Float(draw.fog_density),
    ])
}

/// A matrix as the values a shader reads, column by column.
#[cfg(feature = "interpreter")]
fn matrix_value(matrix: Mat4) -> Value {
    Value::Struct(vec![Value::Array(
        matrix
            .columns
            .iter()
            .map(|column| Value::Vector(vec![column.x, column.y, column.z, column.w]))
            .collect(),
    )])
}

/// The light rig as the shaders' uniform block holds it.
#[cfg(feature = "interpreter")]
fn lights_value(lights: &LightBlock) -> Value {
    let directional: Vec<Value> = (0..4)
        .map(|index| match lights.directional.get(index) {
            Some(light) => Value::Struct(vec![
                Value::Vector(vec![
                    light.direction[0],
                    light.direction[1],
                    light.direction[2],
                ]),
                Value::Float(light.intensity),
                Value::Vector(vec![light.colour[0], light.colour[1], light.colour[2]]),
                Value::Float(light.casts_shadows),
            ]),
            None => Value::Struct(vec![
                Value::Vector(vec![0.0, 0.0, 0.0]),
                Value::Float(0.0),
                Value::Vector(vec![0.0, 0.0, 0.0]),
                Value::Float(0.0),
            ]),
        })
        .collect();
    Value::Struct(vec![
        Value::Struct(vec![Value::Array(directional)]),
        Value::Vector(vec![
            lights.ambient[0],
            lights.ambient[1],
            lights.ambient[2],
            lights.ambient[3],
        ]),
        Value::Vector(vec![
            lights.counts[0] as f32,
            lights.counts[1] as f32,
            lights.counts[2] as f32,
            lights.counts[3] as f32,
        ]),
    ])
}

/// Runs `shader`'s generated fragment stage for one pixel.
fn shade_generated(
    shader: GeneratedShader,
    draw: &Draw<'_>,
    varyings: &Varyings,
    position: Vec4,
) -> Vec4 {
    match shader {
        GeneratedShader::Unlit => {
            let input = unlit::pixelInput_0 {
                tangent_space_position_0: varyings.tangent_space_position,
                vertex_texture_coords_0: varyings.texture_coords,
                TBN_tangent_0: varyings.tangent,
                TBN_bitangent_0: varyings.bitangent,
                TBN_normal_0: varyings.normal,
                world_position_1: varyings.world_position,
            };
            unlit::fragment(
                &input,
                position,
                &draw.texture,
                &unlit::MaterialParams_std140_0 { tint_0: draw.tint },
                &camera(draw),
                &engine(draw),
            )
            .output_0
        }
        GeneratedShader::Lambert => {
            let input = lambert::pixelInput_0 {
                tangent_space_position_0: varyings.tangent_space_position,
                vertex_texture_coords_0: varyings.texture_coords,
                TBN_tangent_0: varyings.tangent,
                TBN_bitangent_0: varyings.bitangent,
                TBN_normal_0: varyings.normal,
                world_position_1: varyings.world_position,
            };
            let lights = lambert::LightParams_std140_0 {
                directional_0: lambert::_Array_std140_DirectionalLightData4_0 {
                    data_0: directional_lights(draw.lights, |light| {
                        lambert::DirectionalLightData_std140_0 {
                            direction_0: Vec3::new(
                                light.direction[0],
                                light.direction[1],
                                light.direction[2],
                            ),
                            intensity_0: light.intensity,
                            colour_0: Vec3::new(light.colour[0], light.colour[1], light.colour[2]),
                            casts_shadows_0: light.casts_shadows,
                        }
                    }),
                },
                ambient_0: ambient(draw.lights),
                counts_0: draw.lights.counts,
            };
            lambert::fragment(
                &input,
                position,
                &draw.texture,
                &lambert::MaterialParams_std140_0 {
                    base_color_0: Vec4::new(draw.tint.x, draw.tint.y, draw.tint.z, 1.0),
                },
                &lights,
                &camera_lambert(draw),
                &engine_lambert(draw),
            )
            .output_0
        }
        GeneratedShader::Toon => {
            let input = toon::pixelInput_0 {
                tangent_space_position_0: varyings.tangent_space_position,
                vertex_texture_coords_0: varyings.texture_coords,
                TBN_tangent_0: varyings.tangent,
                TBN_bitangent_0: varyings.bitangent,
                TBN_normal_0: varyings.normal,
                world_position_1: varyings.world_position,
            };
            let lights = toon::LightParams_std140_0 {
                directional_0: toon::_Array_std140_DirectionalLightData4_0 {
                    data_0: directional_lights(draw.lights, |light| {
                        toon::DirectionalLightData_std140_0 {
                            direction_0: Vec3::new(
                                light.direction[0],
                                light.direction[1],
                                light.direction[2],
                            ),
                            intensity_0: light.intensity,
                            colour_0: Vec3::new(light.colour[0], light.colour[1], light.colour[2]),
                            casts_shadows_0: light.casts_shadows,
                        }
                    }),
                },
                ambient_0: ambient(draw.lights),
                counts_0: draw.lights.counts,
            };
            toon::fragment(
                &input,
                position,
                &draw.texture,
                &toon::MaterialParams_std140_0 {
                    base_color_0: Vec4::new(draw.tint.x, draw.tint.y, draw.tint.z, 1.0),
                },
                &lights,
                &camera_toon(draw),
                &engine_toon(draw),
            )
            .output_0
        }
        GeneratedShader::SimpleLit => {
            let input = simple_lit::pixelInput_0 {
                tangent_space_position_0: varyings.tangent_space_position,
                vertex_texture_coords_0: varyings.texture_coords,
                TBN_tangent_0: varyings.tangent,
                TBN_bitangent_0: varyings.bitangent,
                TBN_normal_0: varyings.normal,
                world_position_1: varyings.world_position,
            };
            let lights = simple_lit::LightParams_std140_0 {
                directional_0: simple_lit::_Array_std140_DirectionalLightData4_0 {
                    data_1: directional_lights(draw.lights, |light| {
                        simple_lit::DirectionalLightData_std140_0 {
                            direction_0: Vec3::new(
                                light.direction[0],
                                light.direction[1],
                                light.direction[2],
                            ),
                            intensity_0: light.intensity,
                            colour_0: Vec3::new(light.colour[0], light.colour[1], light.colour[2]),
                            casts_shadows_0: light.casts_shadows,
                        }
                    }),
                },
                ambient_0: ambient(draw.lights),
                counts_0: draw.lights.counts,
            };
            simple_lit::fragment(
                &input,
                position,
                &draw.texture,
                &draw.normal_texture,
                &camera_simple_lit(draw),
                &lights,
                &simple_lit::MaterialParams_std140_0 {
                    tint_0: Vec4::new(draw.tint.x, draw.tint.y, draw.tint.z, 1.0),
                    specularity_0: Vec4::new(draw.specularity, 0.0, 0.0, 0.0),
                },
                &engine_simple_lit(draw),
            )
            .output_0
        }
    }
}

/// The light rig as the shaders' array of directional lights holds it.
fn directional_lights<T>(
    lights: &LightBlock,
    map: impl Fn(&pill_renderer_api::lights::DirectionalLightBlock) -> T,
) -> [T; 4]
where
    T: Default + Copy,
{
    std::array::from_fn(|index| match lights.directional.get(index) {
        Some(light) => map(light),
        None => T::default(),
    })
}

/// The rig's ambient light, which is a colour and its strength in `w`.
fn ambient(lights: &LightBlock) -> Vec4 {
    Vec4::new(
        lights.ambient[0],
        lights.ambient[1],
        lights.ambient[2],
        lights.ambient[3],
    )
}

// The uniform blocks the generated stages take. Each module names its own types,
// so each gets its own constructor; they are built from the same frame data.
macro_rules! camera_block {
    ($module:ident, $draw:ident) => {
        $module::CameraParams_std140_0 {
            camera_position_0: $draw.camera_position,
            camera_view_projection_0: $draw.view_projection,
            camera_inverse_view_projection_0: invert($draw.view_projection),
        }
    };
}

macro_rules! engine_block {
    ($module:ident, $draw:ident) => {
        $module::EngineParams_std140_0 {
            fog_color_0: $draw.fog_colour,
            fog_density_0: $draw.fog_density,
        }
    };
}

/// The camera block of the unlit shader.
fn camera(draw: &Draw<'_>) -> unlit::CameraParams_std140_0 {
    camera_block!(unlit, draw)
}

/// The engine block of the unlit shader.
fn engine(draw: &Draw<'_>) -> unlit::EngineParams_std140_0 {
    engine_block!(unlit, draw)
}

fn camera_lambert(draw: &Draw<'_>) -> lambert::CameraParams_std140_0 {
    camera_block!(lambert, draw)
}

fn engine_lambert(draw: &Draw<'_>) -> lambert::EngineParams_std140_0 {
    engine_block!(lambert, draw)
}

fn camera_toon(draw: &Draw<'_>) -> toon::CameraParams_std140_0 {
    camera_block!(toon, draw)
}

fn engine_toon(draw: &Draw<'_>) -> toon::EngineParams_std140_0 {
    engine_block!(toon, draw)
}

fn camera_simple_lit(draw: &Draw<'_>) -> simple_lit::CameraParams_std140_0 {
    camera_block!(simple_lit, draw)
}

fn engine_simple_lit(draw: &Draw<'_>) -> simple_lit::EngineParams_std140_0 {
    engine_block!(simple_lit, draw)
}

/// The inverse of a matrix, which only the ray-traced builds read; the processor
/// passes the identity's inverse rather than inverting a matrix per pixel.
fn invert(matrix: Mat4) -> Mat4 {
    let _ = matrix;
    Mat4::identity()
}

// =============================================================================
// Helpers
// =============================================================================

/// The smaller of three numbers.
#[inline]
fn triangle_min(a: f32, b: f32, c: f32) -> f32 {
    a.min(b).min(c)
}

/// The larger of three numbers.
#[inline]
fn triangle_max(a: f32, b: f32, c: f32) -> f32 {
    a.max(b).max(c)
}

/// The edge function of a half-plane, evaluated at one point.
#[inline]
fn edge_function_of(from: Screen, to: Screen, x: f32, y: f32) -> f32 {
    (to.x - from.x) * (y - from.y) - (to.y - from.y) * (x - from.x)
}

/// Twice the signed area of the triangle the three corners describe.
#[inline]
fn area_of(corners: [Screen; 3]) -> f32 {
    edge_function_of(corners[0], corners[1], corners[2].x, corners[2].y)
}

/// Where `depth` at the far plane sits in the depth buffer, so a pass can clear
/// it to that value.
pub const DEPTH_CLEARED: u16 = DEPTH_AT_FAR_PLANE;

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_renderer_api::lights::LightBlock;

    /// A framebuffer of `width` by `height` pixels, and a depth buffer to match,
    /// cleared the way a pass clears them.
    fn target(width: u32, height: u32) -> (Framebuffer, Vec<u16>) {
        let framebuffer = Framebuffer::new(width, height);
        let depth = vec![DEPTH_CLEARED; (width * height) as usize];
        (framebuffer, depth)
    }

    /// A full-viewport projection for a panel of the same size.
    fn viewport(width: u32, height: u32) -> RenderViewport {
        RenderViewport {
            x: 0,
            y: 0,
            width,
            height,
        }
    }

    /// A draw with a white texel, an unpainted tint, one white light and no fog.
    fn draw<'a>(texture: &'a Texture2d<'a>, lights: &'a LightBlock) -> Draw<'a> {
        Draw {
            camera_position: Vec3::new(0.0, 0.0, 0.0),
            view_projection: Mat4::identity(),
            tint: Vec4::new(1.0, 1.0, 1.0, 1.0),
            specularity: 0.0,
            material: None,
            slots: &[],
            lights,
            texture: *texture,
            normal_texture: *texture,
            fog_colour: Vec3::new(0.0, 0.0, 0.0),
            fog_density: 0.0,
        }
    }

    /// A corner at a panel position of a `width` by `height` panel, in clip
    /// space with the view projection at the identity, carrying the varyings a
    /// flat, unlit triangle has and the texture coordinate `uv`.
    fn placed_at(x: f32, y: f32, width: f32, height: f32, uv: Vec2) -> Placed {
        Placed {
            clip: [x / width * 2.0 - 1.0, 1.0 - y / height * 2.0, 0.5, 1.0],
            varyings: Varyings {
                world_position: Vec3::new(0.0, 0.0, 0.0),
                tangent_space_position: Vec3::new(0.0, 0.0, 0.0),
                texture_coords: uv,
                tangent: Vec3::new(1.0, 0.0, 0.0),
                bitangent: Vec3::new(0.0, 1.0, 0.0),
                normal: Vec3::new(0.0, 0.0, 1.0),
            },
        }
    }

    /// A white texel comes out white through the unlit shader, and only the
    /// triangle's own pixels are touched: the fill reaches the generated
    /// fragment and the colour comes back out of it.
    #[test]
    fn the_unlit_shader_paints_a_triangle_white() {
        let (mut framebuffer, mut depth) = target(16, 16);
        let texels = [0xFFFF_u16];
        let texture = Texture2d::new(1, 1, &texels);
        let lights = LightBlock::default();
        let draw = draw(&texture, &lights);
        let corners = [
            placed_at(1.0, 1.0, 16.0, 16.0, Vec2::new(0.0, 0.0)),
            placed_at(15.0, 1.0, 16.0, 16.0, Vec2::new(1.0, 0.0)),
            placed_at(1.0, 15.0, 16.0, 16.0, Vec2::new(0.0, 1.0)),
        ];

        let written = draw_triangle(
            &mut framebuffer,
            &mut depth,
            viewport(16, 16),
            corners,
            CullMode::None,
            true,
            Shading::generated(GeneratedShader::Unlit),
            ShadingTier::PerPixel,
            &draw,
        );

        assert!(written > 0, "the triangle wrote no pixel");
        assert_eq!(
            framebuffer.pixel(3, 3),
            Some(u16::MAX),
            "a pixel inside the triangle is not the white texel"
        );
        assert_eq!(
            framebuffer.pixel(13, 13),
            Some(0),
            "a pixel outside the triangle was painted"
        );
    }

    /// The Gouraud tier shades the triangle at its three corners and blends the
    /// colours it got: the pixel in the middle is a mix of them, where the
    /// per-pixel tier samples that pixel's own texel.
    #[test]
    fn the_gouraud_tier_blends_the_colours_it_shaded_at_the_corners() {
        let texels = [0xF800_u16, 0x07E0, 0x001F, 0xFFFF];
        let texture = Texture2d::new(2, 2, &texels);
        let lights = LightBlock::default();
        let draw = draw(&texture, &lights);
        let corners = [
            placed_at(1.0, 1.0, 16.0, 16.0, Vec2::new(0.0, 0.0)),
            placed_at(15.0, 1.0, 16.0, 16.0, Vec2::new(1.0, 0.0)),
            placed_at(1.0, 15.0, 16.0, 16.0, Vec2::new(0.0, 1.0)),
        ];
        let middle = |tier| {
            let (mut framebuffer, mut depth) = target(16, 16);
            draw_triangle(
                &mut framebuffer,
                &mut depth,
                viewport(16, 16),
                corners,
                CullMode::None,
                true,
                Shading::generated(GeneratedShader::Unlit),
                tier,
                &draw,
            );
            framebuffer.pixel(5, 5)
        };

        let blended = middle(ShadingTier::Gouraud);
        assert!(blended.is_some(), "the Gouraud triangle wrote no pixel");
        assert_ne!(
            blended,
            middle(ShadingTier::PerPixel),
            "the Gouraud tier shaded the pixel itself instead of blending its corners"
        );
    }

    /// The nearer of two triangles keeps its pixel, as the flat tier's depth
    /// test does.
    #[test]
    fn the_nearer_triangle_keeps_the_pixel() {
        let (mut framebuffer, mut depth) = target(16, 16);
        let texels = [0xFFFF_u16];
        let texture = Texture2d::new(1, 1, &texels);
        let lights = LightBlock::default();
        let draw = draw(&texture, &lights);
        let far = [
            placed_at(1.0, 1.0, 16.0, 16.0, Vec2::new(0.0, 0.0)),
            placed_at(15.0, 1.0, 16.0, 16.0, Vec2::new(1.0, 0.0)),
            placed_at(1.0, 15.0, 16.0, 16.0, Vec2::new(0.0, 1.0)),
        ];
        draw_triangle(
            &mut framebuffer,
            &mut depth,
            viewport(16, 16),
            far,
            CullMode::None,
            true,
            Shading::generated(GeneratedShader::Unlit),
            ShadingTier::PerPixel,
            &draw,
        );
        let mut nearer = far;
        for corner in &mut nearer {
            corner.clip[2] = 0.25;
        }
        // A tint of black makes the nearer triangle's pixels unmistakable.
        let black = Draw {
            tint: Vec4::new(0.0, 0.0, 0.0, 1.0),
            ..draw
        };
        draw_triangle(
            &mut framebuffer,
            &mut depth,
            viewport(16, 16),
            nearer,
            CullMode::None,
            true,
            Shading::generated(GeneratedShader::Unlit),
            ShadingTier::PerPixel,
            &black,
        );

        assert_eq!(
            framebuffer.pixel(3, 3),
            Some(0),
            "the nearer triangle did not take the pixel"
        );
    }

    /// The vertex stage places a corner: with the view projection at the
    /// identity, the middle of the panel's viewport is the clip-space origin and
    /// a corner a quarter of the way in lands a quarter of the way across.
    #[test]
    fn the_vertex_stage_places_a_corner_on_the_panel() {
        let texels = [0xFFFF_u16];
        let texture = Texture2d::new(1, 1, &texels);
        let lights = LightBlock::default();
        let draw = draw(&texture, &lights);
        let model = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ];
        let corner = VertexIn {
            position: [0.5, 0.5, 0.0],
            texture_coords: [0.25, 0.75],
            normal: [0.0, 0.0, 1.0],
            tangent: [1.0, 0.0, 0.0],
            bitangent: [0.0, 1.0, 0.0],
        };

        let placed = project(
            place(GeneratedShader::Unlit, &draw, &model, &corner),
            viewport(100, 50),
        );

        assert!(
            (placed.screen.x - 75.0).abs() < 1.0e-4,
            "{:?}",
            placed.screen
        );
        assert!(
            (placed.screen.y - 12.5).abs() < 1.0e-4,
            "{:?}",
            placed.screen
        );
        assert!((placed.varyings.world_position.x - 0.5).abs() < 1.0e-4);
        assert!((placed.varyings.texture_coords.y - 0.75).abs() < 1.0e-4);
        assert!((placed.varyings.normal.z - 1.0).abs() < 1.0e-4);
    }

    /// A triangle that crosses the camera's near plane is cut at it: the piece
    /// the camera can see is a quad, its cut corners lie on the plane, and the
    /// varyings on the cut are mixed along the edge they were created on.
    #[test]
    fn a_triangle_crossing_the_near_plane_is_cut() {
        let varyings = |texel: f32| Varyings {
            world_position: Vec3::new(0.0, 0.0, 0.0),
            tangent_space_position: Vec3::new(0.0, 0.0, 0.0),
            texture_coords: Vec2::new(texel, 0.0),
            tangent: Vec3::new(1.0, 0.0, 0.0),
            bitangent: Vec3::new(0.0, 1.0, 0.0),
            normal: Vec3::new(0.0, 0.0, 1.0),
        };
        let corners = [
            Placed {
                clip: [-1.0, 1.0, 0.0, 1.0],
                varyings: varyings(0.0),
            },
            Placed {
                clip: [1.0, 1.0, 0.0, 1.0],
                varyings: varyings(1.0),
            },
            Placed {
                clip: [0.0, -1.0, 0.0, -1.0],
                varyings: varyings(2.0),
            },
        ];

        let (count, clipped) = clip_to_near(corners);

        assert_eq!(count, 4, "the visible piece of the triangle is not a quad");
        // The two corners the cut created are the ones whose `w` is the plane.
        assert_eq!(clipped[2].clip[3], NEAR_CLIP_DEPTH);
        assert_eq!(clipped[3].clip[3], NEAR_CLIP_DEPTH);
        // Each cut corner sits on the edge it was made on, so its varying is the
        // edge's values mixed by the same factor.
        let first_cut = (NEAR_CLIP_DEPTH - 1.0) / (-1.0 - 1.0);
        let expected = 1.0 + (2.0 - 1.0) * first_cut;
        assert!(
            (clipped[2].varyings.texture_coords.x - expected).abs() < 1.0e-4,
            "the cut corner's varying is {:?}, expected {expected}",
            clipped[2].varyings.texture_coords.x
        );
    }

    /// A triangle entirely behind the camera writes nothing, rather than
    /// dividing by a negative `w` and painting the panel with the result.
    #[test]
    fn a_triangle_entirely_behind_the_camera_draws_nothing() {
        let (mut framebuffer, mut depth) = target(16, 16);
        let texels = [0xFFFF_u16];
        let texture = Texture2d::new(1, 1, &texels);
        let lights = LightBlock::default();
        let draw = draw(&texture, &lights);
        let varyings = Varyings {
            world_position: Vec3::new(0.0, 0.0, 0.0),
            tangent_space_position: Vec3::new(0.0, 0.0, 0.0),
            texture_coords: Vec2::new(0.5, 0.5),
            tangent: Vec3::new(1.0, 0.0, 0.0),
            bitangent: Vec3::new(0.0, 1.0, 0.0),
            normal: Vec3::new(0.0, 0.0, 1.0),
        };
        let behind = [
            Placed {
                clip: [-1.0, 1.0, 0.0, -1.0],
                varyings,
            },
            Placed {
                clip: [1.0, 1.0, 0.0, -1.0],
                varyings,
            },
            Placed {
                clip: [0.0, -1.0, 0.0, -1.0],
                varyings,
            },
        ];

        let written = draw_triangle(
            &mut framebuffer,
            &mut depth,
            viewport(16, 16),
            behind,
            CullMode::None,
            true,
            Shading::generated(GeneratedShader::Unlit),
            ShadingTier::PerPixel,
            &draw,
        );

        assert_eq!(written, 0, "a triangle behind the camera was drawn");
        assert_eq!(framebuffer.pixel(8, 8), Some(0));
    }

    /// A triangle whose corners carry the same inputs is shaded once and then
    /// only depth-tested, which is the flat loop inside the per-pixel tier. The
    /// result must be the colour the fragment stage gives those inputs.
    #[test]
    fn a_uniform_triangle_takes_the_flat_loop() {
        let (mut framebuffer, mut depth) = target(16, 16);
        let texels = [0xFFFF_u16];
        let texture = Texture2d::new(1, 1, &texels);
        let lights = LightBlock::default();
        let draw = draw(&texture, &lights);
        // Black tint: the flat colour is unmistakable from the background.
        let black = Draw {
            tint: Vec4::new(0.0, 0.0, 0.0, 1.0),
            ..draw
        };
        let uniform = placed_at(1.0, 1.0, 16.0, 16.0, Vec2::new(0.5, 0.5));
        let corners = [
            uniform,
            placed_at(15.0, 1.0, 16.0, 16.0, Vec2::new(0.5, 0.5)),
            placed_at(1.0, 15.0, 16.0, 16.0, Vec2::new(0.5, 0.5)),
        ];
        assert_eq!(
            corners.map(|corner| corner.varyings),
            [uniform.varyings; 3],
            "the corners do not share their inputs"
        );

        let written = draw_triangle(
            &mut framebuffer,
            &mut depth,
            viewport(16, 16),
            corners,
            CullMode::None,
            true,
            Shading::generated(GeneratedShader::Unlit),
            ShadingTier::PerPixel,
            &black,
        );

        assert!(written > 0, "the uniform triangle drew nothing");
        assert_eq!(
            framebuffer.pixel(3, 3),
            Some(0),
            "the flat colour is not the fragment stage's colour for those inputs"
        );
    }

    /// A shader that reads derivatives runs in 2x2 quads: the fragment is
    /// called once for every lane of every block the triangle touches, in the
    /// order a GPU runs them, and only the covered lanes are written.
    #[test]
    fn a_derivative_reading_shader_runs_in_2x2_quads() {
        let (mut framebuffer, mut depth) = target(16, 16);
        let mut lanes = Vec::new();
        let written = draw_quads(
            &mut framebuffer,
            &mut depth,
            viewport(16, 16),
            [
                placed_at(1.0, 1.0, 16.0, 16.0, Vec2::new(0.0, 0.0)),
                placed_at(15.0, 1.0, 16.0, 16.0, Vec2::new(0.0, 0.0)),
                placed_at(1.0, 15.0, 16.0, 16.0, Vec2::new(0.0, 0.0)),
            ],
            CullMode::None,
            true,
            |pixel| {
                lanes.push(pixel.lane);
                Vec4::new(1.0, 1.0, 1.0, 1.0)
            },
        );

        assert!(written > 0, "the triangle drew nothing");
        assert_eq!(
            lanes.len() % 4,
            0,
            "the fragment ran {} times, which is not whole quads",
            lanes.len()
        );
        for block in lanes.chunks(4) {
            assert_eq!(
                block,
                [
                    Lane::UpperLeft,
                    Lane::UpperRight,
                    Lane::LowerLeft,
                    Lane::LowerRight
                ],
                "a block ran its lanes out of order"
            );
        }
        assert!(
            lanes.len() > written as usize,
            "no helper lane was shaded, so a derivative at an edge had no neighbour"
        );
    }

    /// A derivative of a plane is the plane's slope: the uv the corner triangle
    /// carries changes by a fixed amount per pixel, and `dpdx` and `dpdy` answer
    /// that amount.
    #[test]
    fn a_planes_derivative_matches_its_analytic_slope() {
        let (mut framebuffer, mut depth) = target(16, 16);
        // The triangle spans 14 pixels across and 14 down while its uv runs 0..1,
        // so each axis changes by 1/14 a pixel.
        let mut samples = Vec::new();
        draw_quads(
            &mut framebuffer,
            &mut depth,
            viewport(16, 16),
            [
                placed_at(1.0, 1.0, 16.0, 16.0, Vec2::new(0.0, 0.0)),
                placed_at(15.0, 1.0, 16.0, 16.0, Vec2::new(1.0, 0.0)),
                placed_at(1.0, 15.0, 16.0, 16.0, Vec2::new(0.0, 1.0)),
            ],
            CullMode::None,
            true,
            |pixel| {
                // Only blocks wholly inside the triangle have a neighbour to
                // compare with at every lane; at the edge a helper lane repeats
                // its neighbour, so its derivative is zero by construction.
                let inside = pixel.position.x >= 3.0
                    && pixel.position.y >= 3.0
                    && pixel.position.x + pixel.position.y <= 13.0;
                if inside {
                    samples.push((
                        pixel.dpdx(|varyings| varyings.texture_coords.x),
                        pixel.dpdy(|varyings| varyings.texture_coords.y),
                    ));
                }
                Vec4::new(1.0, 1.0, 1.0, 1.0)
            },
        );

        assert!(
            !samples.is_empty(),
            "no block of the triangle was wholly inside it"
        );
        let slope = 1.0 / 14.0;
        for (across, down) in samples {
            assert!(
                (across - slope).abs() < 1e-4,
                "dpdx read {across}, expected {slope}"
            );
            assert!(
                (down - slope).abs() < 1e-4,
                "dpdy read {down}, expected {slope}"
            );
        }
    }

    /// The 2x2 quad vocabulary takes a derivative per lane, and a vector's is
    /// taken channel by channel.
    #[test]
    fn a_quad_takes_its_derivative_across_lanes() {
        let quad = Quad {
            upper_left: Vec3::new(0.0, 0.0, 0.0),
            upper_right: Vec3::new(1.0, 0.0, 0.0),
            lower_left: Vec3::new(0.0, 2.0, 0.0),
            lower_right: Vec3::new(1.0, 2.0, 0.0),
        };
        for lane in QUAD_LANES {
            assert_eq!(quad.dpdx(lane), Vec3::new(1.0, 0.0, 0.0), "{lane:?}");
        }
        assert_eq!(quad.dpdy(Lane::UpperLeft), Vec3::new(0.0, 2.0, 0.0));
        assert_eq!(quad.dpdy(Lane::LowerRight), Vec3::new(0.0, 2.0, 0.0));
    }

    /// A triangle turned away is drawn only when the material asks for both
    /// sides, as the flat tier decides it.
    #[test]
    fn a_face_turned_away_is_culled_unless_both_sides_are_drawn() {
        let (mut framebuffer, mut depth) = target(16, 16);
        let texels = [0xFFFF_u16];
        let texture = Texture2d::new(1, 1, &texels);
        let lights = LightBlock::default();
        let draw = draw(&texture, &lights);
        let turned_away = [
            placed_at(1.0, 1.0, 16.0, 16.0, Vec2::new(0.0, 0.0)),
            placed_at(15.0, 1.0, 16.0, 16.0, Vec2::new(1.0, 0.0)),
            placed_at(1.0, 15.0, 16.0, 16.0, Vec2::new(0.0, 1.0)),
        ];

        let culled = draw_triangle(
            &mut framebuffer,
            &mut depth,
            viewport(16, 16),
            turned_away,
            CullMode::Back,
            true,
            Shading::generated(GeneratedShader::Unlit),
            ShadingTier::PerPixel,
            &draw,
        );
        assert_eq!(culled, 0, "a face turned away was drawn");

        let both_sides = draw_triangle(
            &mut framebuffer,
            &mut depth,
            viewport(16, 16),
            turned_away,
            CullMode::None,
            true,
            Shading::generated(GeneratedShader::Unlit),
            ShadingTier::PerPixel,
            &draw,
        );
        assert!(both_sides > 0, "a both-sided material drew nothing");
    }
}
