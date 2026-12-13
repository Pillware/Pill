//! The shaders a draw runs as their own text: a built-in whose text was edited
//! is evaluated on the processor instead of drawing the generated code that
//! text does not match.
//!
//! # Responsibilities
//!
//! - Decide, for one shader asset, whether a draw runs the code the translator
//!   generated for it or a program interpreted from the text the asset carries
//!   ([`InterpretedShaders::program`]).
//! - Hold that program once per content version of the asset, and rebuild it
//!   when the text changes, which is what lets an edit reach a draw without a
//!   build.
//!
//! # Design
//!
//! A built-in's generated code is what its draws run as long as the shader's
//! text still matches the text that code was generated from. An edit breaks
//! that match, and there is nothing to rebuild: the shader's text is parsed and
//! evaluated here instead, which is the point of interpreting it.
//!
//! A built-in is interpreted here, and so is a project shader whose vertex
//! stage is the shared default one, because this renderer knows that stage's
//! inputs. Any other project shader has no generated code and no input shape
//! this renderer knows, so it keeps drawing flat until its vertex stage is
//! interpreted too.
//!
//! The whole module is behind the `interpreter` feature, because parsing WGSL
//! links `naga` and a device build must not carry it. A project turns the
//! feature on with `modules.pill_software_renderer.build.interpreter: true`,
//! and a build that leaves it off draws as it did.

// Standard library
use std::sync::Arc;

// External crates
use pill_dev_interpreter::{built_in, choose, Execution, Program};
use pill_engine::AssetManager;
use pill_renderer_api::AssetKey;
use pill_rendering::assets::Shader;

// Current crate
use crate::rasterizer::handle_from_key;

// =============================================================================
// InterpretedShaders
// =============================================================================

/// The programs this renderer has interpreted from shader text, one per shader
/// asset, kept for as long as the asset's content stays put.
#[derive(Default)]
pub struct InterpretedShaders {
    /// One reading per shader a draw asked about.
    shader_readings: Vec<ShaderReading>,
}

impl InterpretedShaders {
    /// Returns the program a draw runs for `key`, when the shader it names is
    /// one this renderer can run from its own text: an edited built-in, or a
    /// project shader whose vertex stage is the shared default one.
    ///
    /// `None` means the draw keeps the path it had, because the shader is
    /// unchanged and runs the code generated for it, or because it is a shader
    /// this renderer cannot interpret. The program comes back behind an `Arc`,
    /// so a draw can hold it while it writes into the depth buffer that the
    /// same rasterizer owns.
    pub fn program(&mut self, assets: &AssetManager, key: AssetKey) -> Option<Arc<Program>> {
        let shader_handle = handle_from_key::<Shader>(key);
        let version = assets.content_version(shader_handle)?;
        let index = match self
            .shader_readings
            .iter()
            .position(|reading| reading.key == key && reading.version == version)
        {
            Some(index) => index,
            None => {
                let shader = assets.get(shader_handle)?;
                let program = interpret(shader).map(Arc::new);
                self.shader_readings.retain(|reading| reading.key != key);
                self.shader_readings.push(ShaderReading {
                    key,
                    version,
                    program,
                });
                self.shader_readings.len() - 1
            }
        };
        self.shader_readings[index].program.clone()
    }

    /// Whether no shader is interpreted, which is true for a cache that has not
    /// been asked about a shader yet. No reading holds a program then, so a
    /// caller can draw a frame the way it always did.
    pub fn is_empty(&self) -> bool {
        self.shader_readings
            .iter()
            .all(|reading| reading.program.is_none())
    }
}

// =============================================================================
// ShaderReading
// =============================================================================

/// What one shader asset was read as, at one content version.
struct ShaderReading {
    /// The asset the program was built for.
    key: AssetKey,
    /// The asset's content version when it was read.
    version: u64,
    /// The program to run, or `None` when the asset's generated code still
    /// describes it.
    program: Option<Arc<Program>>,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the program a shader's own text describes.
///
/// `None` when the text is the one its generated code came from, when the shader
/// is one this renderer has no inputs for, or when the text does not parse.
///
/// A built-in is interpreted once it has been edited, and keeps its generated
/// code while the text still matches. A project shader has no generated code at
/// all, so its text is the only thing it can run, and this renderer knows the
/// inputs of one whose vertex stage is the shared default stage every built-in
/// is drawn with.
fn interpret(shader: &Shader) -> Option<Program> {
    if built_in(&shader.name).is_some() {
        return match choose(&shader.name, &shader.fragment_wgsl) {
            Ok(Execution::Generated(_)) => None,
            Ok(Execution::Interpreted(program)) => Some(*program),
            // A shader that does not parse cannot be drawn from its text, so it
            // keeps the generated code it has instead of drawing nothing.
            Err(_) => None,
        };
    }
    if !draws_with_default_vertex(&shader.vertex_wgsl) {
        return None;
    }
    Program::parse(&shader.fragment_wgsl).ok()
}

/// Whether `vertex_wgsl` names the vertex stage every built-in is drawn with,
/// which is what makes a project shader's inputs the ones this renderer has.
fn draws_with_default_vertex(vertex_wgsl: &str) -> bool {
    vertex_wgsl.ends_with("default_vertex.wgsl")
}

/// A project's own shader, as the cooker writes one: its own material block, the
/// engine's varyings at their locations, and the entry point a fragment stage
/// has.
#[cfg(test)]
pub(crate) const PROJECT_SHADER: &str = "struct MaterialParams_std140_0
{
    @align(16) tint_0 : vec4<f32>,
};

@binding(0) @group(2) var<uniform> material_0 : MaterialParams_std140_0;

struct PixelInput_0
{
    @location(0) vertex_position_0 : vec3<f32>,
    @location(1) vertex_texture_coords_1 : vec2<f32>,
    @location(2) TBN_tangent_2 : vec3<f32>,
    @location(3) TBN_bitangent_3 : vec3<f32>,
    @location(4) TBN_normal_4 : vec3<f32>,
    @location(5) world_position_5 : vec3<f32>,
};

struct PixelOutput_0
{
    @location(0) output_0 : vec4<f32>,
};

@fragment
fn fs_main(input_0 : PixelInput_0, @builtin(position) position_0 : vec4<f32>) -> PixelOutput_0
{
    var result : PixelOutput_0;
    result.output_0 = material_0.tint_0;
    return result;
}";

/// The key of a shader asset holding `fragment` as its text, for the tests.
#[cfg(test)]
fn add_shader(assets: &mut AssetManager, name: &str, fragment: &str) -> AssetKey {
    add_shader_with_vertex(assets, name, fragment, "")
}

/// The key of a shader asset holding `fragment` as its text and `vertex` as the
/// vertex stage it pairs with, for the tests.
#[cfg(test)]
fn add_shader_with_vertex(
    assets: &mut AssetManager,
    name: &str,
    fragment: &str,
    vertex: &str,
) -> AssetKey {
    let shader = assets
        .add_named(
            "shader",
            Shader {
                name: name.to_owned(),
                vertex_wgsl: vertex.to_owned(),
                fragment_wgsl: fragment.to_owned(),
                parameter_slots: Default::default(),
                texture_slots: Default::default(),
                pass_engine_parameters: true,
                pass_camera_parameters: true,
            },
        )
        .expect("a free name");
    AssetKey(pill_rendering::assets::asset_key(shader))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_dev_interpreter::{Globals, Resource, Value};
    use pill_shader_runtime::{Mat4, Texture2d, Vec2, Vec3, Vec4};

    /// The unlit shader's own text, which is what its generated code was
    /// generated from.
    const UNLIT: &str = include_str!(
        "../../../../../pill_rendering_core/modules/runtime/shaders/res/shaders/builtin_shaders/unlit_fragment.wgsl"
    );

    /// The lambert shader's own text, whose generated code is the lit oracle the
    /// conformance corpus compares its lighting rewrites against.
    const LAMBERT: &str = include_str!(
        "../../../../../pill_rendering_core/modules/runtime/shaders/res/shaders/builtin_shaders/lambert_fragment.wgsl"
    );

    /// Four texels a sample can read: red, green, blue and white.
    const TEXELS: [u16; 4] = [0xF800, 0x07E0, 0x001F, 0xFFFF];

    /// An unchanged built-in keeps its generated code. There is nothing to
    /// interpret, so the draw runs what the translator emitted.
    #[test]
    fn an_unchanged_built_in_is_not_interpreted() {
        let mut assets = AssetManager::new();
        let key = add_shader(
            &mut assets,
            "shaders/builtin_shaders/unlit_fragment.hlsl",
            UNLIT,
        );
        let mut shaders = InterpretedShaders::default();
        assert!(shaders.program(&assets, key).is_none());
        assert!(shaders.is_empty());
    }

    /// An edited built-in is interpreted, and the program runs the text the
    /// asset carries rather than the text its generated code came from.
    #[test]
    fn an_edited_built_in_is_interpreted() {
        let tint_line = "sampled_0.xyz * material_0.tint_0.xyz";
        assert!(UNLIT.contains(tint_line), "the unlit shader changed");
        let edited = UNLIT.replace(tint_line, "sampled_0.xyz");
        let mut assets = AssetManager::new();
        let key = add_shader(
            &mut assets,
            "shaders/builtin_shaders/unlit_fragment.hlsl",
            &edited,
        );
        let mut shaders = InterpretedShaders::default();

        let texture = Texture2d::new(2, 2, &TEXELS);
        let camera = camera_value();
        let engine = engine_value();
        let material = Value::Struct(vec![Value::Vector(vec![1.0, 0.5, 0.25, 1.0])]);
        let globals = Globals::new()
            .with("camera_0", Resource::Value(&camera))
            .with("engine_0", Resource::Value(&engine))
            .with("material_0", Resource::Value(&material))
            .with("color_texture_0", Resource::Texture(texture))
            .with("color_sampler_0", Resource::Sampler);
        let program = shaders
            .program(&assets, key)
            .expect("an edited built-in is interpreted");
        let shader_output = program
            .run(
                &globals,
                &[
                    Value::Struct(vec![
                        Value::Vector(vec![0.0, 0.0, 0.0]),
                        Value::Vector(vec![0.25, 0.75]),
                        Value::Vector(vec![1.0, 0.0, 0.0]),
                        Value::Vector(vec![0.0, 1.0, 0.0]),
                        Value::Vector(vec![0.0, 0.0, 1.0]),
                        Value::Vector(vec![0.0, 0.0, 2.0]),
                    ]),
                    Value::Vector(vec![0.0, 0.0, 0.0, 1.0]),
                ],
            )
            .expect("the edited shader runs");
        let Value::Struct(members) = &shader_output else {
            panic!("the shader returned {shader_output}");
        };
        let texel = texture.sample_nearest(Vec2::new(0.25, 0.75));
        assert!(
            (members[0].single().unwrap_or_default() - texel.x).abs() < 1e-6,
            "the draw ran the generated code, not the edit: {shader_output}"
        );
    }

    /// A project's own shader whose vertex stage is the engine's shared one is
    /// interpreted from its own text, because it has no generated code to run
    /// instead.
    #[test]
    fn a_project_shader_with_the_default_vertex_stage_is_interpreted() {
        let mut assets = AssetManager::new();
        let key = add_shader_with_vertex(
            &mut assets,
            "shaders/project/flat_fragment.hlsl",
            PROJECT_SHADER,
            "shaders/common_shaders/default_vertex.wgsl",
        );
        let mut shaders = InterpretedShaders::default();
        let program = shaders.program(&assets, key);
        assert!(
            program.is_some(),
            "the project shader was not interpreted: {:?}",
            Program::parse(PROJECT_SHADER).err()
        );
    }

    /// A shader with no generated code and no inputs this renderer knows keeps
    /// drawing as it did.
    #[test]
    fn a_shader_this_renderer_does_not_know_is_not_interpreted() {
        let mut assets = AssetManager::new();
        let key = add_shader(
            &mut assets,
            "shaders/project/my_shader.wgsl",
            "@fragment\nfn fs_main() -> @location(0) vec4<f32>\n{\n    return vec4<f32>(1.0f);\n}",
        );
        let mut shaders = InterpretedShaders::default();
        assert!(shaders.program(&assets, key).is_none());
    }

    /// Text that does not parse leaves the shader on its generated code instead
    /// of drawing nothing.
    #[test]
    fn a_shader_that_does_not_parse_is_not_interpreted() {
        let mut assets = AssetManager::new();
        let key = add_shader(
            &mut assets,
            "shaders/builtin_shaders/unlit_fragment.hlsl",
            "this is not wgsl",
        );
        let mut shaders = InterpretedShaders::default();
        assert!(shaders.program(&assets, key).is_none());
    }

    /// The camera the unlit shader reads: the position it measures fog from,
    /// and two matrices its fragment stage never uses.
    fn camera_value() -> Value {
        let matrix_storage = || {
            Value::Struct(vec![Value::Array(vec![
                Value::Vector(vec![
                    0.0, 0.0, 0.0, 0.0
                ]);
                4
            ])])
        };
        Value::Struct(vec![
            Value::Vector(vec![0.0, 0.0, -4.0]),
            matrix_storage(),
            matrix_storage(),
        ])
    }

    /// The engine's fog values with no density, so the fog leaves a colour as it
    /// is.
    fn engine_value() -> Value {
        Value::Struct(vec![Value::Vector(vec![0.5, 0.6, 0.7]), Value::Float(0.0)])
    }

    /// A display to draw a triangle into, and the depth buffer the triangle is
    /// tested against.
    fn display(width: u32, height: u32) -> (crate::framebuffer::Framebuffer, Vec<u16>) {
        let framebuffer = crate::framebuffer::Framebuffer::new(width, height);
        let depth_buffer = vec![u16::MAX; (width * height) as usize];
        (framebuffer, depth_buffer)
    }

    /// A corner at a pixel position on a `width` by `height` display, carrying the
    /// varyings an unlit triangle has and the texture coordinate `uv`.
    fn corner(x: f32, y: f32, width: f32, height: f32, uv: Vec2) -> crate::shaded::Placed {
        crate::shaded::Placed {
            clip: [x / width * 2.0 - 1.0, 1.0 - y / height * 2.0, 0.5, 1.0],
            varyings: crate::shaded::Varyings {
                world_position: Vec3::new(0.0, 0.0, 0.0),
                tangent_space_position: Vec3::new(0.0, 0.0, 0.0),
                texture_coords: uv,
                tangent: Vec3::new(1.0, 0.0, 0.0),
                bitangent: Vec3::new(0.0, 1.0, 0.0),
                normal: Vec3::new(0.0, 0.0, 1.0),
            },
        }
    }

    /// A triangle drawn through the interpreter is shaded by the shader's own
    /// text. The pixel the generated code tints comes out as the texel itself
    /// once the tint multiply is removed.
    #[test]
    fn an_edited_shader_draws_its_own_text() {
        use crate::shaded::{self, Draw, Shading};
        use pill_renderer_api::lights::LightBlock;
        use pill_renderer_api::{CullMode, RenderViewport};
        use pill_software_renderer_config::ShadingMethod;

        let tint_line = "sampled_0.xyz * material_0.tint_0.xyz";
        let edited = UNLIT.replace(tint_line, "sampled_0.xyz");
        let mut assets = AssetManager::new();
        let key = add_shader(
            &mut assets,
            "shaders/builtin_shaders/unlit_fragment.hlsl",
            &edited,
        );
        let mut shaders = InterpretedShaders::default();
        let program = shaders
            .program(&assets, key)
            .expect("an edited built-in is interpreted");

        let texels = [0xF800_u16];
        let texture = Texture2d::new(1, 1, &texels);
        let lights = LightBlock::default();
        let draw = Draw {
            camera_position: Vec3::new(0.0, 0.0, 0.0),
            view_projection: Mat4::identity(),
            tint: Vec4::new(0.0, 1.0, 0.0, 1.0),
            specularity: 0.0,
            material: None,
            slots: &[],
            lights: &lights,
            texture,
            normal_texture: shaded::neutral_normal_texture(),
            frame_size: [16.0, 16.0],
            time: [0.0; 4],
            fog_colour: Vec3::new(0.0, 0.0, 0.0),
            fog_density: 0.0,
        };
        let corners = [
            corner(1.0, 1.0, 16.0, 16.0, Vec2::new(0.0, 0.0)),
            corner(15.0, 1.0, 16.0, 16.0, Vec2::new(1.0, 0.0)),
            corner(1.0, 15.0, 16.0, 16.0, Vec2::new(0.0, 1.0)),
        ];
        let viewport = RenderViewport {
            x: 0,
            y: 0,
            width: 16,
            height: 16,
        };
        let draw_and_read_pixel = |shading| {
            let (mut framebuffer, mut depth_buffer) = display(16, 16);
            let written_pixel_count = shaded::draw_triangle(
                &mut framebuffer,
                &mut depth_buffer,
                viewport,
                corners,
                CullMode::None,
                true,
                shading,
                ShadingMethod::PerPixel,
                &draw,
            );
            assert!(written_pixel_count > 0, "the triangle wrote no pixel");
            framebuffer
                .pixel(3, 3)
                .expect("a pixel inside the triangle")
        };

        let generated_pixel = draw_and_read_pixel(Shading::generated(
            pill_shader_generated::GeneratedShader::Unlit,
        ));
        let interpreted_draw = shaded::InterpretedDraw::new(
            pill_shader_generated::GeneratedShader::Unlit,
            program.as_ref(),
            &draw,
        );
        let interpreted_pixel = draw_and_read_pixel(Shading::Interpreted(&interpreted_draw));
        assert_ne!(
            generated_pixel, interpreted_pixel,
            "the interpreter drew what the generated code draws, so the edit never ran"
        );
        // The generated stage multiplies the red texel by a green tint, so what
        // it writes is not the texel; the edited text writes the texel itself.
        assert_eq!(
            interpreted_pixel,
            crate::framebuffer::pack_rgb565_linear(1.0, 0.0, 0.0),
            "the interpreted draw is not the texel the edited shader returns"
        );
    }

    /// The conformance corpus: rewrites of the built-in shaders that the
    /// generated stage and the interpreter must draw alike.
    ///
    /// Each entry pairs a built-in, whose generated code is the oracle, with
    /// another text of the same shader that means the same maths. The two draws
    /// are compared pixel by pixel, within the tolerance stated below.
    mod conformance {
        use super::*;
        use crate::shaded::{self, Draw, Shading};
        use pill_renderer_api::lights::{DirectionalLightBlock, LightBlock};
        use pill_renderer_api::{CullMode, RenderViewport};
        use pill_shader_generated::GeneratedShader;
        use pill_shader_runtime::Texture2d;
        use pill_software_renderer_config::ShadingMethod;

        /// The one tolerance the corpus allows, measured in steps of an RGB565
        /// channel.
        ///
        /// The display stores 5 bits of red and blue and 6 bits of green, so one
        /// step is the smallest difference the picture can show. The two
        /// implementations run different code for the same maths: the
        /// translator's emitted statements on one side, the interpreter's
        /// evaluation of the text on the other. Float rounding can differ in the
        /// last bit, and a difference that survives the quantisation to RGB565 is
        /// either invisible on the display or a real disagreement.
        const TOLERANCE_STEPS: i32 = 1;

        /// Splits a packed RGB565 pixel into its red, green and blue channels,
        /// each at its own bit width.
        fn channels(pixel: u16) -> (i32, i32, i32) {
            (
                i32::from((pixel >> 11) & 0x1F),
                i32::from((pixel >> 5) & 0x3F),
                i32::from(pixel & 0x1F),
            )
        }

        /// Whether two pixels count as the same colour within the tolerance.
        fn within_tolerance(left: u16, right: u16) -> bool {
            let (left_red, left_green, left_blue) = channels(left);
            let (right_red, right_green, right_blue) = channels(right);
            (left_red - right_red).abs() <= TOLERANCE_STEPS
                && (left_green - right_green).abs() <= TOLERANCE_STEPS
                && (left_blue - right_blue).abs() <= TOLERANCE_STEPS
        }

        /// Returns the first pixel where the two displays disagree, described so a
        /// failure names the pixel and both colours, or a note about their sizes
        /// when the displays are not the same size. `None` when they agree.
        fn first_disagreement(generated: &[u16], interpreted: &[u16]) -> Option<String> {
            if generated.len() != interpreted.len() {
                return Some(format!(
                    "the displays differ in size: {} against {}",
                    generated.len(),
                    interpreted.len()
                ));
            }
            for (index, (left, right)) in generated.iter().zip(interpreted).enumerate() {
                if !within_tolerance(*left, *right) {
                    let column = index % 16;
                    let row = index / 16;
                    return Some(format!(
                        "pixel ({column}, {row}) is {left:#06x} generated against {right:#06x} interpreted"
                    ));
                }
            }
            None
        }

        /// Returns the asset path a built-in's fragment shader lives at. The
        /// interpreter compares the file stem of that path with the built-in
        /// table, which is how it recognises the shader a text belongs to.
        fn built_in_asset(base: GeneratedShader) -> &'static str {
            match base {
                GeneratedShader::Unlit => "shaders/builtin_shaders/unlit_fragment.hlsl",
                GeneratedShader::Lambert => "shaders/builtin_shaders/lambert_fragment.hlsl",
                GeneratedShader::Toon => "shaders/builtin_shaders/toon_fragment.hlsl",
                GeneratedShader::SimpleLit => "shaders/builtin_shaders/simple_lit_fragment.hlsl",
            }
        }

        /// The light rig every corpus draw uses: one white directional light
        /// pointing along +z, which is the way the corners' normals point, plus a
        /// little ambient light. The unlit entries ignore it. The lambert entry
        /// adds the light up, so it is lit rather than black.
        fn light_rig() -> LightBlock {
            let mut lights = LightBlock::new();
            let light_pushed = lights.push_directional(DirectionalLightBlock {
                direction: [0.0, 0.0, 1.0],
                intensity: 1.0,
                colour: [1.0, 1.0, 1.0],
                casts_shadows: 0.0,
            });
            assert!(light_pushed, "the rig has room for one light");
            lights.add_ambient([0.1, 0.1, 0.1], 1.0);
            lights
        }

        /// Draws one triangle of `base`'s shader through both implementations and
        /// returns the two displays' pixels: the generated stage's first, the
        /// interpreted text's second.
        ///
        /// The first draw runs the code the translator generated for the
        /// built-in. The second runs `text` through the interpreter.
        ///
        /// Every entry draws with the same inputs: a two by two texel map of red,
        /// green, blue and white, a tint whose three channels are all inside
        /// 0..=1, and the light rig above. An entry may therefore hold for these
        /// inputs without holding for all of them, and says so in its `why`.
        fn draw_both_ways(base: GeneratedShader, text: &str) -> (Vec<u16>, Vec<u16>) {
            let mut assets = AssetManager::new();
            let key = add_shader(&mut assets, built_in_asset(base), text);
            let mut shaders = InterpretedShaders::default();
            let program = shaders
                .program(&assets, key)
                .expect("the corpus text is interpreted, not the generated stage");

            let texture = Texture2d::new(2, 2, &TEXELS);
            let lights = light_rig();
            let draw = Draw {
                camera_position: Vec3::new(0.0, 0.0, 0.0),
                view_projection: Mat4::identity(),
                tint: Vec4::new(0.8, 0.6, 0.4, 1.0),
                specularity: 0.0,
                material: None,
                slots: &[],
                lights: &lights,
                texture,
                normal_texture: shaded::neutral_normal_texture(),
                frame_size: [16.0, 16.0],
                time: [0.0; 4],
                fog_colour: Vec3::new(0.0, 0.0, 0.0),
                fog_density: 0.0,
            };
            let corners = [
                corner(1.0, 1.0, 16.0, 16.0, Vec2::new(0.0, 0.0)),
                corner(15.0, 1.0, 16.0, 16.0, Vec2::new(1.0, 0.0)),
                corner(1.0, 15.0, 16.0, 16.0, Vec2::new(0.0, 1.0)),
            ];
            let viewport = RenderViewport {
                x: 0,
                y: 0,
                width: 16,
                height: 16,
            };
            let draw_display = |shading| {
                let (mut framebuffer, mut depth_buffer) = display(16, 16);
                let written_pixel_count = shaded::draw_triangle(
                    &mut framebuffer,
                    &mut depth_buffer,
                    viewport,
                    corners,
                    CullMode::None,
                    true,
                    shading,
                    ShadingMethod::PerPixel,
                    &draw,
                );
                assert!(written_pixel_count > 0, "the triangle wrote no pixel");
                framebuffer
            };
            let generated = draw_display(Shading::generated(base));
            let interpreted_draw = shaded::InterpretedDraw::new(base, program.as_ref(), &draw);
            let interpreted = draw_display(Shading::Interpreted(&interpreted_draw));
            assert!(
                is_informative(&generated),
                "the draw painted one colour ({}), so a disagreement could not show",
                generated.pixels()[0]
            );
            (generated.pixels().to_vec(), interpreted.pixels().to_vec())
        }

        /// Whether a drawn display is worth comparing: it holds at least one pixel
        /// that is not black, and at least one pixel that differs from the first.
        fn is_informative(display: &crate::framebuffer::Framebuffer) -> bool {
            let pixels = display.pixels();
            pixels.iter().any(|pixel| *pixel != 0) && pixels.iter().any(|pixel| *pixel != pixels[0])
        }

        /// A rewrite of the unlit shader that swaps the order of one multiply
        /// draws the same picture as the generated stage, within the tolerance.
        /// That is what every corpus entry asserts.
        #[test]
        fn an_equivalent_rewrite_draws_the_same_pixels() {
            let rewrite = UNLIT.replace(
                "sampled_0.xyz * material_0.tint_0.xyz",
                "material_0.tint_0.xyz * sampled_0.xyz",
            );
            assert_ne!(
                rewrite, UNLIT,
                "the rewrite changed nothing, so the draw would run the generated stage"
            );

            let (generated, interpreted) = draw_both_ways(GeneratedShader::Unlit, &rewrite);

            assert_eq!(
                first_disagreement(&generated, &interpreted),
                None,
                "the two implementations disagree on an equivalent rewrite"
            );
        }

        /// The comparison does catch a rewrite that changes the picture, so a
        /// corpus entry cannot pass by never running. Dropping the tint multiply
        /// is the edit the interpreter's own test proves changes the output.
        #[test]
        fn a_rewrite_that_changes_the_picture_is_caught() {
            let changed = UNLIT.replace("sampled_0.xyz * material_0.tint_0.xyz", "sampled_0.xyz");

            let (generated, interpreted) = draw_both_ways(GeneratedShader::Unlit, &changed);

            assert!(
                first_disagreement(&generated, &interpreted).is_some(),
                "a rewrite that changes the picture compared equal"
            );
        }

        /// One corpus entry: a built-in whose generated code is the oracle, and a
        /// rewrite of that shader's text which must draw the same picture.
        struct CorpusEntry {
            /// The construct the rewrite uses, named in the failure message.
            name: &'static str,
            /// The built-in the generated stage draws.
            base: GeneratedShader,
            /// The same shader, written another way.
            text: String,
            /// Why the rewrite cannot change the picture under this draw's
            /// inputs.
            why: &'static str,
        }

        /// Returns `source` with `from` replaced by `to`, and fails when `from` is
        /// not there, so an entry cannot quietly compare a shader with itself.
        fn rewritten(source: &str, from: &str, to: &str) -> String {
            let text = source.replace(from, to);
            assert_ne!(
                text, source,
                "the rewrite of '{from}' found nothing to change, so the entry would draw the built-in"
            );
            text
        }

        /// The corpus: rewrites of the built-in shaders that the generated stage
        /// and the interpreter must draw alike.
        ///
        /// Each entry names one construct the two implementations must agree on:
        /// multiplication in either order, another spelling of a swizzle, a
        /// function that returns its input unchanged, or a mix weighted to one
        /// end. The constructs are split across the unlit shader and the lit one,
        /// so a disagreement names the construct rather than the shader. An entry
        /// that depends on the draw's values says which values it needs.
        fn corpus() -> Vec<CorpusEntry> {
            let tinted = "sampled_0.xyz * material_0.tint_0.xyz";
            let albedo = "sampled_0.xyz * material_0.base_color_0.xyz";
            vec![
                CorpusEntry {
                    name: "the tint multiply in the other order",
                    base: GeneratedShader::Unlit,
                    text: rewritten(UNLIT, tinted, "material_0.tint_0.xyz * sampled_0.xyz"),
                    why: "float multiplication is exact in either order",
                },
                CorpusEntry {
                    name: "the swizzle spelled rgb",
                    base: GeneratedShader::Unlit,
                    text: rewritten(UNLIT, "sampled_0.xyz", "sampled_0.rgb"),
                    why: "rgb and xyz name the same three components in the same order",
                },
                CorpusEntry {
                    name: "a multiply by one",
                    base: GeneratedShader::Unlit,
                    text: rewritten(
                        UNLIT,
                        tinted,
                        "sampled_0.xyz * vec3<f32>(1.0) * material_0.tint_0.xyz",
                    ),
                    why: "multiplying by one is exact, so the product is unchanged",
                },
                CorpusEntry {
                    name: "a saturate over a product already in range",
                    base: GeneratedShader::Unlit,
                    text: rewritten(UNLIT, tinted, &format!("saturate({tinted})")),
                    why: "both factors are colour channels in 0..=1, so the product is in range",
                },
                CorpusEntry {
                    name: "a clamp over a product already in range",
                    base: GeneratedShader::Unlit,
                    text: rewritten(
                        UNLIT,
                        tinted,
                        &format!("clamp({tinted}, vec3<f32>(0.0), vec3<f32>(1.0))"),
                    ),
                    why: "both factors are colour channels in 0..=1, so the clamp returns the product",
                },
                CorpusEntry {
                    name: "a mix weighted all the way to its second argument",
                    base: GeneratedShader::Unlit,
                    text: rewritten(
                        UNLIT,
                        tinted,
                        &format!("mix(vec3<f32>(0.0), {tinted}, vec3<f32>(1.0))"),
                    ),
                    why: "mixed from zero, one times the value is the value",
                },
                CorpusEntry {
                    name: "the lambert albedo multiply in the other order",
                    base: GeneratedShader::Lambert,
                    text: rewritten(LAMBERT, albedo, "material_0.base_color_0.xyz * sampled_0.xyz"),
                    why: "float multiplication is exact in either order, so the lit sum sees the same albedo",
                },
            ]
        }

        /// Every corpus entry draws the same picture as the generated stage,
        /// within the tolerance. This is the corpus's whole claim: one place where
        /// a rewrite of a built-in shader must give the same pixels as the code
        /// generated for it.
        #[test]
        fn every_corpus_entry_draws_what_the_generated_stage_draws() {
            let corpus_entries = corpus();
            assert!(
                corpus_entries.len() >= 5,
                "the corpus holds {} entries, too few to cover the constructs",
                corpus_entries.len()
            );

            for entry in &corpus_entries {
                let (generated, interpreted) = draw_both_ways(entry.base, &entry.text);

                assert_eq!(
                    first_disagreement(&generated, &interpreted),
                    None,
                    "the corpus entry '{}' disagrees, although {}",
                    entry.name,
                    entry.why
                );
            }
        }
    }
}
