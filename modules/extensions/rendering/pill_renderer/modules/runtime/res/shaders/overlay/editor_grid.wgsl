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

// The grid's finest level floor in `cell.x`, the line width in pixels in
// `cell.y`, the drawing region in pixels and the line colour in `colour` (its
// alpha scales the line opacity).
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
// the coarsest. The finest is one world unit square: cells never get denser
// than 1 x 1, however close the view gets.
const FINEST_LEVEL: f32 = 1.0;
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

// How much of one grid line covers a world coordinate, anti-aliased against
// the world units one pixel spans. That width comes from the plane hit's own
// screen derivative, taken before the level's spacing divides it: a quad
// straddling a level boundary carries a different spacing in each lane, and a
// derivative of the divided coordinate would read that jump as a line metres
// wide and fill the boundary with bright pixels.
fn line_coverage(value: f32, spacing: f32, pixel_width: f32) -> f32 {
    let coordinate = value / spacing;
    let distance = abs(fract(coordinate - 0.5) - 0.5) * spacing;
    return band_coverage(distance, pixel_width);
}

// How much of a line covers a point `distance` world units from its centre,
// for a line `grid.cell.y` pixels wide. The core stays fully covered and the
// one-pixel ramp past it anti-aliases the edge; a width of one pixel is the
// plain ramp from the centre, and a width under one dims the line instead of
// thinning it below a pixel.
fn band_coverage(distance: f32, pixel_width: f32) -> f32 {
    let safe_pixel_width = max(pixel_width, 1e-5);
    let core_half_width = (grid.cell.y - 1.0) * 0.5 * safe_pixel_width;
    return 1.0 - clamp((distance - core_half_width) / safe_pixel_width, 0.0, 1.0);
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
    // The ray through this pixel: near and far points back in world space. The
    // ray starts at the pixel's own point on the near plane, not at the camera:
    // a perspective view's rays all leave the camera, but an orthographic
    // view's rays are parallel and leave one point each, and the near-plane
    // point lies on the ray in both projections.
    let near_h = camera.inverse_view_projection * vec4<f32>(clip, 0.0, 1.0);
    let far_h = camera.inverse_view_projection * vec4<f32>(clip, 1.0, 1.0);
    let near = near_h.xyz / near_h.w;
    let far = far_h.xyz / far_h.w;
    let origin = near;
    let direction = normalize(far - near);
    // Where the ray meets the ground plane. The ray slope is clamped away from
    // zero for every lane instead of discarding the misses first: `fwidth`
    // below needs every lane of the 2x2 quad to carry a finite point, or a quad
    // on the horizon feeds inf/NaN into the derivative and draws white
    // speckles. A miss lane lands on a far-off point, which the overflow fade
    // already hides.
    let slope_away = abs(direction.y) >= 1e-5;
    let safe_y = select(
        select(-1e-5, 1e-5, direction.y >= 0.0),
        direction.y,
        slope_away,
    );
    let distance = -origin.y / safe_y;
    let hit = slope_away && distance > 0.0;
    let point = origin + direction * distance;
    // Step 1: the level. The world units one pixel spans at this point set the
    // exponent of the cell size, kept between the fine floor the uniform names
    // and the coarsest level.
    let pixel_width_x = fwidth(point.x);
    let pixel_width_z = fwidth(point.z);
    let pixel_span = max(max(pixel_width_x, pixel_width_z), 1e-5);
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
    let fine_line = max(
        line_coverage(point.x, fine_cell, pixel_width_x),
        line_coverage(point.z, fine_cell, pixel_width_z),
    );
    let coarse_line = max(
        line_coverage(point.x, coarse_cell, pixel_width_x),
        line_coverage(point.z, coarse_cell, pixel_width_z),
    );
    let major_line = max(
        line_coverage(point.x, major_cell, pixel_width_x),
        line_coverage(point.z, major_cell, pixel_width_z),
    );
    var lines = LineLayers(vec3<f32>(0.0), 0.0);
    lines = lay_lines(lines, minor_colour, fine_line * (1.0 - level_blend));
    lines = lay_lines(lines, mix(major_colour, minor_colour, level_blend), coarse_line);
    lines = lay_lines(lines, mix(minor_colour, major_colour, level_blend), major_line * level_blend);
    // Step 3: the axes - a band as wide as the lines around x = 0 and z = 0,
    // drawn over the lines.
    var colour = lines.color;
    var coverage = lines.coverage;
    let x_axis = band_coverage(abs(point.z), pixel_width_z);
    let z_axis = band_coverage(abs(point.x), pixel_width_x);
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
    // The miss test comes last, after every derivative was taken; the positive
    // form also discards a NaN alpha, which the negated compare rejects.
    if !hit || !(alpha > 0.001) {
        discard;
    }
    return vec4<f32>(colour / max(coverage, 1e-5), alpha);
}
