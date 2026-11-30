//! The shaders a draw runs as their own text: a built-in whose text was edited
//! is interpreted on the processor instead of falling back to the flat tier.
//!
//! # Responsibilities
//!
//! - Decide, for one shader asset, whether a draw runs the code the translator
//!   generated for it or a program interpreted from the text the asset carries
//!   ([`InterpretedShaders::program`]).
//! - Hold that program once per content version of the asset, and rebuild it
//!   when the text moves, which is what makes an edit reach a draw without a
//!   build.
//!
//! # Design
//!
//! A built-in's generated code is what its draws run as long as the shader's
//! text still matches the text that code was generated from. An edit breaks
//! that match, and there is nothing to rebuild: the shader is parsed and
//! evaluated here instead, which is the whole point of interpreting it.
//!
//! Only a built-in is interpreted here. A project's own shader has no generated
//! code and no input shape this renderer knows, so it keeps drawing flat until
//! the vertex stage is interpreted too; interpreting it here would run a shader
//! against inputs that are not its own.
//!
//! The whole module is behind the `interpreter` feature, because parsing WGSL
//! links `naga` and a device build must not carry it. The development host turns
//! the feature on; every other build leaves it off and draws as it did.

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
    /// One entry per shader a draw asked about.
    entries: Vec<Entry>,
}

/// What one shader asset was read as, at one content version.
struct Entry {
    /// The asset the program was built for.
    key: AssetKey,
    /// The asset's content version when it was read.
    version: u64,
    /// The program to run, or `None` when the asset's generated code still
    /// describes it.
    program: Option<Arc<Program>>,
}

impl InterpretedShaders {
    /// The program a draw runs for `key`, when the shader it names is one this
    /// renderer can run from its own text: an edited built-in, or a project's
    /// shader whose vertex stage is the shared default one.
    ///
    /// `None` means the draw runs the generated code it already has - the
    /// shader is unchanged, or it is one this renderer cannot interpret - so the
    /// caller keeps the path it had. The program is handed out behind an `Arc`
    /// so a draw can hold it while it writes into the depth buffer the same
    /// rasterizer owns.
    pub fn program(&mut self, assets: &AssetManager, key: AssetKey) -> Option<Arc<Program>> {
        let handle = handle_from_key::<Shader>(key);
        let version = assets.content_version(handle)?;
        let index = match self
            .entries
            .iter()
            .position(|entry| entry.key == key && entry.version == version)
        {
            Some(index) => index,
            None => {
                let asset = assets.get(handle)?;
                let program = interpret(asset).map(Arc::new);
                self.entries.retain(|entry| entry.key != key);
                self.entries.push(Entry {
                    key,
                    version,
                    program,
                });
                self.entries.len() - 1
            }
        };
        self.entries[index].program.clone()
    }

    /// Whether any shader in the tree is interpreted, which is what a caller
    /// asks before it draws a frame differently.
    pub fn is_empty(&self) -> bool {
        self.entries.iter().all(|entry| entry.program.is_none())
    }
}

/// The program a shader's own text describes, or `None` when the text is the
/// one its generated code came from, or when the shader is one this renderer has
/// no inputs for.
///
/// A built-in is interpreted when the person edited it, and keeps its generated
/// code while the text still matches. A project's own shader has no generated
/// code at all, so its text is the only thing it can run, and this renderer
/// knows the inputs of one whose vertex stage is the shared default stage every
/// built-in is drawn with.
fn interpret(shader: &Shader) -> Option<Program> {
    if built_in(&shader.name).is_some() {
        return match choose(&shader.name, &shader.fragment_wgsl) {
            Ok(Execution::Generated(_)) => None,
            Ok(Execution::Interpreted(program)) => Some(*program),
            // A shader that does not parse is one the draw cannot run: it keeps
            // the generated code it has rather than drawing nothing.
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
fn shader_with(assets: &mut AssetManager, name: &str, fragment: &str) -> AssetKey {
    shader_with_vertex(assets, name, fragment, "")
}

/// The key of a shader asset holding `fragment` as its text and `vertex` as the
/// vertex stage it pairs with, for the tests.
#[cfg(test)]
fn shader_with_vertex(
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
        "../../../../pill_rendering_core/modules/runtime/shaders/res/shaders/builtin_shaders/unlit_fragment.wgsl"
    );

    /// Four texels a sample can land on: red, green, blue and white.
    const TEXELS: [u16; 4] = [0xF800, 0x07E0, 0x001F, 0xFFFF];

    /// An unchanged built-in keeps its generated code: there is nothing to
    /// interpret, so the draw runs what the translator emitted.
    #[test]
    fn an_unchanged_built_in_is_not_interpreted() {
        let mut assets = AssetManager::new();
        let key = shader_with(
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
        let key = shader_with(
            &mut assets,
            "shaders/builtin_shaders/unlit_fragment.hlsl",
            &edited,
        );
        let mut shaders = InterpretedShaders::default();

        let texels = Texture2d::new(2, 2, &TEXELS);
        let camera = camera_value();
        let engine = engine_value();
        let material = Value::Struct(vec![Value::Vector(vec![1.0, 0.5, 0.25, 1.0])]);
        let globals = Globals::new()
            .with("camera_0", Resource::Value(&camera))
            .with("engine_0", Resource::Value(&engine))
            .with("material_0", Resource::Value(&material))
            .with("color_texture_0", Resource::Texture(texels))
            .with("color_sampler_0", Resource::Sampler);
        let program = shaders
            .program(&assets, key)
            .expect("an edited built-in is interpreted");
        let output = program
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
        let Value::Struct(members) = &output else {
            panic!("the shader returned {output}");
        };
        let texel = texels.sample_nearest(Vec2::new(0.25, 0.75));
        assert!(
            (members[0].single().unwrap_or_default() - texel.x).abs() < 1e-6,
            "the draw ran the generated code, not the edit: {output}"
        );
    }

    /// A project's own shader whose vertex stage is the engine's shared one is
    /// interpreted from its own text, because it has no generated code to run
    /// instead.
    #[test]
    fn a_project_shader_with_the_default_vertex_stage_is_interpreted() {
        let mut assets = AssetManager::new();
        let key = shader_with_vertex(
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

    /// A shader this renderer has no generated code for and no inputs it knows
    /// keeps drawing as it did.
    #[test]
    fn a_shader_this_renderer_does_not_know_is_not_interpreted() {
        let mut assets = AssetManager::new();
        let key = shader_with(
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
        let key = shader_with(
            &mut assets,
            "shaders/builtin_shaders/unlit_fragment.hlsl",
            "this is not wgsl",
        );
        let mut shaders = InterpretedShaders::default();
        assert!(shaders.program(&assets, key).is_none());
    }

    /// The camera the unlit shader reads: where it is, and two matrices its
    /// fragment stage never uses.
    fn camera_value() -> Value {
        let storage = || {
            Value::Struct(vec![Value::Array(vec![
                Value::Vector(vec![
                    0.0, 0.0, 0.0, 0.0
                ]);
                4
            ])])
        };
        Value::Struct(vec![
            Value::Vector(vec![0.0, 0.0, -4.0]),
            storage(),
            storage(),
        ])
    }

    /// The engine's fog, with no density, so the shader returns its colour.
    fn engine_value() -> Value {
        Value::Struct(vec![Value::Vector(vec![0.5, 0.6, 0.7]), Value::Float(0.0)])
    }

    /// A panel to draw a triangle into, and the depth buffer it tests against.
    fn panel(width: u32, height: u32) -> (crate::framebuffer::Framebuffer, Vec<u16>) {
        let framebuffer = crate::framebuffer::Framebuffer::new(width, height);
        let depth = vec![u16::MAX; (width * height) as usize];
        (framebuffer, depth)
    }

    /// A corner at a panel position of a `width` by `height` panel, with the
    /// varyings a flat, unlit triangle carries and the texture coordinate `uv`.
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
    /// text: the pixel the generated code tints comes out as the texel itself
    /// once the tint multiply is edited away.
    #[test]
    fn an_edited_shader_draws_its_own_text() {
        use crate::shaded::{self, Draw, Shading};
        use pill_renderer_api::lights::LightBlock;
        use pill_renderer_api::{CullMode, RenderViewport, ShadingTier};

        let tint_line = "sampled_0.xyz * material_0.tint_0.xyz";
        let edited = UNLIT.replace(tint_line, "sampled_0.xyz");
        let mut assets = AssetManager::new();
        let key = shader_with(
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
        let drawn = |shading| {
            let (mut framebuffer, mut depth) = panel(16, 16);
            let written = shaded::draw_triangle(
                &mut framebuffer,
                &mut depth,
                viewport,
                corners,
                CullMode::None,
                true,
                shading,
                ShadingTier::PerPixel,
                &draw,
            );
            assert!(written > 0, "the triangle wrote no pixel");
            framebuffer
                .pixel(3, 3)
                .expect("a pixel inside the triangle")
        };

        let generated = drawn(Shading::generated(
            pill_shader_generated::GeneratedShader::Unlit,
        ));
        let interpreted_draw = shaded::InterpretedDraw::new(
            pill_shader_generated::GeneratedShader::Unlit,
            program.as_ref(),
            &draw,
        );
        let interpreted = drawn(Shading::Interpreted(&interpreted_draw));
        assert_ne!(
            generated, interpreted,
            "the interpreter drew what the generated code draws, so the edit never ran"
        );
        // The generated stage multiplies the red texel by a green tint, so what
        // it writes is not the texel; the edited text writes the texel itself.
        assert_eq!(
            interpreted,
            crate::framebuffer::pack_rgb565_linear(1.0, 0.0, 0.0),
            "the interpreted draw is not the texel the edited shader returns"
        );
    }
}
