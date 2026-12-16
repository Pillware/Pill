// The scene icons: the editor's badges, drawn where the scene's depth hides
// them.
//
// The image carries three layers in one texel - R the duotone fill's coverage,
// G the line art's, B the shadow - so one cell serves an icon at any colour. The
// tint and the brightness come from the vertex, which is what lets the editor
// brighten a mark under the pointer without a second image.
//
// The covered pass is the same drawing under a depth compare that keeps the
// pixels the scene is in front of, with every other pixel dropped, exactly as a
// dimmed debug line is: an icon behind geometry reads as being behind it.

struct IconInput {
    @location(0) clip: vec4<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) tint: vec4<f32>,
    @location(3) parameters: vec4<f32>,
};

struct IconOutput {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) tint: vec4<f32>,
    @location(2) @interpolate(flat) parameters: vec4<f32>,
};

struct Coverage {
    mark: f32,
    shadow: f32,
};

@group(1) @binding(0) var icon_sheet: texture_2d<f32>;
@group(1) @binding(1) var icon_sampler: sampler;

// The duotone fill's share of the mark, as the editor paints it.
const FILL_ALPHA: f32 = 0.35;
// The radius of the plain dot an entity with no icon shows, as a share of the
// quad, and how strong that dot's shadow is at its middle.
const DOT_RADIUS: f32 = 0.3;
const DOT_SHADOW: f32 = 0.5;
// The softness of the dot's edge, in the same share of the quad.
const DOT_FEATHER: f32 = 0.02;

@vertex
fn icon_vertex(input: IconInput) -> IconOutput {
    var output: IconOutput;
    output.clip = input.clip;
    output.uv = input.uv;
    output.tint = input.tint;
    output.parameters = input.parameters;
    return output;
}

// The mark's coverage and the shadow's at `uv`. `parameters.y` selects the dot,
// which reads no cell: the quad addresses the whole image for it, so `uv`
// spans 0..1.
fn coverage_at(uv: vec2<f32>, parameters: vec4<f32>) -> Coverage {
    let texel = textureSample(icon_sheet, icon_sampler, uv);
    let from_centre = length(uv - vec2<f32>(0.5, 0.5));
    let dot = 1.0 - smoothstep(DOT_RADIUS - DOT_FEATHER, DOT_RADIUS + DOT_FEATHER, from_centre);
    let dot_shadow = (1.0 - smoothstep(DOT_RADIUS * 0.6, DOT_RADIUS + 0.3, from_centre)) * DOT_SHADOW;
    let is_dot = parameters.y > 0.5;
    var result: Coverage;
    result.mark = select(max(texel.r * FILL_ALPHA, texel.g), dot, is_dot);
    result.shadow = select(texel.b, dot_shadow, is_dot);
    return result;
}

// The icon over its black shadow. The shadow carries no colour, so only the mark
// mixes into the tint.
fn compose(input: IconOutput) -> vec4<f32> {
    let coverage = coverage_at(input.uv, input.parameters);
    let strength = input.parameters.x * input.tint.a;
    let mark = coverage.mark * strength;
    let shadow = coverage.shadow * strength;
    let alpha = mark + shadow * (1.0 - mark);
    if alpha <= 0.0 {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    return vec4<f32>(input.tint.rgb * mark / alpha, alpha);
}

@fragment
fn icon_fragment(input: IconOutput) -> @location(0) vec4<f32> {
    return compose(input);
}

@fragment
fn dimmed_icon_fragment(input: IconOutput) -> @location(0) vec4<f32> {
    let cell = vec2<i32>(floor(input.clip.xy));
    if ((cell.x + cell.y) & 1) == 1 {
        discard;
    }
    return compose(input);
}
