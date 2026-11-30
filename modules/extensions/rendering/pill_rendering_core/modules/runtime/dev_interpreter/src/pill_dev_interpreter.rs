//! Runs a shader's WGSL on the processor, so an edit to a shader is seen
//! without rebuilding anything.
//!
//! # Responsibilities
//!
//! - Parse a shader stage's text with the same front end the translator uses,
//!   and refuse one that does not validate ([`Program::parse`]).
//! - Evaluate the stage for one set of globals and one set of inputs, and answer
//!   with the value it returns ([`Program::run`]).
//! - Hold what a shader's globals are bound to for one draw ([`Globals`],
//!   [`Resource`]) and the values it computes with ([`Value`]).
//!
//! # Design
//!
//! This is the second execution path over one front end: the translator emits
//! Rust from naga's IR and this crate evaluates the same IR, so an unchanged
//! built-in keeps running its generated code while an edited shader runs here as
//! data. Both compute with [`pill_shader_runtime`], which is what keeps an
//! interpretation and a generated draw from disagreeing about the maths.
//!
//! The walk covers the fragment statements and expressions the engine's shaders
//! use today and names the first one it does not cover, so a shader that
//! outgrows it is refused instead of run wrong. It is a development tool: device
//! builds never link this crate, which is why naga stays out of theirs.

// Module tree
/// Reading a uniform buffer's bytes as the values a shader computes with.
pub mod bytes;
mod evaluator;
/// What a shader's values and bindings are while it runs.
pub mod value;

// External crates
use naga::valid::{Capabilities, ValidationFlags, Validator};
use pill_shader_generated::GeneratedShader;

// Current crate
use crate::evaluator::{Argument, Run};
pub use value::{Globals, Resource, Value};

// =============================================================================
// Program
// =============================================================================

/// One shader stage, ready to be run.
pub struct Program {
    /// The validated module the text describes.
    module: naga::Module,
    /// The entry point the stage runs.
    entry: usize,
}

impl Program {
    /// Parses and validates one stage's WGSL.
    ///
    /// # Errors
    ///
    /// Returns what naga said about text that does not parse or does not
    /// validate, and refuses a module with no entry point.
    pub fn parse(source: &str) -> Result<Self, String> {
        let module =
            naga::front::wgsl::parse_str(source).map_err(|error| error.emit_to_string(source))?;
        Validator::new(ValidationFlags::all(), Capabilities::all())
            .validate(&module)
            .map_err(|error| error.to_string())?;
        if module.entry_points.is_empty() {
            return Err("the shader has no entry point".to_string());
        }
        Ok(Self { module, entry: 0 })
    }

    /// The name of each global the stage declares, in declaration order.
    pub fn global_names(&self) -> Vec<String> {
        self.module
            .global_variables
            .iter()
            .filter_map(|(_, global)| global.name.clone())
            .collect()
    }

    /// Every uniform buffer the stage declares: the name the shader binds it
    /// under, where it binds it, and where each of its members sits.
    ///
    /// A caller that fills a buffer from data of its own - a material's
    /// parameters, say - writes the bytes at the offsets this hands back, so the
    /// shader reads what it asked for without the caller knowing the layout
    /// rules.
    ///
    /// # Errors
    ///
    /// Returns what naga says about a type the module declares that it cannot
    /// lay out.
    pub fn uniform_blocks(&self) -> Result<Vec<bytes::UniformBlock>, String> {
        bytes::uniform_blocks(&self.module)
    }

    /// The location each of the stage's inputs is bound at, in the order the
    /// entry point takes them.
    ///
    /// A stage's input is one struct of varyings in the engine's shaders, and
    /// each member of it names the location it arrives at, so a caller that has
    /// its own value for a location can hand the stage exactly the value it asks
    /// for without counting members.
    pub fn input_locations(&self) -> Vec<u32> {
        let entry = &self.module.entry_points[self.entry];
        let Some(argument) = entry.function.arguments.first() else {
            return Vec::new();
        };
        let naga::TypeInner::Struct { members, .. } = &self.module.types[argument.ty].inner else {
            return Vec::new();
        };
        members
            .iter()
            .filter_map(|member| match member.binding {
                Some(naga::Binding::Location { location, .. }) => Some(location),
                _ => None,
            })
            .collect()
    }

    /// Runs the stage for `globals`, handed `inputs` in the order its entry
    /// point declares them, and answers with the value it returns.
    ///
    /// # Errors
    ///
    /// Returns what the shader asked for that this interpreter does not cover,
    /// names it, and says which helper it happened in.
    pub fn run(&self, globals: &Globals<'_>, inputs: &[Value]) -> Result<Value, String> {
        let entry = &self.module.entry_points[self.entry];
        let arguments: Vec<Argument> = inputs.iter().cloned().map(Argument::Value).collect();
        if arguments.len() != entry.function.arguments.len() {
            return Err(format!(
                "{} takes {} inputs but was handed {}",
                entry.name,
                entry.function.arguments.len(),
                arguments.len()
            ));
        }
        let mut run = Run::new(&self.module, globals, &entry.function, arguments);
        run.execute()
    }
}

// =============================================================================
// Execution
// =============================================================================

/// The text each built-in shader's generated code was generated from.
///
/// A shader asset carries its text, so comparing the two is what says whether
/// the generated code still describes the shader the project has.
const BUILT_IN_SOURCES: [(&str, GeneratedShader, &str); 4] = [
    (
        "unlit_fragment",
        GeneratedShader::Unlit,
        include_str!("../../shaders/res/shaders/builtin_shaders/unlit_fragment.wgsl"),
    ),
    (
        "lambert_fragment",
        GeneratedShader::Lambert,
        include_str!("../../shaders/res/shaders/builtin_shaders/lambert_fragment.wgsl"),
    ),
    (
        "toon_fragment",
        GeneratedShader::Toon,
        include_str!("../../shaders/res/shaders/builtin_shaders/toon_fragment.wgsl"),
    ),
    (
        "default_lit_fragment",
        GeneratedShader::SimpleLit,
        include_str!("../../shaders/res/shaders/simple_pipeline/default_lit_fragment.wgsl"),
    ),
];

/// How a drawn shader is run.
pub enum Execution {
    /// The code the translator generated for it, which is what an unchanged
    /// built-in runs.
    Generated(GeneratedShader),
    /// The shader's own text, evaluated per pixel here.
    Interpreted(Box<Program>),
}

/// The built-in whose generated code came from a shader with this name.
pub fn built_in(name: &str) -> Option<GeneratedShader> {
    let stem = name
        .rsplit('/')
        .next()
        .unwrap_or(name)
        .split('.')
        .next()
        .unwrap_or(name);
    BUILT_IN_SOURCES
        .iter()
        .find(|(built_in, _, _)| *built_in == stem)
        .map(|(_, shader, _)| *shader)
}

/// Chooses how the shader imported as `name` runs, given the text its asset
/// carries.
///
/// A built-in whose text still matches the text its generated code came from
/// runs its generated code; anything else - an edited built-in or a shader with
/// no generated code at all - is interpreted from its text.
///
/// # Errors
///
/// Returns what naga said about text that does not parse or does not validate.
pub fn choose(name: &str, source: &str) -> Result<Execution, String> {
    let stem = name
        .rsplit('/')
        .next()
        .unwrap_or(name)
        .split('.')
        .next()
        .unwrap_or(name);
    for (built_in_name, shader, generated_from) in BUILT_IN_SOURCES {
        if built_in_name != stem {
            continue;
        }
        if same_text(source, generated_from) {
            return Ok(Execution::Generated(shader));
        }
        return Ok(Execution::Interpreted(Box::new(Program::parse(source)?)));
    }
    Ok(Execution::Interpreted(Box::new(Program::parse(source)?)))
}

/// Whether two shader texts describe the same shader, whatever their line
/// endings and trailing whitespace.
fn same_text(left: &str, right: &str) -> bool {
    fn normalise(text: &str) -> String {
        text.replace("\r\n", "\n").trim().to_string()
    }
    normalise(left) == normalise(right)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_shader_generated::{lambert, simple_lit, toon, unlit};
    use pill_shader_runtime::{Mat4, Texture2d, Vec2, Vec3, Vec4};

    /// The shader text this test interprets, which is the one the built-in
    /// fragment stage is generated from.
    const UNLIT: &str =
        include_str!("../../shaders/res/shaders/builtin_shaders/unlit_fragment.wgsl");

    /// Four texels a sample can land on: red, green, blue and white.
    const TEXELS: [u16; 4] = [0xF800, 0x07E0, 0x001F, 0xFFFF];

    /// One pixel's inputs, as the vertex stage would have handed them over.
    fn inputs() -> Value {
        Value::Struct(vec![
            Value::Vector(vec![0.0, 0.0, 0.0]),
            Value::Vector(vec![0.25, 0.75]),
            Value::Vector(vec![1.0, 0.0, 0.0]),
            Value::Vector(vec![0.0, 1.0, 0.0]),
            Value::Vector(vec![0.0, 0.0, 1.0]),
            Value::Vector(vec![0.0, 0.0, 2.0]),
        ])
    }

    /// The camera the shader reads: where it is, and two matrices the fragment
    /// stage of this shader never uses.
    fn empty_matrix() -> Mat4 {
        Mat4::from_columns([
            Vec4::new(0.0, 0.0, 0.0, 0.0),
            Vec4::new(0.0, 0.0, 0.0, 0.0),
            Vec4::new(0.0, 0.0, 0.0, 0.0),
            Vec4::new(0.0, 0.0, 0.0, 0.0),
        ])
    }

    /// What a uniform buffer holds, as the layout the shader declares describes
    /// it: the camera's position, its two matrices, and the tint's four
    /// channels.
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

    /// The engine's fog, as its uniform buffer holds it.
    fn engine_value(density: f32) -> Value {
        Value::Struct(vec![
            Value::Vector(vec![0.5, 0.6, 0.7]),
            Value::Float(density),
        ])
    }

    /// The bindings the shader reads, as the draw would bind them.
    fn bindings<'a>(
        texture: Texture2d<'a>,
        camera: &'a Value,
        engine: &'a Value,
        tint: &'a Value,
    ) -> Globals<'a> {
        Globals::new()
            .with("camera_0", Resource::Value(camera))
            .with("engine_0", Resource::Value(engine))
            .with("material_0", Resource::Value(tint))
            .with("color_texture_0", Resource::Texture(texture))
            .with("color_sampler_0", Resource::Sampler)
    }

    /// The numbers of the one output a fragment stage returns.
    fn output(value: &Value) -> Vec<f32> {
        let Value::Struct(members) = value else {
            panic!("the shader returned {}, not a struct", value.shape());
        };
        members[0]
            .numbers()
            .map(<[f32]>::to_vec)
            .expect("the output is a vector")
    }

    /// An interpreted shader computes what the generated code for the same
    /// shader computes, for the same inputs and the same bindings.
    #[test]
    fn the_interpreter_agrees_with_the_generated_shader() {
        let texels = Texture2d::new(2, 2, &TEXELS);
        let program = Program::parse(UNLIT).expect("the unlit shader parses");
        let tint = [1.0, 0.5, 0.25, 1.0];
        let fog = 0.1;
        let camera = camera_value();
        let engine = engine_value(fog);
        let material = Value::Struct(vec![Value::Vector(tint.to_vec())]);
        let globals = bindings(texels, &camera, &engine, &material);
        let interpreted = program
            .run(
                &globals,
                &[inputs(), Value::Vector(vec![0.0, 0.0, 0.0, 1.0])],
            )
            .expect("the unlit shader runs");
        let interpreted = output(&interpreted);

        let generated = unlit::fragment(
            &unlit::pixelInput_0 {
                tangent_space_position_0: Vec3::new(0.0, 0.0, 0.0),
                vertex_texture_coords_0: Vec2::new(0.25, 0.75),
                TBN_tangent_0: Vec3::new(1.0, 0.0, 0.0),
                TBN_bitangent_0: Vec3::new(0.0, 1.0, 0.0),
                TBN_normal_0: Vec3::new(0.0, 0.0, 1.0),
                world_position_1: Vec3::new(0.0, 0.0, 2.0),
            },
            Vec4::new(0.0, 0.0, 0.0, 1.0),
            &texels,
            &unlit::MaterialParams_std140_0 {
                tint_0: Vec4::new(tint[0], tint[1], tint[2], tint[3]),
            },
            &unlit::CameraParams_std140_0 {
                camera_position_0: Vec3::new(0.0, 0.0, -4.0),
                camera_view_projection_0: empty_matrix(),
                camera_inverse_view_projection_0: empty_matrix(),
            },
            &unlit::EngineParams_std140_0 {
                fog_color_0: Vec3::new(0.5, 0.6, 0.7),
                fog_density_0: fog,
            },
        );
        let generated = vec![
            generated.output_0.x,
            generated.output_0.y,
            generated.output_0.z,
            generated.output_0.w,
        ];

        assert_eq!(interpreted.len(), generated.len());
        for (index, (left, right)) in interpreted.iter().zip(&generated).enumerate() {
            assert!(
                (left - right).abs() < 1e-6,
                "channel {index} differs: {left} interpreted, {right} generated"
            );
        }
    }

    /// A shader whose text changed runs its new text, which is the whole point
    /// of interpreting it: no build, no generated code.
    #[test]
    fn an_edited_shader_runs_its_new_text() {
        let tint_line = "sampled_0.xyz * material_0.tint_0.xyz";
        assert!(
            UNLIT.contains(tint_line),
            "the unlit shader no longer multiplies by the tint"
        );
        let edited = UNLIT.replace(tint_line, "sampled_0.xyz");
        let program = Program::parse(&edited).expect("the edited shader parses");

        let texels = Texture2d::new(2, 2, &TEXELS);
        let camera = camera_value();
        let engine = engine_value(0.0);
        let material = Value::Struct(vec![Value::Vector(vec![1.0, 0.5, 0.25, 1.0])]);
        let globals = bindings(texels, &camera, &engine, &material);
        let pixel = || vec![inputs(), Value::Vector(vec![0.0, 0.0, 0.0, 1.0])];
        let lit = Program::parse(UNLIT).expect("the unlit shader parses");
        let edited = output(&program.run(&globals, &pixel()).expect("the edit runs"));
        let original = output(&lit.run(&globals, &pixel()).expect("the original runs"));

        assert_ne!(edited, original, "the edit changed nothing");
        // With no fog and no tint, the edited shader returns the texel itself.
        let texel = texels.sample_nearest(Vec2::new(0.25, 0.75));
        assert!(
            (edited[0] - texel.x).abs() < 1e-6,
            "the edit was not applied: {edited:?} against {texel:?}"
        );
    }

    /// The lambert shader's text, whose fragment stage sums its lights in a
    /// loop over the counts the draw hands it.
    const LAMBERT: &str =
        include_str!("../../shaders/res/shaders/builtin_shaders/lambert_fragment.wgsl");

    /// What the lights buffer holds when the draw has no light: the loop the
    /// shader sums its lights in runs zero times, so both paths return the
    /// albedo times the ambient.
    fn lights_value() -> Value {
        let light = || {
            Value::Struct(vec![
                Value::Vector(vec![0.0, 0.0, 1.0]),
                Value::Float(0.0),
                Value::Vector(vec![0.0, 0.0, 0.0]),
                Value::Float(0.0),
            ])
        };
        let directional = Value::Struct(vec![Value::Array(vec![light(); 4])]);
        Value::Struct(vec![
            directional,
            Value::Vector(vec![0.5, 0.5, 0.5, 1.0]),
            Value::Vector(vec![0.0, 0.0, 0.0, 0.0]),
        ])
    }

    /// A shader with a loop and an integer counter runs, and computes what its
    /// generated code computes: the interpreter covers the light loop the
    /// built-ins sum their lights in.
    #[test]
    fn a_loop_over_the_lights_agrees_with_the_generated_shader() {
        let texels = Texture2d::new(2, 2, &TEXELS);
        let program = Program::parse(LAMBERT).expect("the lambert shader parses");
        let camera = camera_value();
        let engine = engine_value(0.0);
        let material = Value::Struct(vec![Value::Vector(vec![1.0, 0.5, 0.25, 1.0])]);
        let lights = lights_value();
        let globals = bindings(texels, &camera, &engine, &material)
            .with("lights_0", Resource::Value(&lights));
        let interpreted = program
            .run(
                &globals,
                &[inputs(), Value::Vector(vec![0.0, 0.0, 0.0, 1.0])],
            )
            .expect("the lambert shader runs");
        let interpreted = output(&interpreted);

        let generated = lambert::fragment(
            &lambert::pixelInput_0 {
                tangent_space_position_0: Vec3::new(0.0, 0.0, 0.0),
                vertex_texture_coords_0: Vec2::new(0.25, 0.75),
                TBN_tangent_0: Vec3::new(1.0, 0.0, 0.0),
                TBN_bitangent_0: Vec3::new(0.0, 1.0, 0.0),
                TBN_normal_0: Vec3::new(0.0, 0.0, 1.0),
                world_position_1: Vec3::new(0.0, 0.0, 2.0),
            },
            Vec4::new(0.0, 0.0, 0.0, 1.0),
            &texels,
            &lambert::MaterialParams_std140_0 {
                base_color_0: Vec4::new(1.0, 0.5, 0.25, 1.0),
            },
            &lambert::LightParams_std140_0 {
                directional_0: lambert::_Array_std140_DirectionalLightData4_0 {
                    data_0: [lambert::DirectionalLightData_std140_0::default(); 4],
                },
                ambient_0: Vec4::new(0.5, 0.5, 0.5, 1.0),
                counts_0: [0, 0, 0, 0],
            },
            &lambert::CameraParams_std140_0 {
                camera_position_0: Vec3::new(0.0, 0.0, -4.0),
                camera_view_projection_0: empty_matrix(),
                camera_inverse_view_projection_0: empty_matrix(),
            },
            &lambert::EngineParams_std140_0 {
                fog_color_0: Vec3::new(0.5, 0.6, 0.7),
                fog_density_0: 0.0,
            },
        );
        let generated = vec![
            generated.output_0.x,
            generated.output_0.y,
            generated.output_0.z,
            generated.output_0.w,
        ];

        assert_eq!(interpreted.len(), generated.len());
        for (index, (left, right)) in interpreted.iter().zip(&generated).enumerate() {
            assert!(
                (left - right).abs() < 1e-6,
                "channel {index} differs: {left} interpreted, {right} generated"
            );
        }
    }

    /// What a draw with one directional light binds, as the lights buffer
    /// holds it: the light facing down +z, three unused slots, the ambient term
    /// and the count of lights the loop runs for.
    fn one_light_value() -> Value {
        let light = || {
            Value::Struct(vec![
                Value::Vector(vec![0.0, 0.0, 1.0]),
                Value::Float(0.8),
                Value::Vector(vec![1.0, 0.9, 0.8]),
                Value::Float(0.0),
            ])
        };
        let directional = Value::Struct(vec![Value::Array(vec![light(); 4])]);
        Value::Struct(vec![
            directional,
            Value::Vector(vec![0.1, 0.1, 0.1, 1.0]),
            Value::Vector(vec![1.0, 0.0, 0.0, 0.0]),
        ])
    }

    /// The generated light buffer that matches [`one_light_value`], for a
    /// module whose light array names its field `$array_field`.
    macro_rules! one_light_params {
        ($module:ident, $array_field:ident) => {
            $module::LightParams_std140_0 {
                directional_0: $module::_Array_std140_DirectionalLightData4_0 {
                    $array_field: [
                        $module::DirectionalLightData_std140_0 {
                            direction_0: Vec3::new(0.0, 0.0, 1.0),
                            intensity_0: 0.8,
                            colour_0: Vec3::new(1.0, 0.9, 0.8),
                            casts_shadows_0: 0.0,
                        },
                        $module::DirectionalLightData_std140_0::default(),
                        $module::DirectionalLightData_std140_0::default(),
                        $module::DirectionalLightData_std140_0::default(),
                    ],
                },
                ambient_0: Vec4::new(0.1, 0.1, 0.1, 1.0),
                counts_0: [1, 0, 0, 0],
            }
        };
    }

    /// One pixel's inputs as the generated modules take them.
    fn generated_inputs() -> (Vec3, Vec2, Vec3, Vec3, Vec3, Vec3) {
        (
            Vec3::new(0.0, 0.0, 0.0),
            Vec2::new(0.25, 0.75),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::new(0.0, 0.0, 2.0),
        )
    }

    /// The four channels of a fragment stage's output agree, channel by channel.
    fn assert_channels_agree(interpreted: Vec<f32>, generated: Vec<f32>, shader: &str) {
        assert_eq!(interpreted.len(), generated.len(), "{shader}");
        for (index, (left, right)) in interpreted.iter().zip(&generated).enumerate() {
            assert!(
                (left - right).abs() < 1e-6,
                "{shader} channel {index} differs: {left} interpreted, {right} generated"
            );
        }
    }

    /// The toon shader's text, whose fragment stage turns the light into bands.
    const TOON: &str = include_str!("../../shaders/res/shaders/builtin_shaders/toon_fragment.wgsl");

    /// A shader that branches on a value it computed - the toon band - agrees
    /// with its generated code when there is a light to band.
    #[test]
    fn a_quantised_shader_agrees_with_the_generated_shader() {
        let texels = Texture2d::new(2, 2, &TEXELS);
        let program = Program::parse(TOON).expect("the toon shader parses");
        let camera = camera_value();
        let engine = engine_value(0.05);
        let material = Value::Struct(vec![Value::Vector(vec![1.0, 0.5, 0.25, 1.0])]);
        let lights = one_light_value();
        let globals = bindings(texels, &camera, &engine, &material)
            .with("lights_0", Resource::Value(&lights));
        let interpreted = program
            .run(
                &globals,
                &[inputs(), Value::Vector(vec![0.0, 0.0, 0.0, 1.0])],
            )
            .expect("the toon shader runs");
        let interpreted = output(&interpreted);

        let (position, coords, tangent, bitangent, normal, world) = generated_inputs();
        let generated = toon::fragment(
            &toon::pixelInput_0 {
                tangent_space_position_0: position,
                vertex_texture_coords_0: coords,
                TBN_tangent_0: tangent,
                TBN_bitangent_0: bitangent,
                TBN_normal_0: normal,
                world_position_1: world,
            },
            Vec4::new(0.0, 0.0, 0.0, 1.0),
            &texels,
            &toon::MaterialParams_std140_0 {
                base_color_0: Vec4::new(1.0, 0.5, 0.25, 1.0),
            },
            &one_light_params!(toon, data_0),
            &toon::CameraParams_std140_0 {
                camera_position_0: Vec3::new(0.0, 0.0, -4.0),
                camera_view_projection_0: empty_matrix(),
                camera_inverse_view_projection_0: empty_matrix(),
            },
            &toon::EngineParams_std140_0 {
                fog_color_0: Vec3::new(0.5, 0.6, 0.7),
                fog_density_0: 0.05,
            },
        );
        let generated = vec![
            generated.output_0.x,
            generated.output_0.y,
            generated.output_0.z,
            generated.output_0.w,
        ];

        assert_channels_agree(interpreted, generated, "toon");
    }

    /// The simple-lit shader's text, which reads a normal map and adds a
    /// specular term.
    const SIMPLE_LIT: &str =
        include_str!("../../shaders/res/shaders/simple_pipeline/default_lit_fragment.wgsl");

    /// A shader that samples a second texture and raises the light to a power
    /// agrees with its generated code when there is a light to reflect.
    #[test]
    fn a_specular_shader_agrees_with_the_generated_shader() {
        let texels = Texture2d::new(2, 2, &TEXELS);
        let program = Program::parse(SIMPLE_LIT).expect("the simple-lit shader parses");
        let camera = camera_value();
        let engine = engine_value(0.05);
        let material = Value::Struct(vec![
            Value::Vector(vec![1.0, 0.5, 0.25, 1.0]),
            Value::Vector(vec![0.5, 0.0, 0.0, 0.0]),
        ]);
        let lights = one_light_value();
        let globals = Globals::new()
            .with("camera_0", Resource::Value(&camera))
            .with("engine_0", Resource::Value(&engine))
            .with("material_0", Resource::Value(&material))
            .with("lights_0", Resource::Value(&lights))
            .with("diffuse_texture_0", Resource::Texture(texels))
            .with("diffuse_sampler_0", Resource::Sampler)
            .with("normal_texture_0", Resource::Texture(texels))
            .with("normal_sampler_0", Resource::Sampler);
        let interpreted = program
            .run(
                &globals,
                &[inputs(), Value::Vector(vec![0.0, 0.0, 0.0, 1.0])],
            )
            .expect("the simple-lit shader runs");
        let interpreted = output(&interpreted);

        let (position, coords, tangent, bitangent, normal, world) = generated_inputs();
        let generated = simple_lit::fragment(
            &simple_lit::pixelInput_0 {
                tangent_space_position_0: position,
                vertex_texture_coords_0: coords,
                TBN_tangent_0: tangent,
                TBN_bitangent_0: bitangent,
                TBN_normal_0: normal,
                world_position_1: world,
            },
            Vec4::new(0.0, 0.0, 0.0, 1.0),
            &texels,
            &texels,
            &simple_lit::CameraParams_std140_0 {
                camera_position_0: Vec3::new(0.0, 0.0, -4.0),
                camera_view_projection_0: empty_matrix(),
                camera_inverse_view_projection_0: empty_matrix(),
            },
            &one_light_params!(simple_lit, data_1),
            &simple_lit::MaterialParams_std140_0 {
                tint_0: Vec4::new(1.0, 0.5, 0.25, 1.0),
                specularity_0: Vec4::new(0.5, 0.0, 0.0, 0.0),
            },
            &simple_lit::EngineParams_std140_0 {
                fog_color_0: Vec3::new(0.5, 0.6, 0.7),
                fog_density_0: 0.05,
            },
        );
        let generated = vec![
            generated.output_0.x,
            generated.output_0.y,
            generated.output_0.z,
            generated.output_0.w,
        ];

        assert_channels_agree(interpreted, generated, "simple_lit");
    }

    /// The text a built-in's generated code was generated from.
    fn source_of(shader: GeneratedShader) -> &'static str {
        BUILT_IN_SOURCES
            .iter()
            .find(|(_, built_in, _)| *built_in == shader)
            .map(|(_, _, source)| *source)
            .expect("every built-in has its text")
    }

    /// A built-in whose text is the text its generated code came from is given
    /// that generated code, and the table names each built-in's source.
    #[test]
    fn an_unchanged_built_in_runs_its_generated_code() {
        for (name, expected) in [
            ("shaders/builtin_shaders/unlit_fragment.hlsl", "Unlit"),
            ("shaders/builtin_shaders/lambert_fragment.hlsl", "Lambert"),
            ("shaders/builtin_shaders/toon_fragment.hlsl", "Toon"),
            (
                "shaders/simple_pipeline/default_lit_fragment.hlsl",
                "SimpleLit",
            ),
        ] {
            let shader = built_in(name).expect("a built-in has generated code");
            assert_eq!(format!("{shader:?}"), expected);
            let execution = choose(name, source_of(shader)).expect("the text parses");
            assert!(
                matches!(execution, Execution::Generated(_)),
                "{name} was not given its generated code"
            );
        }
    }

    /// The blocks a shader declares are listed by the name it binds them under,
    /// at the offsets its own text fixes, so a caller can fill them without
    /// knowing the layout rules.
    #[test]
    fn the_uniform_blocks_a_shader_declares_are_listed_where_it_binds_them() {
        let program = Program::parse(UNLIT).expect("the built-in's text parses");
        let blocks = program.uniform_blocks().expect("the module lays out");
        let mut names: Vec<&str> = blocks.iter().map(|block| block.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["camera_0", "engine_0", "material_0"]);
        let material = blocks
            .iter()
            .find(|block| block.name == "material_0")
            .expect("the unlit shader declares a material block");
        assert_eq!((material.group, material.binding), (2, 0));
        assert_eq!(material.size, 16);
        let members: Vec<(&str, usize, u32)> = material
            .members
            .iter()
            .map(|member| (member.name.as_str(), member.offset, member.size))
            .collect();
        assert_eq!(members, [("tint_0", 0, 16)]);
    }

    /// A built-in whose text changed is interpreted instead, and its new text is
    /// The stage's inputs are listed by the location each is bound at, so a
    /// caller hands over the value it has for a location rather than counting
    /// members.
    #[test]
    fn the_inputs_a_shader_takes_are_listed_by_their_locations() {
        let program = Program::parse(UNLIT).expect("the built-in's text parses");
        assert_eq!(program.input_locations(), [0, 1, 2, 3, 4, 5]);
    }

    /// A built-in whose text changed is interpreted instead, and its new text is
    /// what runs.
    #[test]
    fn an_edited_built_in_is_interpreted() {
        let edited = UNLIT.replace(
            "sampled_0.xyz * material_0.tint_0.xyz",
            "sampled_0.xyz * material_0.tint_0.wzy",
        );
        let execution = choose("shaders/builtin_shaders/unlit_fragment.hlsl", &edited)
            .expect("the edit parses");
        assert!(matches!(execution, Execution::Interpreted(_)));
    }

    /// A shader with no generated code is interpreted, which is what a project's
    /// own shader is.
    #[test]
    fn a_shader_without_generated_code_is_interpreted() {
        let source = "@fragment
fn fs_main() -> @location(0) vec4<f32>
{
    return vec4<f32>(1.0f, 0.0f, 0.0f, 1.0f);
}";
        assert!(built_in("shaders/project/my_shader.wgsl").is_none());
        let execution =
            choose("shaders/project/my_shader.wgsl", source).expect("the shader parses");
        assert!(matches!(execution, Execution::Interpreted(_)));
    }

    /// A uniform's bytes, with each number at the offset the shader declares.
    fn written(numbers: &[(usize, f32)], length: usize) -> Vec<u8> {
        let mut bytes = vec![0u8; length];
        for (offset, value) in numbers {
            bytes[*offset..*offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    /// A shader reads its uniforms out of the bytes a draw binds - the form the
    /// renderer holds them in - and computes what the generated code computes
    /// from its own structs.
    #[test]
    fn a_uniform_bound_as_bytes_agrees_with_the_generated_shader() {
        let texels = Texture2d::new(2, 2, &TEXELS);
        let program = Program::parse(UNLIT).expect("the unlit shader parses");
        // The camera's position, the engine's fog colour and density, and the
        // tint, each at the offset its struct declares.
        let camera = written(&[(0, 0.0), (4, 0.0), (8, -4.0)], 144);
        let engine = written(&[(0, 0.5), (4, 0.6), (8, 0.7), (12, 0.1)], 16);
        let material = written(&[(0, 1.0), (4, 0.5), (8, 0.25), (12, 1.0)], 16);
        let globals = Globals::new()
            .with("camera_0", Resource::Bytes(&camera))
            .with("engine_0", Resource::Bytes(&engine))
            .with("material_0", Resource::Bytes(&material))
            .with("color_texture_0", Resource::Texture(texels))
            .with("color_sampler_0", Resource::Sampler);
        let interpreted = program
            .run(
                &globals,
                &[inputs(), Value::Vector(vec![0.0, 0.0, 0.0, 1.0])],
            )
            .expect("the unlit shader runs");
        let interpreted = output(&interpreted);

        let generated = unlit::fragment(
            &unlit::pixelInput_0 {
                tangent_space_position_0: Vec3::new(0.0, 0.0, 0.0),
                vertex_texture_coords_0: Vec2::new(0.25, 0.75),
                TBN_tangent_0: Vec3::new(1.0, 0.0, 0.0),
                TBN_bitangent_0: Vec3::new(0.0, 1.0, 0.0),
                TBN_normal_0: Vec3::new(0.0, 0.0, 1.0),
                world_position_1: Vec3::new(0.0, 0.0, 2.0),
            },
            Vec4::new(0.0, 0.0, 0.0, 1.0),
            &texels,
            &unlit::MaterialParams_std140_0 {
                tint_0: Vec4::new(1.0, 0.5, 0.25, 1.0),
            },
            &unlit::CameraParams_std140_0 {
                camera_position_0: Vec3::new(0.0, 0.0, -4.0),
                camera_view_projection_0: empty_matrix(),
                camera_inverse_view_projection_0: empty_matrix(),
            },
            &unlit::EngineParams_std140_0 {
                fog_color_0: Vec3::new(0.5, 0.6, 0.7),
                fog_density_0: 0.1,
            },
        );
        let generated = vec![
            generated.output_0.x,
            generated.output_0.y,
            generated.output_0.z,
            generated.output_0.w,
        ];

        for (index, (left, right)) in interpreted.iter().zip(&generated).enumerate() {
            assert!(
                (left - right).abs() < 1e-6,
                "channel {index} differs: {left} interpreted from bytes, {right} generated"
            );
        }
    }

    /// A shader that asks for something the interpreter does not cover is
    /// refused, and the refusal names it.
    #[test]
    fn a_construct_the_interpreter_does_not_cover_is_named() {
        let source = "@group(0) @binding(0) var colour : texture_2d<f32>;
struct Output_0
{
    @location(0) colour : vec4<f32>,
};
@fragment
fn fs_main() -> Output_0
{
    var result : Output_0;
    result.colour = textureLoad(colour, vec2<i32>(0, 0), 0);
    return result;
}";
        let program = Program::parse(source).expect("the shader parses");
        let globals = Globals::new();
        let error = program
            .run(&globals, &[])
            .expect_err("a texel load is not covered");
        assert!(
            error.contains("ImageLoad"),
            "the refusal does not name what it refused: {error}"
        );
    }
}
