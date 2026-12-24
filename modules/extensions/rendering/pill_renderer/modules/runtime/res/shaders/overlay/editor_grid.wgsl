// The scene grid: an infinite ground plane, drawn as one fullscreen triangle
// whose fragment shader intersects each pixel's ray with y = 0 and lays the
// lines out in world space, so the grid never ends and costs one draw per
// surface.
//
// The spacing adapts per pixel, the way Blender's grid does: each fragment
// measures how many world units one pixel spans where its ray meets the plane
// and picks the power-of-ten cell size that keeps the cells about
// `LEVEL_DENSITY_PIXELS` pixels apart. The level blends across the power of
// ten, so near ground shows fine cells, the horizon coarse ones, at any camera
// height or angle, in perspective views and orthographic ones alike, and a
// level change fades instead of popping.

// The `Camera` uniform block is prepended from `wgsl.rs`.

// The grid's finest level floor in `cell.x`, the drawing region in pixels and
// the line colour in `colour` (its alpha scales the line opacity).
struct Grid {
    cell: vec4<f32>,
    viewport: vec4<f32>,
    colour: vec4<f32>,
};

@group(0) @binding(0) var<uniform> camera: Camera;
@group(1) @binding(0) var<uniform> grid: Grid;

const X_AXIS_COLOR: vec3<f32> = vec3<f32>(0.72, 0.32, 0.32);
const Z_AXIS_COLOR: vec3<f32> = vec3<f32>(0.32, 0.46, 0.76);
const LINE_OPACITY: f32 = 0.55;
// How much brighter the lines of the level above are than the fine ones when
// it takes over as the coarse level.
const MAJOR_BRIGHTNESS: f32 = 1.35;
// The levels the grid draws, in world units: powers of ten from the finest to
// the coarsest.
const FINEST_LEVEL: f32 = 0.01;
const COARSEST_LEVEL: f32 = 10000.0;
// How many pixels a cell should span while its level is the fine one.
const LEVEL_DENSITY_PIXELS: f32 = 32.0;
// How many decades past the coarsest level the grid fades out over, because
// past it the cells can no longer be kept above a pixel wide.
const FADE_DECADES: f32 = 1.0;
const LOG2_OF_10: f32 = 3.321928;

// The lines drawn so far, as a premultiplied colour and the coverage that
// colour covers.
struct LineLayers {
    color: vec3<f32>,
    coverage: f32,
};

// One triangle that covers the whole target, pinned to the far plane: the
// depth test then keeps the grid behind whatever geometry the rendering chain drew and
// lets it show everywhere nothing occludes it.
@vertex
fn grid_vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let x = f32((index << 1u) & 2u);
    let y = f32(index & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 1.0, 1.0);
}

// How much of one grid line covers a world coordinate, anti-aliased through
// the coordinate's own screen-space derivative.
fn line_coverage(value: f32, spacing: f32) -> f32 {
    let coordinate = value / spacing;
    let width = max(fwidth(coordinate), 1e-5);
    let distance = abs(fract(coordinate - 0.5) - 0.5) / width;
    return 1.0 - min(distance, 1.0);
}

// Lays one level's lines over the lines already drawn.
fn lay_lines(lines: LineLayers, line_colour: vec3<f32>, line: f32) -> LineLayers {
    let kept = 1.0 - line;
    return LineLayers(
        line_colour * line + lines.color * kept,
        line + lines.coverage * kept,
    );
}

@fragment
fn grid_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    // The pixel centre, back to clip space through the drawing region.
    let region = grid.viewport;
    let local = (position.xy - region.xy) / region.zw;
    let clip = vec2<f32>(local.x * 2.0 - 1.0, 1.0 - local.y * 2.0);
    // The ray through this pixel: near and far points back in world space.
    let near_h = camera.inverse_view_projection * vec4<f32>(clip, 0.0, 1.0);
    let far_h = camera.inverse_view_projection * vec4<f32>(clip, 1.0, 1.0);
    let origin = camera.position.xyz;
    let near = near_h.xyz / near_h.w;
    let far = far_h.xyz / far_h.w;
    let direction = normalize(far - near);
    // Where the ray meets the ground plane, if it looks down at it at all.
    if abs(direction.y) < 1e-5 {
        discard;
    }
    let distance = -origin.y / direction.y;
    if distance <= 0.0 {
        discard;
    }
    let point = origin + direction * distance;
    // Step 1: the level. The world units one pixel spans at this point set the
    // exponent of the cell size, kept between the fine floor the uniform names
    // and the coarsest level.
    let pixel_span = max(max(fwidth(point.x), fwidth(point.z)), 1e-5);
    let finest_floor = clamp(grid.cell.x, FINEST_LEVEL, COARSEST_LEVEL);
    let finest_exponent = log2(finest_floor) / LOG2_OF_10;
    let coarsest_exponent = log2(COARSEST_LEVEL) / LOG2_OF_10;
    let wanted_exponent = log2(pixel_span * LEVEL_DENSITY_PIXELS) / LOG2_OF_10;
    let exponent = clamp(wanted_exponent, finest_exponent, coarsest_exponent);
    let level_exponent = floor(exponent);
    let level_blend = exponent - level_exponent;
    let fine_cell = pow(10.0, level_exponent);
    let coarse_cell = fine_cell * 10.0;
    let major_cell = coarse_cell * 10.0;
    // Step 2: the lines of the three neighbouring levels. The fine lines fade
    // out as the blend nears the next level, the coarse lines slide from the
    // major colour down to the fine one, and the next coarser level fades in
    // at the major colour; at the end of the blend the picture equals the next
    // level's start, so a level change never pops.
    let minor_colour = grid.colour.rgb;
    let major_colour = min(grid.colour.rgb * MAJOR_BRIGHTNESS, vec3<f32>(1.0));
    let fine_line = max(line_coverage(point.x, fine_cell), line_coverage(point.z, fine_cell));
    let coarse_line = max(line_coverage(point.x, coarse_cell), line_coverage(point.z, coarse_cell));
    let major_line = max(line_coverage(point.x, major_cell), line_coverage(point.z, major_cell));
    var lines = LineLayers(vec3<f32>(0.0), 0.0);
    lines = lay_lines(lines, minor_colour, fine_line * (1.0 - level_blend));
    lines = lay_lines(lines, mix(major_colour, minor_colour, level_blend), coarse_line);
    lines = lay_lines(lines, mix(minor_colour, major_colour, level_blend), major_line * level_blend);
    // Step 3: the axes - a one-pixel band around x = 0 and z = 0, drawn over
    // the lines.
    var colour = lines.color;
    var coverage = lines.coverage;
    let x_axis = 1.0 - min(abs(point.z) / max(fwidth(point.z), 1e-5), 1.0);
    let z_axis = 1.0 - min(abs(point.x) / max(fwidth(point.x), 1e-5), 1.0);
    if z_axis > coverage {
        colour = Z_AXIS_COLOR * z_axis;
        coverage = z_axis;
    }
    if x_axis > coverage {
        colour = X_AXIS_COLOR * x_axis;
        coverage = x_axis;
    }
    // Step 4: the fade. Past the coarsest level the cells would fall under a
    // pixel, so the grid dissolves over the next decade instead of shimmering.
    let overflow = max(wanted_exponent - coarsest_exponent, 0.0);
    let fade = 1.0 - smoothstep(0.0, FADE_DECADES, overflow);
    let alpha = coverage * fade * LINE_OPACITY * grid.colour.a;
    if alpha <= 0.001 {
        discard;
    }
    return vec4<f32>(colour / max(coverage, 1e-5), alpha);
}
